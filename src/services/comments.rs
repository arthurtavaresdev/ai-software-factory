use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, bail};
use laravel::prelude::Dates;
use temporalio_client::{WorkflowIdReusePolicy, WorkflowStartOptions, errors::WorkflowStartError};

use crate::config::factory::{ClickUp as ClickUpConfig, Factory, Temporal};
use crate::services::clickup::ClickUp;
use crate::services::dashboard::Dashboard;
use crate::services::ports::{ReviewThreads, WorkTracker};
use crate::services::reviews::GitHubThreads;
use crate::services::runs::Started;
use crate::services::simulation::Simulation;
use crate::services::{repositories, temporal};
use crate::support::factory::{CommentsRequest, ReviewThread, RunPolicy, TicketContext, TicketStatus};
use crate::workflows::CommentsWorkflow;
use crate::workflows::comments::comments_workflow_id;
use crate::workflows::planning;

/// Which open review threads a comments round answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    All,
    Threads(Vec<String>),
}

/// A pull request the factory opened, with what a comments round needs to work on it.
#[derive(Debug, Clone)]
pub struct PullRequest {
    pub run_id: String,
    pub task_id: String,
    pub url: String,
    pub base_branch: String,
    pub ticket: TicketContext,
}

/// The thread reader that matches the worker: GitHub when the factory publishes real pull requests,
/// the simulation fixture otherwise.
pub fn threads_reader() -> anyhow::Result<Arc<dyn ReviewThreads>> {
    let config = laravel::config();
    let factory = config.section::<Factory>();
    if factory.pull_requests {
        return Ok(Arc::new(GitHubThreads::new(&factory.gh_path)));
    }
    Ok(simulation()?)
}

fn simulation() -> anyhow::Result<Arc<Simulation>> {
    let config = laravel::config();
    let factory = config.section::<Factory>();
    Simulation::load(
        Path::new(&factory.simulation_fixture),
        PathBuf::from(&factory.artifacts_path),
        Duration::ZERO,
    )
}

/// The open pull request of a ticket that reached review in the run.
pub async fn pull_request(dashboard: &Dashboard, run_id: &str, task_id: &str) -> anyhow::Result<PullRequest> {
    let outcome = dashboard
        .ticket_outcome(run_id, task_id)
        .await
        .with_context(|| format!("O ticket {task_id} da rodada {run_id} não terminou ou não foi encontrado"))?;
    if outcome.status != TicketStatus::ReadyForReview {
        bail!("O ticket {} não chegou a abrir uma pull request", outcome.display_id);
    }
    let url = outcome
        .change_url
        .clone()
        .with_context(|| format!("O ticket {} não tem pull request", outcome.display_id))?;
    let ticket = match outcome.ticket.clone() {
        Some(ticket) => ticket,
        None => ticket_from_tracker(task_id).await?,
    };
    let base_branch = match outcome.base_branch.clone() {
        Some(base) => base,
        None => laravel::config().section::<Factory>().base_branch.clone(),
    };

    Ok(PullRequest {
        run_id: run_id.to_owned(),
        task_id: task_id.to_owned(),
        url,
        base_branch,
        ticket,
    })
}

/// The pull request of the panel with this URL, for the console, which only has the link.
pub async fn pull_request_by_url(dashboard: &Dashboard, url: &str) -> anyhow::Result<PullRequest> {
    let wanted = url.trim().trim_end_matches('/');
    let card = dashboard
        .overview()
        .await
        .pull_requests
        .into_iter()
        .find(|pr| pr.url.trim_end_matches('/') == wanted)
        .with_context(|| format!("{url} não é uma pull request aberta pela fábrica nas rodadas conhecidas"))?;
    pull_request(dashboard, &card.run_id, &card.task_id).await
}

/// Runs before this version did not keep the ticket in their outcome, so it is read again from the
/// tracker, with its ancestors for the `repo:` tag.
async fn ticket_from_tracker(task_id: &str) -> anyhow::Result<TicketContext> {
    let config = laravel::config();
    let factory = config.section::<Factory>();
    let tracker: Arc<dyn WorkTracker> = match factory.tracker.as_str() {
        "clickup" => {
            let clickup = config.section::<ClickUpConfig>();
            let token = clickup.token.as_deref().context("CLICKUP_TOKEN não configurado")?;
            Arc::new(ClickUp::new(
                &clickup.api_url,
                token,
                false,
                PathBuf::from(&factory.artifacts_path),
            ))
        }
        _ => simulation()?,
    };
    let policy: RunPolicy = serde_json::from_str(&tokio::fs::read_to_string(&factory.policy_path).await?)?;
    let repositories = repositories::parse(factory.repository_path.as_deref(), &factory.base_branch)?;
    let backlog = tracker.load_backlog(vec![task_id.to_owned()]).await?;
    planning::plan(&backlog, &policy.statuses, &repositories::names(&repositories))
        .into_iter()
        .map(|planned| planned.ticket)
        .find(|ticket| ticket.item.task_id == task_id)
        .with_context(|| format!("A tarefa {task_id} não foi encontrada no tracker"))
}

/// The open threads the round answers: every one, or the picked ones, which must all still be open.
pub fn pick(open: Vec<ReviewThread>, selection: &Selection) -> anyhow::Result<Vec<ReviewThread>> {
    let picked: Vec<ReviewThread> = match selection {
        Selection::All => open,
        Selection::Threads(ids) => {
            if let Some(missing) = ids.iter().find(|id| !open.iter().any(|t| &&t.id == id)) {
                bail!("A thread {missing} não está aberta na pull request");
            }
            open.into_iter().filter(|t| ids.contains(&t.id)).collect()
        }
    };
    if picked.is_empty() {
        bail!("Nenhuma thread de revisão aberta para tratar");
    }
    Ok(picked)
}

/// Starts a comments round on the pull request, the same way from the panel and from `factory:comments`.
/// A round already running on the same pull request is reported instead of started again.
pub async fn start(pull_request: PullRequest, threads: Vec<ReviewThread>) -> anyhow::Result<Started> {
    let config = laravel::config();
    let temporal_config = config.section::<Temporal>();
    let factory = config.section::<Factory>();
    let policy: RunPolicy = serde_json::from_str(&tokio::fs::read_to_string(&factory.policy_path).await?)?;
    let workflow_id = comments_workflow_id(&pull_request.run_id, &pull_request.task_id);
    let request = CommentsRequest {
        run_id: pull_request.run_id,
        round: laravel::now().format("%Y%m%d-%H%M%S").to_string(),
        ticket: pull_request.ticket,
        policy,
        pr_url: pull_request.url,
        base_branch: pull_request.base_branch,
        threads,
    };

    let client = temporal::connect(temporal_config).await?;
    let started = client
        .start_workflow(
            CommentsWorkflow::run,
            request,
            WorkflowStartOptions::new(temporal_config.task_queue.clone(), workflow_id.clone())
                .id_reuse_policy(WorkflowIdReusePolicy::AllowDuplicate)
                .build(),
        )
        .await;

    match started {
        Ok(_) => Ok(Started::New(workflow_id)),
        Err(WorkflowStartError::AlreadyStarted { .. }) => Ok(Started::AlreadyExists(workflow_id)),
        Err(error) => Err(error.into()),
    }
}
