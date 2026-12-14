use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use app::services::ports::{
    AgentRunner, ChangePublisher, PortResult, PullRequestReviews, QualityGates, ReportWriter, WorkTracker, Workspaces,
};
use app::services::temporal::worker_options;
use app::support::factory::{
    AgentOutcome, AgentOutcomeStatus, AgentProfile, AgentRequest, AgentRole, CommentsOutcome, CommentsRequest,
    Cooldowns, DependencyRef, GateCheck, GateReport, GateRequest, PublishRequest, PublishedChange, PushRequest,
    ReplyAction, ReplyRequest, ReviewFinding, ReviewThread, RunPolicy, RunReport, RunRequest, RunResult, StepKind,
    StepStatus, ThreadComment, ThreadReply, TicketContext, TicketOutcome, TicketRequest, TicketStatus, TrackerStatuses,
    TrackerUpdate, WorkItem, Workspace, WorkspaceRequest,
};
use app::workflows::{CommentsWorkflow, FactoryActivities, NightRunWorkflow, TicketWorkflow};
use async_trait::async_trait;
use temporalio_client::{WorkflowGetResultOptions, WorkflowStartOptions};
use temporalio_sdk::testing::{LocalWorkflowEnvironmentOptions, WorkflowEnvironment};
use temporalio_sdk::{Runtime, Worker};

type AgentScript = Box<dyn Fn(&AgentRequest, usize) -> AgentOutcome + Send + Sync>;
type GateScript = Box<dyn Fn(usize) -> GateReport + Send + Sync>;

struct Fakes {
    backlog: Vec<WorkItem>,
    agent: AgentScript,
    gates: GateScript,
    tracker_updates: Mutex<Vec<TrackerUpdate>>,
    agent_requests: Mutex<Vec<AgentRequest>>,
    gate_runs: Mutex<usize>,
    publications: Mutex<Vec<PublishRequest>>,
    reports: Mutex<Vec<RunReport>>,
    workspace_requests: Mutex<Vec<WorkspaceRequest>>,
    pushed: Option<String>,
    syncs: Mutex<Vec<WorkspaceRequest>>,
    pushes: Mutex<Vec<PushRequest>>,
    replies: Mutex<Vec<ReplyRequest>>,
}

impl Fakes {
    fn new() -> Self {
        Self {
            backlog: Vec::new(),
            agent: Box::new(|_, _| completed(Vec::new())),
            gates: Box::new(|_| passed()),
            tracker_updates: Mutex::default(),
            agent_requests: Mutex::default(),
            gate_runs: Mutex::default(),
            publications: Mutex::default(),
            reports: Mutex::default(),
            workspace_requests: Mutex::default(),
            pushed: Some("def456".to_owned()),
            syncs: Mutex::default(),
            pushes: Mutex::default(),
            replies: Mutex::default(),
        }
    }

    fn unchanged(mut self) -> Self {
        self.pushed = None;
        self
    }

    fn replies(&self) -> Vec<ReplyRequest> {
        self.replies.lock().unwrap().clone()
    }

    fn agent(mut self, script: impl Fn(&AgentRequest, usize) -> AgentOutcome + Send + Sync + 'static) -> Self {
        self.agent = Box::new(script);
        self
    }

    fn gates(mut self, script: impl Fn(usize) -> GateReport + Send + Sync + 'static) -> Self {
        self.gates = Box::new(script);
        self
    }

    fn requests(&self) -> Vec<AgentRequest> {
        self.agent_requests.lock().unwrap().clone()
    }

    fn updates(&self) -> Vec<TrackerUpdate> {
        self.tracker_updates.lock().unwrap().clone()
    }
}

#[async_trait]
impl WorkTracker for Fakes {
    async fn load_backlog(&self, _task_refs: Vec<String>) -> PortResult<Vec<WorkItem>> {
        Ok(self.backlog.clone())
    }

    async fn update(&self, update: TrackerUpdate) -> PortResult<()> {
        self.tracker_updates.lock().unwrap().push(update);
        Ok(())
    }
}

#[async_trait]
impl Workspaces for Fakes {
    async fn prepare(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        self.workspace_requests.lock().unwrap().push(request.clone());
        Ok(Workspace {
            path: format!("/tmp/{}", request.ticket.item.task_id),
            branch: request.ticket.item.branch_name(),
            base_branch: request.base_branch.unwrap_or_else(|| "main".to_owned()),
            base_commit: "base".to_owned(),
        })
    }
}

#[async_trait]
impl AgentRunner for Fakes {
    async fn execute(&self, request: AgentRequest) -> PortResult<AgentOutcome> {
        let mut requests = self.agent_requests.lock().unwrap();
        requests.push(request.clone());
        Ok((self.agent)(&request, requests.len()))
    }
}

#[async_trait]
impl QualityGates for Fakes {
    async fn run(&self, _request: GateRequest) -> PortResult<GateReport> {
        let mut runs = self.gate_runs.lock().unwrap();
        *runs += 1;
        Ok((self.gates)(*runs))
    }
}

#[async_trait]
impl ChangePublisher for Fakes {
    async fn publish(&self, request: PublishRequest) -> PortResult<PublishedChange> {
        let branch = request.workspace.branch.clone();
        self.publications.lock().unwrap().push(request);
        Ok(PublishedChange {
            url: format!("https://github.com/acme/repo/tree/{branch}"),
            branch,
            commit: "abc123".to_owned(),
        })
    }
}

#[async_trait]
impl PullRequestReviews for Fakes {
    async fn sync(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        self.syncs.lock().unwrap().push(request.clone());
        Ok(Workspace {
            path: format!("/tmp/{}", request.ticket.item.task_id),
            branch: request.ticket.item.branch_name(),
            base_branch: request.base_branch.unwrap_or_else(|| "main".to_owned()),
            base_commit: "base".to_owned(),
        })
    }

    async fn push(&self, request: PushRequest) -> PortResult<Option<String>> {
        self.pushes.lock().unwrap().push(request);
        Ok(self.pushed.clone())
    }

    async fn reply(&self, request: ReplyRequest) -> PortResult<()> {
        self.replies.lock().unwrap().push(request);
        Ok(())
    }
}

#[async_trait]
impl ReportWriter for Fakes {
    async fn write(&self, report: RunReport) -> PortResult<String> {
        let path = format!("/reports/{}.md", report.run_id);
        self.reports.lock().unwrap().push(report);
        Ok(path)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn happy_path_publishes_and_moves_the_ticket_to_review() {
    let fakes = Arc::new(Fakes::new());

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(outcome.ticket.as_ref().map(|t| t.item.task_id.as_str()), Some("t1"));
    assert_eq!(fakes.publications.lock().unwrap().len(), 1);
    let updates = fakes.updates();
    let statuses: Vec<_> = updates.iter().map(|u| u.status.clone().unwrap()).collect();
    assert_eq!(statuses, ["em desenvolvimento", "pronto para revisão"]);
    let last = updates.last().unwrap();
    assert_eq!(last.add_tag.as_deref(), Some("auto-review"));
    assert!(last.remove_tags.contains(&"auto-dev".to_owned()));
    assert!(last.comment.contains(outcome.change_url.as_deref().unwrap()));
    let roles: Vec<_> = fakes.requests().iter().map(|r| r.role).collect();
    assert_eq!(roles, [AgentRole::Implement, AgentRole::Review]);
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_gates_trigger_a_fix_and_revalidation() {
    let fakes = Arc::new(Fakes::new().gates(|run| if run == 1 { failed() } else { passed() }));

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(outcome.corrections_used, 1);
    let fix = fakes.requests().into_iter().find(|r| r.role == AgentRole::Fix).unwrap();
    assert!(fix.diagnostics.unwrap().contains("2 falharam"));
}

#[tokio::test(flavor = "multi_thread")]
async fn gates_failing_beyond_the_limit_block_the_ticket_without_publishing() {
    let fakes = Arc::new(Fakes::new().gates(|_| failed()));
    let mut limited = policy();
    limited.max_corrections = 1;

    let outcome = run_ticket(&fakes, ticket_request(limited, Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::Blocked);
    assert!(fakes.publications.lock().unwrap().is_empty());
    let last = fakes.updates().pop().unwrap();
    assert_eq!(last.add_tag.as_deref(), Some("auto-blocked"));
    assert_eq!(last.status, None);
    assert!(last.comment.contains("Motivo"));
}

#[tokio::test(flavor = "multi_thread")]
async fn blocking_review_findings_are_fixed_before_publishing() {
    let fakes = Arc::new(Fakes::new().agent(|request, call| {
        if request.role == AgentRole::Review && call == 2 {
            completed(vec![ReviewFinding {
                severity: "high".to_owned(),
                message: "Falta validação".to_owned(),
                file: Some("a.rs".to_owned()),
                line: Some(10),
            }])
        } else {
            completed(Vec::new())
        }
    }));

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    let fix = fakes.requests().into_iter().find(|r| r.role == AgentRole::Fix).unwrap();
    assert!(fix.diagnostics.unwrap().contains("a.rs:10"));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_agent_gate_and_publication_run_is_recorded_as_a_step() {
    let fakes = Arc::new(Fakes::new().agent(|request, _| {
        if request.profile.name == "claude-work" && request.role == AgentRole::Implement {
            rate_limited()
        } else {
            completed(Vec::new())
        }
    }));

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    let steps: Vec<_> = outcome
        .steps
        .iter()
        .map(|s| (s.kind, s.profile.clone(), s.status))
        .collect();
    assert_eq!(
        steps,
        [
            (
                StepKind::Implement,
                Some("claude-work".to_owned()),
                StepStatus::RateLimited
            ),
            (StepKind::Implement, Some("claude".to_owned()), StepStatus::Completed),
            (StepKind::QualityGates, None, StepStatus::Completed),
            (StepKind::Review, Some("claude".to_owned()), StepStatus::Completed),
            (StepKind::Publish, None, StepStatus::Completed),
        ]
    );
    assert!(outcome.steps.iter().enumerate().all(|(i, s)| s.index as usize == i));
    assert!(outcome.steps.iter().all(|s| s.finished_at.is_some()));
    let indexes: Vec<_> = fakes.requests().iter().map(|r| r.step).collect();
    assert_eq!(indexes, [0, 1, 3]);
}

#[tokio::test(flavor = "multi_thread")]
async fn review_findings_are_kept_in_the_outcome_including_non_blocking_ones() {
    let fakes = Arc::new(Fakes::new().agent(|request, _| {
        if request.role == AgentRole::Review {
            completed(vec![ReviewFinding {
                severity: "low".to_owned(),
                message: "Nome pouco claro".to_owned(),
                file: Some("b.rs".to_owned()),
                line: Some(3),
            }])
        } else {
            completed(Vec::new())
        }
    }));

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(outcome.findings.len(), 1);
    assert_eq!(outcome.findings[0].message, "Nome pouco claro");
    let review = outcome.steps.iter().find(|s| s.kind == StepKind::Review).unwrap();
    assert_eq!(review.findings, outcome.findings);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limited_profile_hands_over_to_the_next_with_context() {
    let fakes = Arc::new(Fakes::new().agent(|request, _| {
        if request.profile.name == "claude-work" {
            rate_limited()
        } else {
            completed(Vec::new())
        }
    }));

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    let requests = fakes.requests();
    assert_eq!(requests[1].profile.name, "claude");
    assert!(
        requests[1]
            .handoff
            .iter()
            .any(|h| h.contains("claude-work atingiu o limite"))
    );
    assert_eq!(requests[2].profile.name, "claude");
    assert!(outcome.cooldowns.contains_key("claude-work"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inherited_cooldown_skips_the_limited_profile() {
    let fakes = Arc::new(Fakes::new());
    let cooldowns = BTreeMap::from([("claude-work".to_owned(), u64::MAX)]);

    run_ticket(&fakes, ticket_request(policy(), cooldowns)).await;

    assert!(fakes.requests().iter().all(|r| r.profile.name == "claude"));
}

#[tokio::test(flavor = "multi_thread")]
async fn when_every_profile_is_limited_the_ticket_waits_and_resumes() {
    let fakes = Arc::new(Fakes::new().agent(|_, call| {
        if call <= 3 {
            rate_limited()
        } else {
            completed(Vec::new())
        }
    }));

    let outcome = run_ticket(&fakes, ticket_request(policy(), Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(fakes.requests()[3].profile.name, "claude-work");
}

#[tokio::test(flavor = "multi_thread")]
async fn exhausting_the_rate_limit_waits_blocks_the_ticket() {
    let fakes = Arc::new(Fakes::new().agent(|_, _| rate_limited()));
    let mut limited = policy();
    limited.max_rate_limit_waits = 1;

    let outcome = run_ticket(&fakes, ticket_request(limited, Cooldowns::new())).await;

    assert_eq!(outcome.status, TicketStatus::Blocked);
    let profiles: Vec<_> = fakes.requests().iter().map(|r| r.profile.name.clone()).collect();
    assert_eq!(profiles[..3], ["claude-work", "claude", "codex"]);
    assert!(profiles.len() > 3 && profiles.len() <= 6, "chamadas: {profiles:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_night_run_executes_ready_tickets_and_reports_waiting_and_blocked_ones() {
    let mut fakes = Fakes::new();
    fakes.backlog = vec![
        item("epic", None),
        item("db", Some("epic")),
        WorkItem {
            depends_on: vec![DependencyRef {
                task_id: "db".to_owned(),
                name: "Banco".to_owned(),
                status: "to do".to_owned(),
            }],
            ..item("register", Some("epic"))
        },
        WorkItem {
            acceptance_criteria: Vec::new(),
            ..item("export", Some("epic"))
        },
        item("list", Some("epic")),
    ];
    let fakes = Arc::new(fakes);
    let run_id = format!("run-{}", std::process::id());

    let result: RunResult = execute(&fakes, |client, queue| async move {
        client
            .start_workflow(
                NightRunWorkflow::run,
                RunRequest {
                    run_id: run_id.clone(),
                    task_refs: vec!["epic".to_owned()],
                    policy: policy(),
                    stacked: false,
                    repositories: Vec::new(),
                },
                WorkflowStartOptions::new(queue, run_id).build(),
            )
            .await
            .unwrap()
            .get_result(WorkflowGetResultOptions::default())
            .await
            .unwrap()
    })
    .await;

    let executed: Vec<_> = result.report.outcomes.iter().map(|o| o.task_id.as_str()).collect();
    assert_eq!(executed, ["db", "list"]);
    assert!(
        result
            .report
            .outcomes
            .iter()
            .all(|o| o.status == TicketStatus::ReadyForReview)
    );
    assert_eq!(result.report.waiting[0].ticket.item.task_id, "register");
    assert_eq!(result.report.blocked[0].ticket.item.task_id, "export");
    assert_eq!(fakes.reports.lock().unwrap().len(), 1);
    assert!(
        fakes
            .requests()
            .iter()
            .all(|r| ["db", "list"].contains(&r.task_id.as_str()))
    );
    assert_eq!(fakes.requests()[0].ticket.ancestors[0].task_id, "epic");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stacked_run_chains_branches_and_stops_at_the_first_ticket_that_does_not_reach_review() {
    let mut fakes = Fakes::new().agent(|request, _| {
        if request.task_id == "s3" && request.role == AgentRole::Implement {
            AgentOutcome {
                status: AgentOutcomeStatus::Failed,
                summary: "Faltou contexto".to_owned(),
                retry_after_secs: None,
                findings: Vec::new(),
                ..Default::default()
            }
        } else {
            completed(Vec::new())
        }
    });
    fakes.backlog = vec![
        item("epic", None),
        WorkItem {
            status: "pronto para revisão".to_owned(),
            ..item("s0", Some("epic"))
        },
        item("s1", Some("epic")),
        WorkItem {
            depends_on: vec![DependencyRef {
                task_id: "s1".to_owned(),
                name: "Tarefa s1".to_owned(),
                status: "to do".to_owned(),
            }],
            dependency_notes: Some("Ticket 1".to_owned()),
            ..item("s2", Some("epic"))
        },
        item("s3", Some("epic")),
        item("s4", Some("epic")),
    ];
    let fakes = Arc::new(fakes);
    let run_id = format!("stack-{}", std::process::id());

    let result: RunResult = execute(&fakes, |client, queue| async move {
        client
            .start_workflow(
                NightRunWorkflow::run,
                RunRequest {
                    run_id: run_id.clone(),
                    task_refs: vec!["epic".to_owned()],
                    policy: policy(),
                    stacked: true,
                    repositories: Vec::new(),
                },
                WorkflowStartOptions::new(queue, run_id).build(),
            )
            .await
            .unwrap()
            .get_result(WorkflowGetResultOptions::default())
            .await
            .unwrap()
    })
    .await;

    let bases: Vec<_> = fakes
        .workspace_requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| (r.ticket.item.task_id.clone(), r.base_branch.clone()))
        .collect();
    assert_eq!(
        bases,
        [
            ("s1".to_owned(), Some("auto/s0".to_owned())),
            ("s2".to_owned(), Some("auto/s1".to_owned())),
            ("s3".to_owned(), Some("auto/s2".to_owned())),
        ]
    );
    let statuses: Vec<_> = result.report.outcomes.iter().map(|o| o.status).collect();
    assert_eq!(
        statuses,
        [
            TicketStatus::ReadyForReview,
            TicketStatus::ReadyForReview,
            TicketStatus::Blocked
        ]
    );
    assert_eq!(result.report.outcomes[1].base_branch.as_deref(), Some("auto/s1"));
    let review = fakes
        .updates()
        .into_iter()
        .find(|u| u.task_id == "s2" && u.add_tag.as_deref() == Some("auto-review"))
        .unwrap();
    assert!(review.comment.contains("auto/s2 (base: auto/s1)"));
    assert_eq!(result.report.waiting.len(), 1);
    assert_eq!(result.report.waiting[0].ticket.item.task_id, "s4");
    assert!(
        result.report.waiting[0]
            .reason
            .as_deref()
            .unwrap()
            .starts_with("A sequência parou em s3")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_repository_has_its_own_stack_and_a_stop_in_one_does_not_stop_the_other() {
    let mut fakes = Fakes::new().agent(|request, _| {
        if request.task_id == "fi1" && request.role == AgentRole::Implement {
            AgentOutcome {
                status: AgentOutcomeStatus::Failed,
                summary: "O código não está aqui".to_owned(),
                ..Default::default()
            }
        } else {
            completed(Vec::new())
        }
    });
    let tagged = |id: &str, repository: &str| WorkItem {
        tags: vec![format!("repo:{repository}")],
        ..item(id, Some("epic"))
    };
    fakes.backlog = vec![
        item("epic", None),
        item("a1", Some("epic")),
        tagged("fi1", "financial"),
        item("a2", Some("epic")),
        tagged("fi2", "financial"),
        tagged("x1", "unknown"),
        item("a3", Some("epic")),
    ];
    let fakes = Arc::new(fakes);
    let run_id = format!("repos-{}", std::process::id());

    let result: RunResult = execute(&fakes, |client, queue| async move {
        client
            .start_workflow(
                NightRunWorkflow::run,
                RunRequest {
                    run_id: run_id.clone(),
                    task_refs: vec!["epic".to_owned()],
                    policy: policy(),
                    stacked: true,
                    repositories: vec!["advance".to_owned(), "financial".to_owned()],
                },
                WorkflowStartOptions::new(queue, run_id).build(),
            )
            .await
            .unwrap()
            .get_result(WorkflowGetResultOptions::default())
            .await
            .unwrap()
    })
    .await;

    let bases: Vec<_> = fakes
        .workspace_requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| (r.ticket.item.task_id.clone(), r.base_branch.clone()))
        .collect();
    assert_eq!(
        bases,
        [
            ("a1".to_owned(), None),
            ("fi1".to_owned(), None),
            ("a2".to_owned(), Some("auto/a1".to_owned())),
            ("a3".to_owned(), Some("auto/a2".to_owned())),
        ]
    );
    assert_eq!(result.report.waiting.len(), 1);
    assert_eq!(result.report.waiting[0].ticket.item.task_id, "fi2");
    assert!(
        result.report.waiting[0]
            .reason
            .as_deref()
            .unwrap()
            .starts_with("A sequência parou em fi1")
    );
    assert_eq!(result.report.blocked.len(), 1);
    assert_eq!(result.report.blocked[0].ticket.item.task_id, "x1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comments_round_pushes_a_new_commit_and_resolves_the_fixed_threads() {
    let fakes = Arc::new(Fakes::new().agent(|request, _| match request.role {
        AgentRole::AddressComments => answered(&[("th-1", ReplyAction::Fixed), ("th-2", ReplyAction::Fixed)]),
        _ => completed(Vec::new()),
    }));

    let outcome = run_comments(&fakes, comments_request(&["th-1", "th-2"])).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(outcome.commit.as_deref(), Some("def456"));
    let sync = fakes.syncs.lock().unwrap()[0].clone();
    assert_eq!(sync.base_branch.as_deref(), Some("main"));
    assert_eq!(fakes.pushes.lock().unwrap()[0].round, "20261214-120000");

    let request = &fakes.requests()[0];
    assert_eq!(request.role, AgentRole::AddressComments);
    assert_eq!(request.round.as_deref(), Some("20261214-120000"));
    assert_eq!(request.threads.len(), 2);

    let replies = fakes.replies();
    assert_eq!(replies.len(), 2);
    assert!(replies.iter().all(|r| r.resolve));
    assert!(replies[0].body.contains("resposta th-1"));
    assert!(replies[0].body.contains("Corrigido em def456"));
    assert_eq!(replies[0].pr_url, "https://github.com/acme/repo/pull/7");

    let updates = fakes.updates();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].status, None);
    assert!(updates[0].comment.contains("2 comentário(s) corrigido(s)"));
    let kinds: Vec<StepKind> = outcome.steps.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            StepKind::AddressComments,
            StepKind::QualityGates,
            StepKind::Publish,
            StepKind::Reply
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_or_unanswered_thread_gets_a_reply_and_stays_open() {
    let fakes =
        Arc::new(Fakes::new().agent(|_, _| answered(&[("th-1", ReplyAction::Fixed), ("th-2", ReplyAction::Declined)])));

    let outcome = run_comments(&fakes, comments_request(&["th-1", "th-2", "th-3"])).await;

    let replies = fakes.replies();
    let resolved: Vec<(&str, bool)> = replies.iter().map(|r| (r.thread_id.as_str(), r.resolve)).collect();
    assert_eq!(resolved, [("th-1", true), ("th-2", false), ("th-3", false)]);
    assert!(!replies[1].body.contains("Corrigido em"));
    assert!(replies[2].body.contains("Não consegui tratar"));
    assert_eq!(outcome.replies[2].action, ReplyAction::Declined);
}

#[tokio::test(flavor = "multi_thread")]
async fn failing_gates_after_the_comments_are_fixed_before_pushing() {
    let fakes = Arc::new(
        Fakes::new()
            .agent(|request, _| match request.role {
                AgentRole::AddressComments => answered(&[("th-1", ReplyAction::Fixed)]),
                _ => completed(Vec::new()),
            })
            .gates(|run| if run == 1 { failed() } else { passed() }),
    );

    let outcome = run_comments(&fakes, comments_request(&["th-1"])).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(outcome.corrections_used, 1);
    let roles: Vec<AgentRole> = fakes.requests().iter().map(|r| r.role).collect();
    assert_eq!(roles, [AgentRole::AddressComments, AgentRole::Fix]);
    assert_eq!(fakes.pushes.lock().unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_comments_round_the_agent_does_not_finish_answers_no_thread() {
    let fakes = Arc::new(Fakes::new().agent(|_, _| AgentOutcome {
        status: AgentOutcomeStatus::Failed,
        summary: "sem JSON".to_owned(),
        ..Default::default()
    }));

    let outcome = run_comments(&fakes, comments_request(&["th-1"])).await;

    assert_eq!(outcome.status, TicketStatus::Blocked);
    assert!(fakes.pushes.lock().unwrap().is_empty());
    assert!(fakes.replies().is_empty());
    assert!(fakes.updates()[0].comment.contains("Nenhuma thread foi respondida"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_round_that_changes_no_code_still_answers_the_threads() {
    let fakes = Arc::new(
        Fakes::new()
            .unchanged()
            .agent(|_, _| answered(&[("th-1", ReplyAction::Declined)])),
    );

    let outcome = run_comments(&fakes, comments_request(&["th-1"])).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    assert_eq!(outcome.commit, None);
    let replies = fakes.replies();
    assert_eq!(replies.len(), 1);
    assert!(!replies[0].resolve);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limited_profile_hands_the_comments_over_to_the_next() {
    let fakes = Arc::new(Fakes::new().agent(|request, _| {
        if request.profile.name == "claude-work" {
            rate_limited()
        } else {
            answered(&[("th-1", ReplyAction::Fixed)])
        }
    }));

    let outcome = run_comments(&fakes, comments_request(&["th-1"])).await;

    assert_eq!(outcome.status, TicketStatus::ReadyForReview);
    let profiles: Vec<String> = fakes.requests().iter().map(|r| r.profile.name.clone()).collect();
    assert_eq!(profiles, ["claude-work", "claude"]);
    assert!(fakes.replies()[0].resolve);
}

async fn run_comments(fakes: &Arc<Fakes>, request: CommentsRequest) -> CommentsOutcome {
    execute(fakes, |client, queue| async move {
        client
            .start_workflow(
                CommentsWorkflow::run,
                request,
                WorkflowStartOptions::new(queue, "comments-test").build(),
            )
            .await
            .unwrap()
            .get_result(WorkflowGetResultOptions::default())
            .await
            .unwrap()
    })
    .await
}

fn comments_request(thread_ids: &[&str]) -> CommentsRequest {
    CommentsRequest {
        run_id: "run-test".to_owned(),
        round: "20261214-120000".to_owned(),
        ticket: TicketContext {
            item: item("t1", None),
            ancestors: Vec::new(),
        },
        policy: policy(),
        pr_url: "https://github.com/acme/repo/pull/7".to_owned(),
        base_branch: "main".to_owned(),
        threads: thread_ids
            .iter()
            .map(|id| ReviewThread {
                id: (*id).to_owned(),
                path: Some("src/lib.rs".to_owned()),
                line: Some(10),
                outdated: false,
                comments: vec![ThreadComment {
                    author: "revisora".to_owned(),
                    body: format!("ajuste {id}"),
                    url: String::new(),
                }],
            })
            .collect(),
    }
}

fn answered(replies: &[(&str, ReplyAction)]) -> AgentOutcome {
    AgentOutcome {
        replies: replies
            .iter()
            .map(|(id, action)| ThreadReply {
                thread_id: (*id).to_owned(),
                action: *action,
                reply: format!("resposta {id}"),
            })
            .collect(),
        ..completed(Vec::new())
    }
}

async fn run_ticket(fakes: &Arc<Fakes>, request: TicketRequest) -> TicketOutcome {
    execute(fakes, |client, queue| async move {
        client
            .start_workflow(
                TicketWorkflow::run,
                request,
                WorkflowStartOptions::new(queue, "ticket-test").build(),
            )
            .await
            .unwrap()
            .get_result(WorkflowGetResultOptions::default())
            .await
            .unwrap()
    })
    .await
}

async fn execute<T, F, Fut>(fakes: &Arc<Fakes>, body: F) -> T
where
    F: FnOnce(temporalio_client::Client, String) -> Fut,
    Fut: Future<Output = T>,
{
    let env = WorkflowEnvironment::start_local(LocalWorkflowEnvironmentOptions::default())
        .await
        .unwrap();
    let queue = "factory-test".to_owned();
    let activities = FactoryActivities {
        tracker: fakes.clone(),
        workspaces: fakes.clone(),
        agents: fakes.clone(),
        gates: fakes.clone(),
        publisher: fakes.clone(),
        reports: fakes.clone(),
        reviews: fakes.clone(),
        context: None,
    };
    let runtime = Runtime::from_current_tokio(Default::default()).unwrap();
    let worker = Worker::new(
        &runtime,
        env.client().clone(),
        worker_options(&queue, activities).unwrap(),
    )
    .unwrap();

    let mut output = None;
    worker
        .run_until(async {
            output = Some(body(env.client().clone(), queue.clone()).await);
        })
        .await
        .unwrap();

    env.shutdown().await.unwrap();
    output.unwrap()
}

fn policy() -> RunPolicy {
    RunPolicy {
        agent_profiles: ["claude-work", "claude", "codex"]
            .map(|name| AgentProfile {
                name: name.to_owned(),
                provider: "claude".to_owned(),
                home: None,
            })
            .to_vec(),
        statuses: TrackerStatuses {
            ready_for_development: vec!["to do".to_owned()],
            done: vec!["complete".to_owned()],
            in_development: "em desenvolvimento".to_owned(),
            ready_for_review: "pronto para revisão".to_owned(),
            blocked: None,
            in_development_tag: "auto-dev".to_owned(),
            ready_for_review_tag: "auto-review".to_owned(),
            blocked_tag: "auto-blocked".to_owned(),
        },
        max_corrections: 2,
        rate_limit_cooldown_secs: 2,
        max_rate_limit_waits: 2,
    }
}

fn ticket_request(policy: RunPolicy, cooldowns: Cooldowns) -> TicketRequest {
    TicketRequest {
        run_id: "run-test".to_owned(),
        ticket: TicketContext {
            item: item("t1", None),
            ancestors: Vec::new(),
        },
        policy,
        cooldowns,
        base_branch: None,
    }
}

fn item(id: &str, parent: Option<&str>) -> WorkItem {
    WorkItem {
        task_id: id.to_owned(),
        custom_id: None,
        name: format!("Tarefa {id}"),
        url: format!("https://app.clickup.com/t/{id}"),
        status: "to do".to_owned(),
        parent_id: parent.map(ToOwned::to_owned),
        description: String::new(),
        acceptance_criteria: vec!["critério".to_owned()],
        depends_on: Vec::new(),
        tags: Vec::new(),
        dependency_notes: None,
    }
}

fn completed(findings: Vec<ReviewFinding>) -> AgentOutcome {
    AgentOutcome {
        status: AgentOutcomeStatus::Completed,
        summary: "ok".to_owned(),
        retry_after_secs: None,
        findings,
        ..Default::default()
    }
}

fn rate_limited() -> AgentOutcome {
    AgentOutcome {
        status: AgentOutcomeStatus::RateLimited,
        summary: "limite".to_owned(),
        retry_after_secs: Some(2),
        findings: Vec::new(),
        ..Default::default()
    }
}

fn passed() -> GateReport {
    GateReport {
        passed: true,
        checks: vec![GateCheck {
            name: "tests".to_owned(),
            passed: true,
            summary: "ok".to_owned(),
        }],
    }
}

fn failed() -> GateReport {
    GateReport {
        passed: false,
        checks: vec![GateCheck {
            name: "tests".to_owned(),
            passed: false,
            summary: "2 falharam".to_owned(),
        }],
    }
}
