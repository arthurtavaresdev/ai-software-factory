use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use serde::Serialize;
use temporalio_client::{
    Client, WorkflowExecution, WorkflowExecutionStatus, WorkflowGetResultOptions, WorkflowListOptions,
    WorkflowQueryOptions,
};
use tokio::io::AsyncReadExt;

use crate::config::factory::Temporal;
use crate::services::temporal;
use crate::services::transcripts::{self, TranscriptEntry};
use crate::support::factory::{
    AgentUsage, CommentsOutcome, Cooldowns, PlannedItem, ReviewFinding, RunPolicy, RunProgress, RunReport, StepKind,
    StepStatus, ThreadReply, TicketOutcome, TicketProgress, TicketStatus, TicketStep,
};
use crate::workflows::comments::comments_workflow_id;
use crate::workflows::night_run::ticket_workflow_id;
use crate::workflows::{CommentsWorkflow, NightRunWorkflow, TicketWorkflow};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RUNS: usize = 30;
const MAX_TRANSCRIPT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SIDECAR_BYTES: u64 = 512 * 1024;
const RESULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Results of completed runs read back from Temporal. A completed run never changes, so the panel
/// reads each history once instead of on every poll.
static FINISHED: LazyLock<Mutex<BTreeMap<String, RunReport>>> = LazyLock::new(Default::default);

#[derive(Debug, Clone, Default, Serialize)]
pub struct Counts {
    pub ready_for_review: usize,
    pub blocked: usize,
    pub failed: usize,
    pub in_progress: usize,
    pub pending: usize,
    pub waiting: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunSummary {
    pub run_id: String,
    pub status: String,
    pub stage: Option<String>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub counts: Counts,
    pub temporal_url: Option<String>,
}

/// A run a task took part in, as the tasks page links to it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskRun {
    pub run_id: String,
    /// The ticket's status in the run, or `waiting` and `planning_blocked` for one that never ran.
    pub status: String,
    pub started_at: Option<u64>,
    pub href: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TicketCard {
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub url: Option<String>,
    pub status: Option<TicketStatus>,
    pub stage: String,
    pub agent: Option<String>,
    pub corrections: u32,
    pub change_url: Option<String>,
    pub test_summary: Option<String>,
    pub summary: Option<String>,
    pub findings: usize,
    pub blocking_findings: usize,
    pub temporal_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlannedCard {
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub url: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CooldownCard {
    pub profile: String,
    pub until: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunView {
    pub run: RunSummary,
    pub live: bool,
    pub tickets: Vec<TicketCard>,
    pub waiting: Vec<PlannedCard>,
    pub blocked: Vec<PlannedCard>,
    pub cooldowns: Vec<CooldownCard>,
    pub report_available: bool,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TicketView {
    pub run_id: String,
    pub live: bool,
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub url: Option<String>,
    pub status: Option<TicketStatus>,
    pub stage: String,
    pub agent: Option<String>,
    pub corrections: u32,
    pub change_url: Option<String>,
    pub test_summary: Option<String>,
    pub summary: Option<String>,
    pub branch: Option<String>,
    pub base_branch: Option<String>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub steps: Vec<TicketStep>,
    pub findings: Vec<ReviewFinding>,
    pub temporal_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranscriptView {
    pub run_id: String,
    pub task_id: String,
    /// Whether the step belongs to the latest comments round of the ticket rather than to the ticket.
    pub comments: bool,
    pub display_id: String,
    pub name: String,
    pub step: TicketStep,
    pub provider: String,
    pub live: bool,
    pub available: bool,
    pub truncated: bool,
    pub entries: Vec<TranscriptEntry>,
    pub prompt: Option<String>,
    pub stderr: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ProfileUsage {
    pub profile: String,
    pub runs: u32,
    pub completed: u32,
    pub rate_limited: u32,
    pub failed: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: f64,
    pub duration_ms: u64,
    pub cooldown_until: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveWork {
    pub run_id: String,
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub stage: String,
    pub agent: Option<String>,
    pub since: Option<u64>,
    pub temporal_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PullRequestCard {
    pub run_id: String,
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub url: String,
    pub branch: Option<String>,
    pub base_branch: Option<String>,
    pub finished_at: Option<u64>,
}

/// The latest round of answers to review comments on a ticket's pull request.
#[derive(Debug, Clone, Serialize)]
pub struct CommentsRound {
    pub status: String,
    pub live: bool,
    pub stage: Option<String>,
    pub agent: Option<String>,
    pub round: Option<String>,
    pub summary: Option<String>,
    pub commit: Option<String>,
    pub test_summary: Option<String>,
    pub replies: Vec<ThreadReply>,
    pub steps: Vec<TicketStep>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub temporal_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub temporal_available: bool,
    pub runs: Vec<RunSummary>,
    pub active: Vec<ActiveWork>,
    pub usage: Vec<ProfileUsage>,
    pub pull_requests: Vec<PullRequestCard>,
}

/// Read-only view of the factory for the panel and `factory:status`: live runs come from Temporal
/// queries, finished ones from the `report.json` the run wrote, so a finished run can be read
/// without the worker or the Temporal server.
pub struct Dashboard {
    artifacts: PathBuf,
    providers: BTreeMap<String, String>,
    client: Option<Client>,
    temporal_ui: Option<String>,
}

struct LiveRun {
    progress: RunProgress,
    tickets: Vec<TicketProgress>,
}

impl Dashboard {
    pub fn new(artifacts: impl Into<PathBuf>, providers: BTreeMap<String, String>, client: Option<Client>) -> Self {
        Self {
            artifacts: artifacts.into(),
            providers,
            client,
            temporal_ui: None,
        }
    }

    /// Links each run and ticket to its workflow in the Temporal UI, under `ui_url` and `namespace`.
    pub fn with_temporal_ui(mut self, ui_url: &str, namespace: &str) -> Self {
        self.temporal_ui = Some(format!("{}/namespaces/{namespace}", ui_url.trim_end_matches('/')));
        self
    }

    fn workflow_url(&self, workflow_id: &str) -> Option<String> {
        self.temporal_ui
            .as_ref()
            .map(|base| format!("{base}/workflows/{workflow_id}"))
    }

    /// A ticket that never started has no workflow of its own to link to.
    fn ticket_url(&self, run_id: &str, task_id: &str, status: Option<TicketStatus>) -> Option<String> {
        match status {
            None | Some(TicketStatus::Pending) => None,
            Some(_) => self.workflow_url(&ticket_workflow_id(run_id, task_id)),
        }
    }

    /// Builds the dashboard from the configuration. Temporal being down is not an error: the panel
    /// still shows the finished runs from disk.
    pub async fn from_config() -> Self {
        let config = laravel::config();
        let factory = config.section::<crate::config::factory::Factory>();
        let providers = read_providers(Path::new(&factory.policy_path));
        let temporal = config.section::<Temporal>();
        let client = connect(temporal).await;
        Self::new(&factory.artifacts_path, providers, client).with_temporal_ui(&temporal.ui_url, &temporal.namespace)
    }

    pub fn temporal_available(&self) -> bool {
        self.client.is_some()
    }

    pub async fn run_progress(&self, run_id: &str) -> anyhow::Result<RunProgress> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Temporal indisponível"))?;
        Ok(client
            .get_workflow_handle::<NightRunWorkflow>(run_id.to_owned())
            .query(NightRunWorkflow::progress, (), WorkflowQueryOptions::default())
            .await?)
    }

    pub async fn ticket_progress(&self, run_id: &str, task_id: &str) -> anyhow::Result<TicketProgress> {
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Temporal indisponível"))?;
        Ok(client
            .get_workflow_handle::<TicketWorkflow>(ticket_workflow_id(run_id, task_id))
            .query(TicketWorkflow::progress, (), WorkflowQueryOptions::default())
            .await?)
    }

    pub async fn overview(&self) -> Overview {
        let mut runs = self.runs().await;
        for run in &mut runs {
            run.temporal_url = self.workflow_url(&run.run_id);
        }
        let mut active = Vec::new();
        let mut steps: Vec<TicketStep> = Vec::new();
        let mut pull_requests = Vec::new();
        let mut cooldowns: Option<Cooldowns> = None;

        for run in &runs {
            if let Some(report) = self.report(&run.run_id).await {
                for outcome in &report.outcomes {
                    steps.extend(outcome.steps.iter().cloned());
                    if outcome.status == TicketStatus::ReadyForReview
                        && let Some(url) = &outcome.change_url
                    {
                        pull_requests.push(pull_request(&report.run_id, outcome, url));
                    }
                }
                if cooldowns.is_none() {
                    cooldowns = report.outcomes.last().map(|o| o.cooldowns.clone());
                }
            } else if run.status == "running"
                && let Some(live) = self.live_run(&run.run_id).await
            {
                for ticket in &live.tickets {
                    steps.extend(ticket.steps.iter().cloned());
                    if ticket.status == Some(TicketStatus::InProgress) {
                        active.push(ActiveWork {
                            run_id: run.run_id.clone(),
                            task_id: ticket.task_id.clone(),
                            display_id: ticket.display_id.clone(),
                            name: ticket.name.clone(),
                            stage: ticket.stage.clone(),
                            agent: ticket.agent.clone(),
                            since: ticket
                                .steps
                                .iter()
                                .rev()
                                .find(|s| s.status == StepStatus::Running)
                                .map(|s| s.started_at),
                            temporal_url: self.ticket_url(&run.run_id, &ticket.task_id, ticket.status),
                        });
                    }
                    if ticket.status == Some(TicketStatus::ReadyForReview)
                        && let Some(url) = &ticket.change_url
                    {
                        pull_requests.push(PullRequestCard {
                            run_id: run.run_id.clone(),
                            task_id: ticket.task_id.clone(),
                            display_id: ticket.display_id.clone(),
                            name: ticket.name.clone(),
                            url: url.clone(),
                            branch: None,
                            base_branch: None,
                            finished_at: None,
                        });
                    }
                }
                if cooldowns.is_none() {
                    cooldowns = Some(live.progress.cooldowns.clone());
                }
            }
        }

        pull_requests.sort_by_key(|p| std::cmp::Reverse(p.finished_at));
        Overview {
            temporal_available: self.temporal_available(),
            runs,
            active,
            usage: usage_by_profile(&steps, &cooldowns.unwrap_or_default(), now()),
            pull_requests,
        }
    }

    pub async fn run(&self, run_id: &str) -> Option<RunView> {
        let mut view = self.run_view(run_id).await?;
        view.run.temporal_url = self.workflow_url(run_id);
        for ticket in &mut view.tickets {
            ticket.temporal_url = self.ticket_url(run_id, &ticket.task_id, ticket.status);
        }
        Some(view)
    }

    async fn run_view(&self, run_id: &str) -> Option<RunView> {
        if !is_safe_segment(run_id) {
            return None;
        }

        if let Some(report) = self.report(run_id).await {
            let cooldowns = report.outcomes.last().map(|o| o.cooldowns.clone()).unwrap_or_default();
            return Some(RunView {
                run: summary_from_report(&report),
                live: false,
                tickets: report.outcomes.iter().map(card_from_outcome).collect(),
                waiting: report.waiting.iter().map(planned_card).collect(),
                blocked: report.blocked.iter().map(planned_card).collect(),
                cooldowns: active_cooldowns(&cooldowns, now()),
                report_available: true,
                notice: None,
            });
        }

        let execution = self.execution(run_id).await?;
        let status = status_name(execution.status());
        if status == "running"
            && let Some(live) = self.live_run(run_id).await
        {
            return Some(RunView {
                run: RunSummary {
                    started_at: execution.start_time().map(epoch),
                    ..summary_from_progress(&live.progress, "running")
                },
                live: true,
                tickets: live.tickets.iter().map(card_from_progress).collect(),
                waiting: Vec::new(),
                blocked: Vec::new(),
                cooldowns: active_cooldowns(&live.progress.cooldowns, now()),
                report_available: false,
                notice: None,
            });
        }

        let notice = if status == "running" {
            "A rodada está em andamento, mas o worker não respondeu à consulta. Confira se o factory:worker está rodando."
        } else {
            "A rodada terminou sem relatório, então não há detalhes dos tickets. O histórico completo está na UI do Temporal."
        };
        Some(RunView {
            run: RunSummary {
                run_id: run_id.to_owned(),
                status: status.to_owned(),
                stage: None,
                started_at: execution.start_time().map(epoch),
                finished_at: execution.close_time().map(epoch),
                counts: Counts::default(),
                temporal_url: None,
            },
            live: status == "running",
            tickets: Vec::new(),
            waiting: Vec::new(),
            blocked: Vec::new(),
            cooldowns: Vec::new(),
            report_available: false,
            notice: Some(notice.to_owned()),
        })
    }

    pub async fn ticket(&self, run_id: &str, task_id: &str) -> Option<TicketView> {
        let mut view = self.ticket_view(run_id, task_id).await?;
        view.temporal_url = self.ticket_url(run_id, task_id, view.status);
        Some(view)
    }

    async fn ticket_view(&self, run_id: &str, task_id: &str) -> Option<TicketView> {
        if !is_safe_segment(run_id) || !is_safe_segment(task_id) {
            return None;
        }

        if let Some(report) = self.report(run_id).await {
            if let Some(outcome) = report.outcomes.iter().find(|o| o.task_id == task_id) {
                return Some(view_from_outcome(run_id, outcome));
            }
            let planned = report
                .waiting
                .iter()
                .chain(&report.blocked)
                .find(|p| p.ticket.item.task_id == task_id)?;
            return Some(view_from_planned(run_id, planned));
        }

        let progress = self.ticket_progress(run_id, task_id).await.ok()?;
        Some(view_from_progress(run_id, &progress))
    }

    pub async fn transcript(&self, run_id: &str, task_id: &str, index: u32) -> Option<TranscriptView> {
        let ticket = self.ticket(run_id, task_id).await?;
        let step = ticket.steps.iter().find(|s| s.index == index)?.clone();
        Some(
            self.transcript_of(run_id, task_id, ticket.display_id, ticket.name, step, false)
                .await,
        )
    }

    pub async fn comments_transcript(&self, run_id: &str, task_id: &str, index: u32) -> Option<TranscriptView> {
        let ticket = self.ticket(run_id, task_id).await?;
        let round = self.comments_round(run_id, task_id).await?;
        let step = round.steps.iter().find(|s| s.index == index)?.clone();
        Some(
            self.transcript_of(run_id, task_id, ticket.display_id, ticket.name, step, true)
                .await,
        )
    }

    async fn transcript_of(
        &self,
        run_id: &str,
        task_id: &str,
        display_id: String,
        name: String,
        step: TicketStep,
        comments: bool,
    ) -> TranscriptView {
        let provider = step
            .profile
            .as_ref()
            .and_then(|p| self.providers.get(p))
            .cloned()
            .unwrap_or_default();

        let path = step
            .transcript
            .as_deref()
            .and_then(|relative| transcript_path(&self.artifacts, run_id, relative));
        let (available, truncated, entries, prompt, stderr) = match &path {
            Some(path) => {
                let (raw, truncated) = read_capped(path, MAX_TRANSCRIPT_BYTES).await.unwrap_or_default();
                let prompt = read_capped(&sidecar(path, "prompt.md"), MAX_SIDECAR_BYTES)
                    .await
                    .map(|(text, _)| text);
                let stderr = read_capped(&sidecar(path, "stderr.log"), MAX_SIDECAR_BYTES)
                    .await
                    .map(|(text, _)| text)
                    .filter(|text| !text.trim().is_empty());
                (true, truncated, transcripts::normalize(&provider, &raw), prompt, stderr)
            }
            None => (false, false, Vec::new(), None, None),
        };

        TranscriptView {
            run_id: run_id.to_owned(),
            task_id: task_id.to_owned(),
            comments,
            display_id,
            name,
            live: step.status == StepStatus::Running,
            step,
            provider,
            available,
            truncated,
            entries,
            prompt,
            stderr,
        }
    }

    /// The outcome of a ticket that already finished: from the run's report or, while the run still
    /// goes on, from the result of the ticket's own workflow.
    pub async fn ticket_outcome(&self, run_id: &str, task_id: &str) -> Option<TicketOutcome> {
        if !is_safe_segment(run_id) || !is_safe_segment(task_id) {
            return None;
        }
        if let Some(report) = self.report(run_id).await {
            return report.outcomes.into_iter().find(|o| o.task_id == task_id);
        }
        let progress = self.ticket_progress(run_id, task_id).await.ok()?;
        if matches!(
            progress.status,
            None | Some(TicketStatus::Pending | TicketStatus::InProgress)
        ) {
            return None;
        }
        let client = self.client.as_ref()?;
        tokio::time::timeout(
            RESULT_TIMEOUT,
            client
                .get_workflow_handle::<TicketWorkflow>(ticket_workflow_id(run_id, task_id))
                .get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .ok()?
        .ok()
    }

    /// The latest comments round of the ticket, live from its query or finished from its result.
    pub async fn comments_round(&self, run_id: &str, task_id: &str) -> Option<CommentsRound> {
        if !is_safe_segment(run_id) || !is_safe_segment(task_id) {
            return None;
        }
        let client = self.client.as_ref()?;
        let workflow_id = comments_workflow_id(run_id, task_id);
        let mut stream = client.list_workflows(
            format!("WorkflowType = 'CommentsWorkflow' AND WorkflowId = '{workflow_id}'"),
            WorkflowListOptions::builder().limit(1).build(),
        );
        let execution = stream.next().await?.ok()?;
        let status = execution.status();
        let mut round = CommentsRound {
            status: status_name(status).to_owned(),
            live: status == WorkflowExecutionStatus::Running,
            stage: None,
            agent: None,
            round: None,
            summary: None,
            commit: None,
            test_summary: None,
            replies: Vec::new(),
            steps: Vec::new(),
            started_at: execution.start_time().map(epoch),
            finished_at: execution.close_time().map(epoch),
            temporal_url: self.workflow_url(&workflow_id),
        };

        match status {
            WorkflowExecutionStatus::Running => {
                if let Ok(progress) = client
                    .get_workflow_handle::<CommentsWorkflow>(workflow_id)
                    .query(CommentsWorkflow::progress, (), WorkflowQueryOptions::default())
                    .await
                {
                    round.stage = Some(progress.stage);
                    round.agent = progress.agent;
                    round.steps = progress.steps;
                }
            }
            WorkflowExecutionStatus::Completed => {
                let outcome: Option<CommentsOutcome> = tokio::time::timeout(
                    RESULT_TIMEOUT,
                    client
                        .get_workflow_handle::<CommentsWorkflow>(workflow_id)
                        .get_result(WorkflowGetResultOptions::default()),
                )
                .await
                .ok()
                .and_then(Result::ok);
                if let Some(outcome) = outcome {
                    round.status = match outcome.status {
                        TicketStatus::ReadyForReview => "completed",
                        TicketStatus::Blocked => "blocked",
                        _ => "failed",
                    }
                    .to_owned();
                    round.round = Some(outcome.round);
                    round.summary = Some(outcome.summary);
                    round.commit = outcome.commit;
                    round.test_summary = outcome.test_summary;
                    round.replies = outcome.replies;
                    round.steps = outcome.steps;
                }
            }
            _ => {}
        }
        Some(round)
    }

    /// The runs each task took part in, by task id, newest first.
    pub async fn task_runs(&self) -> BTreeMap<String, Vec<TaskRun>> {
        let mut by_task: BTreeMap<String, Vec<TaskRun>> = BTreeMap::new();
        let mut add = |run: &RunSummary, task_id: &str, status: String| {
            by_task.entry(task_id.to_owned()).or_default().push(TaskRun {
                run_id: run.run_id.clone(),
                status,
                started_at: run.started_at,
                href: format!("/runs/{}/tickets/{task_id}", run.run_id),
            });
        };

        for run in self.runs().await {
            if let Some(report) = self.report(&run.run_id).await {
                for outcome in &report.outcomes {
                    add(&run, &outcome.task_id, ticket_status_name(Some(outcome.status)));
                }
                for planned in &report.waiting {
                    add(&run, &planned.ticket.item.task_id, "waiting".to_owned());
                }
                for planned in &report.blocked {
                    add(&run, &planned.ticket.item.task_id, "planning_blocked".to_owned());
                }
            } else if run.status == "running"
                && let Ok(progress) = self.run_progress(&run.run_id).await
            {
                for ticket in &progress.tickets {
                    add(&run, &ticket.task_id, ticket_status_name(ticket.status));
                }
            }
        }
        for runs in by_task.values_mut() {
            runs.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        }
        by_task
    }

    /// The runs Temporal knows about, merged with the reports on disk, newest first.
    pub async fn runs(&self) -> Vec<RunSummary> {
        let mut runs: BTreeMap<String, RunSummary> = BTreeMap::new();

        for run_id in self.local_runs().await {
            if let Some(report) = self.report(&run_id).await {
                runs.insert(run_id, summary_from_report(&report));
            }
        }

        if let Some(client) = &self.client {
            let mut stream = client.list_workflows(
                "WorkflowType = 'NightRunWorkflow'",
                WorkflowListOptions::builder().limit(MAX_RUNS).build(),
            );
            while let Some(Ok(execution)) = stream.next().await {
                let status = status_name(execution.status());
                let started_at = execution.start_time().map(epoch);
                let finished_at = execution.close_time().map(epoch);
                let entry = runs.entry(execution.id().to_owned()).or_insert_with(|| RunSummary {
                    run_id: execution.id().to_owned(),
                    status: status.to_owned(),
                    stage: None,
                    started_at,
                    finished_at,
                    counts: Counts::default(),
                    temporal_url: None,
                });
                entry.status = status.to_owned();
                entry.started_at = entry.started_at.or(started_at);
                entry.finished_at = entry.finished_at.or(finished_at);
            }
        }

        let mut runs: Vec<RunSummary> = runs.into_values().collect();
        for run in runs.iter_mut() {
            match run.status.as_str() {
                "running" => {
                    if let Ok(progress) = self.run_progress(&run.run_id).await {
                        *run = RunSummary {
                            started_at: run.started_at,
                            ..summary_from_progress(&progress, "running")
                        };
                    }
                }
                "completed" if run.stage.is_none() => {
                    if let Some(report) = self.finished_report(&run.run_id).await {
                        *run = summary_from_report(&report);
                    }
                }
                _ => {}
            }
        }
        runs.sort_by(|a, b| b.started_at.cmp(&a.started_at).then_with(|| b.run_id.cmp(&a.run_id)));
        runs.truncate(MAX_RUNS);
        runs
    }

    async fn live_run(&self, run_id: &str) -> Option<LiveRun> {
        let progress = self.run_progress(run_id).await.ok()?;
        let mut tickets = Vec::with_capacity(progress.tickets.len());
        for ticket in &progress.tickets {
            let detail = match ticket.status {
                Some(TicketStatus::Pending) | None => None,
                _ => self.ticket_progress(run_id, &ticket.task_id).await.ok(),
            };
            tickets.push(detail.unwrap_or_else(|| ticket.clone()));
        }
        Some(LiveRun { progress, tickets })
    }

    /// The run's report from disk or, when the file is not in this artifacts directory, from the
    /// result of the completed workflow, which Temporal serves from its history without a worker.
    async fn report(&self, run_id: &str) -> Option<RunReport> {
        if !is_safe_segment(run_id) {
            return None;
        }
        if let Some(report) = self.disk_report(run_id).await {
            return Some(report);
        }
        if let Some(report) = cached(run_id) {
            return Some(report);
        }
        let execution = self.execution(run_id).await?;
        if execution.status() != WorkflowExecutionStatus::Completed {
            return None;
        }
        self.finished_report(run_id).await
    }

    async fn disk_report(&self, run_id: &str) -> Option<RunReport> {
        let path = self.artifacts.join("runs").join(run_id).join("report.json");
        let bytes = tokio::fs::read(path).await.ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Reads the result of a run already known to be completed. Never call it for a running run:
    /// `get_result` would wait for the run to end.
    async fn finished_report(&self, run_id: &str) -> Option<RunReport> {
        if let Some(report) = cached(run_id) {
            return Some(report);
        }
        let client = self.client.as_ref()?;
        let result = tokio::time::timeout(
            RESULT_TIMEOUT,
            client
                .get_workflow_handle::<NightRunWorkflow>(run_id.to_owned())
                .get_result(WorkflowGetResultOptions::default()),
        )
        .await
        .ok()?
        .ok()?;
        if let Ok(mut finished) = FINISHED.lock() {
            finished.insert(run_id.to_owned(), result.report.clone());
        }
        Some(result.report)
    }

    async fn execution(&self, run_id: &str) -> Option<WorkflowExecution> {
        if !is_safe_segment(run_id) {
            return None;
        }
        let client = self.client.as_ref()?;
        let mut stream = client.list_workflows(
            format!("WorkflowType = 'NightRunWorkflow' AND WorkflowId = '{run_id}'"),
            WorkflowListOptions::builder().limit(1).build(),
        );
        stream.next().await?.ok()
    }

    async fn local_runs(&self) -> Vec<String> {
        let mut found = Vec::new();
        let Ok(mut entries) = tokio::fs::read_dir(self.artifacts.join("runs")).await else {
            return found;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Some(name) = entry.file_name().to_str().filter(|n| is_safe_segment(n)) {
                found.push(name.to_owned());
            }
        }
        found
    }
}

fn cached(run_id: &str) -> Option<RunReport> {
    FINISHED.lock().ok()?.get(run_id).cloned()
}

async fn connect(config: &Temporal) -> Option<Client> {
    match tokio::time::timeout(CONNECT_TIMEOUT, temporal::connect(config)).await {
        Ok(Ok(client)) => Some(client),
        _ => None,
    }
}

/// Maps each agent profile to its provider, so a transcript is read with the right format.
pub fn read_providers(policy_path: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(policy_path)
        .ok()
        .and_then(|text| serde_json::from_str::<RunPolicy>(&text).ok())
        .map(|policy| {
            policy
                .agent_profiles
                .into_iter()
                .map(|p| (p.name, p.provider))
                .collect()
        })
        .unwrap_or_default()
}

/// A run or task id as it may appear in a path: no separators, no dot segments.
pub fn is_safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Resolves a transcript path recorded in a step, refusing anything that does not land inside the
/// run's own directory: the path comes from workflow state, and the panel must not become a way to
/// read arbitrary files.
pub fn transcript_path(artifacts: &Path, run_id: &str, relative: &str) -> Option<PathBuf> {
    if !is_safe_segment(run_id) {
        return None;
    }
    let relative = Path::new(relative);
    if relative.is_absolute() || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let root = artifacts.join("runs").join(run_id).canonicalize().ok()?;
    let path = artifacts.join(relative).canonicalize().ok()?;
    (path.starts_with(&root) && path.is_file()).then_some(path)
}

fn sidecar(transcript: &Path, extension: &str) -> PathBuf {
    let name = transcript.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let stem = name.strip_suffix(".jsonl").unwrap_or(name);
    transcript.with_file_name(format!("{stem}.{extension}"))
}

async fn read_capped(path: &Path, max: u64) -> Option<(String, bool)> {
    let file = tokio::fs::File::open(path).await.ok()?;
    let length = file.metadata().await.ok()?.len();
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).await.ok()?;
    Some((String::from_utf8_lossy(&bytes).into_owned(), length > max))
}

pub fn usage_by_profile(steps: &[TicketStep], cooldowns: &Cooldowns, now: u64) -> Vec<ProfileUsage> {
    let mut usage: BTreeMap<String, ProfileUsage> = BTreeMap::new();
    for step in steps {
        let Some(profile) = &step.profile else { continue };
        let entry = usage.entry(profile.clone()).or_insert_with(|| ProfileUsage {
            profile: profile.clone(),
            ..Default::default()
        });
        entry.runs += 1;
        match step.status {
            StepStatus::Completed => entry.completed += 1,
            StepStatus::RateLimited => entry.rate_limited += 1,
            StepStatus::Failed => entry.failed += 1,
            StepStatus::Running => {}
        }
        if let Some(AgentUsage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cost_usd,
            duration_ms,
            ..
        }) = &step.usage
        {
            entry.input_tokens += input_tokens;
            entry.output_tokens += output_tokens;
            entry.cache_read_tokens += cache_read_tokens;
            entry.cost_usd += cost_usd.unwrap_or_default();
            entry.duration_ms += duration_ms;
        }
    }
    for (profile, until) in cooldowns.iter().filter(|(_, until)| **until > now) {
        usage
            .entry(profile.clone())
            .or_insert_with(|| ProfileUsage {
                profile: profile.clone(),
                ..Default::default()
            })
            .cooldown_until = Some(*until);
    }
    usage.into_values().collect()
}

fn active_cooldowns(cooldowns: &Cooldowns, now: u64) -> Vec<CooldownCard> {
    cooldowns
        .iter()
        .filter(|(_, until)| **until > now)
        .map(|(profile, until)| CooldownCard {
            profile: profile.clone(),
            until: *until,
        })
        .collect()
}

fn summary_from_report(report: &RunReport) -> RunSummary {
    let mut counts = Counts {
        waiting: report.waiting.len(),
        blocked: report.blocked.len(),
        ..Default::default()
    };
    for outcome in &report.outcomes {
        count(&mut counts, Some(outcome.status));
    }
    RunSummary {
        run_id: report.run_id.clone(),
        status: "completed".to_owned(),
        stage: Some("completed".to_owned()),
        started_at: Some(report.started_at),
        finished_at: Some(report.finished_at),
        counts,
        temporal_url: None,
    }
}

fn summary_from_progress(progress: &RunProgress, status: &str) -> RunSummary {
    let mut counts = Counts::default();
    for ticket in &progress.tickets {
        count(&mut counts, ticket.status);
    }
    RunSummary {
        run_id: progress.run_id.clone(),
        status: status.to_owned(),
        stage: Some(progress.stage.clone()),
        started_at: (progress.started_at > 0).then_some(progress.started_at),
        finished_at: None,
        counts,
        temporal_url: None,
    }
}

fn count(counts: &mut Counts, status: Option<TicketStatus>) {
    match status {
        Some(TicketStatus::ReadyForReview) => counts.ready_for_review += 1,
        Some(TicketStatus::Blocked) => counts.blocked += 1,
        Some(TicketStatus::Failed) => counts.failed += 1,
        Some(TicketStatus::InProgress) => counts.in_progress += 1,
        Some(TicketStatus::Pending) | None => counts.pending += 1,
    }
}

fn card_from_outcome(outcome: &TicketOutcome) -> TicketCard {
    TicketCard {
        task_id: outcome.task_id.clone(),
        display_id: outcome.display_id.clone(),
        name: outcome.name.clone(),
        url: Some(outcome.url.clone()),
        status: Some(outcome.status),
        stage: "done".to_owned(),
        agent: None,
        corrections: outcome.corrections_used,
        change_url: outcome.change_url.clone(),
        test_summary: outcome.test_summary.clone(),
        summary: Some(outcome.summary.clone()),
        findings: outcome.findings.len(),
        blocking_findings: outcome.findings.iter().filter(|f| f.is_blocking()).count(),
        temporal_url: None,
    }
}

fn card_from_progress(progress: &TicketProgress) -> TicketCard {
    let findings = latest_findings(&progress.steps);
    TicketCard {
        task_id: progress.task_id.clone(),
        display_id: progress.display_id.clone(),
        name: progress.name.clone(),
        url: None,
        status: progress.status,
        stage: progress.stage.clone(),
        agent: progress.agent.clone(),
        corrections: progress.corrections,
        change_url: progress.change_url.clone(),
        test_summary: latest_gates(&progress.steps),
        summary: None,
        findings: findings.len(),
        blocking_findings: findings.iter().filter(|f| f.is_blocking()).count(),
        temporal_url: None,
    }
}

fn planned_card(planned: &PlannedItem) -> PlannedCard {
    let item = &planned.ticket.item;
    PlannedCard {
        task_id: item.task_id.clone(),
        display_id: item.display_id().to_owned(),
        name: item.name.clone(),
        url: item.url.clone(),
        reason: planned.reason.clone(),
    }
}

fn view_from_outcome(run_id: &str, outcome: &TicketOutcome) -> TicketView {
    TicketView {
        run_id: run_id.to_owned(),
        live: false,
        task_id: outcome.task_id.clone(),
        display_id: outcome.display_id.clone(),
        name: outcome.name.clone(),
        url: Some(outcome.url.clone()),
        status: Some(outcome.status),
        stage: "done".to_owned(),
        agent: None,
        corrections: outcome.corrections_used,
        change_url: outcome.change_url.clone(),
        test_summary: outcome.test_summary.clone(),
        summary: Some(outcome.summary.clone()),
        branch: outcome.branch.clone(),
        base_branch: outcome.base_branch.clone(),
        started_at: (outcome.started_at > 0).then_some(outcome.started_at),
        finished_at: (outcome.finished_at > 0).then_some(outcome.finished_at),
        steps: outcome.steps.clone(),
        findings: outcome.findings.clone(),
        temporal_url: None,
    }
}

fn view_from_planned(run_id: &str, planned: &PlannedItem) -> TicketView {
    let item = &planned.ticket.item;
    TicketView {
        run_id: run_id.to_owned(),
        live: false,
        task_id: item.task_id.clone(),
        display_id: item.display_id().to_owned(),
        name: item.name.clone(),
        url: Some(item.url.clone()),
        status: None,
        stage: format!("{:?}", planned.decision).to_lowercase(),
        agent: None,
        corrections: 0,
        change_url: None,
        test_summary: None,
        summary: planned.reason.clone(),
        branch: None,
        base_branch: None,
        started_at: None,
        finished_at: None,
        steps: Vec::new(),
        findings: Vec::new(),
        temporal_url: None,
    }
}

fn view_from_progress(run_id: &str, progress: &TicketProgress) -> TicketView {
    TicketView {
        run_id: run_id.to_owned(),
        live: progress.status == Some(TicketStatus::InProgress),
        task_id: progress.task_id.clone(),
        display_id: progress.display_id.clone(),
        name: progress.name.clone(),
        url: None,
        status: progress.status,
        stage: progress.stage.clone(),
        agent: progress.agent.clone(),
        corrections: progress.corrections,
        change_url: progress.change_url.clone(),
        test_summary: latest_gates(&progress.steps),
        summary: None,
        branch: None,
        base_branch: None,
        started_at: (progress.started_at > 0).then_some(progress.started_at),
        finished_at: None,
        steps: progress.steps.clone(),
        findings: latest_findings(&progress.steps),
        temporal_url: None,
    }
}

fn pull_request(run_id: &str, outcome: &TicketOutcome, url: &str) -> PullRequestCard {
    PullRequestCard {
        run_id: run_id.to_owned(),
        task_id: outcome.task_id.clone(),
        display_id: outcome.display_id.clone(),
        name: outcome.name.clone(),
        url: url.to_owned(),
        branch: outcome.branch.clone(),
        base_branch: outcome.base_branch.clone(),
        finished_at: (outcome.finished_at > 0).then_some(outcome.finished_at),
    }
}

fn latest_findings(steps: &[TicketStep]) -> Vec<ReviewFinding> {
    steps
        .iter()
        .rev()
        .find(|s| s.kind == StepKind::Review && s.status == StepStatus::Completed)
        .map(|s| s.findings.clone())
        .unwrap_or_default()
}

fn latest_gates(steps: &[TicketStep]) -> Option<String> {
    steps
        .iter()
        .rev()
        .find(|s| s.kind == StepKind::QualityGates && s.status != StepStatus::Running)
        .map(|s| s.summary.clone())
}

fn ticket_status_name(status: Option<TicketStatus>) -> String {
    serde_json::to_value(status.unwrap_or(TicketStatus::Pending))
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_default()
}

fn status_name(status: WorkflowExecutionStatus) -> &'static str {
    match status {
        WorkflowExecutionStatus::Running => "running",
        WorkflowExecutionStatus::Completed => "completed",
        WorkflowExecutionStatus::Failed => "failed",
        WorkflowExecutionStatus::Canceled => "canceled",
        WorkflowExecutionStatus::Terminated => "terminated",
        WorkflowExecutionStatus::ContinuedAsNew => "continued_as_new",
        WorkflowExecutionStatus::TimedOut => "timed_out",
        WorkflowExecutionStatus::Paused => "paused",
        _ => "unknown",
    }
}

fn epoch(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

fn now() -> u64 {
    epoch(SystemTime::now())
}
