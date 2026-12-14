use std::collections::BTreeMap;
use std::path::PathBuf;

use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Serialize;

use crate::config::factory::{ClickUp as ClickUpConfig, Factory};
use crate::services::clickup::{ClickUp, OpenTask};
use crate::services::dashboard::{Dashboard, TaskRun};
use crate::services::repositories;
use crate::services::runs::{self, Started};
use crate::support::factory::RunPolicy;

#[derive(Debug, Serialize)]
struct PickableTask {
    #[serde(flatten)]
    task: OpenTask,
    ready: bool,
    done: bool,
    pull_request: Option<TaskPullRequest>,
    runs: Vec<TaskRun>,
    subtasks: Vec<PickableTask>,
}

/// The open pull request the factory made for the task, with its comments page in the panel.
#[derive(Debug, Clone, Serialize)]
struct TaskPullRequest {
    url: String,
    comments_url: String,
}

struct Statuses {
    ready: Vec<String>,
    done: Vec<String>,
    pull_requests: BTreeMap<String, TaskPullRequest>,
    runs: BTreeMap<String, Vec<TaskRun>>,
}

impl Statuses {
    fn pickable(&self, mut task: OpenTask) -> PickableTask {
        let status = task.status.to_lowercase();
        let subtasks = std::mem::take(&mut task.subtasks)
            .into_iter()
            .map(|s| self.pickable(s))
            .collect();
        PickableTask {
            ready: self.ready.contains(&status),
            done: self.done.contains(&status),
            pull_request: self.pull_requests.get(&task.id).cloned(),
            runs: self.runs.get(&task.id).cloned().unwrap_or_default(),
            subtasks,
            task,
        }
    }
}

#[derive(Debug, Serialize)]
struct TaskList {
    tasks: Vec<PickableTask>,
    error: Option<String>,
}

pub async fn index() -> Page {
    let config = laravel::config();
    let factory = config.section::<Factory>();
    let repositories = repositories::parse(factory.repository_path.as_deref(), &factory.base_branch)
        .map(|r| repositories::names(&r))
        .unwrap_or_default();

    inertia::render(
        "Dashboard/Tasks",
        props! {
            repositories,
            tracker => factory.tracker.clone(),
            listing => inertia::defer(async move || Ok::<_, laravel::Error>(listing().await)),
        },
    )
}

async fn listing() -> TaskList {
    match open_tasks().await {
        Ok(tasks) => TaskList { tasks, error: None },
        Err(error) => {
            tracing::warn!(error = %error, "não foi possível listar as tarefas do ClickUp");
            TaskList {
                tasks: Vec::new(),
                error: Some(error.to_string()),
            }
        }
    }
}

async fn open_tasks() -> anyhow::Result<Vec<PickableTask>> {
    let config = laravel::config();
    let factory = config.section::<Factory>();
    let clickup = config.section::<ClickUpConfig>();
    let token = clickup
        .token
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("CLICKUP_TOKEN não configurado"))?;
    let policy: RunPolicy = serde_json::from_str(&tokio::fs::read_to_string(&factory.policy_path).await?)?;
    let lowercase = |statuses: &[String]| statuses.iter().map(|s| s.to_lowercase()).collect::<Vec<_>>();
    let dashboard = Dashboard::from_config().await;
    let statuses = Statuses {
        ready: lowercase(&policy.statuses.ready_for_development),
        done: lowercase(&policy.statuses.done),
        pull_requests: pull_requests(&dashboard).await,
        runs: dashboard.task_runs().await,
    };

    let folders: Vec<String> = clickup
        .sprint_folders
        .split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .map(str::to_owned)
        .collect();
    if folders.is_empty() {
        anyhow::bail!(
            "CLICKUP_SPRINT_FOLDERS não configurado: informe os IDs das pastas dos squads, separados por vírgula"
        );
    }

    let now_ms = u64::try_from(laravel::now().timestamp().as_millisecond()).unwrap_or_default();
    let tasks = ClickUp::new(&clickup.api_url, token, false, PathBuf::from(&factory.artifacts_path))
        .sprint_tasks(&folders, now_ms)
        .await?;
    Ok(tasks
        .into_iter()
        .map(|task| statuses.pickable(task))
        .filter(|task| !task.done)
        .collect())
}

/// The newest open pull request of each task, among those the panel lists from the runs.
async fn pull_requests(dashboard: &Dashboard) -> BTreeMap<String, TaskPullRequest> {
    let mut by_task = BTreeMap::new();
    for pr in dashboard.overview().await.pull_requests {
        by_task.entry(pr.task_id.clone()).or_insert_with(|| TaskPullRequest {
            comments_url: format!("/runs/{}/tickets/{}/comments", pr.run_id, pr.task_id),
            url: pr.url,
        });
    }
    by_task
}

#[laravel::input]
#[validate(anyone)]
pub struct StartRun {
    #[validate(required)]
    pub tasks: Vec<String>,
    #[serde(default)]
    pub stack: bool,
}

pub async fn start(Valid(input): Valid<StartRun>) -> laravel::Result<Redirect> {
    tracing::info!(tasks = ?input.tasks, stack = input.stack, "rodada pedida pelo painel");

    match runs::start(input.tasks, input.stack, None).await {
        Ok(Started::New(run_id)) => {
            inertia::flash("toast", format!("Rodada {run_id} iniciada."))?;
            Ok(Redirect::to(format!("/runs/{run_id}")))
        }
        Ok(Started::AlreadyExists(run_id)) => {
            invalid!(tasks => format!("A rodada {run_id} já existe. Tente de novo em um segundo."));
        }
        Err(error) => {
            tracing::warn!(error = %error, "não foi possível iniciar a rodada");
            invalid!(tasks => format!("Não foi possível iniciar a rodada: {error}"));
        }
    }
}
