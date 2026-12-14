use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use laravel::validation::invalid;
use serde::Serialize;

use crate::services::comments::{self, Selection};
use crate::services::dashboard::Dashboard;
use crate::services::runs::Started;
use crate::support::factory::ReviewThread;

#[derive(Debug, Serialize)]
struct ThreadListing {
    threads: Vec<ReviewThread>,
    error: Option<String>,
}

pub async fn index(Params((run_id, task_id)): Params<(String, String)>) -> laravel::Result<Page> {
    let dashboard = Dashboard::from_config().await;
    let ticket = dashboard
        .ticket(&run_id, &task_id)
        .await
        .ok_or_else(|| laravel::abort(404))?;
    let pr_url = ticket.change_url.clone().ok_or_else(|| laravel::abort(404))?;
    let round = dashboard.comments_round(&run_id, &task_id).await;
    let live = round.as_ref().is_some_and(|r| r.live);
    let (listing_pr, listing_task) = (pr_url.clone(), task_id.clone());

    Ok(inertia::render(
        "Dashboard/Comments",
        props! {
            run_id,
            task_id,
            display_id => ticket.display_id,
            name => ticket.name,
            pr_url,
            branch => ticket.branch,
            base_branch => ticket.base_branch,
            live,
            round,
            listing => inertia::defer(async move || Ok::<_, laravel::Error>(listing(&listing_pr, &listing_task).await)),
        },
    ))
}

async fn listing(pr_url: &str, task_id: &str) -> ThreadListing {
    let threads = match comments::threads_reader() {
        Ok(reader) => reader.threads(pr_url, task_id).await,
        Err(error) => Err(error),
    };
    match threads {
        Ok(threads) => ThreadListing { threads, error: None },
        Err(error) => {
            tracing::warn!(error = %error, %task_id, "não foi possível ler as threads da pull request");
            ThreadListing {
                threads: Vec::new(),
                error: Some(error.to_string()),
            }
        }
    }
}

#[laravel::input]
#[validate(anyone)]
pub struct StartComments {
    #[serde(default)]
    pub threads: Vec<String>,
    #[serde(default)]
    pub all: bool,
}

pub async fn start(
    Params((run_id, task_id)): Params<(String, String)>,
    Valid(input): Valid<StartComments>,
) -> laravel::Result<Redirect> {
    tracing::info!(%run_id, %task_id, threads = input.threads.len(), all = input.all, "rodada de comentários pedida pelo painel");
    let selection = match (input.all, input.threads.is_empty()) {
        (true, _) => Selection::All,
        (false, false) => Selection::Threads(input.threads),
        (false, true) => invalid!(threads => "Escolha ao menos uma thread."),
    };

    let dashboard = Dashboard::from_config().await;
    let started = async {
        let pull_request = comments::pull_request(&dashboard, &run_id, &task_id).await?;
        let open = comments::threads_reader()?.threads(&pull_request.url, &task_id).await?;
        let picked = comments::pick(open, &selection)?;
        let count = picked.len();
        comments::start(pull_request, picked).await.map(|s| (s, count))
    }
    .await;

    let back = format!("/runs/{run_id}/tickets/{task_id}/comments");
    match started {
        Ok((Started::New(_), count)) => {
            inertia::flash("toast", format!("Agente iniciado em {count} thread(s)."))?;
            Ok(Redirect::to(back))
        }
        Ok((Started::AlreadyExists(_), _)) => {
            invalid!(threads => "Já há uma rodada de comentários em andamento nesta pull request.");
        }
        Err(error) => {
            tracing::warn!(error = %error, %run_id, %task_id, "não foi possível iniciar a rodada de comentários");
            invalid!(threads => format!("Não foi possível iniciar a rodada: {error}"));
        }
    }
}
