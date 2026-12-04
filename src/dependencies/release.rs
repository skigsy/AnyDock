use super::{
    Bindings, CheckTarget, PreparedCheck, ResultEntry, Selection, Snapshot, digest, enabled_policy,
    execute_checks, label, preflight_lock, prepare_checks, read_policy, verify,
};
use crate::{
    approval::Terminal,
    storage::{fault, hash, is_hash, persist_replace, sync_dir},
    workspace::{display_native, file},
};
use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const FOLDER: &str = ".anydock/dependency-releases";
const VERSION: u32 = 1;

#[derive(Args)]
pub struct Request {
    #[command(flatten)]
    selection: Selection,
    /// Exact declared provider file to publish, relative to the catalog or absolute.
    #[arg(long)]
    artifact: PathBuf,
    /// New destination file relative to the catalog, with an existing parent directory.
    #[arg(long)]
    destination: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u32,
    catalog: PathBuf,
    artifact: PathBuf,
    destination: String,
    selected: BTreeSet<String>,
    files: Snapshot,
    bindings: Bindings,
    targets: Vec<CheckTarget>,
}

impl Plan {
    fn id(&self) -> Result<String> {
        Ok(hash(&serde_json::to_vec(self)?))
    }

    fn artifact_hash(&self) -> Result<&str> {
        self.files
            .get(&self.artifact)
            .map(String::as_str)
            .filter(|sha| is_hash(sha))
            .context("release plan is missing the artifact fingerprint")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    plan: Plan,
    phase: Phase,
    checks: Vec<ResultEntry>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Prepared,
    Publishing,
    Published,
}

pub(super) fn preview(catalog: &Path, bindings: Bindings, request: Request) -> Result<()> {
    let path = enabled_policy(catalog)?;
    let dest = destination(catalog, &request.destination)?;
    vacant(&dest)?;
    prepare(catalog, &path, bindings, request, &dest)?;
    Ok(())
}

pub(super) fn confirm(catalog: &Path, bindings: Bindings, request: Request) -> Result<()> {
    let terminal = Terminal::require()?;
    ensure!(
        io::stdout().is_terminal(),
        "the release preview requires interactive stdout"
    );
    let policy = enabled_policy(catalog)?;
    let dest = destination(catalog, &request.destination)?;
    vacant(&dest)?;
    let (plan, commands) = prepare(catalog, &policy, bindings, request, &dest)?;
    let id = plan.id()?;
    terminal.confirm("publish")?;

    // Approval binds the retained snapshot. Waiting for a person never holds the lock.
    let _lock = preflight_lock(catalog)?;
    let path = journal_path(catalog, &id)?;
    if path.try_exists()? {
        return finish(catalog, &path, load(catalog, &path, &id)?);
    }
    println!("If interrupted, use anydock dependencies recover {id} in this catalog.");
    begin(catalog, &path, plan, commands)
}

pub(super) fn publish(
    catalog: &Path,
    bindings: Bindings,
    request: Request,
    id: &str,
) -> Result<()> {
    let journal_path = journal_path(catalog, id)?;
    if !journal_path.try_exists()? {
        enabled_policy(catalog)?;
    }
    let _lock = preflight_lock(catalog)?;
    if journal_path.try_exists()? {
        let journal = load(catalog, &journal_path, id)?;
        let selected = &journal.plan.selected;
        let paths = &journal.plan.bindings;
        ensure!(
            request.destination == journal.plan.destination
                && paths.get(&catalog.join(&request.artifact)) == Some(&journal.plan.artifact)
                && request
                    .selection
                    .surface
                    .iter()
                    .all(|name| selected.contains(name))
                && request
                    .selection
                    .changed
                    .iter()
                    .all(|path| paths.contains_key(&catalog.join(path))),
            "release options differ from plan {id}; use dependencies recover {id} for the recorded release"
        );
        return finish(catalog, &journal_path, journal);
    }

    let path = enabled_policy(catalog)?;
    let dest = destination(catalog, &request.destination)?;
    vacant(&dest)?;
    let (plan, commands) = prepare(catalog, &path, bindings, request, &dest)?;
    ensure!(
        plan.id()? == id,
        "release plan changed; preview it again before running checks"
    );
    begin(catalog, &journal_path, plan, commands)
}

fn begin(
    catalog: &Path,
    journal_path: &Path,
    plan: Plan,
    commands: Vec<PreparedCheck>,
) -> Result<()> {
    vacant(&destination(catalog, &plan.destination)?)?;
    let mut checks = Vec::new();
    execute_checks(commands, &plan.files, &plan.bindings, &mut checks)?;
    let folder = journal_path.parent().context("missing journal directory")?;
    fs::create_dir_all(folder)?;
    sync_dir(folder.parent().context("missing metadata directory")?)?;
    let journal = Journal {
        plan,
        phase: Phase::Prepared,
        checks,
    };
    save(journal_path, &journal)?;
    fault("after-local-release-prepared");
    finish(catalog, journal_path, journal)
}

pub(super) fn recover(catalog: &Path, id: &str) -> Result<()> {
    let path = journal_path(catalog, id)?;
    ensure!(
        path.try_exists()?,
        "no recorded local release for plan {id}"
    );
    let _lock = preflight_lock(catalog)?;
    finish(catalog, &path, load(catalog, &path, id)?)
}

fn prepare(
    catalog: &Path,
    path: &Path,
    mut bindings: Bindings,
    request: Request,
    dest: &Path,
) -> Result<(Plan, Vec<PreparedCheck>)> {
    let (policy, inventory, mut files) = read_policy(catalog, path)?;
    // Include every enrollment for the artifact even if the caller listed only one surface.
    let requested = catalog.join(&request.artifact);
    let mut selection = request.selection;
    selection.changed.push(request.artifact);
    let selected = policy.select(catalog, selection, &mut bindings)?;
    let artifact = bindings[&requested].clone();
    let affected = policy.affected(&selected);
    for surface in &selected {
        ensure!(
            affected.keys().any(|(name, _)| *name == surface.as_str()),
            "{surface}: no consumer check configured"
        );
    }
    let commands = prepare_checks(catalog, &policy, &affected, &mut files, &mut bindings)?;
    verify(&files, &bindings)?;
    let artifact_sha = files
        .get(&artifact)
        .context("artifact is missing from the check snapshot")?;
    println!("Artifact {}", display_native(&artifact));
    println!("Artifact SHA-256: {artifact_sha}");
    println!("Destination {}", display_native(dest));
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
            "  {scope}: {} ({consumer}) depends on {surface}",
            label(&inventory, consumer)
        );
    }
    let targets = commands
        .iter()
        .map(|check| {
            let target = &check.target;
            println!(
                "  Check {} against {} in {} with {} ({})",
                target.consumer,
                target.surface,
                display_native(&target.root),
                display_native(&target.checker),
                files[&target.checker]
            );
            target.clone()
        })
        .collect();
    let plan = Plan {
        version: VERSION,
        catalog: catalog.to_owned(),
        artifact,
        destination: request.destination,
        selected,
        files,
        bindings,
        targets,
    };
    println!("Plan SHA-256: {}", plan.id()?);
    Ok((plan, commands))
}

fn journal_path(catalog: &Path, id: &str) -> Result<PathBuf> {
    ensure!(is_hash(id), "expected a lowercase plan SHA-256");
    file(catalog, &format!("{FOLDER}/{id}.json"))
}

fn destination(catalog: &Path, relative: &str) -> Result<PathBuf> {
    let path = file(catalog, relative)?;
    ensure!(
        !relative.split(['/', '\\']).any(|component| {
            component.eq_ignore_ascii_case(".git") || component.eq_ignore_ascii_case(".anydock")
        }),
        "release destination cannot be inside Git or AnyDock metadata"
    );
    ensure!(
        path.parent().is_some_and(Path::is_dir),
        "release destination parent must already exist: {}",
        display_native(&path)
    );
    Ok(path)
}

fn vacant(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| display_native(path)),
        Ok(_) => anyhow::bail!(
            "release destination already exists: {}",
            display_native(path)
        ),
    }
}

fn load(catalog: &Path, path: &Path, id: &str) -> Result<Journal> {
    let journal: Journal = serde_json::from_reader(File::open(path)?)
        .with_context(|| format!("read release journal {}", display_native(path)))?;
    ensure!(
        journal.plan.version == VERSION
            && journal.plan.catalog == catalog
            && journal.plan.id()? == id,
        "release journal does not match plan {id} in this catalog"
    );
    ensure!(
        journal.checks.len() == journal.plan.targets.len()
            && journal
                .checks
                .iter()
                .zip(&journal.plan.targets)
                .all(|(check, target)| check.surface == target.surface
                    && check.consumer == target.consumer
                    && check.outcome == "passed"),
        "release journal is missing passing compatibility checks"
    );
    Ok(journal)
}

fn save(path: &Path, journal: &Journal) -> Result<()> {
    let folder = path.parent().context("missing journal directory")?;
    let mut pending = NamedTempFile::new_in(folder)?;
    serde_json::to_writer_pretty(&mut pending, journal)?;
    writeln!(pending)?;
    pending.as_file().sync_all()?;
    persist_replace(pending, path)?;
    sync_dir(folder)
}

fn finish(catalog: &Path, path: &Path, mut journal: Journal) -> Result<()> {
    let started = journal.phase;
    let inspection = || {
        format!(
            "release outcome needs inspection at {}; publication will not be retried",
            journal.plan.destination
        )
    };
    let dest = destination(catalog, &journal.plan.destination).with_context(inspection)?;
    let expected = journal.plan.artifact_hash()?;
    if started == Phase::Prepared {
        let plan = &journal.plan;
        verify(&plan.files, &plan.bindings)
            .context("checked release inputs changed; preview the release again")?;
        vacant(&dest)?;
        let mut staged =
            NamedTempFile::new_in(path.parent().context("missing journal directory")?)?;
        io::copy(&mut File::open(&plan.artifact)?, &mut staged)?;
        staged.as_file().sync_all()?;
        ensure!(
            digest(staged.path())? == expected,
            "artifact changed while staging"
        );
        verify(&plan.files, &plan.bindings)?;
        destination(catalog, &plan.destination)?;
        vacant(&dest)?;

        // Once intent is recorded, a missing file cannot distinguish a crash before
        // commit from deletion after commit. Only matching destination bytes reconcile.
        journal.phase = Phase::Publishing;
        save(path, &journal)?;
        staged
            .persist_noclobber(&dest)
            .map_err(|error| error.error)
            .with_context(inspection)?;
        fault("after-local-publish");
    }
    let actual = digest(&dest).with_context(inspection)?;
    ensure!(actual == expected, "{} (SHA-256 mismatch)", inspection());
    if started != Phase::Published {
        sync_dir(
            dest.parent()
                .context("missing release destination directory")?,
        )?;
        journal.phase = Phase::Published;
        save(path, &journal)?;
    }
    let result = match started {
        Phase::Prepared => "Published",
        Phase::Publishing => "Recovered publication",
        Phase::Published => "Already published",
    };
    println!("{result} {} (SHA-256 {actual})", display_native(&dest));
    println!("Release journal {}", display_native(path));
    Ok(())
}
