use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub type Cooldowns = BTreeMap<String, u64>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DependencyRef {
    pub task_id: String,
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkItem {
    pub task_id: String,
    pub custom_id: Option<String>,
    pub name: String,
    pub url: String,
    pub status: String,
    pub parent_id: Option<String>,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    pub depends_on: Vec<DependencyRef>,
    pub tags: Vec<String>,
    #[serde(default)]
    pub dependency_notes: Option<String>,
}

impl WorkItem {
    pub fn display_id(&self) -> &str {
        self.custom_id.as_deref().unwrap_or(&self.task_id)
    }

    pub fn branch_name(&self) -> String {
        let slug: String = self
            .display_id()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        format!("auto/{}", slug.trim_matches('-'))
    }

    /// The repositories named by `repo:<name>` tags, lowercased and in tag order.
    pub fn repository_tags(&self) -> Vec<String> {
        self.tags
            .iter()
            .filter_map(|tag| {
                let (prefix, name) = tag.trim().split_at_checked(REPOSITORY_TAG_PREFIX.len())?;
                let name = name.trim();
                (prefix.eq_ignore_ascii_case(REPOSITORY_TAG_PREFIX) && !name.is_empty()).then(|| name.to_lowercase())
            })
            .collect()
    }
}

pub const REPOSITORY_TAG_PREFIX: &str = "repo:";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketContext {
    pub item: WorkItem,
    pub ancestors: Vec<WorkItem>,
}

impl TicketContext {
    /// The `repo:` tags of the ticket, or else of its nearest ancestor that has any, so tagging the epic
    /// covers every subtask.
    pub fn requested_repositories(&self) -> Vec<String> {
        std::iter::once(&self.item)
            .chain(self.ancestors.iter().rev())
            .map(WorkItem::repository_tags)
            .find(|tags| !tags.is_empty())
            .unwrap_or_default()
    }

    /// The repository the ticket is developed in: the one it asks for, or else the first configured one.
    pub fn repository_in(&self, repositories: &[String]) -> Option<String> {
        self.requested_repositories()
            .into_iter()
            .next()
            .or_else(|| repositories.first().cloned())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub home: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackerStatuses {
    pub ready_for_development: Vec<String>,
    pub done: Vec<String>,
    pub in_development: String,
    pub ready_for_review: String,
    pub blocked: Option<String>,
    pub in_development_tag: String,
    pub ready_for_review_tag: String,
    pub blocked_tag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunPolicy {
    pub agent_profiles: Vec<AgentProfile>,
    pub statuses: TrackerStatuses,
    pub max_corrections: u32,
    pub rate_limit_cooldown_secs: u64,
    pub max_rate_limit_waits: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRequest {
    pub run_id: String,
    pub task_refs: Vec<String>,
    pub policy: RunPolicy,
    #[serde(default)]
    pub stacked: bool,
    /// Names of the configured repositories, the default first. Empty when the workspaces are simulated.
    #[serde(default)]
    pub repositories: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDecision {
    Ready,
    WaitingDependencies,
    Blocked,
    AlreadyHandled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedItem {
    pub ticket: TicketContext,
    pub decision: PlanDecision,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TicketStatus {
    Pending,
    InProgress,
    ReadyForReview,
    Blocked,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketRequest {
    pub run_id: String,
    pub ticket: TicketContext,
    pub policy: RunPolicy,
    pub cooldowns: Cooldowns,
    #[serde(default)]
    pub base_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketOutcome {
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub url: String,
    pub status: TicketStatus,
    pub summary: String,
    pub change_url: Option<String>,
    pub test_summary: Option<String>,
    pub corrections_used: u32,
    pub cooldowns: Cooldowns,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub steps: Vec<TicketStep>,
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    #[serde(default)]
    pub started_at: u64,
    #[serde(default)]
    pub finished_at: u64,
    /// The ticket as it was developed, so a later comments round has its context without the tracker.
    #[serde(default)]
    pub ticket: Option<TicketContext>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TicketProgress {
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub status: Option<TicketStatus>,
    pub stage: String,
    pub agent: Option<String>,
    #[serde(default)]
    pub steps: Vec<TicketStep>,
    #[serde(default)]
    pub change_url: Option<String>,
    #[serde(default)]
    pub corrections: u32,
    #[serde(default)]
    pub started_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunProgress {
    pub run_id: String,
    pub stage: String,
    pub tickets: Vec<TicketProgress>,
    #[serde(default)]
    pub started_at: u64,
    #[serde(default)]
    pub cooldowns: Cooldowns,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Implement,
    Fix,
    Review,
    QualityGates,
    Publish,
    AddressComments,
    Reply,
}

impl From<AgentRole> for StepKind {
    fn from(role: AgentRole) -> Self {
        match role {
            AgentRole::Implement => Self::Implement,
            AgentRole::Fix => Self::Fix,
            AgentRole::Review => Self::Review,
            AgentRole::AddressComments => Self::AddressComments,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Running,
    Completed,
    RateLimited,
    Failed,
}

impl From<AgentOutcomeStatus> for StepStatus {
    fn from(status: AgentOutcomeStatus) -> Self {
        match status {
            AgentOutcomeStatus::Completed => Self::Completed,
            AgentOutcomeStatus::RateLimited => Self::RateLimited,
            AgentOutcomeStatus::Failed => Self::Failed,
        }
    }
}

/// One station a ticket went through: an agent attempt, a gate run or the publication. Kept in the
/// ticket's progress while it runs and in the report afterwards, so the panel and the report can
/// show what each agent did, with its transcript and usage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketStep {
    pub index: u32,
    pub kind: StepKind,
    #[serde(default)]
    pub profile: Option<String>,
    pub status: StepStatus,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<ReviewFinding>,
    #[serde(default)]
    pub transcript: Option<String>,
    #[serde(default)]
    pub usage: Option<AgentUsage>,
    pub started_at: u64,
    #[serde(default)]
    pub finished_at: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub turns: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub run_id: String,
    pub started_at: u64,
    pub finished_at: u64,
    pub outcomes: Vec<TicketOutcome>,
    pub waiting: Vec<PlannedItem>,
    pub blocked: Vec<PlannedItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResult {
    pub report: RunReport,
    pub report_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Implement,
    Fix,
    Review,
    AddressComments,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutcomeStatus {
    Completed,
    RateLimited,
    #[default]
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub path: String,
    pub branch: String,
    pub base_branch: String,
    pub base_commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRequest {
    pub run_id: String,
    pub task_id: String,
    pub profile: AgentProfile,
    pub role: AgentRole,
    pub workspace: Workspace,
    pub ticket: TicketContext,
    pub handoff: Vec<String>,
    pub diagnostics: Option<String>,
    #[serde(default)]
    pub step: u32,
    /// The review threads the agent answers, for `AddressComments`.
    #[serde(default)]
    pub threads: Vec<ReviewThread>,
    /// The comments round the step belongs to, which keeps its transcripts apart from the ticket's.
    #[serde(default)]
    pub round: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewFinding {
    pub severity: String,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

impl ReviewFinding {
    pub fn is_blocking(&self) -> bool {
        !matches!(self.severity.to_lowercase().as_str(), "info" | "low")
    }
}

impl std::fmt::Display for ReviewFinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.file, self.line) {
            (Some(file), Some(line)) => write!(f, "[{}] {file}:{line}: {}", self.severity, self.message),
            (Some(file), None) => write!(f, "[{}] {file}: {}", self.severity, self.message),
            _ => write!(f, "[{}] {}", self.severity, self.message),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentOutcome {
    pub status: AgentOutcomeStatus,
    pub summary: String,
    pub retry_after_secs: Option<u64>,
    pub findings: Vec<ReviewFinding>,
    #[serde(default)]
    pub usage: Option<AgentUsage>,
    /// Path of the raw transcript, relative to the artifacts directory.
    #[serde(default)]
    pub transcript: Option<String>,
    /// The answer to each review thread, for `AddressComments`.
    #[serde(default)]
    pub replies: Vec<ThreadReply>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateCheck {
    pub name: String,
    pub passed: bool,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateReport {
    pub passed: bool,
    pub checks: Vec<GateCheck>,
}

impl GateReport {
    pub fn summary(&self) -> String {
        self.checks
            .iter()
            .map(|c| format!("{}: {} ({})", c.name, if c.passed { "ok" } else { "falhou" }, c.summary))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishRequest {
    pub run_id: String,
    pub ticket: TicketContext,
    pub workspace: Workspace,
    #[serde(default)]
    pub test_summary: Option<String>,
    #[serde(default)]
    pub corrections: u32,
    #[serde(default)]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishedChange {
    pub branch: String,
    pub commit: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TrackerUpdate {
    pub task_id: String,
    pub status: Option<String>,
    pub add_tag: Option<String>,
    pub remove_tags: Vec<String>,
    pub comment: String,
    #[serde(default)]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceRequest {
    pub run_id: String,
    pub ticket: TicketContext,
    pub base_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateRequest {
    pub task_id: String,
    pub workspace: Workspace,
    #[serde(default)]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadComment {
    pub author: String,
    pub body: String,
    #[serde(default)]
    pub url: String,
}

/// An unresolved review thread of a pull request: the only kind of comment GitHub lets us resolve.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub outdated: bool,
    #[serde(default)]
    pub comments: Vec<ThreadComment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyAction {
    Fixed,
    Declined,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadReply {
    pub thread_id: String,
    pub action: ReplyAction,
    pub reply: String,
}

/// A round of answering the review threads someone picked on a pull request the factory opened.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentsRequest {
    pub run_id: String,
    pub round: String,
    pub ticket: TicketContext,
    pub policy: RunPolicy,
    pub pr_url: String,
    pub base_branch: String,
    pub threads: Vec<ReviewThread>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentsOutcome {
    pub run_id: String,
    pub round: String,
    pub task_id: String,
    pub pr_url: String,
    pub status: TicketStatus,
    pub summary: String,
    pub commit: Option<String>,
    pub replies: Vec<ThreadReply>,
    pub test_summary: Option<String>,
    pub corrections_used: u32,
    pub steps: Vec<TicketStep>,
    pub started_at: u64,
    pub finished_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushRequest {
    pub run_id: String,
    pub round: String,
    pub ticket: TicketContext,
    pub workspace: Workspace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplyRequest {
    pub run_id: String,
    pub round: String,
    pub task_id: String,
    pub pr_url: String,
    pub thread_id: String,
    pub body: String,
    pub resolve: bool,
}

impl ReplyRequest {
    /// Hidden in the reply so a repeated activity finds the answer it already posted.
    pub fn marker(&self) -> String {
        format!("<!-- factory:{}:{} -->", self.round, self.thread_id)
    }
}
