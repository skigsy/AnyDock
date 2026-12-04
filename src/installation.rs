use crate::{
    storage::{fault, fingerprint, is_hash, lock_file, persist_replace, sync_dir},
    workspace::{Workspace, directory, display_native, file, has_marker, optional},
};
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
};

const CONTROL: &str = "anydock-installation";
const LAUNCHER_RECEIPT: &str = "launcher.sha256";
const SELECTION: &str = "selection.json";
const EXE: &str = if cfg!(windows) {
    "anydock.exe"
} else {
    "anydock"
};
// Bump for a release that writes workspace data older binaries cannot read.
const DATA_EPOCH: u32 = 1;

#[derive(Subcommand)]
pub enum Action {
    /// Verify and activate a local release executable.
    Switch {
        #[arg(long)]
        source: PathBuf,
        /// Executable SHA-256 from the verified release MANIFEST.json.
        #[arg(
            long,
            required_unless_present = "manifest",
            conflicts_with = "manifest"
        )]
        sha256: Option<String>,
        /// Published MANIFEST.json from the same release as the executable.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// An exact workspace root. Supplying roots sets the list for future switches.
        #[arg(long, value_name = "ROOT")]
        workspace: Vec<PathBuf>,
        /// Replace the launcher using this verified release executable.
        #[arg(long)]
        refresh_launcher: bool,
    },
    /// Report the stable launcher and selected release.
    Status,
    /// Return to the previously selected release after compatibility checks.
    Rollback,
    #[command(hide = true)]
    Compatibility,
}

#[derive(Clone, Deserialize, Serialize)]
struct Release {
    version: String,
    sha256: String,
    data_epoch: u32,
}

#[derive(Deserialize, Serialize)]
struct Selection {
    active: Release,
    previous: Option<Release>,
    workspaces: Vec<PathBuf>,
}

#[derive(Deserialize)]
struct Manifest {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    platform: String,
    files: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    path: String,
    sha256: String,
}

fn release_digest(sha256: Option<String>, manifest: Option<PathBuf>) -> Result<String> {
    if let Some(sha256) = sha256 {
        return Ok(sha256);
    }
    let platform = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x64",
        ("linux", "x86_64") => "linux-x64",
        ("macos", "aarch64") => "macos-arm64",
        _ => {
            bail!("no published archive for this platform; supply the verified executable SHA-256")
        }
    };
    let path = manifest.context("provide --manifest or --sha256")?;
    let manifest: Manifest = serde_json::from_slice(&fs::read(&path)?)
        .with_context(|| format!("read release manifest {}", display_native(&path)))?;
    let executable = format!("bin/{EXE}");
    let mut matches = manifest
        .packages
        .into_iter()
        .filter(|package| package.platform == platform)
        .flat_map(|package| package.files)
        .filter(|member| member.path == executable);
    let digest = matches
        .next()
        .context("the release manifest has no executable for this platform")?;
    ensure!(
        matches.next().is_none(),
        "the release manifest has multiple executable entries"
    );
    Ok(digest.sha256)
}

fn default_root() -> Result<PathBuf> {
    if cfg!(windows) {
        return Ok(
            PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unset")?)
                .join("Programs/AnyDock"),
        );
    }
    let data = if let Some(path) = env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        PathBuf::from(path)
    } else {
        PathBuf::from(env::var_os("HOME").context("HOME is unset")?).join(".local/share")
    };
    Ok(data.join("anydock"))
}

fn launcher_root(executable: &Path) -> Option<&Path> {
    let root = executable.parent()?;
    let name = executable.file_name()?;
    let matches = if cfg!(windows) {
        name.as_encoded_bytes().eq_ignore_ascii_case(EXE.as_bytes())
    } else {
        name == EXE
    };
    (matches && root.join(CONTROL).join(LAUNCHER_RECEIPT).is_file()).then_some(root)
}

pub fn invocation_path() -> Result<PathBuf> {
    let executable = env::current_exe()?;
    if let Some(control) = executable.parent().and_then(Path::parent)
        && control.file_name().is_some_and(|name| name == CONTROL)
        && let Some(root) = control.parent()
    {
        let launcher = root.join(EXE);
        if launcher.is_file() && launcher_root(&launcher).is_some() {
            return Ok(launcher);
        }
    }
    Ok(executable)
}

pub fn launch() -> Result<Option<ExitStatus>> {
    let exe = env::current_exe()?;
    let Some(root) = launcher_root(&exe) else {
        return Ok(None);
    };
    let args: Vec<_> = env::args_os().skip(1).collect();
    if installation_command(&args) {
        return Ok(None);
    }
    let control = directory(&root.canonicalize()?, CONTROL)?;
    let selected = read_selection(&control)?.context("no AnyDock release is selected")?;
    let target = checked_payload(&control, &selected.active.sha256)?;
    let mut command = Command::new(&target);
    command.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec()).with_context(|| format!("launch {}", display_native(&target)))
    }
    #[cfg(not(unix))]
    {
        Ok(Some(command.status().with_context(|| {
            format!("launch {}", display_native(&target))
        })?))
    }
}

fn installation_command(mut args: &[OsString]) -> bool {
    while let Some((arg, rest)) = args.split_first() {
        match arg.to_str() {
            Some("installation") => return true,
            Some("-C" | "--directory") if !rest.is_empty() => args = &rest[1..],
            _ if arg.as_encoded_bytes().starts_with(b"-C")
                || arg.as_encoded_bytes().starts_with(b"--directory=") =>
            {
                args = rest
            }
            _ => return false,
        }
    }
    false
}

pub fn run(root: Option<PathBuf>, action: Action) -> Result<()> {
    if matches!(action, Action::Compatibility) {
        println!("{DATA_EPOCH}");
        return Ok(());
    }
    let controller = env::current_exe()?;
    let root = match root.or_else(|| launcher_root(&controller).map(Path::to_owned)) {
        Some(path) => path,
        None => default_root()?,
    };
    if matches!(action, Action::Switch { .. }) {
        let absolute = std::path::absolute(&root)?;
        let existing = absolute
            .ancestors()
            .find(|path| path.exists())
            .context("installation path has no existing ancestor")?;
        require_outside_workspaces(&existing.canonicalize()?)?;
        fs::create_dir_all(&root)?;
    }
    let root = root.canonicalize()?;
    let control = directory(&root, CONTROL)?;
    match action {
        Action::Status => {
            let selected = read_selection(&control)?.context("no AnyDock release is selected")?;
            show(&root, &selected)
        }
        Action::Switch {
            source,
            sha256,
            manifest,
            workspace,
            refresh_launcher,
        } => {
            let sha256 = release_digest(sha256, manifest)?;
            let source = source.canonicalize()?;
            ensure!(
                launcher_root(&source).is_none(),
                "select a release executable, not the launcher"
            );
            ensure!(
                !refresh_launcher || controller.canonicalize()? == source,
                "to refresh the launcher, invoke the verified --source executable directly"
            );
            verify_binary(&source, &sha256)?;
            require_outside_workspaces(&root)?;
            fs::create_dir_all(&control)?;
            let _lock = lock_file(&file(&control, "install.lock")?, "AnyDock installation")?;
            let selected = read_selection(&control)?;
            let launcher = file(&root, EXE)?;
            ensure!(
                !launcher.try_exists()? || file(&control, LAUNCHER_RECEIPT)?.is_file(),
                "an unmanaged executable already occupies {}",
                display_native(&launcher)
            );

            let payload = payload_path(&control, &sha256)?;
            copy_binary(&source, &payload, &sha256)?;
            let release = inspect_release(&payload, sha256)?;
            if let Some(selected) = &selected {
                same_epoch(&selected.active, &release)?;
            }
            let workspaces = if workspace.is_empty() {
                selected
                    .as_ref()
                    .map_or_else(Vec::new, |value| value.workspaces.clone())
            } else {
                workspace
                    .iter()
                    .map(|path| Ok(Workspace::open_exact(path)?.root))
                    .collect::<Result<BTreeSet<_>>>()?
                    .into_iter()
                    .collect()
            };
            preflight(&payload, &workspaces)?;
            let previous = selected.as_ref().and_then(|selected| {
                if selected.active.sha256 == release.sha256 {
                    selected.previous.clone()
                } else {
                    Some(selected.active.clone())
                }
            });
            if let (Some(selected), Some(previous)) = (&selected, &previous)
                && (selected.active.sha256 != release.sha256 || selected.workspaces != workspaces)
            {
                same_epoch(&release, previous)?;
                let fallback = checked_payload(&control, &previous.sha256)
                    .context("could not verify the rollback target")?;
                preflight(&fallback, &workspaces).context("rollback target failed preflight")?;
            }
            ensure_launcher(
                &root,
                &control,
                &controller,
                refresh_launcher.then_some(release.sha256.as_str()),
            )?;
            let selection = Selection {
                active: release,
                previous,
                workspaces,
            };
            publish(&control, &selection)?;
            show(&root, &selection)
        }
        Action::Rollback => {
            let _lock = lock_file(&file(&control, "install.lock")?, "AnyDock installation")?;
            let mut selected =
                read_selection(&control)?.context("no AnyDock release is selected")?;
            let mut last = selected
                .previous
                .take()
                .context("no previous release is available")?;
            same_epoch(&selected.active, &last)?;
            let payload = checked_payload(&control, &last.sha256)?;
            preflight(&payload, &selected.workspaces)?;
            std::mem::swap(&mut selected.active, &mut last);
            selected.previous = Some(last);
            publish(&control, &selected)?;
            show(&root, &selected)
        }
        Action::Compatibility => unreachable!("handled before choosing the installation root"),
    }
}

fn show(root: &Path, selection: &Selection) -> Result<()> {
    let control = directory(root, CONTROL)?;
    checked_payload(&control, &selection.active.sha256)?;
    println!("Launcher {}", display_native(&root.join(EXE)));
    println!(
        "Active AnyDock {} ({})",
        selection.active.version, selection.active.sha256
    );
    if let Some(previous) = &selection.previous {
        println!(
            "Previous AnyDock {} ({})",
            previous.version, previous.sha256
        );
    }
    println!(
        "{} workspace roots registered for checks.",
        selection.workspaces.len()
    );
    Ok(())
}

fn require_outside_workspaces(root: &Path) -> Result<()> {
    for ancestor in root.ancestors() {
        ensure!(
            !has_marker(ancestor)?,
            "install AnyDock outside its workspaces"
        );
    }
    Ok(())
}

fn read_selection(control: &Path) -> Result<Option<Selection>> {
    optional(fs::read(file(control, SELECTION)?))?
        .map(|bytes| {
            serde_json::from_slice(&bytes).context("invalid AnyDock installation selection")
        })
        .transpose()
}

pub fn registered_workspaces(override_root: Option<&Path>) -> Result<Vec<PathBuf>> {
    let launcher = invocation_path()?;
    let root = match override_root.or_else(|| launcher_root(&launcher)) {
        Some(path) => path.to_owned(),
        None => default_root()?,
    };
    let root = root
        .canonicalize()
        .with_context(|| format!("open AnyDock installation at {}", display_native(&root)))?;
    let selection = read_selection(&directory(&root, CONTROL)?)?.context(
        "no AnyDock release is selected; pass --project to inspect exact roots directly",
    )?;
    ensure!(
        !selection.workspaces.is_empty(),
        "no workspace roots registered; pass --project to inspect exact roots directly"
    );
    Ok(selection.workspaces)
}

fn publish(control: &Path, selection: &Selection) -> Result<()> {
    fault("before-installation-switch");
    let mut pending = tempfile::NamedTempFile::new_in(control)?;
    serde_json::to_writer_pretty(&mut pending, selection)?;
    writeln!(pending)?;
    pending.as_file().sync_all()?;
    persist_replace(pending, &file(control, SELECTION)?)?;
    sync_dir(control)
}

fn ensure_launcher(
    root: &Path,
    control: &Path,
    controller: &Path,
    refresh: Option<&str>,
) -> Result<()> {
    let receipt = file(control, LAUNCHER_RECEIPT)?;
    let launcher = file(root, EXE)?;
    if !launcher.try_exists()? {
        let sha = fingerprint(fs::File::open(controller)?)?;
        if let Some(expected) = refresh {
            ensure!(*expected == sha, "controller changed after verification");
        }
        write_launcher_receipt(&receipt, &sha)?;
        return copy_binary(controller, &launcher, &sha);
    }
    let record = fs::read_to_string(&receipt)?;
    let allowed: Vec<_> = record.lines().map(str::trim).collect();
    ensure!(
        (1..=2).contains(&allowed.len()) && allowed.iter().all(|sha| is_hash(sha)),
        "invalid AnyDock launcher receipt"
    );
    let current = fingerprint(fs::File::open(&launcher)?)?;
    ensure!(
        allowed.contains(&current.as_str()),
        "launcher SHA-256 mismatch"
    );
    let Some(next) = refresh else { return Ok(()) };
    if current != *next {
        let pending = stage_binary(controller, root, next)?;
        // Both binaries must be accepted if the process stops during replacement.
        write_launcher_receipt(&receipt, &format!("{current}\n{next}"))?;
        fault("before-launcher-refresh");
        persist_replace(pending, &launcher)?;
        sync_dir(root)?;
    }
    write_launcher_receipt(&receipt, next)
}

fn write_launcher_receipt(path: &Path, value: &str) -> Result<()> {
    let parent = path.parent().context("missing launcher receipt folder")?;
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(pending, "{value}")?;
    pending.as_file().sync_all()?;
    persist_replace(pending, path)?;
    sync_dir(parent)
}

fn payload_path(control: &Path, sha: &str) -> Result<PathBuf> {
    ensure!(is_hash(sha), "expected a lowercase SHA-256 digest");
    file(control, &format!("{sha}/{EXE}"))
}

fn checked_payload(control: &Path, sha: &str) -> Result<PathBuf> {
    let path = payload_path(control, sha)?;
    verify_binary(&path, sha)?;
    Ok(path)
}

fn verify_binary(path: &Path, sha: &str) -> Result<()> {
    ensure!(is_hash(sha), "expected a lowercase SHA-256 digest");
    ensure!(
        path.is_file() && fingerprint(fs::File::open(path)?)? == sha,
        "executable SHA-256 mismatch at {}",
        display_native(path)
    );
    Ok(())
}

fn copy_binary(source: &Path, destination: &Path, sha: &str) -> Result<()> {
    if destination.try_exists()? {
        return verify_binary(destination, sha);
    }
    let parent = destination.parent().context("missing executable folder")?;
    fs::create_dir_all(parent)?;
    stage_binary(source, parent, sha)?.persist_noclobber(destination)?;
    sync_dir(parent)
}

fn stage_binary(source: &Path, parent: &Path, sha: &str) -> Result<tempfile::NamedTempFile> {
    let mut pending = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut fs::File::open(source)?, &mut pending)?;
    pending
        .as_file()
        .set_permissions(fs::metadata(source)?.permissions())?;
    pending.as_file().sync_all()?;
    verify_binary(pending.path(), sha)?;
    Ok(pending)
}

fn inspect_release(path: &Path, sha256: String) -> Result<Release> {
    let version = command_output(Command::new(path).arg("--version"))?;
    let version = version
        .trim()
        .strip_prefix("anydock ")
        .context("expected an AnyDock executable")?;
    ensure!(
        !version.is_empty() && !version.contains(char::is_whitespace),
        "invalid AnyDock version"
    );
    let result = Command::new(path)
        .args(["installation", "compatibility"])
        .output()?;
    let data_epoch = if result.status.success() {
        String::from_utf8(result.stdout)?
            .trim()
            .parse()
            .context("invalid installation compatibility report")?
    } else if matches!(version, "0.2.0" | "0.2.1")
        && String::from_utf8_lossy(&result.stderr)
            .contains("unrecognized subcommand 'installation'")
    {
        1
    } else {
        bail!("AnyDock {version} did not report its installation compatibility");
    };
    Ok(Release {
        version: version.into(),
        sha256,
        data_epoch,
    })
}

fn same_epoch(from: &Release, to: &Release) -> Result<()> {
    ensure!(
        from.data_epoch == to.data_epoch,
        "AnyDock {} changes the workspace data format. Use a separate migration with a verified backup",
        to.version
    );
    Ok(())
}

fn command_output(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn preflight(executable: &Path, workspaces: &[PathBuf]) -> Result<()> {
    for root in workspaces {
        let space = Workspace::open_exact(root)?;
        ensure!(
            space.root == *root,
            "workspace path now resolves to {}",
            display_native(&space.root)
        );
        command_output(
            Command::new(executable)
                .arg("-C")
                .arg(root)
                .args(["upgrade", "--check"]),
        )
        .with_context(|| format!("check exact workspace {}", display_native(root)))?;
        println!("Compatible {}", display_native(root));
    }
    Ok(())
}
