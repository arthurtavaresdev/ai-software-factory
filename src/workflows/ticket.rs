use std::time::{Duration, SystemTime, UNIX_EPOCH};

use temporalio_client::RetryPolicy;
use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::{ActivityOptions, WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination};

use crate::support::factory::{
    AgentOutcome, AgentOutcomeStatus, AgentRequest, AgentRole, Cooldowns, GateRequest, PublishRequest, ReviewFinding,
    StepKind, StepStatus, TicketOutcome, TicketProgress, TicketRequest, TicketStatus, TicketStep, TrackerUpdate,
    Workspace, WorkspaceRequest,
};
use crate::workflows::FactoryActivities;
use crate::workflows::activities::HEARTBEAT_INTERVAL;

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
    ctx: WorkflowContext<TicketWorkflow>,
    request: TicketRequest,
    handoff: Vec<String>,
    cooldowns: Cooldowns,
    corrections: u32,
    test_summary: Option<String>,
    workspace: Option<Workspace>,
    steps: Vec<TicketStep>,
    findings: Vec<ReviewFinding>,
    started_at: u64,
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
            ctx,
            cooldowns: request.cooldowns.clone(),
            request,
            handoff: Vec::new(),
            corrections: 0,
            test_summary: None,
            workspace: None,
            steps: Vec::new(),
            findings: Vec::new(),
            started_at,
        }
    }

    async fn develop(&mut self) -> WorkflowResult<TicketOutcome> {
        let statuses = self.request.policy.statuses.clone();
        let task_id = self.request.ticket.item.task_id.clone();

        self.stage("marking_in_development", None);
        self.update_tracker(TrackerUpdate {
            task_id: task_id.clone(),
            status: Some(statuses.in_development.clone()),
            add_tag: Some(statuses.in_development_tag.clone()),
            remove_tags: vec![statuses.ready_for_review_tag.clone(), statuses.blocked_tag.clone()],
            comment: format!("Automação iniciou o desenvolvimento na rodada {}.", self.request.run_id),
            run_id: Some(self.request.run_id.clone()),
        })
        .await?;

        self.stage("preparing_workspace", None);
        let workspace = self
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

        let implementation = self.run_agent(AgentRole::Implement, &workspace, None).await?;
        if implementation.status != AgentOutcomeStatus::Completed {
            return self
                .block(format!("A implementação não foi concluída: {}", implementation.summary))
                .await;
        }

        loop {
            self.stage("quality_gates", None);
            let step = self.begin_step(StepKind::QualityGates, None);
            let gates = self
                .ctx
                .execute_activity(
                    FactoryActivities::run_quality_gates,
                    GateRequest {
                        task_id: task_id.clone(),
                        workspace: workspace.clone(),
                        run_id: Some(self.request.run_id.clone()),
                    },
                    options(1800, 2),
                )
                .await?;
            self.test_summary = Some(gates.summary());
            self.end_step(step, |s| {
                s.status = if gates.passed {
                    StepStatus::Completed
                } else {
                    StepStatus::Failed
                };
                s.summary = gates.summary();
            });

            if !gates.passed {
                self.handoff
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
                    .run_agent(AgentRole::Fix, &workspace, Some(gates.summary()))
                    .await?;
                if fix.status != AgentOutcomeStatus::Completed {
                    return self
                        .block(format!("A correção não foi concluída: {}", fix.summary))
                        .await;
                }
                continue;
            }

            let review = self.run_agent(AgentRole::Review, &workspace, None).await?;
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
            let fix = self.run_agent(AgentRole::Fix, &workspace, Some(findings)).await?;
            if fix.status != AgentOutcomeStatus::Completed {
                return self
                    .block(format!(
                        "A correção dos apontamentos da revisão não foi concluída: {}",
                        fix.summary
                    ))
                    .await;
            }
        }

        self.stage("publishing", None);
        let step = self.begin_step(StepKind::Publish, None);
        let change = self
            .ctx
            .execute_activity(
                FactoryActivities::publish_change,
                PublishRequest {
                    run_id: self.request.run_id.clone(),
                    ticket: self.request.ticket.clone(),
                    workspace: workspace.clone(),
                    test_summary: self.test_summary.clone(),
                    corrections: self.corrections,
                    notes: self.handoff.clone(),
                },
                options(300, 3),
            )
            .await?;
        self.end_step(step, |s| {
            s.status = StepStatus::Completed;
            s.summary = change.url.clone();
        });
        self.ctx.state_mut(|s| s.progress.change_url = Some(change.url.clone()));

        self.stage("marking_ready_for_review", None);
        self.update_tracker(TrackerUpdate {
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

    async fn run_agent(
        &mut self,
        role: AgentRole,
        workspace: &Workspace,
        diagnostics: Option<String>,
    ) -> WorkflowResult<AgentOutcome> {
        let policy = self.request.policy.clone();
        let mut waits = 0;

        loop {
            for profile in &policy.agent_profiles {
                let now = self.now();
                if self.cooldowns.get(&profile.name).is_some_and(|until| *until > now) {
                    continue;
                }

                self.stage(&format!("{role:?}").to_lowercase(), Some(profile.name.clone()));
                let step = self.begin_step(role.into(), Some(profile.name.clone()));
                let outcome = self
                    .ctx
                    .execute_activity(
                        FactoryActivities::execute_agent,
                        AgentRequest {
                            run_id: self.request.run_id.clone(),
                            task_id: self.request.ticket.item.task_id.clone(),
                            profile: profile.clone(),
                            role,
                            workspace: workspace.clone(),
                            ticket: self.request.ticket.clone(),
                            handoff: self.handoff.clone(),
                            diagnostics: diagnostics.clone(),
                            step,
                        },
                        options(3600, 2),
                    )
                    .await?;
                self.end_step(step, |s| {
                    s.status = outcome.status.into();
                    s.summary = outcome.summary.clone();
                    s.findings = outcome.findings.clone();
                    s.transcript = outcome.transcript.clone();
                    s.usage = outcome.usage.clone();
                });

                if outcome.status != AgentOutcomeStatus::RateLimited {
                    self.handoff
                        .push(format!("{role:?} por {}: {}", profile.name, outcome.summary));
                    return Ok(outcome);
                }

                let cooldown = outcome.retry_after_secs.unwrap_or(policy.rate_limit_cooldown_secs);
                self.cooldowns.insert(profile.name.clone(), now + cooldown);
                self.handoff.push(format!(
                    "{} atingiu o limite de uso durante {role:?}: {}",
                    profile.name, outcome.summary
                ));
            }

            if waits >= policy.max_rate_limit_waits {
                return Ok(AgentOutcome {
                    status: AgentOutcomeStatus::Failed,
                    summary: "Todos os perfis de agente atingiram o limite de uso".to_owned(),
                    ..Default::default()
                });
            }

            waits += 1;
            let next = self.cooldowns.values().copied().min().unwrap_or_default();
            let delay = next.saturating_sub(self.now()).max(1);
            self.stage(&format!("waiting_rate_limit_{delay}s"), None);
            self.ctx.timer(Duration::from_secs(delay)).await;
        }
    }

    async fn block(&mut self, reason: String) -> WorkflowResult<TicketOutcome> {
        let statuses = self.request.policy.statuses.clone();

        self.stage("marking_blocked", None);
        self.update_tracker(TrackerUpdate {
            task_id: self.request.ticket.item.task_id.clone(),
            status: statuses.blocked.clone(),
            add_tag: Some(statuses.blocked_tag.clone()),
            remove_tags: vec![statuses.in_development_tag.clone()],
            comment: format!(
                "Automação bloqueada na rodada {}.\nMotivo: {reason}\nHistórico:\n- {}",
                self.request.run_id,
                self.handoff.join("\n- ")
            ),
            run_id: Some(self.request.run_id.clone()),
        })
        .await?;

        Ok(self.finish(TicketStatus::Blocked, reason, None))
    }

    async fn fail(&mut self, error: String) -> TicketOutcome {
        let statuses = self.request.policy.statuses.clone();
        let stage = self.ctx.state(|s| s.progress.stage.clone());
        let reason = format!("Falha de infraestrutura na etapa {stage}: {error}");

        let _ = self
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

    async fn update_tracker(&self, update: TrackerUpdate) -> WorkflowResult<()> {
        self.ctx
            .execute_activity(FactoryActivities::update_tracker, update, options(120, 5))
            .await?;
        Ok(())
    }

    fn finish(&mut self, status: TicketStatus, summary: String, change_url: Option<String>) -> TicketOutcome {
        let now = self.now();
        for step in self.steps.iter_mut().filter(|s| s.status == StepStatus::Running) {
            step.status = StepStatus::Failed;
            step.finished_at = Some(now);
        }
        let steps = self.steps.clone();
        self.ctx.state_mut(|s| {
            s.progress.steps = steps;
            s.progress.status = Some(status);
            s.progress.stage = "done".to_owned();
            s.progress.agent = None;
        });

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
            cooldowns: self.cooldowns.clone(),
            branch: workspace.map(|w| w.branch.clone()),
            base_branch: workspace
                .map(|w| w.base_branch.clone())
                .or_else(|| self.request.base_branch.clone()),
            steps: self.steps.clone(),
            findings: self.findings.clone(),
            started_at: self.started_at,
            finished_at: now,
        }
    }

    fn begin_step(&mut self, kind: StepKind, profile: Option<String>) -> u32 {
        let index = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        self.steps.push(TicketStep {
            index,
            kind,
            profile,
            status: StepStatus::Running,
            summary: String::new(),
            findings: Vec::new(),
            transcript: None,
            usage: None,
            started_at: self.now(),
            finished_at: None,
        });
        self.publish_steps();
        index
    }

    fn end_step(&mut self, index: u32, update: impl FnOnce(&mut TicketStep)) {
        let now = self.now();
        if let Some(step) = self.steps.get_mut(index as usize) {
            update(step);
            step.finished_at = Some(now);
        }
        self.publish_steps();
    }

    fn publish_steps(&self) {
        let steps = self.steps.clone();
        self.ctx.state_mut(|s| s.progress.steps = steps);
    }

    fn add_correction(&mut self) {
        self.corrections += 1;
        let corrections = self.corrections;
        self.ctx.state_mut(|s| s.progress.corrections = corrections);
    }

    fn stage(&self, stage: &str, agent: Option<String>) {
        self.ctx.state_mut(|s| {
            s.progress.stage = stage.to_owned();
            s.progress.agent = agent;
        });
    }

    fn now(&self) -> u64 {
        epoch_secs(self.ctx.workflow_time())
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
