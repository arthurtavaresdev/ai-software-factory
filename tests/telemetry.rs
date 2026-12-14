use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use app::services::ports::{PortResult, ReportWriter};
use app::services::simulation::Simulation;
use app::services::telemetry::{
    self, FactoryIds, TracedReports, run_span_id, run_trace_id, ticket_span_id, trace_id, with_ids,
};
use app::support::factory::{
    AgentProfile, AgentRequest, AgentRole, GateRequest, RunReport, TicketContext, TicketOutcome, TicketStatus,
    WorkItem, Workspace,
};
use app::workflows::FactoryActivities;
use async_trait::async_trait;
use laravel::config::Env;
use laravel::config::opentelemetry::OpenTelemetry;
use opentelemetry::trace::{SpanId, Status, Tracer, TracerProvider};
use opentelemetry::{Context, Value};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use temporalio_sdk::testing::ActivityEnvironment;
use tracing_subscriber::layer::SubscriberExt;

struct Collector {
    exporter: InMemorySpanExporter,
    provider: SdkTracerProvider,
}

impl Collector {
    fn new() -> Self {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .with_id_generator(FactoryIds::default())
            .build();
        Self { exporter, provider }
    }

    fn subscriber(&self) -> impl tracing::Subscriber + Send + Sync {
        tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(self.provider.tracer("test")))
    }

    fn spans(&self) -> Vec<SpanData> {
        let _ = self.provider.force_flush();
        self.exporter.get_finished_spans().unwrap()
    }
}

struct FailingReports;

#[async_trait]
impl ReportWriter for FailingReports {
    async fn write(&self, _report: RunReport) -> PortResult<String> {
        anyhow::bail!("disco cheio ao gravar com token=abc123")
    }
}

struct SavedReports;

#[async_trait]
impl ReportWriter for SavedReports {
    async fn write(&self, report: RunReport) -> PortResult<String> {
        Ok(format!("/tmp/{}/report.md", report.run_id))
    }
}

fn activities(reports: Arc<dyn ReportWriter>) -> FactoryActivities {
    let simulation = Simulation::load(
        Path::new("tickets/simulation.json"),
        std::env::temp_dir().join("factory-telemetry-test"),
        Duration::ZERO,
    )
    .unwrap();
    FactoryActivities {
        tracker: simulation.clone(),
        workspaces: simulation.clone(),
        agents: simulation.clone(),
        gates: simulation.clone(),
        publisher: simulation.clone(),
        reports,
        reviews: simulation,
        context: None,
    }
}

fn item() -> WorkItem {
    WorkItem {
        task_id: "t1".to_owned(),
        custom_id: Some("FEAT-1".to_owned()),
        name: "Criar solicitação".to_owned(),
        url: "https://app.clickup.com/t/t1".to_owned(),
        status: "to do".to_owned(),
        parent_id: None,
        description: "SEGREDO-DESCRICAO".to_owned(),
        acceptance_criteria: vec!["SEGREDO-CRITERIO".to_owned()],
        depends_on: Vec::new(),
        tags: Vec::new(),
        dependency_notes: None,
    }
}

fn workspace() -> Workspace {
    Workspace {
        path: "/tmp/t1".to_owned(),
        branch: "auto/feat-1".to_owned(),
        base_branch: "main".to_owned(),
        base_commit: "abc".to_owned(),
    }
}

fn agent_request(step: u32) -> AgentRequest {
    AgentRequest {
        run_id: "run-1".to_owned(),
        task_id: "t1".to_owned(),
        profile: AgentProfile {
            name: "claude-work".to_owned(),
            provider: "claude".to_owned(),
            home: None,
        },
        role: AgentRole::Implement,
        workspace: workspace(),
        ticket: TicketContext {
            item: item(),
            ancestors: Vec::new(),
        },
        handoff: vec!["SEGREDO-HANDOFF".to_owned()],
        diagnostics: Some("SEGREDO-DIAGNOSTICO".to_owned()),
        step,
        threads: Vec::new(),
        round: None,
    }
}

fn outcome(started_at: u64, finished_at: u64) -> TicketOutcome {
    TicketOutcome {
        task_id: "t1".to_owned(),
        display_id: "FEAT-1".to_owned(),
        name: "Criar solicitação".to_owned(),
        url: "https://app.clickup.com/t/t1".to_owned(),
        status: TicketStatus::ReadyForReview,
        summary: "Pronto para revisão".to_owned(),
        change_url: Some("https://github.com/acme/api/pull/7".to_owned()),
        test_summary: None,
        corrections_used: 1,
        cooldowns: Default::default(),
        branch: Some("auto/feat-1".to_owned()),
        base_branch: Some("main".to_owned()),
        steps: Vec::new(),
        findings: Vec::new(),
        started_at,
        finished_at,
        ticket: None,
    }
}

fn report() -> RunReport {
    RunReport {
        run_id: "run-1".to_owned(),
        started_at: 900,
        finished_at: 2_100,
        outcomes: vec![outcome(1_000, 2_000)],
        waiting: Vec::new(),
        blocked: Vec::new(),
    }
}

fn attribute<'a>(span: &'a SpanData, key: &str) -> Option<&'a Value> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| &kv.value)
}

#[tokio::test(flavor = "current_thread")]
async fn every_attempt_of_a_ticket_stage_lands_in_the_ticket_trace_under_its_root_span() {
    let collector = Collector::new();
    let _guard = tracing::subscriber::set_default(collector.subscriber());
    let env = ActivityEnvironment::builder_with_default()
        .register_activities(activities(Arc::new(SavedReports)))
        .build();

    env.run(FactoryActivities::execute_agent, agent_request(0))
        .await
        .unwrap();
    env.run(FactoryActivities::execute_agent, agent_request(1))
        .await
        .unwrap();
    env.run(
        FactoryActivities::run_quality_gates,
        GateRequest {
            task_id: "t1".to_owned(),
            workspace: workspace(),
            run_id: Some("run-1".to_owned()),
        },
    )
    .await
    .unwrap();

    let spans = collector.spans();
    let names: Vec<_> = spans.iter().map(|s| s.name.to_string()).collect();
    assert_eq!(
        names,
        [
            "factory.agent.execute",
            "factory.agent.execute",
            "factory.quality_gates.run"
        ]
    );
    for span in &spans {
        assert_eq!(span.span_context.trace_id(), trace_id("run-1", "t1"));
        assert_eq!(span.parent_span_id, ticket_span_id("run-1", "t1"));
        assert!(span.parent_span_is_remote);
        assert_eq!(attribute(span, "factory.run_id"), Some(&Value::from("run-1")));
        assert_eq!(attribute(span, "factory.attempt"), Some(&Value::I64(1)));
    }
    assert_eq!(
        attribute(&spans[0], "factory.agent.profile"),
        Some(&Value::from("claude-work"))
    );
    assert_eq!(
        attribute(&spans[0], "factory.agent.role"),
        Some(&Value::from("implement"))
    );
    assert_eq!(attribute(&spans[1], "factory.agent.step"), Some(&Value::I64(1)));
    assert_eq!(attribute(&spans[0], "factory.outcome"), Some(&Value::from("completed")));
    assert!(attribute(&spans[2], "factory.gates.passed").is_some());
}

#[tokio::test(flavor = "current_thread")]
async fn no_stage_span_carries_the_prompt_or_the_ticket_text() {
    let collector = Collector::new();
    let _guard = tracing::subscriber::set_default(collector.subscriber());
    let env = ActivityEnvironment::builder_with_default()
        .register_activities(activities(Arc::new(SavedReports)))
        .build();

    env.run(FactoryActivities::execute_agent, agent_request(0))
        .await
        .unwrap();

    let spans = collector.spans();
    assert_eq!(spans.len(), 1);
    for kv in &spans[0].attributes {
        assert!(
            !kv.value.as_str().contains("SEGREDO"),
            "{} vazou texto do ticket ou do prompt",
            kv.key
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_failed_activity_marks_its_span_as_failed_without_quoting_the_error() {
    let collector = Collector::new();
    let _guard = tracing::subscriber::set_default(collector.subscriber());
    let env = ActivityEnvironment::builder_with_default()
        .register_activities(activities(Arc::new(FailingReports)))
        .build();

    assert!(env.run(FactoryActivities::write_report, report()).await.is_err());

    let spans = collector.spans();
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].name, "factory.report.write");
    assert_eq!(spans[0].span_context.trace_id(), run_trace_id("run-1"));
    assert_eq!(spans[0].parent_span_id, run_span_id("run-1"));
    match &spans[0].status {
        Status::Error { description } => assert!(!description.contains("token")),
        other => panic!("o span deveria estar com erro, veio {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_root_spans_carry_the_deterministic_ids_and_the_recorded_times_once() {
    let collector = Collector::new();
    let reports = TracedReports::new(Arc::new(SavedReports), Some(collector.provider.tracer("factory")));

    reports.write(report()).await.unwrap();
    reports.write(report()).await.unwrap();

    let spans = collector.spans();
    let names: Vec<_> = spans.iter().map(|s| s.name.to_string()).collect();
    assert_eq!(names, ["factory.ticket", "factory.run"]);

    let ticket = &spans[0];
    assert_eq!(ticket.span_context.trace_id(), trace_id("run-1", "t1"));
    assert_eq!(ticket.span_context.span_id(), ticket_span_id("run-1", "t1"));
    assert_eq!(ticket.parent_span_id, SpanId::INVALID);
    assert_eq!(ticket.start_time, UNIX_EPOCH + Duration::from_secs(1_000));
    assert_eq!(ticket.end_time, UNIX_EPOCH + Duration::from_secs(2_000));
    assert_eq!(
        attribute(ticket, "factory.status"),
        Some(&Value::from("ready_for_review"))
    );
    assert_eq!(attribute(ticket, "factory.corrections"), Some(&Value::I64(1)));

    let run = &spans[1];
    assert_eq!(run.span_context.trace_id(), run_trace_id("run-1"));
    assert_eq!(run.span_context.span_id(), run_span_id("run-1"));
    assert_eq!(run.start_time, UNIX_EPOCH + Duration::from_secs(900));
    assert_eq!(run.end_time, UNIX_EPOCH + Duration::from_secs(2_100));
    assert_eq!(run.links.links[0].span_context.span_id(), ticket_span_id("run-1", "t1"));
}

#[test]
fn forced_ids_stay_on_their_thread_and_are_restored_right_after() {
    let collector = Collector::new();
    let tracer = Arc::new(collector.provider.tracer("factory"));
    let forced = (trace_id("run-1", "t1"), ticket_span_id("run-1", "t1"));
    let outer = (trace_id("run-1", "t2"), ticket_span_id("run-1", "t2"));
    let ids = |span: &opentelemetry_sdk::trace::Span| {
        use opentelemetry::trace::Span as _;
        (span.span_context().trace_id(), span.span_context().span_id())
    };

    with_ids(outer.0, outer.1, || {
        let inside = with_ids(forced.0, forced.1, || {
            let other_thread = {
                let tracer = tracer.clone();
                std::thread::spawn(move || {
                    let span = tracer.start_with_context("concurrent", &Context::new());
                    ids(&span)
                })
                .join()
                .unwrap()
            };
            assert_ne!(other_thread.0, forced.0);
            assert_ne!(other_thread.1, forced.1);
            ids(&tracer.start_with_context("forced", &Context::new()))
        });
        assert_eq!(inside, forced);
        assert_eq!(ids(&tracer.start_with_context("outer", &Context::new())), outer);
    });

    let after = ids(&tracer.start_with_context("after", &Context::new()));
    assert_ne!(after.0, forced.0);
    assert_ne!(after.0, outer.0);

    let panicked = std::panic::catch_unwind(|| with_ids(forced.0, forced.1, || panic!("falha ao montar o span")));
    assert!(panicked.is_err());
    let after_panic = ids(&tracer.start_with_context("after-panic", &Context::new()));
    assert_ne!(after_panic.0, forced.0);
}

#[test]
fn without_an_endpoint_nothing_is_registered() {
    let config = OpenTelemetry::from_env(&Env::from_iter(Vec::<(&str, &str)>::new()));

    assert!(telemetry::provider(&config, "factory").unwrap().is_none());
}

#[test]
fn ids_depend_only_on_the_run_and_the_ticket() {
    assert_eq!(trace_id("run-1", "t1"), trace_id("run-1", "t1"));
    assert_ne!(trace_id("run-1", "t1"), trace_id("run-1", "t2"));
    assert_ne!(trace_id("run-1", "t1"), trace_id("run-2", "t1"));
    assert_ne!(ticket_span_id("run-1", "t1"), run_span_id("run-1"));
    assert_ne!(run_trace_id("run-1"), trace_id("run-1", "t1"));
}

#[test]
fn an_endpoint_builds_the_exporter_outside_a_tokio_runtime() {
    let config = OpenTelemetry::from_env(&Env::from_iter([(
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        "http://127.0.0.1:4318",
    )]));

    let provider = telemetry::provider(&config, "factory").unwrap().expect("um provider");
    let _ = provider.shutdown();
}
