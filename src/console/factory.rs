use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use laravel::console::{Console, command};
use temporalio_client::WorkflowGetResultOptions;
use temporalio_sdk::{Runtime, Worker};

use crate::config::factory::{ClickUp as ClickUpConfig, Factory, Signing, Temporal};
use crate::services::agents::CliAgents;
use crate::services::clickup::ClickUp;
use crate::services::comments::{self as comment_rounds, Selection};
use crate::services::dashboard::Dashboard;
use crate::services::gates::{GateConfig, SandboxedGates};
use crate::services::ports::{AgentRunner, ChangePublisher, PullRequestReviews, QualityGates, WorkTracker, Workspaces};
use crate::services::pull_requests::GitHubPublisher;
use crate::services::reports::MarkdownReports;
use crate::services::repositories;
use crate::services::reviews::GitHubReviews;
use crate::services::runs::{self, Started};
use crate::services::signing::SigningKey;
use crate::services::simulation::Simulation;
use crate::services::telemetry::{self, TracedReports};
use crate::services::temporal;
use crate::services::worktrees::{self, GitWorktrees};
use crate::support::factory::TicketStatus;
use crate::workflows::{FactoryActivities, NightRunWorkflow};

/// Run the Temporal worker that executes factory workflows and activities.
#[command("factory:worker", long_running)]
pub async fn worker(console: &mut Console) -> laravel::Result<u8> {
    let config = laravel::config();
    let temporal_config = config.section::<Temporal>();
    let factory = config.section::<Factory>();

    let simulation = Simulation::load(
        Path::new(&factory.simulation_fixture),
        PathBuf::from(&factory.artifacts_path),
        Duration::from_millis(factory.simulation_step_delay_ms),
    )
    .map_err(failure)?;
    let tracker: Arc<dyn WorkTracker> = match factory.tracker.as_str() {
        "clickup" => {
            let clickup = config.section::<ClickUpConfig>();
            let token = clickup
                .token
                .as_deref()
                .ok_or_else(|| laravel::Error::msg("CLICKUP_TOKEN não configurado"))?;
            Arc::new(ClickUp::new(
                &clickup.api_url,
                token,
                factory.clickup_writes,
                PathBuf::from(&factory.artifacts_path),
            ))
        }
        "simulation" => simulation.clone(),
        other => return Err(laravel::Error::msg(format!("FACTORY_TRACKER inválido: {other}"))),
    };
    let worktrees = worktrees::from_config(
        factory.repository_path.as_deref(),
        &factory.worktrees_path,
        &factory.base_branch,
    )
    .map_err(failure)?;
    let worktrees = worktrees.map(Arc::new);
    let repository_names = worktrees.as_deref().map(GitWorktrees::names);
    let repository = repository_names.as_ref();
    let workspaces: Arc<dyn Workspaces> = match &worktrees {
        Some(worktrees) => worktrees.clone(),
        None => simulation.clone(),
    };
    let (publisher, reviews): (Arc<dyn ChangePublisher>, Arc<dyn PullRequestReviews>) = if factory.pull_requests {
        let Some(worktrees) = &worktrees else {
            return Err(laravel::Error::msg(
                "FACTORY_PULL_REQUESTS exige FACTORY_REPOSITORY_PATH",
            ));
        };
        let signing = config.section::<Signing>();
        let (Some(home), Some(fingerprint)) = (&signing.gnupg_home, &signing.fingerprint) else {
            return Err(laravel::Error::msg(
                "FACTORY_PULL_REQUESTS exige FACTORY_SIGNING_GNUPGHOME e FACTORY_SIGNING_FINGERPRINT",
            ));
        };
        let key = SigningKey::new(home, fingerprint).map_err(failure)?;
        key.check().await.map_err(failure)?;
        let wrappers = PathBuf::from(&factory.artifacts_path).join("signing");
        (
            Arc::new(GitHubPublisher::new(key.clone(), &wrappers, &factory.gh_path).map_err(failure)?),
            Arc::new(GitHubReviews::new(worktrees.clone(), key, &wrappers, &factory.gh_path).map_err(failure)?),
        )
    } else {
        (simulation.clone(), simulation.clone())
    };
    let agents: Arc<dyn AgentRunner> = match factory.agents.as_str() {
        "cli" if repository.is_none() => {
            return Err(laravel::Error::msg("FACTORY_AGENTS=cli exige FACTORY_REPOSITORY_PATH"));
        }
        "cli" => {
            let (mounts, env) = GateConfig::read(Path::new(&factory.gates_path))
                .map_err(failure)?
                .toolchain();
            let artifacts = std::path::absolute(&factory.artifacts_path)?;
            Arc::new(CliAgents::new(factory.agent_timeout_secs, mounts, env).transcripts(artifacts))
        }
        "simulation" => simulation.clone(),
        other => return Err(laravel::Error::msg(format!("FACTORY_AGENTS inválido: {other}"))),
    };
    let gates: Arc<dyn QualityGates> = match (factory.gates.as_str(), repository) {
        ("sandbox", Some(_)) => Arc::new(
            SandboxedGates::load(
                Path::new(&factory.gates_path),
                PathBuf::from(&factory.artifacts_path).join("gates"),
            )
            .map_err(failure)?,
        ),
        ("sandbox", None) => {
            return Err(laravel::Error::msg(
                "FACTORY_GATES=sandbox exige FACTORY_REPOSITORY_PATH",
            ));
        }
        ("simulation", _) => simulation.clone(),
        (other, _) => return Err(laravel::Error::msg(format!("FACTORY_GATES inválido: {other}"))),
    };
    let activities = FactoryActivities {
        tracker,
        workspaces,
        agents,
        gates,
        publisher,
        reports: Arc::new(TracedReports::new(
            Arc::new(MarkdownReports {
                directory: PathBuf::from(&factory.artifacts_path),
            }),
            telemetry::tracer(),
        )),
        reviews,
        context: laravel::context::Context::current(),
    };

    let client = temporal::connect(temporal_config).await.map_err(failure)?;
    let runtime = Runtime::from_current_tokio(Default::default()).map_err(failure)?;
    let options = temporal::worker_options(&temporal_config.task_queue, activities).map_err(failure)?;
    let worker = Worker::new(&runtime, client, options).map_err(failure)?;
    // `trap_shutdown` only delivers signals while the command's future is polled, and the worker below
    // blocks that future, so the signals are listened to directly instead.
    let shutdown = console.shutdown();
    let force = console.shutdown();

    console.info(format!(
        "Worker conectado a {} na fila {}. Tracker: {}{}. Workspaces: {}. Publicação: {}. Agentes: {}. Quality gates: {}.",
        temporal_config.address,
        temporal_config.task_queue,
        factory.tracker,
        if factory.tracker == "clickup" && !factory.clickup_writes {
            " (somente leitura)"
        } else {
            ""
        },
        repositories::parse(factory.repository_path.as_deref(), &factory.base_branch)
            .map_err(failure)?
            .iter()
            .map(|r| format!("worktrees de {} ({}) a partir de {}", r.name, r.path.display(), r.base_branch))
            .reduce(|all, next| format!("{all}; {next}"))
            .unwrap_or_else(|| "simulação".to_owned()),
        if factory.pull_requests {
            "commit assinado e PR no GitHub"
        } else {
            "simulação"
        },
        if factory.agents == "cli" {
            "Claude e Codex reais em sandbox"
        } else {
            "simulação"
        },
        if factory.gates == "sandbox" {
            "reais, offline em sandbox"
        } else {
            "simulação"
        }
    ));
    console.line("Ctrl+C encerra o worker.");
    tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(worker.run_until(async {
            shutdown.await;
            console.warn(format!(
                "Encerrando: as activities em andamento têm {} s para terminar antes de serem canceladas. Ctrl+C de novo força a saída.",
                temporal::SHUTDOWN_GRACE.as_secs()
            ));
            tokio::spawn(async move {
                force.await;
                // The agents and gates run in bwrap with --die-with-parent, so they die with the worker.
                std::process::exit(130);
            });
        }))
    })
    .map_err(failure)?;
    console.info("Worker encerrado.");

    Ok(0)
}

/// Start a night run for one or more ClickUp tasks.
#[command("factory:run")]
pub async fn run(
    /// ClickUp task link or id. Repeat to add more tasks.
    #[arg(long = "task", required = true)]
    tasks: Vec<String>,
    /// Explicit run id, used to resume or avoid duplicates.
    #[arg(long)]
    run_id: Option<String>,
    /// Develop the subtasks in order, each branch stacked on the previous one.
    #[arg(long)]
    stack: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let config = laravel::config();
    let temporal_config = config.section::<Temporal>();

    match runs::start(tasks, stack, run_id).await.map_err(failure)? {
        Started::New(run_id) => {
            console.success(format!(
                "Rodada iniciada: {run_id}{}",
                if stack { " (em pilha, sequencial)" } else { "" }
            ));
            console.line(format!(
                "Temporal UI: {}/namespaces/{}/workflows/{run_id}",
                temporal_config.ui_url, temporal_config.namespace
            ));
            Ok(0)
        }
        Started::AlreadyExists(run_id) => {
            console.error(format!(
                "A rodada {run_id} já existe. Use `laravel factory:status {run_id}`."
            ));
            Ok(1)
        }
    }
}

/// List the open review threads of a pull request the factory opened, or start a round that answers them.
#[command("factory:comments")]
pub async fn comments(
    /// Link of the pull request, as shown in the panel.
    pr_url: String,
    /// Id of a review thread to answer. Repeat to add more.
    #[arg(long = "thread")]
    threads: Vec<String>,
    /// Answer every open review thread.
    #[arg(long)]
    all: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let config = laravel::config();
    let temporal_config = config.section::<Temporal>();
    let selection = match (all, threads.is_empty()) {
        (true, false) => {
            console.error("Use --all ou --thread, não os dois.");
            return Ok(1);
        }
        (true, true) => Some(Selection::All),
        (false, false) => Some(Selection::Threads(threads)),
        (false, true) => None,
    };

    let dashboard = Dashboard::from_config().await;
    let pull_request = comment_rounds::pull_request_by_url(&dashboard, &pr_url)
        .await
        .map_err(failure)?;
    let open = comment_rounds::threads_reader()
        .map_err(failure)?
        .threads(&pull_request.url, &pull_request.task_id)
        .await
        .map_err(failure)?;

    let Some(selection) = selection else {
        if open.is_empty() {
            console.info("Nenhuma thread de revisão aberta nesta pull request.");
            return Ok(0);
        }
        console.line(format!("Threads abertas em {}:", pull_request.url));
        for thread in &open {
            let location = match (&thread.path, thread.line) {
                (Some(path), Some(line)) => format!("{path}:{line}"),
                (Some(path), None) => path.clone(),
                _ => "geral".to_owned(),
            };
            let first = thread.comments.first();
            console.line(format!(
                "  {}  {location}{}\n      {}: {}",
                thread.id,
                if thread.outdated { " (desatualizada)" } else { "" },
                first.map(|c| c.author.as_str()).unwrap_or("?"),
                first
                    .and_then(|c| c.body.lines().find(|l| !l.trim().is_empty()))
                    .unwrap_or_default()
            ));
        }
        console.line("Use --thread <id> (repetível) ou --all para iniciar a rodada.");
        return Ok(0);
    };

    let picked = comment_rounds::pick(open, &selection).map_err(failure)?;
    let count = picked.len();
    match comment_rounds::start(pull_request, picked).await.map_err(failure)? {
        Started::New(workflow_id) => {
            console.success(format!(
                "Rodada de comentários iniciada com {count} thread(s): {workflow_id}"
            ));
            console.line(format!(
                "Temporal UI: {}/namespaces/{}/workflows/{workflow_id}",
                temporal_config.ui_url, temporal_config.namespace
            ));
            Ok(0)
        }
        Started::AlreadyExists(workflow_id) => {
            console.error(format!(
                "Já há uma rodada de comentários em andamento nesta pull request: {workflow_id}"
            ));
            Ok(1)
        }
    }
}

/// Show the progress of a night run and of its tickets.
#[command("factory:status")]
pub async fn status(
    /// The run id returned by factory:run.
    run_id: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let config = laravel::config();
    let client = temporal::connect(config.section::<Temporal>()).await.map_err(failure)?;
    let dashboard = Dashboard::new(
        &config.section::<Factory>().artifacts_path,
        Default::default(),
        Some(client),
    );

    let progress = dashboard.run_progress(&run_id).await.map_err(failure)?;

    console.line(format!("Rodada {}: {}", progress.run_id, progress.stage));
    for ticket in progress.tickets {
        let mut line = format!(
            "  {:<12} {:<16} {}",
            ticket.display_id,
            format!("{:?}", ticket.status.unwrap_or(TicketStatus::Pending)),
            ticket.name
        );

        if ticket.status == Some(TicketStatus::InProgress) {
            line += &match dashboard.ticket_progress(&run_id, &ticket.task_id).await {
                Ok(d) => format!(
                    "  [{}{}]",
                    d.stage,
                    d.agent.map(|a| format!(" / {a}")).unwrap_or_default()
                ),
                Err(_) => "  [iniciando]".to_owned(),
            };
        }

        console.line(line);
    }

    Ok(0)
}

/// Wait for a night run to finish and print its morning report.
#[command("factory:report")]
pub async fn report(
    /// The run id returned by factory:run.
    run_id: String,
    console: &mut Console,
) -> laravel::Result<u8> {
    let config = laravel::config();
    let temporal_config = config.section::<Temporal>();
    let client = temporal::connect(temporal_config).await.map_err(failure)?;

    let result = client
        .get_workflow_handle::<NightRunWorkflow>(run_id)
        .get_result(WorkflowGetResultOptions::default())
        .await
        .map_err(failure)?;

    console.line(std::fs::read_to_string(&result.report_path)?);
    console.info(format!("Relatório: {}", result.report_path));

    Ok(0)
}

fn failure(error: impl std::fmt::Display) -> laravel::Error {
    laravel::Error::msg(error.to_string())
}
