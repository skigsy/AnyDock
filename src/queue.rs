use crate::{
    engine::{self, Phase},
    policy, recurring, review,
    storage::State,
    workspace::{Plan, Workspace},
};
use anyhow::Result;
use serde::Serialize;

pub mod portfolio;

#[derive(Serialize)]
pub struct Queue {
    schema: u32,
    tasks: Vec<Task>,
}

#[derive(Serialize)]
struct Task {
    name: String,
    run: Option<String>,
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reasons: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reviews: Vec<Review>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    source_changes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

#[derive(Serialize)]
struct Review {
    stage: String,
    decision: String,
    files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gates: Option<String>,
}

#[derive(Serialize)]
struct PortfolioTask {
    #[serde(flatten)]
    task: Task,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_revision: Option<String>,
}

impl Task {
    fn unavailable(name: String, run: Option<String>, error: anyhow::Error) -> Self {
        Self {
            name,
            run,
            state: "unavailable",
            stage: None,
            reasons: vec![format!("{error:#}")],
            reviews: Vec::new(),
            source_changes: Vec::new(),
            source_error: None,
            next: None,
        }
    }

    fn priority(&self) -> u8 {
        match self.state {
            "awaiting review" | "review policy change" => 0,
            "unavailable" | "blocked" | "stale" | "source unavailable" => 1,
            "done" => 3,
            _ => 2,
        }
    }
}

pub fn collect(space: &Workspace, all: bool, sources: bool) -> Result<Queue> {
    let mut tasks = Vec::new();
    for name in recurring::tracked_names(space)? {
        match inspect(space, &name, sources) {
            Ok(Some(item)) if all || item.task.state != "done" => tasks.push(item.task),
            Ok(_) => {}
            Err(error) => tasks.push(Task::unavailable(name, None, error)),
        }
    }
    tasks.sort_by_key(Task::priority);
    Ok(Queue { schema: 1, tasks })
}

pub fn show(space: &Workspace, all: bool, json: bool, sources: bool) -> Result<()> {
    let queue = collect(space, all, sources)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&queue)?);
        return Ok(());
    }
    let tasks = queue.tasks;
    if tasks.is_empty() {
        println!("No recurring tasks need attention.");
    }
    for task in tasks {
        let run = task.run.map_or_else(String::new, |run| format!(" | {run}"));
        let stage = task
            .stage
            .map_or_else(String::new, |stage| format!(" | {stage}"));
        println!("{} | {}{run}{stage}", task.name, task.state);
        for review in task.reviews {
            println!("  {} | {}", review.stage, review.decision);
            for file in review.files {
                println!("  Review file: {file}");
            }
            if let Some(gates) = review.gates {
                println!("  Gates: {gates}");
            }
        }
        for reason in task.reasons {
            println!("  {reason}");
        }
        for path in task.source_changes {
            println!("  Changed in saved source: {path}");
        }
        if let Some(error) = task.source_error {
            println!("  Saved source: {error}");
        }
        if let Some(next) = task.next {
            println!("  Next: {next}");
        }
    }
    Ok(())
}

fn inspect(space: &Workspace, name: &str, sources: bool) -> Result<Option<PortfolioTask>> {
    let Some(current) = recurring::inspect(space, name)? else {
        return Ok(None);
    };
    inspect_current(space, name, current, sources).map(Some)
}

fn inspect_current(
    space: &Workspace,
    name: &str,
    current: recurring::Current,
    sources: bool,
) -> Result<PortfolioTask> {
    let scan = sources.then(|| current.changed_sources(space, name));
    inspect_run(space, name, &current.run, current.state, scan)
}

fn inspect_run(
    space: &Workspace,
    name: &str,
    run: &str,
    mut state: State,
    scan: Option<Result<Option<recurring::SourceChanges>>>,
) -> Result<PortfolioTask> {
    let root = space.run(run)?;
    let command = crate::workspace::invocation(&space.root);
    let plan = Plan::load(&root)?;
    state.verify_archives(&root, false)?;
    let mut task = Task {
        name: name.into(),
        run: Some(run.to_owned()),
        state: "done",
        stage: None,
        reasons: Vec::new(),
        reviews: Vec::new(),
        source_changes: Vec::new(),
        source_error: None,
        next: None,
    };
    let mut source_revision = None;
    match scan {
        Some(Ok(Some(changes))) => {
            task.source_changes = changes.files.into_keys().collect();
            source_revision = Some(changes.revision);
        }
        Some(Err(error)) => task.source_error = Some(format!("{error:#}")),
        Some(Ok(None)) | None => {}
    };
    let changes = policy::changes(&state, &plan)?;
    if !changes.is_empty() {
        task.state = "review policy change";
        task.reasons = changes
            .iter()
            .map(|change| match change.proposed {
                Some(proposed) => format!(
                    "{} changes {:?} to {proposed:?}.",
                    change.stage, change.previous
                ),
                None => format!("{} removes {:?}.", change.stage, change.previous),
            })
            .collect();
        task.next = Some(format!("{command} status {run}"));
        return Ok(PortfolioTask {
            task,
            revision: None,
            source_revision,
        });
    }

    let view = engine::evaluate(&root, &plan, &mut state, false)?;
    let mut revision = None;
    if let Some(item) = view.action(state.batch_review) {
        task.stage = Some(item.stage.id.clone());
        task.state = item.phase.label();
        task.reasons.clone_from(&item.reasons);
        task.next = Some(match item.phase {
            Phase::Review => format!("{command} review {run}"),
            Phase::Ready | Phase::Running => format!("{command} next {run} --context"),
            Phase::Stale if item.basis.is_some() => format!("{command} next {run} --retry"),
            _ => format!("{command} status {run}"),
        });
        if item.phase == Phase::Review {
            revision = if state.batch_review {
                review::pending_batch(&view, &state)
                    .ok()
                    .map(|(token, _)| token)
            } else {
                item.revision
                    .as_deref()
                    .and_then(|revision| state.review_token(&item.stage.id, revision))
            };
            task.reviews = view
                .stages
                .iter()
                .filter(|review| {
                    review.phase == Phase::Review
                        && (state.batch_review || review.stage.id == item.stage.id)
                })
                .filter_map(|review| {
                    Some(Review {
                        stage: review.stage.id.clone(),
                        decision: review.stage.fields.review.as_ref()?.clone(),
                        files: review
                            .stage
                            .fields
                            .outputs
                            .iter()
                            .map(|path| format!("runs/{run}/{path}"))
                            .collect(),
                        gates: view
                            .first_gated_by(review.stage, state.batch_review)
                            .map(str::to_owned),
                    })
                })
                .collect();
        }
    }
    if task.state == "done" {
        if task.source_error.is_some() {
            task.state = "source unavailable";
        } else if !task.source_changes.is_empty() {
            task.state = "source changed";
            task.next = Some(format!("{command} refresh {name} --submit"));
        }
    }
    Ok(PortfolioTask {
        task,
        revision,
        source_revision,
    })
}
