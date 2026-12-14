use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::{WorkflowContext, WorkflowContextView, WorkflowResult, WorkflowTermination};

use crate::support::factory::{
    AgentOutcomeStatus, AgentRole, CommentsOutcome, CommentsRequest, Cooldowns, PushRequest, ReplyAction, ReplyRequest,
    ReviewThread, StepKind, StepStatus, ThreadReply, TicketProgress, TicketStatus, TrackerUpdate, WorkspaceRequest,
};
use crate::workflows::FactoryActivities;
use crate::workflows::night_run::ticket_workflow_id;
use crate::workflows::station::{Station, Tracked};
use crate::workflows::ticket::{epoch_secs, options};

pub fn comments_workflow_id(run_id: &str, task_id: &str) -> String {
    format!("{}-comments", ticket_workflow_id(run_id, task_id))
}

/// Answers the review threads someone picked on a pull request the factory opened: an agent fixes what
/// it agrees with, the gates run again, the fix goes up as a new signed commit, and each thread gets a
/// reply. Only the threads the agent fixed are resolved; the person decides on the rest.
#[workflow]
#[derive(Default)]
pub struct CommentsWorkflow {
    progress: TicketProgress,
}

impl Tracked for CommentsWorkflow {
    fn progress(&self) -> &TicketProgress {
        &self.progress
    }

    fn progress_mut(&mut self) -> &mut TicketProgress {
        &mut self.progress
    }
}

#[workflow_methods]
impl CommentsWorkflow {
    #[run(name = "CommentsWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>, request: CommentsRequest) -> WorkflowResult<CommentsOutcome> {
        let mut round = CommentsRun::new(ctx.clone(), request);

        match round.address().await {
            Ok(outcome) => Ok(outcome),
            Err(WorkflowTermination::Failed(error)) => Ok(round.fail(error.to_string()).await),
            Err(other) => Err(other),
        }
    }

    #[query]
    pub fn progress(&self, _ctx: &WorkflowContextView) -> TicketProgress {
        self.progress.clone()
    }
}

struct CommentsRun {
    station: Station<CommentsWorkflow>,
    request: CommentsRequest,
    corrections: u32,
    test_summary: Option<String>,
    commit: Option<String>,
    replies: Vec<ThreadReply>,
    started_at: u64,
}

impl CommentsRun {
    fn new(ctx: WorkflowContext<CommentsWorkflow>, request: CommentsRequest) -> Self {
        let started_at = epoch_secs(ctx.workflow_time());
        let item = &request.ticket.item;
        let progress = TicketProgress {
            task_id: item.task_id.clone(),
            display_id: item.display_id().to_owned(),
            name: item.name.clone(),
            status: Some(TicketStatus::InProgress),
            stage: "starting".to_owned(),
            change_url: Some(request.pr_url.clone()),
            started_at,
            ..Default::default()
        };
        ctx.state_mut(|s| s.progress = progress);

        let mut station = Station::new(
            ctx,
            request.run_id.clone(),
            request.ticket.clone(),
            request.policy.clone(),
            Cooldowns::new(),
        );
        station.round = Some(request.round.clone());
        Self {
            station,
            request,
            corrections: 0,
            test_summary: None,
            commit: None,
            replies: Vec::new(),
            started_at,
        }
    }

    async fn address(&mut self) -> WorkflowResult<CommentsOutcome> {
        self.station.stage("syncing_workspace", None);
        let workspace = self
            .station
            .ctx
            .execute_activity(
                FactoryActivities::sync_review,
                WorkspaceRequest {
                    run_id: self.request.run_id.clone(),
                    ticket: self.request.ticket.clone(),
                    base_branch: Some(self.request.base_branch.clone()),
                },
                options(600, 3),
            )
            .await?;

        let threads = self.request.threads.clone();
        let answer = self
            .station
            .run_agent(AgentRole::AddressComments, &workspace, None, &threads)
            .await?;
        if answer.status != AgentOutcomeStatus::Completed {
            return self
                .block(format!(
                    "O agente não concluiu o tratamento dos comentários: {}",
                    answer.summary
                ))
                .await;
        }
        let replies = complete_replies(&threads, answer.replies);
        let fixed = replies.iter().any(|r| r.action == ReplyAction::Fixed);

        loop {
            let gates = self.station.run_gates(&workspace).await?;
            self.test_summary = Some(gates.summary());
            if gates.passed {
                break;
            }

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

            self.corrections += 1;
            let corrections = self.corrections;
            self.station.ctx.state_mut(|s| s.progress.corrections = corrections);
            let fix = self
                .station
                .run_agent(AgentRole::Fix, &workspace, Some(gates.summary()), &[])
                .await?;
            if fix.status != AgentOutcomeStatus::Completed {
                return self
                    .block(format!("A correção não foi concluída: {}", fix.summary))
                    .await;
            }
        }

        self.station.stage("pushing", None);
        let step = self.station.begin_step(StepKind::Publish, None);
        let commit = self
            .station
            .ctx
            .execute_activity(
                FactoryActivities::push_review,
                PushRequest {
                    run_id: self.request.run_id.clone(),
                    round: self.request.round.clone(),
                    ticket: self.request.ticket.clone(),
                    workspace: workspace.clone(),
                },
                options(300, 3),
            )
            .await?;
        self.station.end_step(step, |s| {
            s.status = StepStatus::Completed;
            s.summary = match &commit {
                Some(sha) => format!("Commit {sha} enviado para {}", workspace.branch),
                None if fixed => "Nenhuma mudança no código: os ajustes já estavam na branch".to_owned(),
                None => "Nenhuma mudança no código".to_owned(),
            };
        });
        self.commit = commit;

        self.station.stage("replying", None);
        let step = self.station.begin_step(StepKind::Reply, None);
        for reply in &replies {
            self.station
                .ctx
                .execute_activity(
                    FactoryActivities::reply_review,
                    ReplyRequest {
                        run_id: self.request.run_id.clone(),
                        round: self.request.round.clone(),
                        task_id: self.station.task_id(),
                        pr_url: self.request.pr_url.clone(),
                        thread_id: reply.thread_id.clone(),
                        body: reply_body(reply, self.commit.as_deref()),
                        resolve: reply.action == ReplyAction::Fixed,
                    },
                    options(120, 5),
                )
                .await?;
        }
        let summary = tally(&replies);
        self.station.end_step(step, |s| {
            s.status = StepStatus::Completed;
            s.summary = summary.clone();
        });
        self.replies = replies;

        self.station.stage("commenting_ticket", None);
        self.station
            .update_tracker(TrackerUpdate {
                task_id: self.station.task_id(),
                comment: format!(
                    "Automação tratou comentários da revisão de {} (rodada {}).\n{summary}\nCommit: {}\nTestes: {}",
                    self.request.pr_url,
                    self.request.round,
                    self.commit.as_deref().unwrap_or("nenhum"),
                    self.test_summary.clone().unwrap_or_default()
                ),
                run_id: Some(self.request.run_id.clone()),
                ..Default::default()
            })
            .await?;

        Ok(self.finish(TicketStatus::ReadyForReview, summary))
    }

    async fn block(&mut self, reason: String) -> WorkflowResult<CommentsOutcome> {
        self.station.stage("commenting_ticket", None);
        self.station
            .update_tracker(TrackerUpdate {
                task_id: self.station.task_id(),
                comment: format!(
                    "Automação não concluiu os comentários da revisão de {} (rodada {}). Nenhuma thread foi respondida.\nMotivo: {reason}\nHistórico:\n- {}",
                    self.request.pr_url,
                    self.request.round,
                    self.station.handoff.join("\n- ")
                ),
                run_id: Some(self.request.run_id.clone()),
                ..Default::default()
            })
            .await?;

        Ok(self.finish(TicketStatus::Blocked, reason))
    }

    async fn fail(&mut self, error: String) -> CommentsOutcome {
        let reason = format!(
            "Falha de infraestrutura na etapa {}: {error}",
            self.station.current_stage()
        );
        let _ = self
            .station
            .update_tracker(TrackerUpdate {
                task_id: self.station.task_id(),
                comment: format!(
                    "Automação interrompida nos comentários da revisão de {} (rodada {}).\nMotivo: {reason}",
                    self.request.pr_url, self.request.round
                ),
                run_id: Some(self.request.run_id.clone()),
                ..Default::default()
            })
            .await;

        self.finish(TicketStatus::Failed, reason)
    }

    fn finish(&mut self, status: TicketStatus, summary: String) -> CommentsOutcome {
        self.station.close(status);
        CommentsOutcome {
            run_id: self.request.run_id.clone(),
            round: self.request.round.clone(),
            task_id: self.station.task_id(),
            pr_url: self.request.pr_url.clone(),
            status,
            summary,
            commit: self.commit.clone(),
            replies: self.replies.clone(),
            test_summary: self.test_summary.clone(),
            corrections_used: self.corrections,
            steps: self.station.steps.clone(),
            started_at: self.started_at,
            finished_at: self.station.now(),
        }
    }
}

/// One reply per picked thread, in the order they were picked. A thread the agent left out gets an
/// answer saying so and stays open.
pub fn complete_replies(threads: &[ReviewThread], answered: Vec<ThreadReply>) -> Vec<ThreadReply> {
    threads
        .iter()
        .map(|thread| {
            answered
                .iter()
                .find(|r| r.thread_id == thread.id)
                .cloned()
                .unwrap_or_else(|| ThreadReply {
                    thread_id: thread.id.clone(),
                    action: ReplyAction::Declined,
                    reply: "Não consegui tratar este comentário nesta rodada; deixo a thread aberta.".to_owned(),
                })
        })
        .collect()
}

pub fn reply_body(reply: &ThreadReply, commit: Option<&str>) -> String {
    let mut body = reply.reply.trim().to_owned();
    if reply.action == ReplyAction::Fixed
        && let Some(commit) = commit
    {
        body.push_str(&format!("\n\nCorrigido em {commit}."));
    }
    body.push_str("\n\n_Resposta da automação._");
    body
}

fn tally(replies: &[ThreadReply]) -> String {
    let fixed = replies.iter().filter(|r| r.action == ReplyAction::Fixed).count();
    format!(
        "{fixed} comentário(s) corrigido(s) e resolvido(s), {} respondido(s) sem mudança.",
        replies.len() - fixed
    )
}
