use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use async_trait::async_trait;
use laravel::process::Process;
use laravel::time::ToSpan;

use crate::services::ports::{PortResult, Workspaces};
use crate::services::repositories::{self, Repository};
use crate::support::factory::{Workspace, WorkspaceRequest};

/// One git worktree per ticket, on its own branch, so agents never touch the main checkout. With more
/// than one repository, the ticket's `repo:` tag picks the checkout, and the first one is the default.
pub struct GitWorktrees {
    checkouts: Vec<Checkout>,
    root: PathBuf,
}

struct Checkout {
    name: String,
    path: PathBuf,
    base_branch: String,
}

impl GitWorktrees {
    pub fn new(repository: impl AsRef<Path>, root: impl AsRef<Path>, base_branch: &str) -> anyhow::Result<Self> {
        Self::many(vec![Repository::new(repository.as_ref(), base_branch)?], root)
    }

    pub fn many(repositories: Vec<Repository>, root: impl AsRef<Path>) -> anyhow::Result<Self> {
        if repositories.is_empty() {
            bail!("nenhum repositório configurado");
        }
        std::fs::create_dir_all(root.as_ref())?;
        let root = std::fs::canonicalize(root.as_ref())?;

        let mut checkouts = Vec::new();
        for repository in repositories {
            let path = std::fs::canonicalize(&repository.path)
                .with_context(|| format!("repositório {} não encontrado", repository.path.display()))?;
            if root.starts_with(&path) {
                bail!(
                    "a pasta de worktrees {} não pode ficar dentro do repositório {}",
                    root.display(),
                    path.display()
                );
            }
            checkouts.push(Checkout {
                name: repository.name,
                path,
                base_branch: repository.base_branch,
            });
        }

        Ok(Self { checkouts, root })
    }

    pub fn names(&self) -> Vec<String> {
        self.checkouts.iter().map(|c| c.name.clone()).collect()
    }

    fn checkout_for(&self, request: &WorkspaceRequest) -> anyhow::Result<&Checkout> {
        let names = self.names();
        let name = request.ticket.repository_in(&names).unwrap_or_default();
        self.checkouts.iter().find(|c| c.name == name).with_context(|| {
            format!(
                "O ticket pede o repositório {name}, que não está em FACTORY_REPOSITORY_PATH ({})",
                names.join(", ")
            )
        })
    }
}

impl Checkout {
    async fn checked_out_at(&self, branch: &str) -> anyhow::Result<Option<PathBuf>> {
        let listing = self.git(["worktree", "list", "--porcelain"]).await?;
        let mut path = None;

        for line in listing.lines() {
            if let Some(value) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(value));
            } else if line.strip_prefix("branch ") == Some(&format!("refs/heads/{branch}")) {
                return Ok(path);
            }
        }

        Ok(None)
    }

    async fn commit_of(&self, reference: &str) -> anyhow::Result<Option<String>> {
        let result = self
            .process(["rev-parse", "--verify", "--quiet", &format!("{reference}^{{commit}}")])
            .run()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;

        Ok(result.successful().then(|| result.output().trim().to_owned()))
    }

    async fn git<const N: usize>(&self, args: [&str; N]) -> anyhow::Result<String> {
        let result = self
            .process(args)
            .run()
            .await
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        if !result.successful() {
            bail!("git {} falhou: {}", args.join(" "), result.error_output().trim());
        }

        Ok(result.output().into_owned())
    }

    fn process<const N: usize>(&self, args: [&str; N]) -> Process {
        git_process(&self.path, args)
    }
}

/// Git run in `directory`, with no hooks and only `PATH` and `HOME` from the worker's environment.
fn git_process<const N: usize>(directory: &Path, args: [&str; N]) -> Process {
    {
        let mut command = vec![
            "git".to_owned(),
            "-C".to_owned(),
            directory.display().to_string(),
            "-c".to_owned(),
            "core.hooksPath=/dev/null".to_owned(),
        ];
        command.extend(args.iter().map(|a| (*a).to_owned()));

        let mut process = Process::new(command)
            .without_inheriting_env()
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .timeout(120.seconds());
        for name in ["PATH", "HOME"] {
            if let Ok(value) = std::env::var(name) {
                process = process.env(name, value);
            }
        }
        process
    }
}

async fn git_in<const N: usize>(directory: &Path, args: [&str; N]) -> anyhow::Result<String> {
    let result = git_process(directory, args)
        .run()
        .await
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    if !result.successful() {
        bail!("git {} falhou: {}", args.join(" "), result.error_output().trim());
    }
    Ok(result.output().trim().to_owned())
}

#[async_trait]
impl Workspaces for GitWorktrees {
    async fn prepare(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        let checkout = self.checkout_for(&request)?;
        let item = &request.ticket.item;
        let branch = item.branch_name();
        let base_branch = request
            .base_branch
            .clone()
            .unwrap_or_else(|| checkout.base_branch.clone());
        let Some(base_commit) = checkout.commit_of(&base_branch).await? else {
            bail!(
                "A branch base {base_branch} não existe no repositório {}",
                checkout.name
            );
        };

        let path = self
            .worktree_for(checkout, &request.run_id, &branch, &base_commit)
            .await?;

        Ok(Workspace {
            path: path.display().to_string(),
            branch,
            base_branch,
            base_commit,
        })
    }
}

impl GitWorktrees {
    /// The worktree of the branch, reused if it is checked out somewhere, or else added under the run,
    /// creating the branch at `start` when it does not exist yet.
    async fn worktree_for(
        &self,
        checkout: &Checkout,
        run_id: &str,
        branch: &str,
        start: &str,
    ) -> anyhow::Result<PathBuf> {
        checkout.git(["worktree", "prune"]).await?;
        match checkout.checked_out_at(branch).await? {
            Some(path) if path == checkout.path => {
                bail!(
                    "A branch {branch} está em uso no checkout principal de {}",
                    path.display()
                )
            }
            Some(path) => Ok(path),
            None => {
                let path = self.root.join(run_id).join(branch.trim_start_matches("auto/"));
                let target = path.display().to_string();
                if checkout.commit_of(&format!("refs/heads/{branch}")).await?.is_some() {
                    checkout.git(["worktree", "add", &target, branch]).await?;
                } else {
                    checkout.git(["worktree", "add", "-b", branch, &target, start]).await?;
                }
                Ok(path)
            }
        }
    }

    /// The worktree of a branch the factory already pushed, brought up to date with `origin`: work left
    /// behind by an earlier round that did not finish is discarded, and the branch is fast-forwarded. A
    /// local branch that diverged from the remote one is an error, because someone rewrote it.
    pub async fn sync(&self, request: &WorkspaceRequest) -> anyhow::Result<Workspace> {
        let checkout = self.checkout_for(request)?;
        let branch = request.ticket.item.branch_name();
        let base_branch = request
            .base_branch
            .clone()
            .unwrap_or_else(|| checkout.base_branch.clone());

        let remote = format!("refs/remotes/origin/{branch}");
        checkout
            .git(["fetch", "--quiet", "origin", &format!("+refs/heads/{branch}:{remote}")])
            .await
            .with_context(|| {
                format!(
                    "não foi possível buscar a branch {branch} no origin de {}",
                    checkout.name
                )
            })?;
        let remote_base = format!("refs/remotes/origin/{base_branch}");
        let _ = checkout
            .git([
                "fetch",
                "--quiet",
                "origin",
                &format!("+refs/heads/{base_branch}:{remote_base}"),
            ])
            .await;

        let path = self.worktree_for(checkout, &request.run_id, &branch, &remote).await?;
        if !git_in(&path, ["status", "--porcelain"]).await?.is_empty() {
            git_in(&path, ["reset", "--quiet", "--hard", "HEAD"]).await?;
            git_in(&path, ["clean", "--quiet", "-fd"]).await?;
        }
        git_in(&path, ["merge", "--quiet", "--ff-only", &remote])
            .await
            .with_context(|| format!("a branch {branch} local divergiu da do origin"))?;

        let base_ref = match checkout.commit_of(&remote_base).await? {
            Some(_) => remote_base,
            None => base_branch.clone(),
        };
        let base_commit = git_in(&path, ["merge-base", &base_ref, "HEAD"])
            .await
            .with_context(|| {
                format!(
                    "a branch base {base_branch} não existe no repositório {}",
                    checkout.name
                )
            })?;

        Ok(Workspace {
            path: path.display().to_string(),
            branch,
            base_branch,
            base_commit,
        })
    }
}

/// The repositories of `FACTORY_REPOSITORY_PATH`, ready for the worker.
pub fn from_config(value: Option<&str>, root: &str, default_base: &str) -> anyhow::Result<Option<GitWorktrees>> {
    let repositories = repositories::parse(value, default_base)?;
    if repositories.is_empty() {
        return Ok(None);
    }
    GitWorktrees::many(repositories, root).map(Some)
}
