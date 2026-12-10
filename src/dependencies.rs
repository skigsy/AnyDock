use crate::{
    preflight_process::run_check,
    storage::{fingerprint, is_hash, lock_file, persist_replace, sync_dir},
    workspace::{directory, display_native, file},
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const POLICY: &str = ".anydock/dependencies.json";

mod release;

#[derive(Args)]
pub struct Selection {
    /// A changed interface ID. Repeat for multiple interfaces.
    #[arg(long)]
    surface: Vec<String>,
    /// An exact declared interface file, relative to the catalog or absolute.
    #[arg(long)]
    changed: Vec<PathBuf>,
}

#[derive(Subcommand)]
pub enum Action {
    /// Explain the potentially affected consumers without running commands.
    Impact {
        #[command(flatten)]
        selection: Selection,
    },
    /// Run configured checks and optionally run a release command if they pass.
    Check {
        #[command(flatten)]
        selection: Selection,
        /// Existing, absolute directory for this check's durable receipt.
        #[arg(long, value_name = "DIRECTORY")]
        receipt_directory: Option<PathBuf>,
        /// Explicit release command and arguments after --.
        #[arg(last = true, value_name = "RELEASE_COMMAND")]
        publish: Vec<OsString>,
    },
    /// Preview an exact local file and affected consumers without running checks.
    Plan {
        #[command(flatten)]
        request: release::Request,
    },
    /// Run compatibility checks for a preview and publish a new local file.
    Release {
        #[command(flatten)]
        request: release::Request,
        /// SHA-256 printed by dependencies plan.
        #[arg(long, value_name = "SHA256", required_unless_present = "confirm")]
        plan: Option<String>,
        /// Show the exact plan and ask for approval in this terminal.
        #[arg(long, conflicts_with = "plan")]
        confirm: bool,
    },
    /// Reconcile or resume a recorded local release.
    Recover {
        /// SHA-256 printed by dependencies plan.
        #[arg(value_name = "SHA256")]
        plan: String,
    },
    #[cfg(windows)]
    #[command(hide = true)]
    CheckWorker {
        #[arg(last = true, required = true)]
        command: Vec<OsString>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    version: u32,
    inventory: Option<String>,
    projects: BTreeMap<String, PathBuf>,
    surfaces: BTreeMap<String, Surface>,
    checks: Vec<Check>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Surface {
    provider: String,
    files: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    surface: String,
    consumer: String,
    relationship: Option<String>,
    command: Vec<String>,
    command_sha256: Option<String>,
    #[serde(default)]
    files: Vec<String>,
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize, Default)]
struct Inventory {
    components: Vec<Component>,
    connections: Vec<Relationship>,
}

#[derive(Deserialize)]
struct Component {
    id: String,
    label: String,
}

#[derive(Deserialize)]
struct Relationship {
    id: String,
    from: String,
    to: String,
}

type Snapshot = BTreeMap<PathBuf, String>;
type Bindings = BTreeMap<PathBuf, PathBuf>;

#[derive(Serialize, Deserialize)]
struct ResultEntry {
    surface: String,
    consumer: String,
    outcome: String,
}

#[derive(Serialize)]
struct Receipt<'a> {
    started_at: String,
    selected: &'a BTreeSet<String>,
    files: Option<Snapshot>,
    bindings: Bindings,
    checks: Vec<ResultEntry>,
    outcome: String,
}

pub fn run(start: &Path, action: Action) -> Result<()> {
    #[cfg(windows)]
    let action = match action {
        Action::CheckWorker { command } => return crate::preflight_process::worker(&command),
        action => action,
    };
    let catalog = start.canonicalize()?;
    let mut bindings = Bindings::new();
    bind(&mut bindings, std::path::absolute(start)?, catalog.clone())?;
    let (selection, publish, receipt_directory) = match action {
        Action::Impact { selection } => (selection, None, None),
        Action::Check {
            selection,
            publish,
            receipt_directory,
        } => (selection, Some(publish), receipt_directory),
        Action::Plan { request } => return release::preview(&catalog, bindings, request),
        Action::Release { request, plan, .. } => {
            return match plan {
                Some(id) => release::publish(&catalog, bindings, request, &id),
                None => release::confirm(&catalog, bindings, request),
            };
        }
        Action::Recover { plan } => return release::recover(&catalog, &plan),
        #[cfg(windows)]
        Action::CheckWorker { .. } => unreachable!("handled before opening a catalog"),
    };
    ensure!(
        !selection.surface.is_empty() || !selection.changed.is_empty(),
        "choose at least one --surface or --changed file"
    );
    let path = enabled_policy(&catalog)?;
    let _lock = publish
        .as_ref()
        .map(|_| preflight_lock(&catalog))
        .transpose()?;
    let (policy, inventory, tracked) = read_policy(&catalog, &path)?;
    let selected = policy.select(&catalog, selection, &mut bindings)?;
    let affected = policy.affected(&selected);

    for name in &selected {
        let provider = &policy.surfaces[name].provider;
        println!("Changed {name} ({})", label(&inventory, provider));
    }
    for (surface, consumer) in affected.keys() {
        let scope = if selected.contains(*surface) {
            "direct"
        } else {
            "downstream"
        };
        println!(
            "  {scope}: {} depends on {surface}",
            label(&inventory, consumer)
        );
    }
    let uncovered: Vec<_> = selected
        .iter()
        .filter(|surface| !affected.keys().any(|(name, _)| *name == surface.as_str()))
        .collect();
    for name in &uncovered {
        println!("  {name}: no consumer check configured");
    }
    let Some(publish) = publish else {
        return Ok(());
    };
    ensure!(
        uncovered.is_empty(),
        "configure a consumer check for each changed interface"
    );

    let folder = match receipt_directory {
        Some(requested) => {
            ensure!(
                requested.is_absolute(),
                "receipt directory must be an absolute path"
            );
            let resolved = requested.canonicalize().with_context(|| {
                format!("resolve receipt directory {}", display_native(&requested))
            })?;
            ensure!(resolved.is_dir(), "receipt destination must be a directory");
            ensure!(
                display_native(&resolved) == display_native(&requested),
                "receipt directory redirects or uses a different spelling"
            );
            resolved
        }
        None => {
            let folder = directory(&catalog, ".anydock/dependency-preflights")?;
            fs::create_dir_all(&folder)?;
            folder
        }
    };
    let pending = tempfile::NamedTempFile::new_in(&folder)?;
    let mut receipt = Receipt {
        started_at: chrono::Utc::now().to_rfc3339(),
        selected: &selected,
        files: None,
        bindings,
        checks: Vec::new(),
        outcome: "blocked".into(),
    };
    let verdict = evaluate(&catalog, &policy, &affected, &tracked, &mut receipt);
    receipt.outcome = match &verdict {
        Err(error) => format!("blocked: {error:#}"),
        Ok(()) if publish.is_empty() => "passed".into(),
        Ok(()) => "checks passed; release result pending".into(),
    };
    let path = save_new(pending, &folder, &receipt)?;
    println!("Receipt {}", display_native(&path));
    verdict?;
    if let Some((program, args)) = publish.split_first() {
        let mut launched = false;
        let verdict = (|| {
            let snapshot = receipt.files.as_ref().context("missing checked snapshot")?;
            verify(snapshot, &receipt.bindings)?;
            println!("Compatibility checks passed. Starting the release command.");
            io::stdout().flush()?;
            let publisher = resolve_program(&catalog, &catalog, program, &mut Bindings::new())
                .context("resolve the authorized release command")?;
            let mut child = publisher
                .command()
                .args(args)
                .current_dir(command_path(&catalog).as_ref())
                .env("ANYDOCK_PREFLIGHT_RECEIPT", command_path(&path).as_os_str())
                .spawn()
                .context("could not start the authorized release command")?;
            launched = true;
            let status = child.wait().context(
                "release command exit status is unknown; inspect its result before retrying",
            )?;
            verify(snapshot, &receipt.bindings).with_context(|| {
                format!("checked inputs changed after the release command started (observed {status}); inspect its result before retrying")
            })?;
            ensure!(
                status.success(),
                "release command exited with {status}; inspect its result before retrying"
            );
            Ok::<_, anyhow::Error>(())
        })();
        receipt.outcome = match &verdict {
            Ok(()) => "release command exited successfully".into(),
            Err(error) if launched => format!("release needs inspection: {error:#}"),
            Err(error) => format!("release command did not start: {error:#}"),
        };
        let saved = (|| {
            let mut pending = tempfile::NamedTempFile::new_in(&folder)?;
            write_receipt(&mut pending, &receipt)?;
            persist_replace(pending, &path)?;
            sync_dir(&folder)?;
            Ok::<_, anyhow::Error>(())
        })();
        saved.with_context(|| format!("release outcome could not be recorded at {}; inspect the publisher before retrying ({})", display_native(&path), receipt.outcome))?;
        verdict?;
    }
    Ok(())
}

fn enabled_policy(catalog: &Path) -> Result<PathBuf> {
    let policy = file(catalog, POLICY)?;
    ensure!(
        policy.is_file(),
        "dependency checks are disabled here; create {} to opt in",
        display_native(&policy)
    );
    Ok(policy)
}

fn preflight_lock(catalog: &Path) -> Result<File> {
    lock_file(
        &file(catalog, ".anydock/dependency-preflight.lock")?,
        "dependency preflight",
    )
}

fn read_policy(catalog: &Path, path: &Path) -> Result<(Policy, Inventory, Snapshot)> {
    let mut tracked = Snapshot::new();
    let policy: Policy = load(path, &mut tracked)?;
    let inventory = policy
        .inventory
        .as_ref()
        .map(|path| load(&file(catalog, path)?, &mut tracked))
        .transpose()?
        .unwrap_or_default();
    policy.validate(&inventory)?;
    Ok((policy, inventory, tracked))
}

impl Policy {
    fn validate(&self, inventory: &Inventory) -> Result<()> {
        ensure!(
            self.version == 1,
            "unsupported dependency policy version {}",
            self.version
        );
        for name in self.projects.keys().chain(self.surfaces.keys()) {
            ensure!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "invalid dependency identifier {name:?}"
            );
        }
        for (name, surface) in &self.surfaces {
            ensure!(
                self.projects.contains_key(&surface.provider) && !surface.files.is_empty(),
                "{name} needs a known provider and at least one file"
            );
        }
        let mut pairs = BTreeSet::new();
        for check in &self.checks {
            let surface = self
                .surfaces
                .get(&check.surface)
                .with_context(|| format!("unknown interface {}", check.surface))?;
            ensure!(
                self.projects.contains_key(&check.consumer) && check.consumer != surface.provider,
                "{} needs a known consumer other than the provider",
                check.surface
            );
            ensure!(
                pairs.insert((&check.surface, &check.consumer)),
                "duplicate consumer check for {} and {}",
                check.surface,
                check.consumer
            );
            ensure!(
                check
                    .command
                    .first()
                    .is_some_and(|name| !name.trim().is_empty()),
                "{} needs a compatibility command",
                check.consumer
            );
            if let Some(hash) = &check.command_sha256 {
                ensure!(
                    is_hash(hash),
                    "{} has an invalid command_sha256",
                    check.consumer
                );
            }
            ensure!(
                (1..=3600).contains(&check.timeout_seconds.unwrap_or(120)),
                "invalid check timeout for {}",
                check.consumer
            );
            if let Some(id) = &check.relationship {
                let related = inventory
                    .connections
                    .iter()
                    .filter(|edge| edge.id == *id)
                    .collect::<Vec<_>>();
                ensure!(
                    matches!(related.as_slice(), [edge] if edge.from == check.consumer && edge.to == surface.provider),
                    "inventory relationship {id} must connect {} to {}",
                    check.consumer,
                    surface.provider
                );
            }
        }
        Ok(())
    }

    fn project(&self, catalog: &Path, id: &str, bindings: &mut Bindings) -> Result<PathBuf> {
        let declared = catalog.join(&self.projects[id]);
        let root = declared
            .canonicalize()
            .with_context(|| format!("project {id} at {}", display_native(&declared)))?;
        ensure!(root.is_dir(), "project {id} must point to a directory");
        bind(bindings, declared, root.clone())?;
        Ok(root)
    }

    fn select(
        &self,
        catalog: &Path,
        selection: Selection,
        bindings: &mut Bindings,
    ) -> Result<BTreeSet<String>> {
        let mut selected = BTreeSet::new();
        for name in selection.surface {
            ensure!(
                self.surfaces.contains_key(&name),
                "unknown interface {name}"
            );
            let surface = &self.surfaces[&name];
            let root = self.project(catalog, &surface.provider, bindings)?;
            for relative in &surface.files {
                file(&root, relative).with_context(|| format!("interface {name}"))?;
            }
            selected.insert(name);
        }
        let mut files = BTreeMap::<PathBuf, Vec<&str>>::new();
        if !selection.changed.is_empty() {
            // Resolve every declaration before matching. A malformed or unreachable provider
            // cannot hide another consumer of the same file.
            for (name, surface) in &self.surfaces {
                let root = self.project(catalog, &surface.provider, bindings)?;
                for relative in &surface.files {
                    let path =
                        file(&root, relative).with_context(|| format!("interface {name}"))?;
                    files.entry(path).or_default().push(name);
                }
            }
        }
        for path in selection.changed {
            let requested = catalog.join(&path);
            let declared = requested
                .canonicalize()
                .with_context(|| format!("changed file {}", display_native(&path)))?;
            let names = files.get(&declared).with_context(|| {
                format!("no declared interface covers {}", display_native(&declared))
            })?;
            bind(bindings, requested, declared)?;
            selected.extend(names.iter().map(|name| (*name).to_owned()));
        }
        Ok(selected)
    }

    fn affected(&self, selected: &BTreeSet<String>) -> BTreeMap<(&str, &str), &Check> {
        let mut queue = VecDeque::from_iter(selected.iter().map(String::as_str));
        let mut visited = BTreeSet::new();
        let mut checks = BTreeMap::new();
        while let Some(name) = queue.pop_front() {
            if !visited.insert(name) {
                continue;
            }
            for check in self.checks.iter().filter(|check| check.surface == name) {
                checks.insert((check.surface.as_str(), check.consumer.as_str()), check);
                queue.extend(
                    self.surfaces
                        .iter()
                        .filter(|(_, surface)| surface.provider == check.consumer)
                        .map(|(name, _)| name.as_str()),
                );
            }
        }
        checks
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct CheckTarget {
    surface: String,
    consumer: String,
    root: PathBuf,
    checker: PathBuf,
}

struct PreparedCheck {
    target: CheckTarget,
    command: Command,
    timeout: u64,
}

fn prepare_checks(
    catalog: &Path,
    policy: &Policy,
    affected: &BTreeMap<(&str, &str), &Check>,
    snapshot: &mut Snapshot,
    bindings: &mut Bindings,
) -> Result<Vec<PreparedCheck>> {
    let mut commands = Vec::new();
    for ((name, consumer), check) in affected {
        let surface = &policy.surfaces[*name];
        let provider = policy.project(catalog, &surface.provider, bindings)?;
        let consumer_root = policy.project(catalog, consumer, bindings)?;
        for (root, files) in [(&provider, &surface.files), (&consumer_root, &check.files)] {
            for relative in files {
                let path = file(root, relative)?;
                record(snapshot, path)?;
            }
        }
        let program = resolve_program(
            catalog,
            &consumer_root,
            OsStr::new(&check.command[0]),
            bindings,
        )?;
        let hash = record(snapshot, program.resolved.clone())?;
        if let Some(expected) = &check.command_sha256 {
            ensure!(
                &hash == expected,
                "{consumer} checker SHA-256 mismatch at {}",
                display_native(&program.resolved)
            );
        }
        let mut command = program.command();
        command
            .args(&check.command[1..])
            .current_dir(command_path(&consumer_root).as_ref())
            .env("ANYDOCK_INTERFACE", name)
            .env("ANYDOCK_PROVIDER_ROOT", command_path(&provider).as_os_str())
            .env("ANYDOCK_CATALOG_ROOT", command_path(catalog).as_os_str());
        commands.push(PreparedCheck {
            target: CheckTarget {
                surface: (*name).to_owned(),
                consumer: (*consumer).to_owned(),
                root: consumer_root,
                checker: program.resolved,
            },
            command,
            timeout: check.timeout_seconds.unwrap_or(120),
        });
    }
    Ok(commands)
}

fn execute_checks(
    commands: Vec<PreparedCheck>,
    snapshot: &Snapshot,
    bindings: &Bindings,
    results: &mut Vec<ResultEntry>,
) -> Result<()> {
    let mut failures = Vec::new();
    for PreparedCheck {
        target,
        mut command,
        timeout,
    } in commands
    {
        let CheckTarget {
            surface, consumer, ..
        } = target;
        verify(snapshot, bindings)
            .context("checked inputs changed before compatibility check; preview again")?;
        println!("Checking {consumer} against {surface}");
        io::stdout().flush()?;
        let result = run_check(&mut command, Duration::from_secs(timeout)).and_then(|status| {
            ensure!(status.success(), "check exited with {status}");
            Ok(())
        });
        results.push(ResultEntry {
            surface: surface.clone(),
            consumer: consumer.clone(),
            outcome: match &result {
                Ok(()) => "passed".into(),
                Err(error) => format!("failed: {error:#}"),
            },
        });
        if let Err(error) = result {
            failures.push(format!(
                "{consumer} is incompatible with {surface}: {error:#}"
            ));
        }
    }
    verify(snapshot, bindings)?;
    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

fn evaluate(
    catalog: &Path,
    policy: &Policy,
    affected: &BTreeMap<(&str, &str), &Check>,
    tracked: &Snapshot,
    receipt: &mut Receipt<'_>,
) -> Result<()> {
    let mut snapshot = tracked.clone();
    let commands = prepare_checks(
        catalog,
        policy,
        affected,
        &mut snapshot,
        &mut receipt.bindings,
    )?;
    receipt.files = Some(snapshot);
    execute_checks(
        commands,
        receipt.files.as_ref().context("missing check snapshot")?,
        &receipt.bindings,
        &mut receipt.checks,
    )
}

fn label<'a>(inventory: &'a Inventory, id: &'a str) -> &'a str {
    inventory
        .components
        .iter()
        .find(|node| node.id == id)
        .map_or(id, |node| &node.label)
}

fn load<T: serde::de::DeserializeOwned>(path: &Path, tracked: &mut Snapshot) -> Result<T> {
    let bytes = fs::read(path).with_context(|| display_native(path))?;
    tracked.insert(path.into(), fingerprint(bytes.as_slice())?);
    serde_json::from_slice(&bytes).with_context(|| format!("parse {}", display_native(path)))
}

fn digest(path: &Path) -> Result<String> {
    ensure!(
        path.is_file() && path.canonicalize()? == path,
        "declared file is missing or redirected: {}",
        display_native(path)
    );
    fingerprint(File::open(path)?).with_context(|| display_native(path))
}

fn bind(bindings: &mut Bindings, requested: PathBuf, resolved: PathBuf) -> Result<()> {
    if let Some(old) = bindings.insert(requested.clone(), resolved.clone()) {
        ensure!(
            old == resolved,
            "path now resolves elsewhere: {}",
            display_native(&requested)
        );
    }
    Ok(())
}

struct Executable {
    requested: PathBuf,
    resolved: PathBuf,
}

impl Executable {
    fn command(&self) -> Command {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            let mut command = Command::new(&self.resolved);
            command.arg0(&self.requested);
            command
        }
        #[cfg(windows)]
        Command::new(command_path(&self.requested).as_ref())
    }
}

fn command_path(path: &Path) -> Cow<'_, Path> {
    if cfg!(windows)
        && path
            .to_str()
            .is_some_and(|value| value.starts_with(r"\\?\"))
    {
        return Cow::Owned(PathBuf::from(display_native(path)));
    }
    Cow::Borrowed(path)
}

fn resolve_program(
    catalog: &Path,
    consumer: &Path,
    name: &OsStr,
    bindings: &mut Bindings,
) -> Result<Executable> {
    let program = Path::new(name);
    let requested = if let Some(relative) = name
        .to_str()
        .and_then(|name| name.strip_prefix("@catalog/"))
    {
        file(catalog, relative)?
    } else if program.components().count() > 1 || program.is_absolute() {
        consumer.join(program)
    } else {
        find_on_path(program)?
    };
    let resolved = requested.canonicalize().with_context(|| {
        format!(
            "resolve compatibility executable {}",
            display_native(&requested)
        )
    })?;
    ensure_executable(&resolved)?;
    bind(bindings, requested.clone(), resolved.clone())?;
    Ok(Executable {
        requested,
        resolved,
    })
}

fn find_on_path(program: &Path) -> Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    #[cfg(windows)]
    let suffixes = env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    env::split_paths(&path)
        .filter(|path| path.is_absolute())
        .flat_map(|root| {
            let requested = root.join(program);
            #[cfg(windows)]
            if requested.extension().is_none() {
                return suffixes
                    .split(';')
                    .filter_map(|suffix| suffix.strip_prefix('.'))
                    .filter(|suffix| {
                        ["com", "exe", "bat", "cmd"]
                            .iter()
                            .any(|known| suffix.eq_ignore_ascii_case(known))
                    })
                    .map(|suffix| requested.with_extension(suffix))
                    .collect();
            }
            vec![requested]
        })
        .find(|path| ensure_executable(path).is_ok())
        .with_context(|| format!("could not find executable {program:?} on PATH"))
}

fn ensure_executable(path: &Path) -> Result<()> {
    let metadata = path.metadata()?;
    ensure!(
        metadata.is_file(),
        "executable must be a file: {}",
        display_native(path)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            metadata.permissions().mode() & 0o111 != 0,
            "executable permission is missing: {}",
            display_native(path)
        );
    }
    Ok(())
}

fn record(snapshot: &mut Snapshot, path: PathBuf) -> Result<String> {
    let hash = digest(&path)?;
    if let Some(previous) = snapshot.insert(path.clone(), hash.clone()) {
        ensure!(
            previous == hash,
            "declared file changed during preflight: {}",
            display_native(&path)
        );
    }
    Ok(hash)
}

fn verify(snapshot: &Snapshot, bindings: &Bindings) -> Result<()> {
    for (requested, resolved) in bindings {
        ensure!(
            requested.canonicalize().is_ok_and(|path| path == *resolved),
            "path now resolves elsewhere: {}",
            display_native(requested)
        );
    }
    for (path, sha) in snapshot {
        ensure!(
            digest(path)? == *sha,
            "declared file changed during preflight: {}",
            display_native(path)
        );
    }
    Ok(())
}

fn write_receipt(pending: &mut tempfile::NamedTempFile, receipt: &Receipt) -> Result<()> {
    serde_json::to_writer_pretty(&mut *pending, receipt)?;
    writeln!(pending)?;
    pending.as_file().sync_all()?;
    Ok(())
}

fn save_new(
    mut pending: tempfile::NamedTempFile,
    folder: &Path,
    receipt: &Receipt,
) -> Result<PathBuf> {
    let name = pending
        .path()
        .file_name()
        .context("missing receipt filename")?
        .to_string_lossy();
    let path = folder.join(format!(
        "preflight-{}-{name}.json",
        chrono::Utc::now().format("%Y%m%dT%H%M%S")
    ));
    write_receipt(&mut pending, receipt)?;
    pending.persist_noclobber(&path)?;
    sync_dir(folder)?;
    Ok(path)
}
