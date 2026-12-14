use async_trait::async_trait;

use crate::support::factory::{
    AgentOutcome, AgentRequest, GateReport, GateRequest, PublishRequest, PublishedChange, PushRequest, ReplyRequest,
    ReviewThread, RunReport, TrackerUpdate, WorkItem, Workspace, WorkspaceRequest,
};

pub type PortResult<T> = anyhow::Result<T>;

#[async_trait]
pub trait WorkTracker: Send + Sync {
    async fn load_backlog(&self, task_refs: Vec<String>) -> PortResult<Vec<WorkItem>>;
    async fn update(&self, update: TrackerUpdate) -> PortResult<()>;
}

#[async_trait]
pub trait Workspaces: Send + Sync {
    async fn prepare(&self, request: WorkspaceRequest) -> PortResult<Workspace>;
}

#[async_trait]
pub trait AgentRunner: Send + Sync {
    async fn execute(&self, request: AgentRequest) -> PortResult<AgentOutcome>;
}

#[async_trait]
pub trait QualityGates: Send + Sync {
    async fn run(&self, request: GateRequest) -> PortResult<GateReport>;
}

#[async_trait]
pub trait ChangePublisher: Send + Sync {
    async fn publish(&self, request: PublishRequest) -> PortResult<PublishedChange>;
}

#[async_trait]
pub trait ReportWriter: Send + Sync {
    async fn write(&self, report: RunReport) -> PortResult<String>;
}

/// Reads the unresolved review threads of a pull request, for the panel and the console to pick from.
#[async_trait]
pub trait ReviewThreads: Send + Sync {
    async fn threads(&self, pr_url: &str, task_id: &str) -> PortResult<Vec<ReviewThread>>;
}

/// What a comments round does to an open pull request: bring its worktree up to date with the remote
/// branch, push the fix as a new signed commit and answer each thread.
#[async_trait]
pub trait PullRequestReviews: Send + Sync {
    async fn sync(&self, request: WorkspaceRequest) -> PortResult<Workspace>;
    /// The new commit, or `None` when the round changed no code.
    async fn push(&self, request: PushRequest) -> PortResult<Option<String>>;
    async fn reply(&self, request: ReplyRequest) -> PortResult<()>;
}
