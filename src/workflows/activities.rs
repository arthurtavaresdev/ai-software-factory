use std::sync::Arc;

use laravel::context::Context;
use temporalio_macros::activities;
use temporalio_sdk::activities::{ActivityContext, ActivityError};

use tracing::Instrument;

use crate::services::ports::{
    AgentRunner, ChangePublisher, PullRequestReviews, QualityGates, ReportWriter, WorkTracker, Workspaces,
};
use crate::services::telemetry::{self, Traced};
use crate::support::factory::{
    AgentOutcome, AgentRequest, GateReport, GateRequest, PublishRequest, PublishedChange, PushRequest, ReplyRequest,
    RunReport, TrackerUpdate, WorkItem, Workspace, WorkspaceRequest,
};

pub const HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

pub struct FactoryActivities {
    pub tracker: Arc<dyn WorkTracker>,
    pub workspaces: Arc<dyn Workspaces>,
    pub agents: Arc<dyn AgentRunner>,
    pub gates: Arc<dyn QualityGates>,
    pub publisher: Arc<dyn ChangePublisher>,
    pub reports: Arc<dyn ReportWriter>,
    pub reviews: Arc<dyn PullRequestReviews>,
    pub context: Option<Context>,
}

#[activities]
impl FactoryActivities {
    #[activity(name = "tracker.load_backlog")]
    pub async fn load_backlog(
        self: Arc<Self>,
        ctx: ActivityContext,
        task_refs: Vec<String>,
    ) -> Result<Vec<WorkItem>, ActivityError> {
        self.within(&ctx, telemetry::backlog_span(), self.tracker.load_backlog(task_refs))
            .await
    }

    #[activity(name = "tracker.update")]
    pub async fn update_tracker(
        self: Arc<Self>,
        ctx: ActivityContext,
        update: TrackerUpdate,
    ) -> Result<(), ActivityError> {
        self.within(&ctx, telemetry::tracker_span(&update), self.tracker.update(update))
            .await
    }

    #[activity(name = "workspace.prepare")]
    pub async fn prepare_workspace(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: WorkspaceRequest,
    ) -> Result<Workspace, ActivityError> {
        self.within(
            &ctx,
            telemetry::workspace_span(&request),
            self.workspaces.prepare(request),
        )
        .await
    }

    #[activity(name = "agent.execute")]
    pub async fn execute_agent(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: AgentRequest,
    ) -> Result<AgentOutcome, ActivityError> {
        self.within(&ctx, telemetry::agent_span(&request), self.agents.execute(request))
            .await
    }

    #[activity(name = "quality_gates.run")]
    pub async fn run_quality_gates(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: GateRequest,
    ) -> Result<GateReport, ActivityError> {
        self.within(&ctx, telemetry::gates_span(&request), self.gates.run(request))
            .await
    }

    #[activity(name = "change.publish")]
    pub async fn publish_change(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: PublishRequest,
    ) -> Result<PublishedChange, ActivityError> {
        self.within(&ctx, telemetry::publish_span(&request), self.publisher.publish(request))
            .await
    }

    #[activity(name = "review.sync")]
    pub async fn sync_review(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: WorkspaceRequest,
    ) -> Result<Workspace, ActivityError> {
        self.within(&ctx, telemetry::review_sync_span(&request), self.reviews.sync(request))
            .await
    }

    #[activity(name = "review.push")]
    pub async fn push_review(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: PushRequest,
    ) -> Result<Option<String>, ActivityError> {
        self.within(&ctx, telemetry::review_push_span(&request), self.reviews.push(request))
            .await
    }

    #[activity(name = "review.reply")]
    pub async fn reply_review(
        self: Arc<Self>,
        ctx: ActivityContext,
        request: ReplyRequest,
    ) -> Result<(), ActivityError> {
        self.within(
            &ctx,
            telemetry::review_reply_span(&request),
            self.reviews.reply(request),
        )
        .await
    }

    #[activity(name = "report.write")]
    pub async fn write_report(
        self: Arc<Self>,
        ctx: ActivityContext,
        report: RunReport,
    ) -> Result<String, ActivityError> {
        self.within(&ctx, telemetry::report_span(&report), self.reports.write(report))
            .await
    }
}

impl FactoryActivities {
    /// Heartbeats while the work runs so a cancelled run reaches the worker, then drops the work: dropping
    /// a running `Process` kills it, which takes the sandboxed agent or test run down with it. The work
    /// runs inside `span`, which records the attempt and what the result says about the stage.
    async fn within<T, E, F>(&self, ctx: &ActivityContext, span: tracing::Span, future: F) -> Result<T, ActivityError>
    where
        F: Future<Output = Result<T, E>>,
        ActivityError: From<E>,
        T: Traced,
    {
        span.record("factory.attempt", i64::from(ctx.info().attempt));
        let work = async {
            match &self.context {
                Some(context) => context.clone().scope(future).await,
                None => future.await,
            }
        }
        .instrument(span.clone());
        tokio::pin!(work);
        let mut beat = tokio::time::interval(HEARTBEAT_INTERVAL);
        loop {
            tokio::select! {
                result = &mut work => {
                    match &result {
                        Ok(value) => value.record(&span),
                        Err(_) => telemetry::fail(&span, "a activity falhou; o erro completo está no log do worker"),
                    }
                    return Ok(result?);
                }
                () = ctx.cancelled() => {
                    telemetry::fail(&span, "a activity foi cancelada");
                    return Err(ActivityError::cancelled());
                }
                _ = beat.tick() => {
                    let _ = ctx.record_heartbeat(()).await;
                }
            }
        }
    }
}
