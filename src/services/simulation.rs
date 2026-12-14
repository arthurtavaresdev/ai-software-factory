use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use std::io::Write as _;
use tokio::io::AsyncWriteExt;

use crate::services::ports::{
    AgentRunner, ChangePublisher, PortResult, PullRequestReviews, QualityGates, ReviewThreads, WorkTracker, Workspaces,
};
use crate::services::transcripts::TranscriptFiles;
use crate::support::factory::{
    AgentOutcome, AgentOutcomeStatus, AgentRequest, AgentRole, AgentUsage, DependencyRef, GateCheck, GateReport,
    GateRequest, PublishRequest, PublishedChange, PushRequest, ReplyAction, ReplyRequest, ReviewFinding, ReviewThread,
    ThreadReply, TrackerUpdate, WorkItem, Workspace, WorkspaceRequest,
};

#[derive(Debug, Clone, Deserialize)]
pub struct SimulatedTask {
    pub id: String,
    pub custom_id: Option<String>,
    pub name: String,
    pub status: String,
    pub parent_id: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Scenario {
    pub rate_limited_profiles: Vec<String>,
    pub quality_gate_failures: u32,
    pub review_rounds: u32,
    pub implementation_fails: bool,
    /// Review threads the simulated agent disagrees with and answers without changing code.
    pub declined_threads: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Fixture {
    pub tasks: Vec<SimulatedTask>,
    #[serde(default)]
    pub scenarios: HashMap<String, Scenario>,
    /// Open review threads of the simulated pull request of each task.
    #[serde(default)]
    pub review_threads: HashMap<String, Vec<ReviewThread>>,
}

pub struct Simulation {
    fixture: Fixture,
    artifacts: PathBuf,
    step_delay: Duration,
    statuses: Mutex<HashMap<String, String>>,
    counters: Mutex<HashMap<String, u32>>,
}

impl Simulation {
    pub fn load(fixture_path: &Path, artifacts: PathBuf, step_delay: Duration) -> PortResult<Arc<Self>> {
        let fixture: Fixture = serde_json::from_str(&std::fs::read_to_string(fixture_path)?)?;

        Ok(Arc::new(Self {
            fixture,
            artifacts,
            step_delay,
            statuses: Mutex::default(),
            counters: Mutex::default(),
        }))
    }

    fn scenario(&self, task_id: &str) -> Scenario {
        self.fixture.scenarios.get(task_id).cloned().unwrap_or_default()
    }

    fn increment(&self, key: String) -> u32 {
        let mut counters = self.counters.lock().expect("simulation counters");
        let count = counters.entry(key).or_default();
        *count += 1;
        *count
    }

    fn status_of(&self, task: &SimulatedTask) -> String {
        self.statuses
            .lock()
            .expect("simulation statuses")
            .get(&task.id)
            .cloned()
            .unwrap_or_else(|| task.status.clone())
    }

    fn to_work_item(&self, task: &SimulatedTask, selected: &HashSet<String>) -> WorkItem {
        WorkItem {
            task_id: task.id.clone(),
            custom_id: task.custom_id.clone(),
            name: task.name.clone(),
            url: format!("https://app.clickup.com/t/{}", task.id),
            status: self.status_of(task),
            parent_id: task.parent_id.clone().filter(|p| selected.contains(p)),
            description: task.description.clone(),
            acceptance_criteria: task.acceptance_criteria.clone(),
            depends_on: task
                .depends_on
                .iter()
                .map(|id| match self.fixture.tasks.iter().find(|t| &t.id == id) {
                    Some(dep) => DependencyRef {
                        task_id: dep.id.clone(),
                        name: dep.name.clone(),
                        status: self.status_of(dep),
                    },
                    None => DependencyRef {
                        task_id: id.clone(),
                        name: id.clone(),
                        status: "desconhecida".to_owned(),
                    },
                })
                .collect(),
            tags: Vec::new(),
            dependency_notes: None,
        }
    }
}

pub fn parse_task_id(task_ref: &str) -> String {
    match task_ref.split_once("/t/") {
        Some((_, rest)) => {
            let mut segments = rest.split(['/', '?', '#']).filter(|s| !s.is_empty());
            let first = segments.next().unwrap_or_default();
            match segments.next() {
                Some(second) if first.chars().all(|c| c.is_ascii_digit()) => second.to_owned(),
                _ => first.to_owned(),
            }
        }
        None => task_ref.trim().to_owned(),
    }
}

#[async_trait]
impl WorkTracker for Simulation {
    async fn load_backlog(&self, task_refs: Vec<String>) -> PortResult<Vec<WorkItem>> {
        let mut ordered: Vec<&SimulatedTask> = Vec::new();
        let mut selected = HashSet::new();

        for task_ref in &task_refs {
            let id = parse_task_id(task_ref);
            let root = self
                .fixture
                .tasks
                .iter()
                .find(|t| t.id == id || t.custom_id.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(&id)))
                .ok_or_else(|| anyhow::anyhow!("Tarefa não encontrada na simulação: {task_ref}"))?;

            let mut stack = vec![root];
            while let Some(task) = stack.pop() {
                if !selected.insert(task.id.clone()) {
                    continue;
                }
                ordered.push(task);
                let children: Vec<_> = self
                    .fixture
                    .tasks
                    .iter()
                    .filter(|t| t.parent_id.as_ref() == Some(&task.id))
                    .collect();
                stack.extend(children.into_iter().rev());
            }
        }

        tracing::info!(count = ordered.len(), refs = ?task_refs, "backlog simulado carregado");
        Ok(ordered.into_iter().map(|t| self.to_work_item(t, &selected)).collect())
    }

    async fn update(&self, update: TrackerUpdate) -> PortResult<()> {
        if let Some(status) = &update.status {
            self.statuses
                .lock()
                .expect("simulation statuses")
                .insert(update.task_id.clone(), status.clone());
        }

        tracing::info!(task_id = %update.task_id, status = ?update.status, tag = ?update.add_tag, comment = %update.comment, "ClickUp simulado atualizado");

        let directory = self.artifacts.join("simulation");
        tokio::fs::create_dir_all(&directory).await?;
        let line = serde_json::to_string(&update)? + "\n";
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join("tracker-events.jsonl"))
            .await?;
        file.write_all(line.as_bytes()).await?;
        file.flush().await?;

        Ok(())
    }
}

#[async_trait]
impl Workspaces for Simulation {
    async fn prepare(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        let path = self
            .artifacts
            .join("workspaces")
            .join(&request.run_id)
            .join(&request.ticket.item.task_id);
        tokio::fs::create_dir_all(&path).await?;

        Ok(Workspace {
            path: path.display().to_string(),
            branch: request.ticket.item.branch_name(),
            base_branch: request.base_branch.unwrap_or_else(|| "main".to_owned()),
            base_commit: "simulated".to_owned(),
        })
    }
}

#[async_trait]
impl AgentRunner for Simulation {
    async fn execute(&self, request: AgentRequest) -> PortResult<AgentOutcome> {
        let mut result = self.simulate(&request).await?;
        result.usage = Some(AgentUsage {
            input_tokens: 1200,
            output_tokens: 300,
            cache_read_tokens: 800,
            cost_usd: Some(0.01),
            duration_ms: u64::try_from(self.step_delay.as_millis()).unwrap_or(u64::MAX),
            turns: 3,
        });
        result.transcript = Some(self.record(&request, &result)?);
        Ok(result)
    }
}

impl Simulation {
    /// Writes a short Claude-style stream, so the panel and the report have something to show.
    fn record(&self, request: &AgentRequest, result: &AgentOutcome) -> PortResult<String> {
        let mut files = TranscriptFiles::reserve(&self.artifacts, request)?;
        std::fs::write(&files.prompt, crate::services::agents::prompt(request, None))?;
        std::fs::write(&files.stderr, "")?;
        let item = &request.ticket.item;
        let events = [
            json!({"type": "system", "subtype": "init", "model": "simulação"}),
            json!({"type": "assistant", "message": {"content": [
                {"type": "thinking", "thinking": format!("Preciso entender o ticket {} antes de mexer no código.", item.display_id())},
                {"type": "text", "text": format!("Lendo o ticket {}: {}", item.display_id(), item.name)},
                {"type": "tool_use", "name": "Read", "input": {"file_path": "/work/AGENTS.md"}},
            ]}}),
            json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "content": "# Regras do repositório (simulado)"},
            ]}}),
            json!({"type": "result", "subtype": "success", "is_error": false, "result": result.summary}),
        ];
        for event in events {
            writeln!(files.stream, "{event}")?;
        }
        Ok(files.relative)
    }

    async fn simulate(&self, request: &AgentRequest) -> PortResult<AgentOutcome> {
        let scenario = self.scenario(&request.task_id);
        tracing::info!(task_id = %request.task_id, profile = %request.profile.name, role = ?request.role, handoff = request.handoff.len(), "agente simulado executando");
        tokio::time::sleep(self.step_delay).await;

        if scenario.rate_limited_profiles.contains(&request.profile.name)
            && self.increment(format!("{}:ratelimit:{}", request.task_id, request.profile.name)) == 1
        {
            return Ok(outcome(
                AgentOutcomeStatus::RateLimited,
                format!("{} atingiu o limite simulado", request.profile.name),
                Some(5),
                Vec::new(),
            ));
        }

        if request.role == AgentRole::Implement && scenario.implementation_fails {
            return Ok(outcome(
                AgentOutcomeStatus::Failed,
                "Faltam informações para implementar a tarefa".to_owned(),
                None,
                Vec::new(),
            ));
        }

        if request.role == AgentRole::Review
            && self.increment(format!("{}:review", request.task_id)) <= scenario.review_rounds
        {
            let finding = ReviewFinding {
                severity: "high".to_owned(),
                message: "Validação ausente para entrada vazia".to_owned(),
                file: Some("src/feature.rs".to_owned()),
                line: Some(42),
            };
            return Ok(outcome(
                AgentOutcomeStatus::Completed,
                "Revisão com apontamentos".to_owned(),
                None,
                vec![finding],
            ));
        }

        let mut result = outcome(
            AgentOutcomeStatus::Completed,
            format!("{:?} concluída pelo perfil {}", request.role, request.profile.name),
            None,
            Vec::new(),
        );
        if request.role == AgentRole::AddressComments {
            result.replies = request
                .threads
                .iter()
                .map(|thread| {
                    if scenario.declined_threads.contains(&thread.id) {
                        ThreadReply {
                            thread_id: thread.id.clone(),
                            action: ReplyAction::Declined,
                            reply: "Mantive como está: o comportamento atual é o pedido pelo ticket.".to_owned(),
                        }
                    } else {
                        ThreadReply {
                            thread_id: thread.id.clone(),
                            action: ReplyAction::Fixed,
                            reply: "Ajustado conforme o comentário.".to_owned(),
                        }
                    }
                })
                .collect();
        }
        Ok(result)
    }

    fn replies_path(&self) -> PathBuf {
        self.artifacts.join("simulation").join("review-replies.jsonl")
    }
}

#[async_trait]
impl ReviewThreads for Simulation {
    async fn threads(&self, _pr_url: &str, task_id: &str) -> PortResult<Vec<ReviewThread>> {
        let resolved: HashSet<String> = tokio::fs::read_to_string(self.replies_path())
            .await
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<ReplyRequest>(line).ok())
            .filter(|reply| reply.resolve && reply.task_id == task_id)
            .map(|reply| reply.thread_id)
            .collect();
        Ok(self
            .fixture
            .review_threads
            .get(task_id)
            .into_iter()
            .flatten()
            .filter(|thread| !resolved.contains(&thread.id))
            .cloned()
            .collect())
    }
}

#[async_trait]
impl PullRequestReviews for Simulation {
    async fn sync(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        self.prepare(request).await
    }

    async fn push(&self, request: PushRequest) -> PortResult<Option<String>> {
        tokio::time::sleep(self.step_delay).await;
        Ok(Some(format!("simulated-{}", request.round)))
    }

    async fn reply(&self, request: ReplyRequest) -> PortResult<()> {
        tracing::info!(thread_id = %request.thread_id, resolve = request.resolve, "thread simulada respondida");
        let path = self.replies_path();
        if let Some(directory) = path.parent() {
            tokio::fs::create_dir_all(directory).await?;
        }
        let line = serde_json::to_string(&request)? + "\n";
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await?;
        file.write_all(line.as_bytes()).await?;
        file.flush().await?;
        Ok(())
    }
}

#[async_trait]
impl QualityGates for Simulation {
    async fn run(&self, request: GateRequest) -> PortResult<GateReport> {
        tokio::time::sleep(self.step_delay).await;
        let attempt = self.increment(format!("{}:gates", request.task_id));
        let passed = attempt > self.scenario(&request.task_id).quality_gate_failures;

        Ok(GateReport {
            passed,
            checks: vec![
                GateCheck {
                    name: "build".to_owned(),
                    passed: true,
                    summary: "cargo build sem erros".to_owned(),
                },
                GateCheck {
                    name: "tests".to_owned(),
                    passed,
                    summary: if passed {
                        "24 testes passaram"
                    } else {
                        "2 de 24 testes falharam"
                    }
                    .to_owned(),
                },
            ],
        })
    }
}

#[async_trait]
impl ChangePublisher for Simulation {
    async fn publish(&self, request: PublishRequest) -> PortResult<PublishedChange> {
        Ok(PublishedChange {
            branch: request.workspace.branch.clone(),
            commit: "simulated".to_owned(),
            url: format!("https://github.com/example/repo/tree/{}", request.workspace.branch),
        })
    }
}

fn outcome(
    status: AgentOutcomeStatus,
    summary: String,
    retry_after_secs: Option<u64>,
    findings: Vec<ReviewFinding>,
) -> AgentOutcome {
    AgentOutcome {
        status,
        summary,
        retry_after_secs,
        findings,
        ..Default::default()
    }
}
