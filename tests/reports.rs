use app::services::reports::render;
use app::support::factory::{
    AgentUsage, Cooldowns, PlanDecision, PlannedItem, ReviewFinding, RunReport, StepKind, StepStatus, TicketContext,
    TicketOutcome, TicketStatus, TicketStep, WorkItem,
};

#[test]
fn findings_of_an_approved_ticket_appear_in_the_markdown_report() {
    let mut approved = outcome("FAC-1", TicketStatus::ReadyForReview, "Pronto para revisão");
    approved.change_url = Some("https://github.com/org/repo/pull/7".to_owned());
    approved.test_summary = Some("dotnet test: ok (42 testes)".to_owned());
    approved.corrections_used = 1;
    approved.findings = vec![
        finding("low", "Nome pouco claro", Some("src/Feature.cs"), Some(3)),
        finding("info", "Considere extrair o método", None, None),
    ];

    let md = render(&report(vec![approved], Vec::new()));

    let ready = section(&md, "## Prontas para revisão (1)");
    assert!(ready.contains("https://github.com/org/repo/pull/7"));
    assert!(ready.contains("Testes: dotnet test: ok (42 testes)"));
    assert!(ready.contains("Correções usadas: 1"));
    assert!(ready.contains("Achados da revisão (2):"));
    assert!(ready.contains("[low] src/Feature.cs:3: Nome pouco claro"));
    assert!(ready.contains("[info] Considere extrair o método"));
}

#[test]
fn findings_of_earlier_review_rounds_stay_in_the_report_after_being_fixed() {
    let mut first_review = step(
        1,
        StepKind::Review,
        Some("claude-work"),
        StepStatus::Completed,
        "Revisão com apontamentos",
    );
    first_review.findings = vec![finding(
        "high",
        "Validação ausente para entrada vazia",
        Some("src/feature.rs"),
        Some(42),
    )];
    let mut approved = outcome("FAC-1", TicketStatus::ReadyForReview, "Pronto para revisão");
    approved.corrections_used = 1;
    approved.steps = vec![
        step(0, StepKind::Implement, Some("claude-work"), StepStatus::Completed, "ok"),
        first_review,
        step(
            2,
            StepKind::Fix,
            Some("claude-work"),
            StepStatus::Completed,
            "corrigido",
        ),
        step(3, StepKind::Review, Some("claude-work"), StepStatus::Completed, "ok"),
    ];

    let md = render(&report(vec![approved], Vec::new()));

    let ready = section(&md, "## Prontas para revisão (1)");
    assert!(ready.contains("Achados da revisão: nenhum"));
    assert!(ready.contains("Achados de revisões anteriores, corrigidos depois (1):"));
    assert!(ready.contains("[high] src/feature.rs:42: Validação ausente para entrada vazia (revisão 1, claude-work)"));
}

#[test]
fn an_approved_ticket_without_findings_says_so() {
    let approved = outcome("FAC-1", TicketStatus::ReadyForReview, "Pronto para revisão");

    let md = render(&report(vec![approved], Vec::new()));

    assert!(section(&md, "## Prontas para revisão (1)").contains("Achados da revisão: nenhum"));
}

#[test]
fn a_blocked_ticket_shows_its_full_reason_and_findings() {
    let mut blocked = outcome(
        "FAC-2",
        TicketStatus::Blocked,
        "A revisão apontou 2 problema(s) sem correção dentro do limite:\n[high] a.rs:10: Falta validação\n[medium] b.rs: Teste faltando",
    );
    blocked.findings = vec![
        finding("high", "Falta validação", Some("a.rs"), Some(10)),
        finding("medium", "Teste faltando", Some("b.rs"), None),
        finding("low", "Nome pouco claro", None, None),
    ];
    blocked.steps = vec![
        step(
            0,
            StepKind::Implement,
            Some("claude-work"),
            StepStatus::RateLimited,
            "Limite de uso atingido",
        ),
        step(
            1,
            StepKind::Implement,
            Some("claude"),
            StepStatus::Completed,
            "Implementei o endpoint\ncom detalhes",
        ),
        step(2, StepKind::QualityGates, None, StepStatus::Completed, "build: ok"),
        step(
            3,
            StepKind::Review,
            Some("claude"),
            StepStatus::Completed,
            "Revisão com apontamentos",
        ),
    ];

    let md = render(&report(vec![blocked], Vec::new()));

    let blocks = section(&md, "## Bloqueios (1)");
    assert!(blocks.contains("FAC-2"));
    assert!(blocks.contains("> A revisão apontou 2 problema(s)"));
    assert!(blocks.contains("> [high] a.rs:10: Falta validação"));
    assert!(blocks.contains("> [medium] b.rs: Teste faltando"));
    assert!(blocks.contains("Achados da última revisão (3):"));
    assert!(blocks.contains("[low] Nome pouco claro"));
    assert!(blocks.contains("1. implementação (claude-work): limite de uso. Limite de uso atingido"));
    assert!(blocks.contains("2. implementação (claude): concluída. Implementei o endpoint"));
    assert!(!blocks.contains("com detalhes"));
    assert!(blocks.contains("3. quality gates: concluída. build: ok"));
    assert!(blocks.contains("4. revisão (claude): concluída"));
}

#[test]
fn blocked_items_from_planning_keep_their_reason() {
    let md = render(&report(Vec::new(), vec![planned("FAC-3", "Sem critérios de aceite")]));

    assert!(
        section(&md, "## Bloqueios (1)")
            .contains("FAC-3 Ticket FAC-3](https://app.clickup.com/t/FAC-3): Sem critérios de aceite")
    );
}

#[test]
fn agent_usage_is_summed_per_profile() {
    let mut first = outcome("FAC-1", TicketStatus::ReadyForReview, "Pronto para revisão");
    first.steps = vec![
        step(0, StepKind::Implement, Some("claude-work"), StepStatus::RateLimited, ""),
        with_usage(
            step(1, StepKind::Implement, Some("claude"), StepStatus::Completed, ""),
            1000,
            200,
            Some(0.5),
            90_000,
        ),
        step(2, StepKind::QualityGates, None, StepStatus::Completed, ""),
        with_usage(
            step(3, StepKind::Review, Some("claude"), StepStatus::Completed, ""),
            500,
            100,
            Some(0.25),
            30_000,
        ),
    ];
    let mut second = outcome("FAC-2", TicketStatus::Blocked, "Falhou");
    second.steps = vec![with_usage(
        step(0, StepKind::Implement, Some("codex"), StepStatus::Failed, ""),
        300,
        50,
        None,
        5_000,
    )];

    let md = render(&report(vec![first, second], Vec::new()));

    let usage = section(&md, "## Uso dos agentes");
    assert!(usage.contains("| claude-work | 1 | 1 | 0 | 0 | 0 | - | 0s |"));
    assert!(usage.contains("| claude | 2 | 0 | 1500 | 300 | 0 | 0.75 | 2m 0s |"));
    assert!(usage.contains("| codex | 1 | 0 | 300 | 50 | 0 | - | 5s |"));
    assert!(!usage.contains("| None"));
}

#[test]
fn a_run_without_agents_says_so_in_the_usage_section() {
    let md = render(&report(Vec::new(), Vec::new()));

    assert!(section(&md, "## Uso dos agentes").contains("Nenhum agente executado nesta rodada."));
}

fn section<'a>(md: &'a str, heading: &str) -> &'a str {
    let start = md
        .find(heading)
        .unwrap_or_else(|| panic!("sem a seção {heading}:\n{md}"));
    let rest = &md[start + heading.len()..];
    match rest.find("\n## ") {
        Some(end) => &rest[..end],
        None => rest,
    }
}

fn report(outcomes: Vec<TicketOutcome>, blocked: Vec<PlannedItem>) -> RunReport {
    RunReport {
        run_id: "run-test".to_owned(),
        started_at: 0,
        finished_at: 0,
        outcomes,
        waiting: Vec::new(),
        blocked,
    }
}

fn outcome(id: &str, status: TicketStatus, summary: &str) -> TicketOutcome {
    TicketOutcome {
        task_id: id.to_lowercase(),
        display_id: id.to_owned(),
        name: format!("Ticket {id}"),
        url: format!("https://app.clickup.com/t/{id}"),
        status,
        summary: summary.to_owned(),
        change_url: None,
        test_summary: None,
        corrections_used: 0,
        cooldowns: Cooldowns::new(),
        branch: None,
        base_branch: None,
        steps: Vec::new(),
        findings: Vec::new(),
        started_at: 0,
        finished_at: 0,
        ticket: None,
    }
}

fn planned(id: &str, reason: &str) -> PlannedItem {
    PlannedItem {
        ticket: TicketContext {
            item: WorkItem {
                task_id: id.to_lowercase(),
                custom_id: Some(id.to_owned()),
                name: format!("Ticket {id}"),
                url: format!("https://app.clickup.com/t/{id}"),
                status: "to do".to_owned(),
                parent_id: None,
                description: String::new(),
                acceptance_criteria: Vec::new(),
                depends_on: Vec::new(),
                tags: Vec::new(),
                dependency_notes: None,
            },
            ancestors: Vec::new(),
        },
        decision: PlanDecision::Blocked,
        reason: Some(reason.to_owned()),
    }
}

fn finding(severity: &str, message: &str, file: Option<&str>, line: Option<u32>) -> ReviewFinding {
    ReviewFinding {
        severity: severity.to_owned(),
        message: message.to_owned(),
        file: file.map(ToOwned::to_owned),
        line,
    }
}

fn step(index: u32, kind: StepKind, profile: Option<&str>, status: StepStatus, summary: &str) -> TicketStep {
    TicketStep {
        index,
        kind,
        profile: profile.map(ToOwned::to_owned),
        status,
        summary: summary.to_owned(),
        findings: Vec::new(),
        transcript: None,
        usage: None,
        started_at: 100,
        finished_at: Some(100),
    }
}

fn with_usage(mut step: TicketStep, input: u64, output: u64, cost: Option<f64>, duration_ms: u64) -> TicketStep {
    step.usage = Some(AgentUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: 0,
        cost_usd: cost,
        duration_ms,
        turns: 1,
    });
    step
}
