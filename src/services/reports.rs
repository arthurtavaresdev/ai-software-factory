use std::fmt::Write;
use std::path::PathBuf;

use async_trait::async_trait;

use crate::services::ports::{PortResult, ReportWriter};
use crate::support::factory::{RunReport, TicketStatus};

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
        let stack = match (&o.branch, &o.base_branch) {
            (Some(branch), Some(base)) => format!(" Branch {branch} sobre {base}."),
            _ => String::new(),
        };
        let _ = writeln!(
            md,
            "- [{} {}]({}): {}.{stack} Testes: {}",
            o.display_id,
            o.name,
            o.url,
            o.change_url.as_deref().unwrap_or("-"),
            o.test_summary.as_deref().unwrap_or("-")
        );
    }

    let _ = writeln!(md, "\n## Bloqueios ({})", stopped.len() + report.blocked.len());
    for o in &stopped {
        let _ = writeln!(
            md,
            "- [{} {}]({}): {}",
            o.display_id,
            o.name,
            o.url,
            o.summary.lines().next().unwrap_or("")
        );
    }
    for p in &report.blocked {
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

    let _ = writeln!(md, "\n## Aguardando dependências ({})", report.waiting.len());
    for p in &report.waiting {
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

    md
}
