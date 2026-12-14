use std::fmt::Write;
use std::path::PathBuf;

use async_trait::async_trait;

use crate::services::ports::{PortResult, ReportWriter};
use crate::support::factory::{
    AgentUsage, PlannedItem, ReviewFinding, RunReport, StepKind, StepStatus, TicketOutcome, TicketStatus, TicketStep,
};

const STEP_SUMMARY_CHARS: usize = 200;

pub struct MarkdownReports {
    pub directory: PathBuf,
}

#[async_trait]
impl ReportWriter for MarkdownReports {
    async fn write(&self, report: RunReport) -> PortResult<String> {
        let directory = self.directory.join("runs").join(&report.run_id);
        tokio::fs::create_dir_all(&directory).await?;

        let path = directory.join("report.md");
        tokio::fs::write(&path, render(&report)).await?;
        tokio::fs::write(directory.join("report.json"), serde_json::to_vec_pretty(&report)?).await?;

        Ok(std::path::absolute(path)?.display().to_string())
    }
}

pub fn render(report: &RunReport) -> String {
    let ready: Vec<_> = report
        .outcomes
        .iter()
        .filter(|o| o.status == TicketStatus::ReadyForReview)
        .collect();
    let stopped: Vec<_> = report
        .outcomes
        .iter()
        .filter(|o| matches!(o.status, TicketStatus::Blocked | TicketStatus::Failed))
        .collect();

    let mut md = String::new();
    let _ = writeln!(md, "# Rodada {}\n", report.run_id);

    let _ = writeln!(md, "## Prontas para revisão ({})", ready.len());
    for o in &ready {
        render_ready(&mut md, o);
    }

    let _ = writeln!(md, "\n## Bloqueios ({})", stopped.len() + report.blocked.len());
    for o in &stopped {
        render_stopped(&mut md, o);
    }
    for p in &report.blocked {
        render_planned(&mut md, p);
    }

    let _ = writeln!(md, "\n## Aguardando dependências ({})", report.waiting.len());
    for p in &report.waiting {
        render_planned(&mut md, p);
    }

    render_usage(&mut md, &report.outcomes);

    md
}

fn render_ready(md: &mut String, o: &TicketOutcome) {
    let stack = match (&o.branch, &o.base_branch) {
        (Some(branch), Some(base)) => format!(" Branch {branch} sobre {base}."),
        _ => String::new(),
    };
    let _ = writeln!(
        md,
        "- [{} {}]({}): {}.{stack}",
        o.display_id,
        o.name,
        o.url,
        o.change_url.as_deref().unwrap_or("-")
    );
    let _ = writeln!(md, "  - Testes: {}", o.test_summary.as_deref().unwrap_or("-"));
    let _ = writeln!(md, "  - Correções usadas: {}", o.corrections_used);
    render_findings(md, "Achados da revisão", &o.findings);
    render_earlier_findings(md, o);
}

fn render_stopped(md: &mut String, o: &TicketOutcome) {
    let label = match o.status {
        TicketStatus::Failed => "falhou",
        _ => "bloqueado",
    };
    let _ = writeln!(md, "- [{} {}]({}): {label}", o.display_id, o.name, o.url);
    let _ = writeln!(md, "  - Motivo:");
    for line in o.summary.lines() {
        let _ = writeln!(md, "    > {line}");
    }
    if !o.findings.is_empty() {
        render_findings(md, "Achados da última revisão", &o.findings);
    }
    render_earlier_findings(md, o);
    if !o.steps.is_empty() {
        let _ = writeln!(md, "  - Histórico:");
        for step in &o.steps {
            let _ = writeln!(md, "    {}. {}", step.index + 1, step_line(step));
        }
    }
}

fn render_planned(md: &mut String, p: &PlannedItem) {
    let item = &p.ticket.item;
    let _ = writeln!(
        md,
        "- [{} {}]({}): {}",
        item.display_id(),
        item.name,
        item.url,
        p.reason.as_deref().unwrap_or("")
    );
}

fn render_findings(md: &mut String, title: &str, findings: &[ReviewFinding]) {
    if findings.is_empty() {
        let _ = writeln!(md, "  - {title}: nenhum");
        return;
    }
    let _ = writeln!(md, "  - {title} ({}):", findings.len());
    for finding in findings {
        let _ = writeln!(md, "    - {finding}");
    }
}

/// The findings of every completed review but the last, which `findings` already shows: a fix
/// answered them, and without this the report would say nothing about what the review caught.
fn render_earlier_findings(md: &mut String, o: &TicketOutcome) {
    let reviews: Vec<_> = o
        .steps
        .iter()
        .filter(|s| s.kind == StepKind::Review && s.status == StepStatus::Completed)
        .collect();
    let earlier: Vec<String> = reviews
        .iter()
        .take(reviews.len().saturating_sub(1))
        .enumerate()
        .flat_map(|(round, step)| {
            let profile = step.profile.as_deref().unwrap_or("-");
            step.findings
                .iter()
                .map(move |f| format!("{f} (revisão {}, {profile})", round + 1))
        })
        .collect();
    if earlier.is_empty() {
        return;
    }
    let _ = writeln!(
        md,
        "  - Achados de revisões anteriores, corrigidos depois ({}):",
        earlier.len()
    );
    for line in earlier {
        let _ = writeln!(md, "    - {line}");
    }
}

fn step_line(step: &TicketStep) -> String {
    let kind = match step.kind {
        StepKind::Implement => "implementação",
        StepKind::Fix => "correção",
        StepKind::Review => "revisão",
        StepKind::QualityGates => "quality gates",
        StepKind::Publish => "publicação",
        StepKind::AddressComments => "comentários da revisão",
        StepKind::Reply => "respostas às threads",
    };
    let status = match step.status {
        StepStatus::Running => "em andamento",
        StepStatus::Completed => "concluída",
        StepStatus::RateLimited => "limite de uso",
        StepStatus::Failed => "falhou",
    };
    let profile = step.profile.as_deref().map(|p| format!(" ({p})")).unwrap_or_default();
    let summary = short(step.summary.lines().next().unwrap_or_default());
    if summary.is_empty() {
        format!("{kind}{profile}: {status}")
    } else {
        format!("{kind}{profile}: {status}. {summary}")
    }
}

#[derive(Default)]
struct ProfileUsage {
    runs: u32,
    rate_limits: u32,
    usage: AgentUsage,
    has_cost: bool,
}

fn render_usage(md: &mut String, outcomes: &[TicketOutcome]) {
    let mut profiles: Vec<(String, ProfileUsage)> = Vec::new();
    for step in outcomes.iter().flat_map(|o| &o.steps) {
        let Some(name) = &step.profile else { continue };
        let index = match profiles.iter().position(|(p, _)| p == name) {
            Some(index) => index,
            None => {
                profiles.push((name.clone(), ProfileUsage::default()));
                profiles.len() - 1
            }
        };
        let total = &mut profiles[index].1;
        total.runs += 1;
        if step.status == StepStatus::RateLimited {
            total.rate_limits += 1;
        }
        let elapsed_ms = step
            .finished_at
            .map(|end| end.saturating_sub(step.started_at) * 1000)
            .unwrap_or_default();
        match &step.usage {
            Some(usage) => {
                total.usage.input_tokens += usage.input_tokens;
                total.usage.output_tokens += usage.output_tokens;
                total.usage.cache_read_tokens += usage.cache_read_tokens;
                total.usage.turns += usage.turns;
                total.usage.duration_ms += if usage.duration_ms > 0 {
                    usage.duration_ms
                } else {
                    elapsed_ms
                };
                if let Some(cost) = usage.cost_usd {
                    total.has_cost = true;
                    *total.usage.cost_usd.get_or_insert(0.0) += cost;
                }
            }
            None => total.usage.duration_ms += elapsed_ms,
        }
    }

    let _ = writeln!(md, "\n## Uso dos agentes");
    if profiles.is_empty() {
        let _ = writeln!(md, "Nenhum agente executado nesta rodada.");
        return;
    }
    let _ = writeln!(
        md,
        "| Perfil | Execuções | Limites atingidos | Tokens de entrada | Tokens de saída | Tokens de cache | Custo (USD) | Tempo |"
    );
    let _ = writeln!(md, "|---|---|---|---|---|---|---|---|");
    for (name, total) in &profiles {
        let cost = match total.usage.cost_usd {
            Some(cost) if total.has_cost => format!("{cost:.2}"),
            _ => "-".to_owned(),
        };
        let _ = writeln!(
            md,
            "| {name} | {} | {} | {} | {} | {} | {cost} | {} |",
            total.runs,
            total.rate_limits,
            total.usage.input_tokens,
            total.usage.output_tokens,
            total.usage.cache_read_tokens,
            duration(total.usage.duration_ms)
        );
    }
}

fn duration(ms: u64) -> String {
    let secs = ms / 1000;
    match (secs / 3600, (secs % 3600) / 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

fn short(text: &str) -> String {
    match text.char_indices().nth(STEP_SUMMARY_CHARS) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}
