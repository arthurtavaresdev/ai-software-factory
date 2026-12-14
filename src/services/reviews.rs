use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, bail, ensure};
use async_trait::async_trait;
use laravel::process::Process;
use laravel::time::ToSpan;
use serde_json::Value;

use crate::services::ports::{PortResult, PullRequestReviews, ReviewThreads};
use crate::services::signing::SigningKey;
use crate::services::worktrees::GitWorktrees;
use crate::support::factory::{PushRequest, ReplyRequest, ReviewThread, ThreadComment, Workspace, WorkspaceRequest};

const THREADS_QUERY: &str = "query($owner: String!, $repo: String!, $number: Int!) {
  repository(owner: $owner, name: $repo) {
    pullRequest(number: $number) {
      reviewThreads(first: 100) {
        nodes {
          id isResolved isOutdated path line originalLine
          comments(first: 50) { nodes { author { login } body url } }
        }
      }
    }
  }
}";

const THREAD_QUERY: &str = "query($id: ID!) {
  node(id: $id) {
    ... on PullRequestReviewThread { isResolved comments(last: 100) { nodes { body } } }
  }
}";

const REPLY_MUTATION: &str = "mutation($id: ID!, $body: String!) {
  addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $id, body: $body}) { comment { id } }
}";

const RESOLVE_MUTATION: &str = "mutation($id: ID!) {
  resolveReviewThread(input: {threadId: $id}) { thread { isResolved } }
}";

/// Reads the review threads of a pull request through `gh api graphql`, with the worker's own login.
pub struct GitHubThreads {
    gh: String,
}

impl GitHubThreads {
    pub fn new(gh: &str) -> Self {
        Self { gh: gh.to_owned() }
    }

    async fn graphql(&self, query: &str, variables: &[(&str, &str)], raw: &[(&str, &str)]) -> anyhow::Result<Value> {
        let mut command = vec![self.gh.clone(), "api".to_owned(), "graphql".to_owned()];
        command.extend(["-f".to_owned(), format!("query={query}")]);
        for (name, value) in variables {
            command.extend(["-f".to_owned(), format!("{name}={value}")]);
        }
        for (name, value) in raw {
            command.extend(["-F".to_owned(), format!("{name}={value}")]);
        }

        let result = Process::new(command)
            .env("GH_PROMPT_DISABLED", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .timeout(60.seconds())
            .run()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        if !result.successful() {
            bail!("gh api graphql falhou: {}", result.error_output().trim());
        }
        let value: Value = serde_json::from_str(&result.output()).context("resposta inválida do gh api graphql")?;
        if let Some(errors) = value.get("errors").filter(|e| !e.is_null()) {
            bail!("GitHub recusou a consulta: {errors}");
        }
        Ok(value)
    }
}

#[async_trait]
impl ReviewThreads for GitHubThreads {
    async fn threads(&self, pr_url: &str, _task_id: &str) -> PortResult<Vec<ReviewThread>> {
        let (owner, repo, number) = pull_request_parts(pr_url)?;
        let number = number.to_string();
        let response = self
            .graphql(
                THREADS_QUERY,
                &[("owner", owner.as_str()), ("repo", repo.as_str())],
                &[("number", number.as_str())],
            )
            .await?;
        Ok(open_threads(&response))
    }
}

/// `https://github.com/<owner>/<repo>/pull/<number>`, the only form `gh pr create` returns.
pub fn pull_request_parts(url: &str) -> anyhow::Result<(String, String, u64)> {
    let path = url
        .trim()
        .strip_prefix("https://github.com/")
        .with_context(|| format!("{url} não é uma pull request do GitHub"))?;
    let parts: Vec<&str> = path.split(['/', '?', '#']).collect();
    match parts.as_slice() {
        [owner, repo, "pull", number, ..] if !owner.is_empty() && !repo.is_empty() => {
            let number = number
                .parse()
                .with_context(|| format!("{url} não tem o número da pull request"))?;
            Ok(((*owner).to_owned(), (*repo).to_owned(), number))
        }
        _ => bail!("{url} não é uma pull request do GitHub"),
    }
}

/// The unresolved threads in a `reviewThreads` response.
pub fn open_threads(response: &Value) -> Vec<ReviewThread> {
    response["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node["isResolved"] != true)
        .filter_map(|node| {
            Some(ReviewThread {
                id: node["id"].as_str()?.to_owned(),
                path: node["path"].as_str().map(ToOwned::to_owned),
                line: node["line"]
                    .as_u64()
                    .or_else(|| node["originalLine"].as_u64())
                    .and_then(|l| u32::try_from(l).ok()),
                outdated: node["isOutdated"] == true,
                comments: node["comments"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|comment| ThreadComment {
                        author: comment["author"]["login"].as_str().unwrap_or("ghost").to_owned(),
                        body: comment["body"].as_str().unwrap_or_default().to_owned(),
                        url: comment["url"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect(),
            })
        })
        .collect()
}

/// Pushes the fix of a comments round as a new commit signed with the factory key, on top of the
/// branch the reviewer already saw, and answers the threads on GitHub.
pub struct GitHubReviews {
    worktrees: Arc<GitWorktrees>,
    signing: SigningKey,
    signing_options: Vec<String>,
    threads: GitHubThreads,
}

impl GitHubReviews {
    pub fn new(
        worktrees: Arc<GitWorktrees>,
        signing: SigningKey,
        wrapper_dir: &Path,
        gh: &str,
    ) -> anyhow::Result<Self> {
        let signing_options = signing.git_options(wrapper_dir)?;
        Ok(Self {
            worktrees,
            signing,
            signing_options,
            threads: GitHubThreads::new(gh),
        })
    }

    async fn git(&self, worktree: &Path, args: &[&str]) -> anyhow::Result<String> {
        let mut command = vec!["git".to_owned(), "-c".to_owned(), "core.hooksPath=/dev/null".to_owned()];
        command.extend(args.iter().map(|a| (*a).to_owned()));
        let result = Process::new(command)
            .path(worktree)
            .env("GNUPGHOME", self.signing.home().display().to_string())
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .timeout(180.seconds())
            .run()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        if !result.successful() {
            bail!("git {} falhou: {}", args.join(" "), result.error_output().trim());
        }
        Ok(result.output().trim().to_owned())
    }

    async fn round_commit(&self, worktree: &Path, round: &str) -> anyhow::Result<Option<String>> {
        let message = self.git(worktree, &["log", "-1", "--format=%B"]).await?;
        if !message.lines().any(|line| line.trim() == round_trailer(round)) {
            return Ok(None);
        }
        let head = self.git(worktree, &["rev-parse", "HEAD"]).await?;
        Ok(self.signing.signed(worktree, &head).await?.then_some(head))
    }
}

pub fn round_trailer(round: &str) -> String {
    format!("Factory-Round: {round}")
}

#[async_trait]
impl PullRequestReviews for GitHubReviews {
    async fn sync(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        self.worktrees.sync(&request).await
    }

    async fn push(&self, request: PushRequest) -> PortResult<Option<String>> {
        let worktree = PathBuf::from(&request.workspace.path);
        let branch = &request.workspace.branch;
        self.git(&worktree, &["add", "--all"]).await?;
        let staged = !self
            .git(&worktree, &["diff", "--cached", "--name-only"])
            .await?
            .is_empty();

        let commit = if staged {
            let item = &request.ticket.item;
            let message = format!(
                "{}: ajustes da revisão\n\n{}\n\n{}",
                item.display_id(),
                item.url,
                round_trailer(&request.round)
            );
            let mut args: Vec<&str> = self.signing_options.iter().map(String::as_str).collect();
            args.extend(["commit", "--quiet", "-m", &message]);
            self.git(&worktree, &args).await?;
            let head = self.git(&worktree, &["rev-parse", "HEAD"]).await?;
            ensure!(
                self.signing.signed(&worktree, &head).await?,
                "O commit {head} não ficou assinado pela chave da automação"
            );
            head
        } else {
            match self.round_commit(&worktree, &request.round).await? {
                Some(head) => head,
                None => return Ok(None),
            }
        };

        self.git(
            &worktree,
            &["push", "--quiet", "origin", &format!("HEAD:refs/heads/{branch}")],
        )
        .await?;
        Ok(Some(commit))
    }

    async fn reply(&self, request: ReplyRequest) -> PortResult<()> {
        let id = request.thread_id.as_str();
        let thread = self.threads.graphql(THREAD_QUERY, &[("id", id)], &[]).await?;
        let node = &thread["data"]["node"];
        ensure!(!node.is_null(), "A thread {id} não existe mais na pull request");

        let marker = request.marker();
        let answered = node["comments"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| c["body"].as_str().is_some_and(|b| b.contains(&marker)));
        if !answered {
            let body = format!("{}\n\n{marker}", request.body);
            self.threads
                .graphql(REPLY_MUTATION, &[("id", id), ("body", body.as_str())], &[])
                .await?;
        }
        if request.resolve && node["isResolved"] != true {
            self.threads.graphql(RESOLVE_MUTATION, &[("id", id)], &[]).await?;
        }
        Ok(())
    }
}
