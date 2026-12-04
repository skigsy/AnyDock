use super::{PortfolioTask, Task, inspect_current, inspect_run};
use crate::{
    daily::inline,
    installation, recurring,
    storage::LockedRun,
    workspace::{Workspace, display_native, names},
};
use anyhow::{Result, ensure};
use clap::Args;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fmt::Write,
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Options {
    /// Include completed current runs.
    #[arg(long)]
    all: bool,
    /// Emit JSON on stdout.
    #[arg(long, conflicts_with = "markdown")]
    json: bool,
    /// Compare saved sources against the last submitted packets.
    #[arg(long)]
    sources: bool,
    /// Read the exact workspace roots saved by the local installer.
    #[arg(long, conflicts_with = "project")]
    registered: bool,
    /// Read an exact workspace root. Repeat to include more projects.
    #[arg(long, value_name = "ROOT")]
    project: Vec<PathBuf>,
    /// Read the registry of a separate local installation.
    #[arg(long, requires = "registered", value_name = "DIRECTORY")]
    install_root: Option<PathBuf>,
    /// Print Markdown with local file links for the selected projects.
    #[arg(long)]
    markdown: bool,
}

#[derive(Serialize)]
struct Report {
    schema: u32,
    partial: bool,
    projects: Vec<Project>,
}

#[derive(Serialize)]
struct Project {
    root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    tasks: Vec<PortfolioTask>,
}

impl Options {
    pub fn selected(&self) -> bool {
        self.registered || !self.project.is_empty()
    }

    pub fn show_local(&self, space: &Workspace) -> Result<()> {
        ensure!(
            !self.selected(),
            "a portfolio queue requires a standalone CLI invocation"
        );
        ensure!(
            !self.markdown,
            "--markdown requires --registered or --project"
        );
        super::show(space, self.all, self.json, self.sources)
    }

    pub fn show(&self, start: &Path) -> Result<()> {
        let roots = if self.registered {
            installation::registered_workspaces(self.install_root.as_deref())?
        } else {
            self.project.iter().map(|path| start.join(path)).collect()
        };
        let mut seen = BTreeSet::new();
        let mut report = Report {
            schema: 1,
            partial: false,
            projects: Vec::new(),
        };
        for root in roots {
            let result = Workspace::open_exact(&root).and_then(|space| {
                ensure!(
                    !self.registered || space.root == root,
                    "registered root now resolves to {}",
                    display_native(&space.root)
                );
                Ok(space)
            });
            let project = match result {
                Ok(space) => {
                    if !seen.insert(space.root.clone()) {
                        continue;
                    }
                    match collect(&space, self.all, self.sources) {
                        Ok(tasks) => Project {
                            root: display_native(&space.root),
                            error: None,
                            tasks,
                        },
                        Err(error) => unavailable(&space.root, error),
                    }
                }
                Err(error) => unavailable(&root, error),
            };
            report.partial |= project.error.is_some()
                || project.tasks.iter().any(|item| {
                    item.task.state == "unavailable" || item.task.source_error.is_some()
                });
            report.projects.push(project);
        }
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print!("{}", report.render(self.markdown)?);
        }
        ensure!(
            !report.partial,
            "portfolio queue is partial; see the unavailable projects or tasks above"
        );
        Ok(())
    }
}

fn unavailable(root: &Path, error: anyhow::Error) -> Project {
    Project {
        root: display_native(root),
        error: Some(format!("{error:#}")),
        tasks: Vec::new(),
    }
}

fn collect(space: &Workspace, all: bool, sources: bool) -> Result<Vec<PortfolioTask>> {
    let mut tasks = Vec::new();
    let mut current_runs = BTreeSet::new();
    let mut superseded = BTreeSet::new();
    let mut unavailable_tasks = BTreeSet::new();
    for name in recurring::tracked_names(space)? {
        match recurring::inspect(space, &name) {
            Ok(Some(current)) => {
                current_runs.insert(current.run.clone());
                recurring::note_superseded(space, &current.state, &mut superseded);
                let run = current.run.clone();
                tasks.push(or_unavailable(
                    name.clone(),
                    Some(run),
                    inspect_current(space, &name, current, sources),
                ));
            }
            Ok(None) => {}
            Err(error) => {
                unavailable_tasks.insert(name.clone());
                tasks.push(or_unavailable(name, None, Err(error)));
            }
        }
    }
    for run in names(&space.root, "runs")? {
        if current_runs.contains(&run) || superseded.contains(&run) {
            continue;
        }
        match space.run(&run).and_then(|root| LockedRun::inspect(&root)) {
            Ok(Some(state)) => {
                // A broken task head cannot establish which of its revisions is current.
                let uncertain = state
                    .recurring_start
                    .as_ref()
                    .is_some_and(|start| unavailable_tasks.contains(&start.task))
                    || (state
                        .update
                        .as_ref()
                        .is_some_and(|update| update.submission.is_some())
                        && run
                            .rsplit_once('-')
                            .is_some_and(|(name, _)| unavailable_tasks.contains(name)));
                if !uncertain {
                    tasks.push(or_unavailable(
                        run.clone(),
                        Some(run.clone()),
                        inspect_run(space, &run, &run, state, None),
                    ));
                }
            }
            Ok(None) => {}
            Err(error) => tasks.push(or_unavailable(run.clone(), Some(run), Err(error))),
        }
    }
    tasks.retain(|item| all || item.task.state != "done");
    tasks.sort_by_key(|item| item.task.priority());
    Ok(tasks)
}

fn or_unavailable(name: String, run: Option<String>, item: Result<PortfolioTask>) -> PortfolioTask {
    let mut item = item.unwrap_or_else(|error| PortfolioTask {
        task: Task::unavailable(name, run, error),
        revision: None,
        source_revision: None,
    });
    if item.task.state == "source changed"
        && let Some(revision) = &item.source_revision
        && let Some(next) = &mut item.task.next
    {
        next.push_str(" --source-revision ");
        next.push_str(revision);
    }
    item
}

impl Report {
    fn render(&self, markdown: bool) -> Result<String> {
        let mut out = String::new();
        let escape = |text: &str| {
            if markdown {
                inline(text)
            } else {
                text.to_owned()
            }
        };
        let bullet = if markdown { "- " } else { "" };
        let detail = if markdown { "  - " } else { "  " };
        writeln!(
            out,
            "{}AnyDock review queue",
            if markdown { "# " } else { "" }
        )?;
        if self.partial {
            writeln!(out, "\nSome projects or tasks are unavailable.")?;
        }
        for project in &self.projects {
            writeln!(
                out,
                "\n{}{}",
                if markdown { "## " } else { "" },
                escape(&project.root)
            )?;
            if markdown {
                writeln!(out)?;
            }
            if let Some(error) = &project.error {
                writeln!(out, "{bullet}Unavailable: {}", escape(error))?;
                continue;
            }
            if project.tasks.is_empty() {
                writeln!(out, "{bullet}No managed work needs attention.")?;
            }
            for item in &project.tasks {
                let task = &item.task;
                let run = task
                    .run
                    .as_ref()
                    .filter(|run| **run != task.name)
                    .map_or_else(String::new, |run| format!(" ({run})"));
                writeln!(out, "{bullet}{}{run} · {}", escape(&task.name), task.state)?;
                if let Some(stage) = &task.stage {
                    writeln!(out, "{detail}Stage: {stage}")?;
                }
                if let Some(revision) = &item.revision {
                    writeln!(out, "{detail}Revision: {revision}")?;
                } else if !task.reviews.is_empty() {
                    writeln!(
                        out,
                        "{detail}Run review in this project to present the current revision."
                    )?;
                }
                for review in &task.reviews {
                    writeln!(
                        out,
                        "{detail}{} · {}",
                        review.stage,
                        escape(&review.decision)
                    )?;
                    for path in &review.files {
                        let path = Path::new(&project.root).join(path);
                        let rendered = if markdown {
                            local_link(&path)
                        } else {
                            display_native(&path)
                        };
                        writeln!(out, "{detail}Review file: {rendered}")?;
                    }
                    if let Some(gates) = &review.gates {
                        writeln!(out, "{detail}Gates: {gates}")?;
                    }
                }
                for reason in &task.reasons {
                    writeln!(out, "{detail}{}", escape(reason))?;
                }
                for path in &task.source_changes {
                    writeln!(out, "{detail}Changed in saved source: {}", escape(path))?;
                }
                if let Some(error) = &task.source_error {
                    writeln!(out, "{detail}Saved source: {}", escape(error))?;
                }
                if let Some(next) = &task.next {
                    writeln!(out, "{detail}Next: {}", escape(next))?;
                }
            }
        }
        Ok(out)
    }
}

fn local_link(path: &Path) -> String {
    let path = display_native(path);
    let url = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.clone()
    };
    let prefix = if url.starts_with("//") && cfg!(windows) {
        "file:"
    } else if url.starts_with('/') {
        "file://"
    } else {
        "file:///"
    };
    let mut encoded = String::new();
    for byte in url.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("writing to a String");
        }
    }
    format!("[{}]({prefix}{encoded})", inline(&path))
}
