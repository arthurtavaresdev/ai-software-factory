use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use laravel::config::opentelemetry::{OpenTelemetry, Sampler as Configured};
use opentelemetry::trace::{
    Link, SpanBuilder, SpanContext, SpanId, SpanKind, Status, TraceContextExt, TraceFlags, TraceId, TraceState, Tracer,
    TracerProvider,
};
use opentelemetry::{Context, KeyValue};
use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::resource::TelemetryResourceDetector;
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator, Sampler, SdkTracer, SdkTracerProvider};
use tracing::Span;
use tracing::field::Empty;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::services::ports::{PortResult, ReportWriter};
use crate::support::factory::{
    AgentOutcome, AgentOutcomeStatus, AgentRequest, AgentRole, AgentUsage, GateReport, GateRequest, PublishRequest,
    PublishedChange, PushRequest, ReplyRequest, RunReport, TicketOutcome, TicketStatus, TrackerUpdate, WorkItem,
    Workspace, WorkspaceRequest,
};

const SCOPE: &str = "ai-software-factory";

static PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();

thread_local! {
    static FORCED_IDS: Cell<Option<(TraceId, SpanId)>> = const { Cell::new(None) };
}

/// Every trace of a ticket gets the same ids no matter which worker or attempt produces its spans:
/// they are derived from the run and the ticket, so nothing has to be stored to stitch them.
pub fn trace_id(run_id: &str, task_id: &str) -> TraceId {
    let high = fnv(0xcbf2_9ce4_8422_2325, &["trace", run_id, task_id]);
    let low = fnv(0x6c62_272e_07bb_0142, &["trace", run_id, task_id]);
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&high.to_be_bytes());
    bytes[8..].copy_from_slice(&low.to_be_bytes());
    TraceId::from_bytes(bytes)
}

pub fn ticket_span_id(run_id: &str, task_id: &str) -> SpanId {
    span_id(&["ticket", run_id, task_id])
}

pub fn run_trace_id(run_id: &str) -> TraceId {
    trace_id(run_id, "")
}

pub fn run_span_id(run_id: &str) -> SpanId {
    span_id(&["run", run_id])
}

fn span_id(parts: &[&str]) -> SpanId {
    SpanId::from_bytes(fnv(0xcbf2_9ce4_8422_2325, parts).max(1).to_be_bytes())
}

/// FNV-1a, because its output must not change between builds the way `DefaultHasher` may.
fn fnv(seed: u64, parts: &[&str]) -> u64 {
    let mut hash = seed;
    for part in parts {
        for byte in part.bytes().chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// Random ids, except while [`with_ids`] asks for specific ones: the SDK ignores the ids set on a
/// `SpanBuilder`, and the root spans of a ticket and of a run must carry the deterministic ones.
#[derive(Debug, Default)]
pub struct FactoryIds(RandomIdGenerator);

impl IdGenerator for FactoryIds {
    fn new_trace_id(&self) -> TraceId {
        FORCED_IDS
            .with(Cell::get)
            .map(|(trace, _)| trace)
            .unwrap_or_else(|| self.0.new_trace_id())
    }

    fn new_span_id(&self) -> SpanId {
        FORCED_IDS
            .with(Cell::get)
            .map(|(_, span)| span)
            .unwrap_or_else(|| self.0.new_span_id())
    }
}

/// Runs `build` with [`FactoryIds`] handing out `trace` and `span` on this thread only, and puts
/// back what was there before when it returns or panics, so no other span gets these ids.
pub fn with_ids<T>(trace: TraceId, span: SpanId, build: impl FnOnce() -> T) -> T {
    struct Restore(Option<(TraceId, SpanId)>);

    impl Drop for Restore {
        fn drop(&mut self) {
            FORCED_IDS.with(|ids| ids.set(self.0));
        }
    }

    let _restore = Restore(FORCED_IDS.with(|ids| ids.replace(Some((trace, span)))));
    build()
}

/// The same OTLP/HTTP exporter Laravel builds from the `OTEL_*` variables, with [`FactoryIds`] as
/// its id generator. `None` when no endpoint is configured, which turns tracing into a no-op.
pub fn provider(config: &OpenTelemetry, app_name: &str) -> anyhow::Result<Option<SdkTracerProvider>> {
    let Some(endpoint) = &config.endpoint else {
        return Ok(None);
    };

    // Laravel's config holds decoded header values and `with_headers` decodes them again.
    let headers: HashMap<String, String> = config
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), value.replace('%', "%25")))
        .collect();
    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(endpoint)
        .with_headers(headers)
        .build()?;

    Ok(Some(
        SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .with_id_generator(FactoryIds::default())
            .with_resource(resource(config, app_name))
            .with_sampler(sampler(config.sampler))
            .build(),
    ))
}

fn resource(config: &OpenTelemetry, app_name: &str) -> Resource {
    let service_name = config
        .service_name
        .as_ref()
        .or_else(|| {
            config
                .resource_attributes
                .get("service.name")
                .filter(|name| !name.is_empty())
        })
        .map_or(app_name, String::as_str)
        .to_owned();
    let attributes = config
        .resource_attributes
        .iter()
        .map(|(key, value)| KeyValue::new(key.clone(), value.clone()));

    Resource::builder_empty()
        .with_detector(Box::new(TelemetryResourceDetector))
        .with_attributes(attributes)
        .with_service_name(service_name)
        .build()
}

fn sampler(sampler: Configured) -> Sampler {
    match sampler {
        Configured::AlwaysOn => Sampler::AlwaysOn,
        Configured::AlwaysOff => Sampler::AlwaysOff,
        Configured::TraceIdRatio(ratio) => Sampler::TraceIdRatioBased(ratio),
        Configured::ParentBasedAlwaysOn => Sampler::ParentBased(Box::new(Sampler::AlwaysOn)),
        Configured::ParentBasedAlwaysOff => Sampler::ParentBased(Box::new(Sampler::AlwaysOff)),
        Configured::ParentBasedTraceIdRatio(ratio) => Sampler::ParentBased(Box::new(Sampler::TraceIdRatioBased(ratio))),
    }
}

pub fn install(provider: SdkTracerProvider) {
    let _ = PROVIDER.set(provider);
}

/// The tracer for the root spans, when [`install`] registered a provider.
pub fn tracer() -> Option<SdkTracer> {
    PROVIDER.get().map(|provider| provider.tracer(SCOPE))
}

/// The span of one activity attempt. It is a child of the ticket's root span when the request
/// names a run and a ticket, of the run's root span when it names only the run, and its own root
/// otherwise. It never carries the prompt, the diff, the transcript or an error message.
fn stage(name: &'static str, run_id: Option<&str>, task_id: Option<&str>) -> Span {
    let span = tracing::info_span!(
        "factory.stage",
        otel.name = name,
        otel.status_code = Empty,
        otel.status_description = Empty,
        factory.stage = name,
        factory.run_id = run_id,
        factory.task_id = task_id,
        factory.display_id = Empty,
        factory.attempt = Empty,
        factory.agent.profile = Empty,
        factory.agent.role = Empty,
        factory.agent.step = Empty,
        factory.outcome = Empty,
        factory.gates.passed = Empty,
        factory.findings = Empty,
        factory.findings.blocking = Empty,
        factory.usage.input_tokens = Empty,
        factory.usage.output_tokens = Empty,
        factory.usage.cache_read_tokens = Empty,
        factory.usage.cost_usd = Empty,
        factory.usage.duration_ms = Empty,
        factory.usage.turns = Empty,
    );

    let parent = match (run_id, task_id) {
        (Some(run), Some(task)) => Some((trace_id(run, task), ticket_span_id(run, task))),
        (Some(run), None) => Some((run_trace_id(run), run_span_id(run))),
        _ => None,
    };
    if let Some((trace, span_id)) = parent {
        let remote = SpanContext::new(trace, span_id, TraceFlags::SAMPLED, true, TraceState::default());
        let _ = span.set_parent(Context::new().with_remote_span_context(remote));
    }
    span
}

pub fn backlog_span() -> Span {
    stage("factory.tracker.load_backlog", None, None)
}

pub fn tracker_span(update: &TrackerUpdate) -> Span {
    stage(
        "factory.tracker.update",
        update.run_id.as_deref(),
        Some(&update.task_id),
    )
}

pub fn workspace_span(request: &WorkspaceRequest) -> Span {
    let span = stage(
        "factory.workspace.prepare",
        Some(&request.run_id),
        Some(&request.ticket.item.task_id),
    );
    span.record("factory.display_id", request.ticket.item.display_id());
    span
}

pub fn agent_span(request: &AgentRequest) -> Span {
    let span = stage("factory.agent.execute", Some(&request.run_id), Some(&request.task_id));
    span.record("factory.display_id", request.ticket.item.display_id());
    span.record("factory.agent.profile", request.profile.name.as_str());
    span.record("factory.agent.role", role(request.role));
    span.record("factory.agent.step", i64::from(request.step));
    span
}

pub fn gates_span(request: &GateRequest) -> Span {
    stage(
        "factory.quality_gates.run",
        request.run_id.as_deref(),
        Some(&request.task_id),
    )
}

pub fn publish_span(request: &PublishRequest) -> Span {
    let span = stage(
        "factory.change.publish",
        Some(&request.run_id),
        Some(&request.ticket.item.task_id),
    );
    span.record("factory.display_id", request.ticket.item.display_id());
    span
}

pub fn review_sync_span(request: &WorkspaceRequest) -> Span {
    let span = stage(
        "factory.review.sync",
        Some(&request.run_id),
        Some(&request.ticket.item.task_id),
    );
    span.record("factory.display_id", request.ticket.item.display_id());
    span
}

pub fn review_push_span(request: &PushRequest) -> Span {
    let span = stage(
        "factory.review.push",
        Some(&request.run_id),
        Some(&request.ticket.item.task_id),
    );
    span.record("factory.display_id", request.ticket.item.display_id());
    span
}

pub fn review_reply_span(request: &ReplyRequest) -> Span {
    stage("factory.review.reply", Some(&request.run_id), Some(&request.task_id))
}

pub fn report_span(report: &RunReport) -> Span {
    stage("factory.report.write", Some(&report.run_id), None)
}

/// Marks the span as failed. The reason stays generic on purpose: an infrastructure error can quote
/// a command's output or a response body, and the worker's log already has the full error.
pub fn fail(span: &Span, reason: &'static str) {
    span.record("otel.status_code", "error");
    span.record("otel.status_description", reason);
}

/// What an activity's result adds to its span.
pub trait Traced {
    fn record(&self, _span: &Span) {}
}

impl Traced for () {}
impl Traced for String {}
impl Traced for Vec<WorkItem> {}
impl Traced for Workspace {}
impl Traced for PublishedChange {}

impl Traced for Option<String> {
    fn record(&self, span: &Span) {
        span.record("factory.outcome", if self.is_some() { "pushed" } else { "unchanged" });
    }
}

impl Traced for AgentOutcome {
    fn record(&self, span: &Span) {
        span.record("factory.outcome", outcome(self.status));
        span.record("factory.findings", count(self.findings.len()));
        span.record(
            "factory.findings.blocking",
            count(self.findings.iter().filter(|f| f.is_blocking()).count()),
        );
        if let Some(usage) = &self.usage {
            span.record("factory.usage.input_tokens", number(usage.input_tokens));
            span.record("factory.usage.output_tokens", number(usage.output_tokens));
            span.record("factory.usage.cache_read_tokens", number(usage.cache_read_tokens));
            span.record("factory.usage.duration_ms", number(usage.duration_ms));
            span.record("factory.usage.turns", i64::from(usage.turns));
            if let Some(cost) = usage.cost_usd {
                span.record("factory.usage.cost_usd", cost);
            }
        }
    }
}

impl Traced for GateReport {
    fn record(&self, span: &Span) {
        span.record("factory.gates.passed", self.passed);
        span.record("factory.outcome", if self.passed { "passed" } else { "failed" });
    }
}

/// Numbers go in as `i64`: the OpenTelemetry layer exports a `u64` recorded after the span was
/// created as a string, which tracing backends can't sum or compare.
pub fn number(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn count(value: usize) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn role(role: AgentRole) -> &'static str {
    match role {
        AgentRole::Implement => "implement",
        AgentRole::Fix => "fix",
        AgentRole::Review => "review",
        AgentRole::AddressComments => "address_comments",
    }
}

fn outcome(status: AgentOutcomeStatus) -> &'static str {
    match status {
        AgentOutcomeStatus::Completed => "completed",
        AgentOutcomeStatus::RateLimited => "rate_limited",
        AgentOutcomeStatus::Failed => "failed",
    }
}

fn ticket_status(status: TicketStatus) -> &'static str {
    match status {
        TicketStatus::Pending => "pending",
        TicketStatus::InProgress => "in_progress",
        TicketStatus::ReadyForReview => "ready_for_review",
        TicketStatus::Blocked => "blocked",
        TicketStatus::Failed => "failed",
    }
}

/// Emits the root spans of the run and of each ticket when the report is written, with the times
/// the workflow recorded. They come after their children, which tracing backends accept, and only
/// once per process even when the activity is repeated.
pub struct TracedReports {
    inner: Arc<dyn ReportWriter>,
    tracer: Option<SdkTracer>,
    emitted: Mutex<BTreeSet<String>>,
}

impl TracedReports {
    pub fn new(inner: Arc<dyn ReportWriter>, tracer: Option<SdkTracer>) -> Self {
        Self {
            inner,
            tracer,
            emitted: Mutex::new(BTreeSet::new()),
        }
    }

    fn emit(&self, tracer: &SdkTracer, report: &RunReport) {
        let mut emitted = self.emitted.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut links = Vec::new();

        for outcome in &report.outcomes {
            let trace = trace_id(&report.run_id, &outcome.task_id);
            let span_id = ticket_span_id(&report.run_id, &outcome.task_id);
            links.push(Link::with_context(SpanContext::new(
                trace,
                span_id,
                TraceFlags::SAMPLED,
                false,
                TraceState::default(),
            )));
            if outcome.finished_at == 0 || !emitted.insert(format!("{}\0{}", report.run_id, outcome.task_id)) {
                continue;
            }

            let start = if outcome.started_at == 0 {
                outcome.finished_at
            } else {
                outcome.started_at
            };
            let builder = SpanBuilder::from_name("factory.ticket")
                .with_kind(SpanKind::Internal)
                .with_start_time(at(start))
                .with_attributes(ticket_attributes(&report.run_id, outcome));
            root(
                tracer,
                trace,
                span_id,
                builder,
                outcome.finished_at,
                outcome.status == TicketStatus::Failed,
            );
        }

        if report.finished_at == 0 || !emitted.insert(report.run_id.clone()) {
            return;
        }
        let builder = SpanBuilder::from_name("factory.run")
            .with_kind(SpanKind::Internal)
            .with_start_time(at(report.started_at.min(report.finished_at)))
            .with_links(links)
            .with_attributes(vec![
                KeyValue::new("factory.run_id", report.run_id.clone()),
                KeyValue::new("factory.tickets", count(report.outcomes.len())),
                KeyValue::new(
                    "factory.tickets.ready_for_review",
                    count(
                        report
                            .outcomes
                            .iter()
                            .filter(|o| o.status == TicketStatus::ReadyForReview)
                            .count(),
                    ),
                ),
                KeyValue::new("factory.tickets.waiting", count(report.waiting.len())),
                KeyValue::new("factory.tickets.blocked", count(report.blocked.len())),
            ]);
        root(
            tracer,
            run_trace_id(&report.run_id),
            run_span_id(&report.run_id),
            builder,
            report.finished_at,
            false,
        );
    }
}

#[async_trait]
impl ReportWriter for TracedReports {
    async fn write(&self, report: RunReport) -> PortResult<String> {
        if let Some(tracer) = &self.tracer {
            self.emit(tracer, &report);
        }
        self.inner.write(report).await
    }
}

fn root(tracer: &SdkTracer, trace: TraceId, span_id: SpanId, builder: SpanBuilder, end: u64, failed: bool) {
    use opentelemetry::trace::Span as _;

    let mut span = with_ids(trace, span_id, || tracer.build_with_context(builder, &Context::new()));
    if failed {
        span.set_status(Status::error("o ticket falhou por infraestrutura"));
    }
    span.end_with_timestamp(at(end));
}

fn ticket_attributes(run_id: &str, outcome: &TicketOutcome) -> Vec<KeyValue> {
    let usage =
        outcome
            .steps
            .iter()
            .filter_map(|s| s.usage.as_ref())
            .fold(AgentUsage::default(), |mut total, usage| {
                total.input_tokens += usage.input_tokens;
                total.output_tokens += usage.output_tokens;
                total.cache_read_tokens += usage.cache_read_tokens;
                total.duration_ms += usage.duration_ms;
                total.cost_usd = match (total.cost_usd, usage.cost_usd) {
                    (Some(a), Some(b)) => Some(a + b),
                    (a, b) => a.or(b),
                };
                total
            });

    let mut attributes = vec![
        KeyValue::new("factory.run_id", run_id.to_owned()),
        KeyValue::new("factory.task_id", outcome.task_id.clone()),
        KeyValue::new("factory.display_id", outcome.display_id.clone()),
        KeyValue::new("factory.status", ticket_status(outcome.status)),
        KeyValue::new("factory.corrections", i64::from(outcome.corrections_used)),
        KeyValue::new("factory.steps", count(outcome.steps.len())),
        KeyValue::new("factory.findings", count(outcome.findings.len())),
        KeyValue::new(
            "factory.findings.blocking",
            count(outcome.findings.iter().filter(|f| f.is_blocking()).count()),
        ),
        KeyValue::new("factory.usage.input_tokens", number(usage.input_tokens)),
        KeyValue::new("factory.usage.output_tokens", number(usage.output_tokens)),
        KeyValue::new("factory.usage.cache_read_tokens", number(usage.cache_read_tokens)),
        KeyValue::new("factory.usage.duration_ms", number(usage.duration_ms)),
    ];
    if let Some(cost) = usage.cost_usd {
        attributes.push(KeyValue::new("factory.usage.cost_usd", cost));
    }
    for (key, value) in [
        ("factory.change_url", &outcome.change_url),
        ("factory.branch", &outcome.branch),
        ("factory.base_branch", &outcome.base_branch),
    ] {
        if let Some(value) = value {
            attributes.push(KeyValue::new(key, value.clone()));
        }
    }
    attributes
}

fn at(epoch_secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(epoch_secs)
}
