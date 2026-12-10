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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TicketContext {
    pub item: WorkItem,
    pub ancestors: Vec<WorkItem>,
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TicketProgress {
    pub task_id: String,
    pub display_id: String,
    pub name: String,
    pub status: Option<TicketStatus>,
    pub stage: String,
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunProgress {
    pub run_id: String,
    pub stage: String,
    pub tickets: Vec<TicketProgress>,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOutcomeStatus {
    Completed,
    RateLimited,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentOutcome {
    pub status: AgentOutcomeStatus,
    pub summary: String,
    pub retry_after_secs: Option<u64>,
    pub findings: Vec<ReviewFinding>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackerUpdate {
    pub task_id: String,
    pub status: Option<String>,
    pub add_tag: Option<String>,
    pub remove_tags: Vec<String>,
    pub comment: String,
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
}
