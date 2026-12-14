use std::time::Duration;

use temporalio_sdk::{WorkflowContext, WorkflowResult};

use crate::support::factory::{
    AgentOutcome, AgentOutcomeStatus, AgentRequest, AgentRole, Cooldowns, GateReport, GateRequest, ReviewThread,
    RunPolicy, StepKind, StepStatus, TicketContext, TicketProgress, TicketStep, TrackerUpdate, Workspace,
};
use crate::workflows::FactoryActivities;
use crate::workflows::ticket::{epoch_secs, options};

/// A workflow whose progress query shows a ticket's stage and steps.
pub(crate) trait Tracked: 'static {
    fn progress(&self) -> &TicketProgress;
    fn progress_mut(&mut self) -> &mut TicketProgress;
}

/// What the ticket and comments workflows share: the steps they record, the handoff between agents and
/// the agent rotation over the profiles of the policy, with cooldowns and durable waits.
pub(crate) struct Station<W> {
    pub ctx: WorkflowContext<W>,
    pub run_id: String,
    pub ticket: TicketContext,
    pub policy: RunPolicy,
    pub round: Option<String>,
    pub handoff: Vec<String>,
    pub cooldowns: Cooldowns,
    pub steps: Vec<TicketStep>,
}

impl<W: Tracked> Station<W> {
    pub fn new(
        ctx: WorkflowContext<W>,
        run_id: String,
        ticket: TicketContext,
        policy: RunPolicy,
        cooldowns: Cooldowns,
    ) -> Self {
        Self {
            ctx,
            run_id,
            ticket,
            policy,
            round: None,
            handoff: Vec::new(),
            cooldowns,
            steps: Vec::new(),
        }
    }

    pub fn task_id(&self) -> String {
        self.ticket.item.task_id.clone()
    }

    pub async fn run_agent(
        &mut self,
        role: AgentRole,
        workspace: &Workspace,
        diagnostics: Option<String>,
        threads: &[ReviewThread],
    ) -> WorkflowResult<AgentOutcome> {
        let policy = self.policy.clone();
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
                            run_id: self.run_id.clone(),
                            task_id: self.task_id(),
                            profile: profile.clone(),
                            role,
                            workspace: workspace.clone(),
                            ticket: self.ticket.clone(),
                            handoff: self.handoff.clone(),
                            diagnostics: diagnostics.clone(),
                            step,
                            threads: threads.to_vec(),
                            round: self.round.clone(),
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

    pub async fn run_gates(&mut self, workspace: &Workspace) -> WorkflowResult<GateReport> {
        self.stage("quality_gates", None);
        let step = self.begin_step(StepKind::QualityGates, None);
        let gates = self
            .ctx
            .execute_activity(
                FactoryActivities::run_quality_gates,
                GateRequest {
                    task_id: self.task_id(),
                    workspace: workspace.clone(),
                    run_id: Some(self.run_id.clone()),
                },
                options(1800, 2),
            )
            .await?;
        self.end_step(step, |s| {
            s.status = if gates.passed {
                StepStatus::Completed
            } else {
                StepStatus::Failed
            };
            s.summary = gates.summary();
        });
        Ok(gates)
    }

    pub async fn update_tracker(&self, update: TrackerUpdate) -> WorkflowResult<()> {
        self.ctx
            .execute_activity(FactoryActivities::update_tracker, update, options(120, 5))
            .await?;
        Ok(())
    }

    /// Marks the steps still running as failed and publishes the final state of the progress.
    pub fn close(&mut self, status: crate::support::factory::TicketStatus) {
        let now = self.now();
        for step in self.steps.iter_mut().filter(|s| s.status == StepStatus::Running) {
            step.status = StepStatus::Failed;
            step.finished_at = Some(now);
        }
        let steps = self.steps.clone();
        self.ctx.state_mut(|s| {
            let progress = s.progress_mut();
            progress.steps = steps;
            progress.status = Some(status);
            progress.stage = "done".to_owned();
            progress.agent = None;
        });
    }

    pub fn begin_step(&mut self, kind: StepKind, profile: Option<String>) -> u32 {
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

    pub fn end_step(&mut self, index: u32, update: impl FnOnce(&mut TicketStep)) {
        let now = self.now();
        if let Some(step) = self.steps.get_mut(index as usize) {
            update(step);
            step.finished_at = Some(now);
        }
        self.publish_steps();
    }

    fn publish_steps(&self) {
        let steps = self.steps.clone();
        self.ctx.state_mut(|s| s.progress_mut().steps = steps);
    }

    pub fn stage(&self, stage: &str, agent: Option<String>) {
        self.ctx.state_mut(|s| {
            let progress = s.progress_mut();
            progress.stage = stage.to_owned();
            progress.agent = agent;
        });
    }

    pub fn current_stage(&self) -> String {
        self.ctx.state(|s| s.progress().stage.clone())
    }

    pub fn now(&self) -> u64 {
        epoch_secs(self.ctx.workflow_time())
    }
}
