use laravel::config::Section;

#[derive(Debug, Clone, Section)]
pub struct Temporal {
    #[env("TEMPORAL_ADDRESS", default = "http://localhost:7233")]
    pub address: String,
    #[env("TEMPORAL_NAMESPACE", default = "default")]
    pub namespace: String,
    #[env("TEMPORAL_TASK_QUEUE", default = "software-factory")]
    pub task_queue: String,
    #[env("TEMPORAL_UI_URL", default = "http://localhost:8233")]
    pub ui_url: String,
}

#[derive(Debug, Clone, Section)]
pub struct Factory {
    #[env("FACTORY_POLICY_PATH", default = "policies/default.json")]
    pub policy_path: String,
    #[env("FACTORY_ARTIFACTS_PATH", default = "storage/app/factory")]
    pub artifacts_path: String,
    #[env("FACTORY_SIMULATION_FIXTURE", default = "tickets/simulation.json")]
    pub simulation_fixture: String,
    #[env("FACTORY_SIMULATION_STEP_DELAY_MS", default = 1500)]
    pub simulation_step_delay_ms: u64,
    #[env("FACTORY_TRACKER", default = "simulation")]
    pub tracker: String,
    #[env("FACTORY_CLICKUP_WRITES", default = false)]
    pub clickup_writes: bool,
    #[env("FACTORY_REPOSITORY_PATH")]
    pub repository_path: Option<String>,
    #[env("FACTORY_BASE_BRANCH", default = "main")]
    pub base_branch: String,
    #[env("FACTORY_WORKTREES_PATH", default = "storage/app/factory/worktrees")]
    pub worktrees_path: String,
    #[env("FACTORY_PULL_REQUESTS", default = false)]
    pub pull_requests: bool,
    #[env("FACTORY_GH_PATH", default = "gh")]
    pub gh_path: String,
    #[env("FACTORY_AGENTS", default = "simulation")]
    pub agents: String,
    #[env("FACTORY_AGENT_TIMEOUT_SECS", default = 1800)]
    pub agent_timeout_secs: u64,
    #[env("FACTORY_GATES", default = "simulation")]
    pub gates: String,
    #[env("FACTORY_GATES_PATH", default = "policies/gates.json")]
    pub gates_path: String,
}

#[derive(Clone, Section)]
pub struct ClickUp {
    #[env("CLICKUP_TOKEN")]
    pub token: Option<String>,
    #[env("CLICKUP_API_URL", default = "https://api.clickup.com/api/v2")]
    pub api_url: String,
    #[env("CLICKUP_SPRINT_FOLDERS", default = "")]
    pub sprint_folders: String,
}

#[derive(Clone, Section)]
pub struct Signing {
    #[env("FACTORY_SIGNING_GNUPGHOME")]
    pub gnupg_home: Option<String>,
    #[env("FACTORY_SIGNING_FINGERPRINT")]
    pub fingerprint: Option<String>,
    #[env("FACTORY_SIGNING_BITWARDEN_ITEM")]
    pub bitwarden_item: Option<String>,
}
