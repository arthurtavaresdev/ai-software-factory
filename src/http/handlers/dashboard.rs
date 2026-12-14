use laravel::inertia::{self, Page};
use laravel::prelude::*;

use crate::services::dashboard::Dashboard;

pub async fn index() -> Page {
    let dashboard = Dashboard::from_config().await;
    inertia::render("Dashboard/Runs", dashboard.overview().await)
}

pub async fn run(Params(run_id): Params<String>) -> laravel::Result<Page> {
    let dashboard = Dashboard::from_config().await;
    let view = dashboard.run(&run_id).await.ok_or_else(|| laravel::abort(404))?;
    Ok(inertia::render("Dashboard/Run", view))
}

pub async fn ticket(Params((run_id, task_id)): Params<(String, String)>) -> laravel::Result<Page> {
    let dashboard = Dashboard::from_config().await;
    let view = dashboard
        .ticket(&run_id, &task_id)
        .await
        .ok_or_else(|| laravel::abort(404))?;
    Ok(inertia::render("Dashboard/Ticket", view))
}

pub async fn transcript(Params((run_id, task_id, step)): Params<(String, String, u32)>) -> laravel::Result<Page> {
    let dashboard = Dashboard::from_config().await;
    let view = dashboard
        .transcript(&run_id, &task_id, step)
        .await
        .ok_or_else(|| laravel::abort(404))?;
    Ok(inertia::render("Dashboard/Transcript", view))
}

pub async fn comments_transcript(
    Params((run_id, task_id, step)): Params<(String, String, u32)>,
) -> laravel::Result<Page> {
    let dashboard = Dashboard::from_config().await;
    let view = dashboard
        .comments_transcript(&run_id, &task_id, step)
        .await
        .ok_or_else(|| laravel::abort(404))?;
    Ok(inertia::render("Dashboard/Transcript", view))
}
