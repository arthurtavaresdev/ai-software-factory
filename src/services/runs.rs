use laravel::prelude::Dates;
use temporalio_client::{WorkflowIdReusePolicy, WorkflowStartOptions, errors::WorkflowStartError};

use crate::config::factory::{Factory, Temporal};
use crate::services::{repositories, temporal};
use crate::support::factory::{RunPolicy, RunRequest};
use crate::workflows::NightRunWorkflow;

pub enum Started {
    New(String),
    AlreadyExists(String),
}

/// Starts a night run for the tasks, the same way from `factory:run` and from the panel.
pub async fn start(tasks: Vec<String>, stacked: bool, run_id: Option<String>) -> anyhow::Result<Started> {
    let config = laravel::config();
    let temporal_config = config.section::<Temporal>();
    let factory = config.section::<Factory>();

    let policy: RunPolicy = serde_json::from_str(&tokio::fs::read_to_string(&factory.policy_path).await?)?;
    let run_id = run_id.unwrap_or_else(|| format!("run-{}", laravel::now().format("%Y%m%d-%H%M%S")));
    let repositories = repositories::parse(factory.repository_path.as_deref(), &factory.base_branch)?;
    let request = RunRequest {
        run_id: run_id.clone(),
        task_refs: tasks,
        policy,
        stacked,
        repositories: repositories::names(&repositories),
    };

    let client = temporal::connect(temporal_config).await?;
    let started = client
        .start_workflow(
            NightRunWorkflow::run,
            request,
            WorkflowStartOptions::new(temporal_config.task_queue.clone(), run_id.clone())
                .id_reuse_policy(WorkflowIdReusePolicy::RejectDuplicate)
                .build(),
        )
        .await;

    match started {
        Ok(_) => Ok(Started::New(run_id)),
        Err(WorkflowStartError::AlreadyStarted { .. }) => Ok(Started::AlreadyExists(run_id)),
        Err(error) => Err(error.into()),
    }
}
