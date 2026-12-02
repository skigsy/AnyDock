use crate::{
    storage::{fingerprint, lock_file, persist_replace, sync_dir},
    workspace::{directory, display_native, file},
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    thread,
    time::{Duration, Instant},
};

const POLICY: &str = ".anydock/dependencies.json";

#[derive(Args)]
pub struct Selection {
    /// A changed interface ID. Repeat for multiple interfaces.
    #[arg(long, required_unless_present = "changed")]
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
        /// Explicit release command and arguments after --.
        #[arg(last = true, value_name = "RELEASE_COMMAND")]
        publish: Vec<OsString>,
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

#[derive(Serialize)]
struct ResultEntry<'a> {
    surface: &'a str,
    consumer: &'a str,
    outcome: String,
}

#[derive(Serialize)]
struct Receipt<'a> {
    started_at: String,
    selected: &'a BTreeSet<String>,
    files: Option<Snapshot>,
    checks: Vec<ResultEntry<'a>>,
    outcome: String,
}

pub fn run(start: &Path, action: Action) -> Result<()> {
    let catalog = start.canonicalize()?;
    let policy = file(&catalog, POLICY)?;
    ensure!(
        policy.is_file(),
        "dependency checks are disabled here; create {} to opt in",
        display_native(&policy)
    );
    let (selection, publish) = match action {
        Action::Impact { selection } => (selection, None),
        Action::Check { selection, publish } => (selection, Some(publish)),
    };
    let _lock = publish
        .as_ref()
        .map(|_| {
            lock_file(
                &file(&catalog, ".anydock/dependency-preflight.lock")?,
                "dependency preflight",
            )
        })
        .transpose()?;
    let mut tracked = Snapshot::new();
    let policy: Policy = load(&policy, &mut tracked)?;
    let inventory = policy
        .inventory
        .as_ref()
        .map(|path| load(&file(&catalog, path)?, &mut tracked))
        .transpose()?
        .unwrap_or_default();
    policy.validate(&inventory)?;
    let selected = policy.select(&catalog, selection)?;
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

    let folder = directory(&catalog, ".anydock/dependency-preflights")?;
    fs::create_dir_all(&folder)?;
    let pending = tempfile::NamedTempFile::new_in(&folder)?;
    let mut receipt = Receipt {
        started_at: chrono::Utc::now().to_rfc3339(),
        selected: &selected,
        files: None,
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
        let verdict = (|| {
            verify(receipt.files.as_ref().context("missing checked snapshot")?)?;
            println!("Compatibility checks passed. Starting the release command.");
            io::stdout().flush()?;
            let status = Command::new(program)
                .args(args)
                .current_dir(&catalog)
                .status()?;
            ensure!(status.success(), "release command exited with {status}");
            Ok::<_, anyhow::Error>(())
        })();
        receipt.outcome = match &verdict {
            Ok(()) => "release succeeded".into(),
            Err(error) => format!("release refused or failed: {error:#}"),
        };
        let mut pending =
            tempfile::NamedTempFile::new_in(path.parent().context("missing receipt folder")?)?;
        write_receipt(&mut pending, &receipt)?;
        persist_replace(pending, &path)?;
        sync_dir(&folder)?;
        verdict?;
    }
    Ok(())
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

    fn project(&self, catalog: &Path, id: &str) -> Result<PathBuf> {
        let root = catalog.join(&self.projects[id]);
        let root = root
            .canonicalize()
            .with_context(|| format!("project {id} at {}", display_native(&root)))?;
        ensure!(root.is_dir(), "project {id} must point to a directory");
        Ok(root)
    }

    fn select(&self, catalog: &Path, selection: Selection) -> Result<BTreeSet<String>> {
        let mut selected = BTreeSet::new();
        for name in selection.surface {
            ensure!(
                self.surfaces.contains_key(&name),
                "unknown interface {name}"
            );
            selected.insert(name);
        }
        for path in selection.changed {
            let declared = catalog
                .join(&path)
                .canonicalize()
                .with_context(|| format!("changed file {}", display_native(&path)))?;
            let mut matched = false;
            for (name, surface) in &self.surfaces {
                let Ok(root) = self.project(catalog, &surface.provider) else {
                    continue;
                };
                if surface
                    .files
                    .iter()
                    .any(|relative| file(&root, relative).is_ok_and(|p| p == declared))
                {
                    selected.insert(name.clone());
                    matched = true;
                }
            }
            ensure!(
                matched,
                "no declared interface covers {}",
                display_native(&declared)
            );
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

fn evaluate<'a>(
    catalog: &Path,
    policy: &Policy,
    affected: &BTreeMap<(&'a str, &'a str), &'a Check>,
    tracked: &Snapshot,
    receipt: &mut Receipt<'a>,
) -> Result<()> {
    let mut snapshot = tracked.clone();
    let mut commands = Vec::new();
    for ((name, consumer), check) in affected {
        let surface = &policy.surfaces[*name];
        let provider = policy.project(catalog, &surface.provider)?;
        let consumer_root = policy.project(catalog, consumer)?;
        for (root, files) in [(&provider, &surface.files), (&consumer_root, &check.files)] {
            for relative in files {
                let path = file(root, relative)?;
                let sha = digest(&path)?;
                if let Some(previous) = snapshot.insert(path.clone(), sha.clone()) {
                    ensure!(
                        previous == sha,
                        "declared file changed during preflight: {}",
                        display_native(&path)
                    );
                }
            }
        }
        let mut command = Command::new(&check.command[0]);
        command
            .args(&check.command[1..])
            .current_dir(consumer_root)
            .env("ANYDOCK_INTERFACE", name)
            .env("ANYDOCK_PROVIDER_ROOT", display_native(&provider));
        commands.push((
            name,
            consumer,
            command,
            check.timeout_seconds.unwrap_or(120),
        ));
    }
    receipt.files = Some(snapshot);
    let snapshot = receipt.files.as_ref().context("missing check snapshot")?;
    let mut failures = Vec::new();
    for (surface, consumer, mut command, timeout) in commands {
        verify(snapshot)?;
        println!("Checking {consumer} against {surface}");
        io::stdout().flush()?;
        let result = run_check(&mut command, Duration::from_secs(timeout)).and_then(|status| {
            ensure!(status.success(), "check exited with {status}");
            Ok(())
        });
        receipt.checks.push(ResultEntry {
            surface,
            consumer,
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
    verify(snapshot)?;
    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

fn run_check(command: &mut Command, timeout: Duration) -> Result<ExitStatus> {
    let mut child = command.stdin(std::process::Stdio::null()).spawn()?;
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("check timed out after {} seconds", timeout.as_secs())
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

fn verify(snapshot: &Snapshot) -> Result<()> {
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
