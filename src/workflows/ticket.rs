use std::time::{Duration, SystemTime, UNIX_EPOCH};

use temporalio_client::RetryPolicy;
use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::{ActivityOptions, WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination};

use crate::support::factory::{
    AgentOutcomeStatus, AgentRole, PublishRequest, ReviewFinding, StepKind, StepStatus, TicketOutcome, TicketProgress,
    TicketRequest, TicketStatus, TrackerUpdate, Workspace, WorkspaceRequest,
};
use crate::workflows::FactoryActivities;
use crate::workflows::activities::HEARTBEAT_INTERVAL;
use crate::workflows::station::{Station, Tracked};

#[workflow]
#[derive(Default)]
pub struct TicketWorkflow {
    progress: TicketProgress,
}

#[workflow_methods]
impl TicketWorkflow {
    #[run(name = "TicketWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>, request: TicketRequest) -> WorkflowResult<TicketOutcome> {
        let mut ticket = TicketRun::new(ctx.clone(), request);

        match ticket.develop().await {
            Ok(outcome) => Ok(outcome),
            Err(WorkflowTermination::Failed(error)) => Ok(ticket.fail(error.to_string()).await),
            Err(other) => Err(other),
        }
    }

    #[query]
    pub fn progress(&self, _ctx: &WorkflowContextView) -> TicketProgress {
        self.progress.clone()
    }
}

struct TicketRun {
    station: Station<TicketWorkflow>,
    request: TicketRequest,
    corrections: u32,
    test_summary: Option<String>,
    workspace: Option<Workspace>,
    findings: Vec<ReviewFinding>,
    started_at: u64,
}

impl Tracked for TicketWorkflow {
    fn progress(&self) -> &TicketProgress {
        &self.progress
    }

    fn progress_mut(&mut self) -> &mut TicketProgress {
        &mut self.progress
    }
}

impl TicketRun {
    fn new(ctx: WorkflowContext<TicketWorkflow>, request: TicketRequest) -> Self {
        let started_at = epoch_secs(ctx.workflow_time());
        let item = &request.ticket.item;
        let progress = TicketProgress {
            task_id: item.task_id.clone(),
            display_id: item.display_id().to_owned(),
            name: item.name.clone(),
            status: Some(TicketStatus::InProgress),
            stage: "starting".to_owned(),
            agent: None,
            started_at,
            ..Default::default()
        };
        ctx.state_mut(|s| s.progress = progress);

        Self {
            station: Station::new(
                ctx,
                request.run_id.clone(),
                request.ticket.clone(),
                request.policy.clone(),
                request.cooldowns.clone(),
            ),
            request,
            corrections: 0,
            test_summary: None,
            workspace: None,
            findings: Vec::new(),
            started_at,
        }
    }

    async fn develop(&mut self) -> WorkflowResult<TicketOutcome> {
        let statuses = self.request.policy.statuses.clone();
        let task_id = self.request.ticket.item.task_id.clone();

        self.station.stage("marking_in_development", None);
        self.station
            .update_tracker(TrackerUpdate {
                task_id: task_id.clone(),
                status: Some(statuses.in_development.clone()),
                add_tag: Some(statuses.in_development_tag.clone()),
                remove_tags: vec![statuses.ready_for_review_tag.clone(), statuses.blocked_tag.clone()],
                comment: format!("Automação iniciou o desenvolvimento na rodada {}.", self.request.run_id),
                run_id: Some(self.request.run_id.clone()),
            })
            .await?;

        self.station.stage("preparing_workspace", None);
        let workspace = self
            .station
            .ctx
            .execute_activity(
                FactoryActivities::prepare_workspace,
                WorkspaceRequest {
                    run_id: self.request.run_id.clone(),
                    ticket: self.request.ticket.clone(),
                    base_branch: self.request.base_branch.clone(),
                },
                options(600, 3),
            )
            .await?;
        self.workspace = Some(workspace.clone());

        let implementation = self
            .station
            .run_agent(AgentRole::Implement, &workspace, None, &[])
            .await?;
        if implementation.status != AgentOutcomeStatus::Completed {
            return self
                .block(format!("A implementação não foi concluída: {}", implementation.summary))
                .await;
        }

        loop {
            let gates = self.station.run_gates(&workspace).await?;
            self.test_summary = Some(gates.summary());

            if !gates.passed {
                self.station
                    .handoff
                    .push(format!("Quality gates falharam: {}", gates.summary()));
                if self.corrections >= self.request.policy.max_corrections {
                    return self
                        .block(format!(
                            "Os quality gates continuam falhando após {} correções. {}",
                            self.corrections,
                            gates.summary()
                        ))
                        .await;
                }

                self.add_correction();
                let fix = self
                    .station
                    .run_agent(AgentRole::Fix, &workspace, Some(gates.summary()), &[])
                    .await?;
                if fix.status != AgentOutcomeStatus::Completed {
                    return self
                        .block(format!("A correção não foi concluída: {}", fix.summary))
                        .await;
                }
                continue;
            }

            let review = self.station.run_agent(AgentRole::Review, &workspace, None, &[]).await?;
            if review.status != AgentOutcomeStatus::Completed {
                return self
                    .block(format!("A revisão não foi concluída: {}", review.summary))
                    .await;
            }
            self.findings = review.findings.clone();

            let blocking: Vec<String> = review
                .findings
                .iter()
                .filter(|f| f.is_blocking())
                .map(ToString::to_string)
                .collect();
            if blocking.is_empty() {
                break;
            }

            let findings = blocking.join("\n");
            if self.corrections >= self.request.policy.max_corrections {
                return self
                    .block(format!(
                        "A revisão apontou {} problema(s) sem correção dentro do limite:\n{findings}",
                        blocking.len()
                    ))
                    .await;
            }

            self.add_correction();
            let fix = self
                .station
                .run_agent(AgentRole::Fix, &workspace, Some(findings), &[])
                .await?;
            if fix.status != AgentOutcomeStatus::Completed {
                return self
                    .block(format!(
                        "A correção dos apontamentos da revisão não foi concluída: {}",
                        fix.summary
                    ))
                    .await;
            }
        }

        self.station.stage("publishing", None);
        let step = self.station.begin_step(StepKind::Publish, None);
        let change = self
            .station
            .ctx
            .execute_activity(
                FactoryActivities::publish_change,
                PublishRequest {
                    run_id: self.request.run_id.clone(),
                    ticket: self.request.ticket.clone(),
                    workspace: workspace.clone(),
                    test_summary: self.test_summary.clone(),
                    corrections: self.corrections,
                    notes: self.station.handoff.clone(),
                },
                options(300, 3),
            )
            .await?;
        self.station.end_step(step, |s| {
            s.status = StepStatus::Completed;
            s.summary = change.url.clone();
        });
        self.station
            .ctx
            .state_mut(|s| s.progress.change_url = Some(change.url.clone()));

        self.station.stage("marking_ready_for_review", None);
        self.station
            .update_tracker(TrackerUpdate {
                task_id,
                status: Some(statuses.ready_for_review.clone()),
                add_tag: Some(statuses.ready_for_review_tag.clone()),
                remove_tags: vec![statuses.in_development_tag.clone(), statuses.blocked_tag.clone()],
                comment: format!(
                    "Pull request aberta para revisão: {}\nBranch: {} (base: {})\nCommit: {}\nTestes: {}\nCorreções usadas: {}",
                    change.url,
                    change.branch,
                    workspace.base_branch,
                    change.commit,
                    self.test_summary.clone().unwrap_or_default(),
                    self.corrections
                ),
                run_id: Some(self.request.run_id.clone()),
            })
            .await?;

        Ok(self.finish(
            TicketStatus::ReadyForReview,
            "Pronto para revisão".to_owned(),
            Some(change.url),
        ))
    }

    async fn block(&mut self, reason: String) -> WorkflowResult<TicketOutcome> {
        let statuses = self.request.policy.statuses.clone();

        self.station.stage("marking_blocked", None);
        self.station
            .update_tracker(TrackerUpdate {
                task_id: self.request.ticket.item.task_id.clone(),
                status: statuses.blocked.clone(),
                add_tag: Some(statuses.blocked_tag.clone()),
                remove_tags: vec![statuses.in_development_tag.clone()],
                comment: format!(
                    "Automação bloqueada na rodada {}.\nMotivo: {reason}\nHistórico:\n- {}",
                    self.request.run_id,
                    self.station.handoff.join("\n- ")
                ),
                run_id: Some(self.request.run_id.clone()),
            })
            .await?;

        Ok(self.finish(TicketStatus::Blocked, reason, None))
    }

    async fn fail(&mut self, error: String) -> TicketOutcome {
        let statuses = self.request.policy.statuses.clone();
        let stage = self.station.current_stage();
        let reason = format!("Falha de infraestrutura na etapa {stage}: {error}");

        let _ = self
            .station
            .update_tracker(TrackerUpdate {
                task_id: self.request.ticket.item.task_id.clone(),
                status: statuses.blocked.clone(),
                add_tag: Some(statuses.blocked_tag.clone()),
                remove_tags: vec![statuses.in_development_tag.clone()],
                comment: format!(
                    "Automação interrompida na rodada {}.\nMotivo: {reason}",
                    self.request.run_id
                ),
                run_id: Some(self.request.run_id.clone()),
            })
            .await;

        self.finish(TicketStatus::Failed, reason, None)
    }

    fn finish(&mut self, status: TicketStatus, summary: String, change_url: Option<String>) -> TicketOutcome {
        self.station.close(status);

        let item = &self.request.ticket.item;
        let workspace = self.workspace.as_ref();
        TicketOutcome {
            task_id: item.task_id.clone(),
            display_id: item.display_id().to_owned(),
            name: item.name.clone(),
            url: item.url.clone(),
            status,
            summary,
            change_url,
            test_summary: self.test_summary.clone(),
            corrections_used: self.corrections,
            cooldowns: self.station.cooldowns.clone(),
            branch: workspace.map(|w| w.branch.clone()),
            base_branch: workspace
                .map(|w| w.base_branch.clone())
                .or_else(|| self.request.base_branch.clone()),
            steps: self.station.steps.clone(),
            findings: self.findings.clone(),
            started_at: self.started_at,
            finished_at: self.station.now(),
            ticket: Some(self.request.ticket.clone()),
        }
    }

    fn add_correction(&mut self) {
        self.corrections += 1;
        let corrections = self.corrections;
        self.station.ctx.state_mut(|s| s.progress.corrections = corrections);
    }
}

pub(crate) fn options(timeout_secs: u64, attempts: u32) -> ActivityOptions {
    ActivityOptions::with_start_to_close_timeout(Duration::from_secs(timeout_secs))
        .heartbeat_timeout(HEARTBEAT_INTERVAL * 4)
        .retry_policy(
            RetryPolicy::builder()
                .initial_interval(Duration::from_secs(5))
                .maximum_attempts(attempts)
                .build(),
        )
        .build()
}

pub(crate) fn epoch_secs(time: Option<SystemTime>) -> u64 {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or_default()
}
