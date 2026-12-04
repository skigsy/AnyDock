use crate::{
    bundle::{Bundle, bundle_path},
    storage::{is_hash, sync_dir},
    workspace::{Workspace, file, invocation, optional, slug},
};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const POINTER: &str = "anydock.recovery.json";

#[derive(Subcommand)]
pub enum Action {
    /// Preview a pointer to an exact pending review in a verified bundle.
    Pin {
        bundle: String,
        /// Create anydock.recovery.json in this workspace.
        #[arg(long)]
        write: bool,
    },
    /// Show the pinned revision and where to put its bundle.
    Status,
    /// Verify and install the exact bundle named by the pointer.
    Restore {
        /// Use this local bundle directory instead of the workspace's bundle folder.
        #[arg(long, value_name = "DIRECTORY")]
        from: Option<PathBuf>,
    },
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Pointer {
    version: u32,
    bundle: String,
    run: String,
    manifest_sha256: String,
    revision: String,
}

impl Pointer {
    fn open_bundle(&self, source: &Path) -> Result<Bundle> {
        let bundle = Bundle::open(source, Some(&self.manifest_sha256))?;
        ensure!(
            bundle.run() == self.run,
            "bundle run does not match the recovery pointer"
        );
        Ok(bundle)
    }

    fn show(&self, space: &Workspace) -> Result<()> {
        println!("Recovery pointer {POINTER} | run {}", self.run);
        println!("Pinned review revision: {}", self.revision);
        println!("Expected bundle: bundles/{}/", self.bundle);
        println!("Manifest SHA-256: {}", self.manifest_sha256);
        let command = invocation(&space.root);
        if space.run(&self.run)?.try_exists()? {
            println!(
                "Run is present. Inspect current work with {command} status {}.",
                self.run
            );
            return Ok(());
        }
        let source = bundle_path(space, &self.bundle)?;
        if source.try_exists()? {
            match self.open_bundle(&source) {
                Ok(_) => println!(
                    "Matching manifest found. Verify and restore with {command} recovery restore."
                ),
                Err(error) => println!("Bundle unavailable: {error:#}"),
            }
        } else {
            println!(
                "Bundle required to continue. Copy the pinned bundle into bundles/{}/",
                self.bundle
            );
        }
        println!(
            "To restore from another local folder, run {command} recovery restore --from <bundle-directory>."
        );
        Ok(())
    }
}

fn read(space: &Workspace) -> Result<Option<Pointer>> {
    let Some(bytes) = optional(fs::read(file(&space.root, POINTER)?))? else {
        return Ok(None);
    };
    let pointer: Pointer =
        serde_json::from_slice(&bytes).with_context(|| format!("read {POINTER}"))?;
    ensure!(
        pointer.version == 1,
        "unsupported recovery pointer version {}",
        pointer.version
    );
    slug(&pointer.run).context("invalid run in recovery pointer")?;
    slug(&pointer.bundle).context("invalid bundle in recovery pointer")?;
    ensure!(
        is_hash(&pointer.manifest_sha256) && is_hash(&pointer.revision),
        "recovery pointer requires full SHA-256 hashes"
    );
    Ok(Some(pointer))
}

fn write(space: &Workspace, pointer: &Pointer) -> Result<()> {
    let path = file(&space.root, POINTER)?;
    if let Some(existing) = read(space)? {
        ensure!(
            existing == *pointer,
            "{POINTER} already points to a different review; move it aside before selecting another bundle"
        );
        return Ok(());
    }
    let mut pending = NamedTempFile::new_in(&space.root)?;
    serde_json::to_writer_pretty(&mut pending, pointer)?;
    writeln!(pending)?;
    pending.as_file().sync_all()?;
    if let Err(error) = pending.persist_noclobber(&path) {
        if read(space)?.as_ref() == Some(pointer) {
            return Ok(());
        }
        return Err(error.error)
            .with_context(|| format!("create {POINTER} without replacing an existing pointer"));
    }
    sync_dir(&space.root)
}

pub fn check(space: &Workspace) -> Result<()> {
    read(space).map(|_| ())
}

pub fn show_missing(space: &Workspace, run: Option<&str>) -> Result<bool> {
    let Some(pointer) = read(space)? else {
        return Ok(false);
    };
    if run.is_some_and(|run| run != pointer.run) || space.run(&pointer.run)?.try_exists()? {
        return Ok(false);
    }
    pointer.show(space)?;
    Ok(true)
}

pub fn run(space: &Workspace, action: Action) -> Result<()> {
    match action {
        Action::Pin {
            bundle,
            write: save,
        } => {
            let source = Bundle::open(&bundle_path(space, &bundle)?, None)?;
            let revision = source.verified_review()?;
            let pointer = Pointer {
                version: 1,
                bundle,
                run: source.run().into(),
                manifest_sha256: source.manifest_sha256,
                revision,
            };
            if save {
                write(space, &pointer)?;
                println!("Recovery pointer saved to {POINTER}.");
            } else {
                println!("{}", serde_json::to_string_pretty(&pointer)?);
            }
            Ok(())
        }
        Action::Status => required(space)?.show(space),
        Action::Restore { from } => {
            let pointer = required(space)?;
            let source = match from {
                Some(path) => space.start.join(path),
                None => bundle_path(space, &pointer.bundle)?,
            };
            pointer
                .open_bundle(&source)?
                .install(space, &pointer.run, Some(&pointer.revision))?;
            println!(
                "Restored {} at review revision {}.",
                pointer.run, pointer.revision
            );
            println!(
                "View the decision with {} review {}.",
                invocation(&space.root),
                pointer.run
            );
            Ok(())
        }
    }
}

fn required(space: &Workspace) -> Result<Pointer> {
    read(space)?.with_context(|| format!("no {POINTER} in this workspace"))
}

pub fn unpack(space: &Workspace, label: &str, run: &str) -> Result<()> {
    let source = bundle_path(space, label)?;
    let pointer = read(space)?.filter(|pointer| pointer.run == run);
    match pointer {
        Some(pointer) => {
            pointer
                .open_bundle(&source)?
                .install(space, run, Some(&pointer.revision))?
        }
        None => Bundle::open(&source, None)?.install(space, run, None)?,
    }
    println!(
        "Installed bundle {label} as {run}. Run {} handoff {run}.",
        invocation(&space.root)
    );
    Ok(())
}
