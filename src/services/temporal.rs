use std::time::Duration;

use temporalio_client::{Client, ClientOptions, Connection, ConnectionOptions, Url};
use temporalio_sdk::{WorkerOptions, WorkerOptionsBuilder};

use crate::config::factory::Temporal;
use crate::services::ports::PortResult;
use crate::workflows::{CommentsWorkflow, FactoryActivities, NightRunWorkflow, TicketWorkflow};

pub async fn connect(config: &Temporal) -> PortResult<Client> {
    let connection = Connection::connect(ConnectionOptions::new(Url::parse(&config.address)?).build()).await?;

    Ok(Client::new(
        connection,
        ClientOptions::new(config.namespace.clone()).build(),
    )?)
}

/// How long the activities in flight get after Ctrl+C before the worker cancels them. Cancelling drops
/// the work, which kills the agent or gate process it runs, and Temporal retries it on the next worker.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

pub fn worker_options(task_queue: &str, activities: FactoryActivities) -> PortResult<WorkerOptions> {
    Ok(register(WorkerOptions::new(task_queue))?
        .register_activities(activities)
        .graceful_shutdown_period(SHUTDOWN_GRACE)
        .build())
}

fn register(builder: WorkerOptionsBuilder) -> PortResult<WorkerOptionsBuilder> {
    Ok(builder
        .register_workflow::<NightRunWorkflow>()?
        .register_workflow::<TicketWorkflow>()?
        .register_workflow::<CommentsWorkflow>()?)
}
