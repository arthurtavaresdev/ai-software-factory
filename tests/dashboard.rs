use std::path::{Path, PathBuf};

use app::services::dashboard::{Dashboard, transcript_path, usage_by_profile};
use app::support::factory::{
    AgentUsage, Cooldowns, PlanDecision, PlannedItem, ReviewFinding, RunReport, StepKind, StepStatus, TicketContext,
    TicketOutcome, TicketStatus, TicketStep, WorkItem,
};
use laravel::testing::prelude::*;

const RUN: &str = "run-1";
const TRANSCRIPT: &str = "runs/run-1/transcripts/t1/00-implement-claude.jsonl";
const LEAKED: &str = "runs/run-2/transcripts/t9/00-implement-claude.jsonl";

fn artifacts(name: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("factory-dashboard-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    directory
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn fixture(name: &str) -> PathBuf {
    let directory = artifacts(name);
    let report = RunReport {
        run_id: RUN.to_owned(),
        started_at: 1_700_000_000,
        finished_at: 1_700_003_600,
        outcomes: vec![outcome()],
        waiting: Vec::new(),
        blocked: vec![PlannedItem {
            ticket: TicketContext {
                item: item("t2", "Sem critérios"),
                ancestors: Vec::new(),
            },
            decision: PlanDecision::Blocked,
            reason: Some("Sem critérios de aceite".to_owned()),
        }],
    };
    write(
        &directory.join("runs").join(RUN).join("report.json"),
        &serde_json::to_string(&report).unwrap(),
    );
    write(
        &directory.join(TRANSCRIPT),
        "{\"type\":\"system\",\"subtype\":\"init\"}\n{\"type\":\"result\",\"subtype\":\"success\"}\n",
    );
    write(
        &directory.join("runs/run-1/transcripts/t1/00-implement-claude.prompt.md"),
        "Implemente o ticket T-1",
    );
    write(
        &directory.join("runs/run-1/transcripts/t1/00-implement-claude.stderr.log"),
        "aviso do CLI",
    );
    write(&directory.join(LEAKED), "{\"type\":\"segredo\"}\n");
    directory
}

fn app_for(directory: &Path) -> Application {
    app::testing::configure()
        .with_env("FACTORY_ARTIFACTS_PATH", directory.display().to_string())
        .with_env("FACTORY_POLICY_PATH", "policies/default.json")
        .with_env("TEMPORAL_ADDRESS", "http://127.0.0.1:1")
        .create()
}

#[laravel::test(app = dashboard_app)]
async fn each_task_links_to_the_runs_it_took_part_in(_app: Application) {
    let dashboard = Dashboard::new(fixture("task-runs"), Default::default(), None);

    let runs = dashboard.task_runs().await;

    assert_eq!(runs["t1"].len(), 1);
    assert_eq!(runs["t1"][0].run_id, RUN);
    assert_eq!(runs["t1"][0].status, "ready_for_review");
    assert_eq!(runs["t1"][0].href, "/runs/run-1/tickets/t1");
    assert_eq!(runs["t2"][0].status, "planning_blocked");
}

fn comments_app() -> Application {
    let directory = fixture("comments");
    let tickets = directory.join("simulation.json");
    write(
        &tickets,
        &serde_json::json!({
            "tasks": [{"id": "t1", "custom_id": "T-1", "name": "Criar endpoint", "status": "pronto para revisão",
                        "parent_id": null, "acceptance_criteria": ["Retorna 201"]}],
            "review_threads": {"t1": [
                {"id": "TH-1", "path": "src/a.rs", "line": 3, "comments": [{"author": "ana", "body": "Renomeie"}]},
                {"id": "TH-2", "comments": [{"author": "bia", "body": "Falta teste"}]}
            ]}
        })
        .to_string(),
    );
    app::testing::configure()
        .with_env("FACTORY_ARTIFACTS_PATH", directory.display().to_string())
        .with_env("FACTORY_POLICY_PATH", "policies/default.json")
        .with_env("FACTORY_SIMULATION_FIXTURE", tickets.display().to_string())
        .with_env("FACTORY_TRACKER", "simulation")
        .with_env("FACTORY_PULL_REQUESTS", "false")
        .with_env("FACTORY_REPOSITORY_PATH", "")
        .with_env("TEMPORAL_ADDRESS", "http://127.0.0.1:1")
        .create()
}

#[laravel::test(app = comments_app)]
async fn the_comments_page_offers_the_open_threads_of_the_pull_request(app: Application) {
    let page = app.get("/runs/run-1/tickets/t1/comments").await.assert_inertia();
    page.component("Dashboard/Comments")
        .equals("pr_url", "https://github.com/acme/app/pull/7")
        .equals("display_id", "T-1")
        .equals("live", false)
        .equals("round", serde_json::Value::Null);

    page.load_deferred_props()
        .await
        .has_count("listing.threads", 2)
        .equals("listing.threads.0.id", "TH-1")
        .equals("listing.threads.1.comments.0.author", "bia")
        .equals("listing.error", serde_json::Value::Null);
}

#[laravel::test(app = comments_app)]
async fn a_ticket_without_a_pull_request_has_no_comments_page(app: Application) {
    app.get("/runs/run-1/tickets/t2/comments").await.assert_not_found();
}

#[laravel::test(app = comments_app)]
async fn starting_a_round_needs_at_least_one_open_thread(app: Application) {
    app.post("/runs/run-1/tickets/t1/comments")
        .json(serde_json::json!({"threads": [], "all": false}))
        .await
        .assert_invalid(&["threads"]);

    app.post("/runs/run-1/tickets/t1/comments")
        .json(serde_json::json!({"threads": ["TH-9"], "all": false}))
        .await
        .assert_invalid_messages(&[(
            "threads",
            "Não foi possível iniciar a rodada: A thread TH-9 não está aberta na pull request",
        )]);
}

fn dashboard_app() -> Application {
    app_for(&fixture("pages"))
}

fn empty_app() -> Application {
    app_for(&artifacts("empty"))
}

#[laravel::test(app = dashboard_app)]
async fn the_runs_page_lists_finished_runs_from_their_reports(app: Application) {
    app.get("/")
        .await
        .assert_inertia()
        .component("Dashboard/Runs")
        .equals("temporal_available", false)
        .has_count("runs", 1)
        .equals("runs.0.run_id", RUN)
        .equals("runs.0.status", "completed")
        .equals("runs.0.counts.ready_for_review", 1)
        .equals("runs.0.counts.blocked", 1)
        .has_count("active", 0)
        .has_count("pull_requests", 1)
        .equals("pull_requests.0.url", "https://github.com/acme/app/pull/7")
        .has_count("usage", 1)
        .equals("usage.0.profile", "claude-work")
        .equals("usage.0.input_tokens", 1200)
        .equals("usage.0.output_tokens", 300);
}

fn temporal_ui_app() -> Application {
    app::testing::configure()
        .with_env("FACTORY_ARTIFACTS_PATH", fixture("temporal-ui").display().to_string())
        .with_env("FACTORY_POLICY_PATH", "policies/default.json")
        .with_env("TEMPORAL_ADDRESS", "http://127.0.0.1:1")
        .with_env("TEMPORAL_UI_URL", "http://temporal.test/")
        .with_env("TEMPORAL_NAMESPACE", "fabrica")
        .create()
}

#[laravel::test(app = temporal_ui_app)]
async fn runs_and_the_tickets_that_ran_link_to_their_workflows_in_the_temporal_ui(app: Application) {
    let run = "http://temporal.test/namespaces/fabrica/workflows/run-1";
    let ticket = "http://temporal.test/namespaces/fabrica/workflows/run-1-ticket-t1";

    app.get("/").await.assert_inertia().equals("runs.0.temporal_url", run);
    app.get("/runs/run-1")
        .await
        .assert_inertia()
        .equals("run.temporal_url", run)
        .equals("tickets.0.temporal_url", ticket);
    app.get("/runs/run-1/tickets/t1")
        .await
        .assert_inertia()
        .equals("temporal_url", ticket);
    app.get("/runs/run-1/tickets/t2")
        .await
        .assert_inertia()
        .equals("temporal_url", serde_json::Value::Null);
}

#[laravel::test(app = empty_app)]
async fn the_runs_page_works_without_any_run(app: Application) {
    app.get("/")
        .await
        .assert_inertia()
        .component("Dashboard/Runs")
        .has_count("runs", 0)
        .has_count("usage", 0);
}

#[laravel::test(app = dashboard_app)]
async fn the_run_page_shows_each_ticket_and_the_blocked_ones(app: Application) {
    app.get("/runs/run-1")
        .await
        .assert_inertia()
        .component("Dashboard/Run")
        .equals("live", false)
        .equals("report_available", true)
        .has_count("tickets", 1)
        .equals("tickets.0.task_id", "t1")
        .equals("tickets.0.findings", 2)
        .equals("tickets.0.blocking_findings", 1)
        .equals("tickets.0.change_url", "https://github.com/acme/app/pull/7")
        .has_count("blocked", 1)
        .equals("blocked.0.reason", "Sem critérios de aceite");
}

#[laravel::test(app = dashboard_app)]
async fn the_ticket_page_shows_steps_and_every_finding(app: Application) {
    app.get("/runs/run-1/tickets/t1")
        .await
        .assert_inertia()
        .component("Dashboard/Ticket")
        .equals("display_id", "T-1")
        .has_count("steps", 3)
        .equals("steps.0.kind", "implement")
        .equals("steps.0.transcript", TRANSCRIPT)
        .has_count("findings", 2)
        .equals("findings.1.severity", "low");
}

#[laravel::test(app = dashboard_app)]
async fn a_ticket_blocked_in_planning_shows_its_reason(app: Application) {
    app.get("/runs/run-1/tickets/t2")
        .await
        .assert_inertia()
        .component("Dashboard/Ticket")
        .equals("summary", "Sem critérios de aceite")
        .has_count("steps", 0);
}

#[laravel::test(app = dashboard_app)]
async fn the_transcript_page_reads_the_stream_prompt_and_stderr(app: Application) {
    app.get("/runs/run-1/tickets/t1/steps/0")
        .await
        .assert_inertia()
        .component("Dashboard/Transcript")
        .equals("available", true)
        .equals("live", false)
        .equals("provider", "claude")
        .equals("truncated", false)
        .satisfies("entries", |entries: Vec<serde_json::Value>| !entries.is_empty())
        .equals("prompt", "Implemente o ticket T-1")
        .equals("stderr", "aviso do CLI");
}

#[laravel::test(app = dashboard_app)]
async fn a_step_whose_transcript_points_to_another_run_is_not_read(app: Application) {
    app.get("/runs/run-1/tickets/t1/steps/1")
        .await
        .assert_inertia()
        .component("Dashboard/Transcript")
        .equals("available", false)
        .has_count("entries", 0)
        .equals("prompt", serde_json::Value::Null);
}

#[laravel::test(app = dashboard_app)]
async fn unknown_runs_tickets_and_steps_are_not_found(app: Application) {
    app.get("/runs/run-9").await.assert_not_found();
    app.get("/runs/run-1/tickets/t9").await.assert_not_found();
    app.get("/runs/run-1/tickets/t1/steps/42").await.assert_not_found();
    app.get("/runs/..%2Frun-1").await.assert_not_found();
}

#[test]
fn a_transcript_path_outside_the_run_directory_is_rejected() {
    let directory = fixture("paths");
    let outside = artifacts("outside");
    write(&outside.join("secret.jsonl"), "segredo");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.join("secret.jsonl"),
        directory.join("runs/run-1/transcripts/t1/link.jsonl"),
    )
    .unwrap();

    assert!(transcript_path(&directory, RUN, TRANSCRIPT).is_some());
    assert!(transcript_path(&directory, RUN, LEAKED).is_none());
    assert!(
        transcript_path(
            &directory,
            RUN,
            "runs/run-1/../run-2/transcripts/t9/00-implement-claude.jsonl"
        )
        .is_none()
    );
    assert!(transcript_path(&directory, RUN, "/etc/passwd").is_none());
    assert!(transcript_path(&directory, RUN, "runs/run-1/report.json/..").is_none());
    assert!(transcript_path(&directory, "..", "runs/run-1/report.json").is_none());
    assert!(transcript_path(&directory, RUN, "runs/run-1/transcripts/t1/link.jsonl").is_none());
    assert!(transcript_path(&directory, RUN, "runs/run-1/transcripts/t1/missing.jsonl").is_none());
}

#[test]
fn usage_is_summed_per_profile_with_active_cooldowns() {
    let mut steps = outcome().steps;
    steps.push(step(
        3,
        StepKind::Review,
        Some("codex"),
        StepStatus::RateLimited,
        None,
        None,
    ));
    let cooldowns = Cooldowns::from([("codex".to_owned(), 2_000), ("claude".to_owned(), 500)]);

    let usage = usage_by_profile(&steps, &cooldowns, 1_000);

    let profiles: Vec<_> = usage.iter().map(|u| u.profile.as_str()).collect();
    assert_eq!(profiles, ["claude-work", "codex"]);
    assert_eq!(usage[0].runs, 2);
    assert_eq!(usage[0].completed, 2);
    assert_eq!(usage[0].input_tokens, 1200);
    assert!((usage[0].cost_usd - 0.42).abs() < 1e-9);
    assert_eq!(usage[0].cooldown_until, None);
    assert_eq!(usage[1].rate_limited, 1);
    assert_eq!(usage[1].cooldown_until, Some(2_000));
}

fn outcome() -> TicketOutcome {
    TicketOutcome {
        task_id: "t1".to_owned(),
        display_id: "T-1".to_owned(),
        name: "Criar endpoint".to_owned(),
        url: "https://app.clickup.com/t/t1".to_owned(),
        status: TicketStatus::ReadyForReview,
        summary: "Pronto para revisão".to_owned(),
        change_url: Some("https://github.com/acme/app/pull/7".to_owned()),
        test_summary: Some("dotnet test: ok".to_owned()),
        corrections_used: 0,
        cooldowns: Cooldowns::new(),
        branch: Some("auto/t-1".to_owned()),
        base_branch: Some("main".to_owned()),
        steps: vec![
            step(
                0,
                StepKind::Implement,
                Some("claude-work"),
                StepStatus::Completed,
                Some(TRANSCRIPT),
                Some(AgentUsage {
                    input_tokens: 1000,
                    output_tokens: 200,
                    cost_usd: Some(0.40),
                    duration_ms: 60_000,
                    turns: 12,
                    ..Default::default()
                }),
            ),
            step(
                1,
                StepKind::Review,
                Some("claude-work"),
                StepStatus::Completed,
                Some(LEAKED),
                Some(AgentUsage {
                    input_tokens: 200,
                    output_tokens: 100,
                    cost_usd: Some(0.02),
                    ..Default::default()
                }),
            ),
            step(2, StepKind::Publish, None, StepStatus::Completed, None, None),
        ],
        findings: vec![
            finding("high", "Falta o filtro de tenant"),
            finding("low", "Nome pouco claro"),
        ],
        started_at: 1_700_000_000,
        finished_at: 1_700_003_000,
        ticket: None,
    }
}

fn step(
    index: u32,
    kind: StepKind,
    profile: Option<&str>,
    status: StepStatus,
    transcript: Option<&str>,
    usage: Option<AgentUsage>,
) -> TicketStep {
    TicketStep {
        index,
        kind,
        profile: profile.map(ToOwned::to_owned),
        status,
        summary: "ok".to_owned(),
        findings: Vec::new(),
        transcript: transcript.map(ToOwned::to_owned),
        usage,
        started_at: 1_700_000_000 + u64::from(index) * 60,
        finished_at: Some(1_700_000_030 + u64::from(index) * 60),
    }
}

fn finding(severity: &str, message: &str) -> ReviewFinding {
    ReviewFinding {
        severity: severity.to_owned(),
        message: message.to_owned(),
        file: Some("src/Api/Endpoints.cs".to_owned()),
        line: Some(10),
    }
}

fn item(task_id: &str, name: &str) -> WorkItem {
    WorkItem {
        task_id: task_id.to_owned(),
        custom_id: None,
        name: name.to_owned(),
        url: format!("https://app.clickup.com/t/{task_id}"),
        status: "to do".to_owned(),
        parent_id: None,
        description: String::new(),
        acceptance_criteria: Vec::new(),
        depends_on: Vec::new(),
        tags: Vec::new(),
        dependency_notes: None,
    }
}
