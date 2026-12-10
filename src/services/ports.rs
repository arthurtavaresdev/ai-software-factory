use async_trait::async_trait;

use crate::support::factory::{
    AgentOutcome, AgentRequest, GateReport, GateRequest, PublishRequest, PublishedChange, RunReport, TrackerUpdate,
    WorkItem, Workspace, WorkspaceRequest,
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
