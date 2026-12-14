use std::collections::BTreeMap;

use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::{ChildWorkflowOptions, WorkflowContext, WorkflowContextView, WorkflowResult};

use crate::support::factory::{
    Cooldowns, PlanDecision, PlannedItem, RunProgress, RunReport, RunRequest, RunResult, TicketContext, TicketOutcome,
    TicketProgress, TicketRequest, TicketStatus,
};
use crate::workflows::planning::{self, matches};
use crate::workflows::ticket::{epoch_secs, options};
use crate::workflows::{FactoryActivities, TicketWorkflow};

#[workflow]
#[derive(Default)]
pub struct NightRunWorkflow {
    progress: RunProgress,
}

pub fn ticket_workflow_id(run_id: &str, task_id: &str) -> String {
    format!("{run_id}-ticket-{task_id}")
}

#[workflow_methods]
impl NightRunWorkflow {
    #[run(name = "NightRunWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>, request: RunRequest) -> WorkflowResult<RunResult> {
        let started_at = epoch_secs(ctx.workflow_time());
        let run_id = request.run_id.clone();
        ctx.state_mut(|s| {
            s.progress.run_id = run_id.clone();
            s.progress.stage = "loading_backlog".to_owned();
            s.progress.started_at = started_at;
        });

        let backlog = ctx
            .execute_activity(
                FactoryActivities::load_backlog,
                request.task_refs.clone(),
                options(120, 5),
            )
            .await?;

        let plan = if request.stacked {
            planning::plan_stack(&backlog, &request.policy.statuses, &request.repositories)
        } else {
            planning::plan(&backlog, &request.policy.statuses, &request.repositories)
        };
        ctx.state_mut(|s| {
            s.progress.stage = "executing".to_owned();
            s.progress.tickets = with_decision(&plan, PlanDecision::Ready)
                .iter()
                .map(|p| queued(&p.ticket))
                .collect();
        });

        let mut night = NightRun {
            ctx: ctx.clone(),
            request,
            cooldowns: Cooldowns::new(),
            outcomes: Vec::new(),
            stopped: Vec::new(),
        };
        if night.request.stacked {
            night.run_stack(&plan).await;
        } else {
            for planned in with_decision(&plan, PlanDecision::Ready) {
                night.run_ticket(planned.ticket, None).await;
            }
        }

        ctx.state_mut(|s| s.progress.stage = "writing_report".to_owned());
        let mut waiting = with_decision(&plan, PlanDecision::WaitingDependencies);
        waiting.extend(night.stopped);
        let report = RunReport {
            run_id: run_id.clone(),
            started_at,
            finished_at: epoch_secs(ctx.workflow_time()),
            outcomes: night.outcomes,
            waiting,
            blocked: with_decision(&plan, PlanDecision::Blocked),
        };
        let report_path = ctx
            .execute_activity(FactoryActivities::write_report, report.clone(), options(60, 3))
            .await?;

        ctx.state_mut(|s| s.progress.stage = "completed".to_owned());
        Ok(RunResult { report, report_path })
    }

    #[query]
    pub fn progress(&self, _ctx: &WorkflowContextView) -> RunProgress {
        self.progress.clone()
    }
}

struct NightRun {
    ctx: WorkflowContext<NightRunWorkflow>,
    request: RunRequest,
    cooldowns: Cooldowns,
    outcomes: Vec<TicketOutcome>,
    stopped: Vec<PlannedItem>,
}

impl NightRun {
    /// Walks the leaves in order, starting each branch from the previous one of the same repository. The
    /// first ticket of a repository that does not reach review stops that repository's sequence, because
    /// everything above it there would be built on missing work. Other repositories go on.
    async fn run_stack(&mut self, plan: &[PlannedItem]) {
        let statuses = self.request.policy.statuses.clone();
        let mut bases: BTreeMap<String, String> = BTreeMap::new();
        let mut halts: BTreeMap<String, String> = BTreeMap::new();

        for planned in plan {
            let item = &planned.ticket.item;
            let repository = planned
                .ticket
                .repository_in(&self.request.repositories)
                .unwrap_or_default();

            if let Some(reason) = halts.get(&repository) {
                if planned.decision == PlanDecision::Ready {
                    self.mark(&item.task_id, TicketStatus::Pending, "stack_stopped");
                    self.stopped.push(PlannedItem {
                        ticket: planned.ticket.clone(),
                        decision: PlanDecision::WaitingDependencies,
                        reason: Some(reason.clone()),
                    });
                }
                continue;
            }

            match planned.decision {
                PlanDecision::AlreadyHandled if matches(&item.status, &statuses.done) => {}
                PlanDecision::AlreadyHandled
                    if matches(&item.status, std::slice::from_ref(&statuses.ready_for_review)) =>
                {
                    bases.insert(repository, item.branch_name());
                }
                PlanDecision::Ready => {
                    let base = bases.get(&repository).cloned();
                    let outcome = self.run_ticket(planned.ticket.clone(), base).await;
                    match (outcome.status, outcome.branch.clone()) {
                        (TicketStatus::ReadyForReview, Some(branch)) => {
                            bases.insert(repository, branch);
                        }
                        (TicketStatus::ReadyForReview, None) => {
                            bases.remove(&repository);
                        }
                        _ => {
                            halts.insert(
                                repository,
                                format!(
                                    "A sequência parou em {}: {}",
                                    item.display_id(),
                                    outcome.summary.lines().next().unwrap_or_default()
                                ),
                            );
                        }
                    }
                }
                _ => {
                    halts.insert(
                        repository,
                        format!(
                            "A sequência parou em {} ({})",
                            item.display_id(),
                            planned
                                .reason
                                .clone()
                                .unwrap_or_else(|| format!("status {}", item.status))
                        ),
                    );
                }
            }
        }
    }

    async fn run_ticket(&mut self, ticket: TicketContext, base_branch: Option<String>) -> TicketOutcome {
        let item = ticket.item.clone();
        let context = ticket.clone();
        self.mark(&item.task_id, TicketStatus::InProgress, "running");

        let child = TicketRequest {
            run_id: self.request.run_id.clone(),
            ticket,
            policy: self.request.policy.clone(),
            cooldowns: self.cooldowns.clone(),
            base_branch: base_branch.clone(),
        };
        let result = match self
            .ctx
            .start_child_workflow(
                TicketWorkflow::run,
                child,
                ChildWorkflowOptions::workflow_id(ticket_workflow_id(&self.request.run_id, &item.task_id)),
            )
            .await
        {
            Ok(started) => started.result().await.map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };

        let outcome = result.unwrap_or_else(|error| TicketOutcome {
            task_id: item.task_id.clone(),
            display_id: item.display_id().to_owned(),
            name: item.name.clone(),
            url: item.url.clone(),
            status: TicketStatus::Failed,
            summary: format!("O workflow do ticket falhou: {error}"),
            change_url: None,
            test_summary: None,
            corrections_used: 0,
            cooldowns: self.cooldowns.clone(),
            branch: None,
            base_branch,
            steps: Vec::new(),
            findings: Vec::new(),
            started_at: 0,
            finished_at: epoch_secs(self.ctx.workflow_time()),
            ticket: Some(context),
        });

        self.cooldowns = outcome.cooldowns.clone();
        let cooldowns = self.cooldowns.clone();
        self.ctx.state_mut(|s| s.progress.cooldowns = cooldowns);
        self.mark(&item.task_id, outcome.status, "done");
        self.outcomes.push(outcome.clone());
        outcome
    }

    fn mark(&self, task_id: &str, status: TicketStatus, stage: &str) {
        self.ctx.state_mut(|s| {
            if let Some(ticket) = s.progress.tickets.iter_mut().find(|t| t.task_id == task_id) {
                ticket.status = Some(status);
                ticket.stage = stage.to_owned();
            }
        });
    }
}

fn with_decision(plan: &[PlannedItem], decision: PlanDecision) -> Vec<PlannedItem> {
    plan.iter().filter(|p| p.decision == decision).cloned().collect()
}

fn queued(ticket: &TicketContext) -> TicketProgress {
    TicketProgress {
        task_id: ticket.item.task_id.clone(),
        display_id: ticket.item.display_id().to_owned(),
        name: ticket.item.name.clone(),
        status: Some(TicketStatus::Pending),
        stage: "queued".to_owned(),
        agent: None,
        ..Default::default()
    }
}
