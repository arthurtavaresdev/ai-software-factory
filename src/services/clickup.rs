use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use laravel::http::client::{self, Backoff, PendingRequest};
use laravel::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::services::ports::{PortResult, WorkTracker};
use crate::support::factory::{DependencyRef, REPOSITORY_TAG_PREFIX, TrackerUpdate, WorkItem};

const CRITERIA_TITLES: [&str; 6] = [
    "critérios de aceite",
    "criterios de aceite",
    "critérios de aceitação",
    "criterios de aceitacao",
    "implementação e aceite",
    "acceptance criteria",
];

const DEPENDENCY_TITLES: [&str; 3] = ["dependências", "dependencias", "dependencies"];

const NO_DEPENDENCY_ANSWERS: [&str; 7] = ["nenhuma", "nenhum", "não há", "nao ha", "sem dependências", "none", "-"];

pub struct ClickUp {
    api: PendingRequest,
    writes_enabled: bool,
    dry_run_log: PathBuf,
    space_tags: Mutex<HashMap<String, HashSet<String>>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskRef {
    pub id: String,
    pub team_id: Option<String>,
}

impl ClickUp {
    pub fn new(api_url: &str, token: &str, writes_enabled: bool, artifacts: PathBuf) -> Self {
        let api = client::base_url(api_url)
            .header("Authorization", token)
            .accept_json()
            .timeout(30.seconds())
            .retry(4, Backoff::exponential(2.seconds()))
            .total_timeout(2.minutes())
            .ensure_successful();

        Self {
            api,
            writes_enabled,
            dry_run_log: artifacts.join("clickup").join("dry-run-updates.jsonl"),
            space_tags: Mutex::default(),
        }
    }

    async fn task(&self, task: &TaskRef, include_subtasks: bool) -> PortResult<ApiTask> {
        let mut request = self
            .api
            .get("/task/{id}")
            .url_parameters([("id", task.id.as_str())])
            .query([
                ("include_subtasks", include_subtasks),
                ("include_markdown_description", true),
            ]);
        if let Some(team_id) = &task.team_id {
            request = request.query([("custom_task_ids", "true"), ("team_id", team_id.as_str())]);
        }

        Ok(request.await?.json()?)
    }

    async fn ensure_space_tag(&self, space_id: &str, tag: &str) -> PortResult<()> {
        let known = self
            .space_tags
            .lock()
            .expect("space tags")
            .get(space_id)
            .is_some_and(|tags| tags.contains(tag));
        if known {
            return Ok(());
        }

        let response: ApiSpaceTags = self
            .api
            .get("/space/{space}/tag")
            .url_parameters([("space", space_id)])
            .await?
            .json()?;
        let mut tags: HashSet<String> = response.tags.into_iter().map(|t| t.name.to_lowercase()).collect();

        if !tags.contains(tag) {
            self.api
                .post("/space/{space}/tag")
                .url_parameters([("space", space_id)])
                .json(json!({ "tag": { "name": tag, "tag_fg": "#FFFFFF", "tag_bg": "#7B68EE" } }))
                .await?;
            tags.insert(tag.to_owned());
            tracing::info!(space_id, tag, "etiqueta criada no Space do ClickUp");
        }

        self.space_tags
            .lock()
            .expect("space tags")
            .insert(space_id.to_owned(), tags);
        Ok(())
    }

    async fn record_dry_run(&self, update: &TrackerUpdate) -> PortResult<()> {
        tracing::info!(task_id = %update.task_id, status = ?update.status, tag = ?update.add_tag, "escrita no ClickUp desativada; atualização registrada localmente");

        if let Some(directory) = self.dry_run_log.parent() {
            tokio::fs::create_dir_all(directory).await?;
        }
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.dry_run_log)
            .await?;
        file.write_all((serde_json::to_string(update)? + "\n").as_bytes())
            .await?;
        file.flush().await?;

        Ok(())
    }
}

/// An open task assigned to the authenticated user, for the panel to pick from.
#[derive(Debug, Clone, Serialize)]
pub struct OpenTask {
    pub id: String,
    pub display_id: String,
    pub name: String,
    pub status: String,
    pub status_color: Option<String>,
    pub squad: Option<String>,
    pub list: Option<String>,
    pub url: String,
    pub repository: Option<String>,
    pub parent_id: Option<String>,
    pub updated_at: Option<u64>,
    #[serde(skip)]
    pub subtasks: Vec<OpenTask>,
}

/// A sprint list: one list per sprint inside a squad's folder, with the sprint's dates.
#[derive(Debug, Clone, PartialEq)]
pub struct SprintList {
    pub id: String,
    pub name: String,
    pub squad: String,
    pub starts_at_ms: Option<u64>,
    pub ends_at_ms: Option<u64>,
}

/// The sprint of a folder that contains `now_ms`. With two overlapping, the one that started last.
pub fn current_sprint(lists: &[SprintList], now_ms: u64) -> Option<&SprintList> {
    lists
        .iter()
        .filter(
            |l| matches!((l.starts_at_ms, l.ends_at_ms), (Some(start), Some(end)) if start <= now_ms && now_ms <= end),
        )
        .max_by_key(|l| l.starts_at_ms)
}

/// Puts each task under its parent when both are listed, so a subtask shows once, inside its parent,
/// and sorts the rest by the most recently updated.
pub fn nest(tasks: Vec<OpenTask>) -> Vec<OpenTask> {
    let listed: HashSet<String> = tasks.iter().map(|t| t.id.clone()).collect();
    let mut top: Vec<OpenTask> = tasks
        .into_iter()
        .filter(|t| !t.parent_id.as_ref().is_some_and(|p| listed.contains(p)))
        .collect();
    top.sort_by_key(|t| std::cmp::Reverse(t.updated_at));
    top
}

const MAX_OPEN_TASK_PAGES: u32 = 10;

impl ClickUp {
    /// The open tasks assigned to the token's user in the current sprint of each squad folder, most
    /// recently updated first.
    pub async fn sprint_tasks(&self, folder_ids: &[String], now_ms: u64) -> PortResult<Vec<OpenTask>> {
        let user: ApiUserResponse = self.api.get("/user").await?.json()?;
        let user_id = user.user.id.to_string();

        let mut tasks: Vec<OpenTask> = Vec::new();
        for folder_id in folder_ids {
            let lists = self.sprint_lists(folder_id).await?;
            let Some(sprint) = current_sprint(&lists, now_ms) else {
                tracing::warn!(folder_id, "nenhuma sprint vigente na pasta do ClickUp");
                continue;
            };
            for task in self.list_tasks(sprint, &user_id).await? {
                if !tasks.iter().any(|t| t.id == task.id) {
                    tasks.push(task);
                }
            }
        }

        let with_subtasks =
            futures::future::try_join_all(tasks.into_iter().map(|task| self.with_subtasks(task))).await?;
        Ok(nest(with_subtasks))
    }

    async fn with_subtasks(&self, mut task: OpenTask) -> PortResult<OpenTask> {
        let response: ApiTaskWithSubtasks = self
            .api
            .get("/task/{id}")
            .url_parameters([("id", task.id.as_str())])
            .query([("include_subtasks", true)])
            .await?
            .json()?;
        task.subtasks = response
            .subtasks
            .into_iter()
            .map(|s| {
                let mut subtask = s.into_open_task();
                subtask.squad = task.squad.clone();
                subtask.list = task.list.clone();
                if subtask.repository.is_none() {
                    subtask.repository = task.repository.clone();
                }
                subtask
            })
            .collect();
        Ok(task)
    }

    async fn sprint_lists(&self, folder_id: &str) -> PortResult<Vec<SprintList>> {
        let response: ApiFolderLists = self
            .api
            .get("/folder/{folder}/list")
            .url_parameters([("folder", folder_id)])
            .query([("archived", false)])
            .await?
            .json()?;

        Ok(response
            .lists
            .into_iter()
            .map(|l| SprintList {
                starts_at_ms: l.start_date.and_then(|d| d.parse().ok()),
                ends_at_ms: l.due_date.and_then(|d| d.parse().ok()),
                squad: l.folder.map(|f| f.name.trim().to_owned()).unwrap_or_default(),
                id: l.id,
                name: l.name,
            })
            .collect())
    }

    async fn list_tasks(&self, sprint: &SprintList, user_id: &str) -> PortResult<Vec<OpenTask>> {
        let mut tasks = Vec::new();
        for page in 0..MAX_OPEN_TASK_PAGES {
            let page = page.to_string();
            let response: ApiTeamTasks = self
                .api
                .get("/list/{list}/task")
                .url_parameters([("list", sprint.id.as_str())])
                .query([
                    ("assignees[]", user_id),
                    ("subtasks", "true"),
                    ("include_closed", "false"),
                    ("include_timl", "true"),
                    ("order_by", "updated"),
                    ("page", page.as_str()),
                ])
                .await?
                .json()?;
            let last = response.last_page.unwrap_or(true) || response.tasks.is_empty();
            tasks.extend(response.tasks.into_iter().map(|t| {
                let mut task = t.into_open_task();
                task.squad = Some(sprint.squad.clone());
                task.list = Some(sprint.name.clone());
                task
            }));
            if last {
                break;
            }
        }

        Ok(tasks)
    }
}

#[async_trait]
impl WorkTracker for ClickUp {
    async fn load_backlog(&self, task_refs: Vec<String>) -> PortResult<Vec<WorkItem>> {
        let mut loaded: Vec<ApiTask> = Vec::new();
        let mut seen = HashSet::new();

        for task_ref in &task_refs {
            let mut pending = vec![parse_task_ref(task_ref)];
            while let Some(next) = pending.pop() {
                let task = self.task(&next, true).await?;
                if !seen.insert(task.id.clone()) {
                    continue;
                }
                pending.extend(task.subtasks.iter().rev().map(|s| TaskRef {
                    id: s.id.clone(),
                    team_id: None,
                }));
                loaded.push(task);
            }
        }

        let mut index = 0;
        while index < loaded.len() {
            if let Some(parent) = loaded[index].parent.clone().filter(|p| !seen.contains(p)) {
                let task = self
                    .task(
                        &TaskRef {
                            id: parent.clone(),
                            team_id: None,
                        },
                        false,
                    )
                    .await?;
                seen.insert(parent);
                loaded.push(task);
            }
            index += 1;
        }

        let mut external: HashMap<String, ApiTask> = HashMap::new();
        for blocker in loaded.iter().flat_map(ApiTask::blockers) {
            if !seen.contains(&blocker) && !external.contains_key(&blocker) {
                let task = self
                    .task(
                        &TaskRef {
                            id: blocker.clone(),
                            team_id: None,
                        },
                        false,
                    )
                    .await?;
                external.insert(blocker, task);
            }
        }

        let by_id: HashMap<&str, &ApiTask> = loaded
            .iter()
            .chain(external.values())
            .map(|t| (t.id.as_str(), t))
            .collect();
        tracing::info!(count = loaded.len(), refs = ?task_refs, "backlog carregado do ClickUp");

        Ok(loaded
            .iter()
            .map(|task| WorkItem {
                task_id: task.id.clone(),
                custom_id: task.custom_id.clone(),
                name: task.name.clone(),
                url: task.url.clone(),
                status: task.status.status.clone(),
                parent_id: task.parent.clone().filter(|p| seen.contains(p)),
                description: task.description(),
                acceptance_criteria: task.acceptance_criteria(),
                depends_on: task
                    .blockers()
                    .into_iter()
                    .map(|id| match by_id.get(id.as_str()) {
                        Some(dep) => DependencyRef {
                            task_id: dep.id.clone(),
                            name: dep.name.clone(),
                            status: dep.status.status.clone(),
                        },
                        None => DependencyRef {
                            name: id.clone(),
                            task_id: id,
                            status: "desconhecida".to_owned(),
                        },
                    })
                    .collect(),
                tags: task.tags.iter().map(|t| t.name.clone()).collect(),
                dependency_notes: dependency_notes(&task.description()),
            })
            .collect())
    }

    async fn update(&self, update: TrackerUpdate) -> PortResult<()> {
        if !self.writes_enabled {
            return self.record_dry_run(&update).await;
        }

        let task = self
            .task(
                &TaskRef {
                    id: update.task_id.clone(),
                    team_id: None,
                },
                false,
            )
            .await?;
        let current_tags: HashSet<String> = task.tags.iter().map(|t| t.name.to_lowercase()).collect();

        if let Some(status) = &update.status
            && !status.eq_ignore_ascii_case(&task.status.status)
        {
            self.api
                .put("/task/{id}")
                .url_parameters([("id", task.id.as_str())])
                .json(json!({ "status": status }))
                .await?;
        }

        if let Some(tag) = &update.add_tag
            && !current_tags.contains(&tag.to_lowercase())
        {
            self.ensure_space_tag(&task.space.id, &tag.to_lowercase()).await?;
            self.api
                .post("/task/{id}/tag/{tag}")
                .url_parameters([("id", task.id.as_str()), ("tag", tag.to_lowercase().as_str())])
                .await?;
        }

        for tag in update
            .remove_tags
            .iter()
            .map(|t| t.to_lowercase())
            .filter(|t| current_tags.contains(t))
        {
            self.api
                .delete("/task/{id}/tag/{tag}")
                .url_parameters([("id", task.id.as_str()), ("tag", tag.as_str())])
                .await?;
        }

        self.api
            .post("/task/{id}/comment")
            .url_parameters([("id", task.id.as_str())])
            .json(json!({ "comment_text": update.comment, "notify_all": false }))
            .await?;

        tracing::info!(task_id = %task.id, status = ?update.status, tag = ?update.add_tag, "ticket atualizado no ClickUp");
        Ok(())
    }
}

pub fn parse_task_ref(task_ref: &str) -> TaskRef {
    let Some((_, path)) = task_ref.split_once("/t/") else {
        return TaskRef {
            id: task_ref.trim().to_owned(),
            team_id: None,
        };
    };

    let segments: Vec<&str> = path.split(['/', '?', '#']).take_while(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [team_id, custom_id, ..] if team_id.chars().all(|c| c.is_ascii_digit()) => TaskRef {
            id: (*custom_id).to_owned(),
            team_id: Some((*team_id).to_owned()),
        },
        [id, ..] => TaskRef {
            id: (*id).to_owned(),
            team_id: None,
        },
        [] => TaskRef {
            id: task_ref.trim().to_owned(),
            team_id: None,
        },
    }
}

pub fn acceptance_criteria(description: &str, checklists: &[(String, Vec<String>)]) -> Vec<String> {
    let mut criteria: Vec<String> = Vec::new();
    let mut in_section = false;

    for line in description.lines() {
        let trimmed = line.trim();
        let title = trimmed.trim_matches(|c: char| matches!(c, '#' | '*' | '_' | ':') || c.is_whitespace());

        if is_criteria_title(title) {
            in_section = true;
            continue;
        }
        if in_section && trimmed.starts_with('#') {
            break;
        }
        if in_section && !trimmed.is_empty() {
            criteria.push(list_item_text(trimmed).to_owned());
        }
    }

    for (name, items) in checklists {
        if is_criteria_title(name.trim()) {
            criteria.extend(items.iter().filter(|i| !i.trim().is_empty()).cloned());
        }
    }

    criteria.retain(|c| !c.is_empty());
    criteria
}

pub fn dependency_notes(description: &str) -> Option<String> {
    let mut lines = Vec::new();
    let mut in_section = false;

    for line in description.lines() {
        let trimmed = line.trim();
        let title = trimmed.trim_matches(|c: char| matches!(c, '#' | '*' | '_' | ':') || c.is_whitespace());

        if DEPENDENCY_TITLES.iter().any(|t| title.to_lowercase() == *t) {
            in_section = true;
            continue;
        }
        if in_section && trimmed.starts_with('#') {
            break;
        }
        if in_section && !trimmed.is_empty() {
            lines.push(list_item_text(trimmed).to_owned());
        }
    }

    let notes = lines.join("\n");
    let normalized = notes.trim().trim_end_matches('.').to_lowercase();
    if normalized.is_empty() || NO_DEPENDENCY_ANSWERS.contains(&normalized.as_str()) {
        return None;
    }
    Some(notes)
}

fn is_criteria_title(text: &str) -> bool {
    CRITERIA_TITLES
        .iter()
        .any(|t| text.eq_ignore_ascii_case(t) || text.to_lowercase() == *t)
}

fn list_item_text(line: &str) -> &str {
    let line = line.trim_start_matches(['-', '*', '+']).trim_start();
    let line = line
        .strip_prefix("[ ]")
        .or_else(|| line.strip_prefix("[x]"))
        .or_else(|| line.strip_prefix("[X]"))
        .unwrap_or(line)
        .trim_start();
    match line.split_once(". ") {
        Some((number, rest)) if number.chars().all(|c| c.is_ascii_digit()) => rest.trim(),
        _ => line.trim(),
    }
}

#[derive(Debug, Deserialize)]
struct ApiTask {
    id: String,
    custom_id: Option<String>,
    name: String,
    #[serde(default)]
    text_content: Option<String>,
    #[serde(default)]
    markdown_description: Option<String>,
    status: ApiStatus,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    tags: Vec<ApiTag>,
    #[serde(default)]
    checklists: Vec<ApiChecklist>,
    #[serde(default)]
    dependencies: Vec<ApiDependency>,
    url: String,
    space: ApiRef,
    #[serde(default)]
    subtasks: Vec<ApiRef>,
}

impl ApiTask {
    fn blockers(&self) -> Vec<String> {
        self.dependencies
            .iter()
            .filter(|d| d.task_id == self.id)
            .map(|d| d.depends_on.clone())
            .collect()
    }

    fn description(&self) -> String {
        self.markdown_description
            .clone()
            .filter(|d| !d.trim().is_empty())
            .or_else(|| self.text_content.clone())
            .unwrap_or_default()
    }

    fn acceptance_criteria(&self) -> Vec<String> {
        let checklists: Vec<(String, Vec<String>)> = self
            .checklists
            .iter()
            .map(|c| (c.name.clone(), c.items.iter().map(|i| i.name.clone()).collect()))
            .collect();
        acceptance_criteria(&self.description(), &checklists)
    }
}

#[derive(Debug, Deserialize)]
struct ApiStatus {
    status: String,
}

#[derive(Debug, Deserialize)]
struct ApiRef {
    id: String,
}

#[derive(Debug, Deserialize)]
struct ApiTag {
    name: String,
}

#[derive(Debug, Deserialize)]
struct ApiChecklist {
    #[serde(default)]
    name: String,
    #[serde(default)]
    items: Vec<ApiChecklistItem>,
}

#[derive(Debug, Deserialize)]
struct ApiChecklistItem {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct ApiDependency {
    task_id: String,
    depends_on: String,
}

#[derive(Debug, Deserialize)]
struct ApiSpaceTags {
    #[serde(default)]
    tags: Vec<ApiTag>,
}

#[derive(Debug, Deserialize)]
struct ApiUserResponse {
    user: ApiUser,
}

#[derive(Debug, Deserialize)]
struct ApiUser {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct ApiFolderLists {
    #[serde(default)]
    lists: Vec<ApiSprintList>,
}

#[derive(Debug, Deserialize)]
struct ApiSprintList {
    id: String,
    name: String,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    folder: Option<ApiNamed>,
}

#[derive(Debug, Deserialize)]
struct ApiTeamTasks {
    #[serde(default)]
    tasks: Vec<ApiOpenTask>,
    #[serde(default)]
    last_page: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct ApiOpenTask {
    id: String,
    custom_id: Option<String>,
    name: String,
    status: ApiOpenStatus,
    url: String,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    tags: Vec<ApiTag>,
    #[serde(default)]
    date_updated: Option<String>,
}

impl ApiOpenTask {
    fn into_open_task(self) -> OpenTask {
        OpenTask {
            display_id: self.custom_id.clone().unwrap_or_else(|| self.id.clone()),
            repository: self.tags.iter().find_map(|t| {
                t.name
                    .to_lowercase()
                    .strip_prefix(REPOSITORY_TAG_PREFIX)
                    .map(str::to_owned)
            }),
            parent_id: self.parent,
            updated_at: self
                .date_updated
                .and_then(|d| d.parse::<u64>().ok())
                .map(|ms| ms / 1000),
            squad: None,
            list: None,
            status: self.status.status,
            status_color: self.status.color,
            id: self.id,
            name: self.name,
            url: self.url,
            subtasks: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ApiTaskWithSubtasks {
    #[serde(default)]
    subtasks: Vec<ApiOpenTask>,
}

#[derive(Debug, Deserialize)]
struct ApiOpenStatus {
    status: String,
    #[serde(default)]
    color: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiNamed {
    name: String,
}
