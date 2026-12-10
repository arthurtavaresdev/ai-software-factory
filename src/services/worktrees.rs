use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use async_trait::async_trait;
use laravel::process::Process;
use laravel::time::ToSpan;

use crate::services::ports::{PortResult, Workspaces};
use crate::support::factory::{Workspace, WorkspaceRequest};

/// One git worktree per ticket, on its own branch, so agents never touch the main checkout.
pub struct GitWorktrees {
    repository: PathBuf,
    root: PathBuf,
    base_branch: String,
}

impl GitWorktrees {
    pub fn new(repository: impl AsRef<Path>, root: impl AsRef<Path>, base_branch: &str) -> anyhow::Result<Self> {
        let repository = std::fs::canonicalize(repository.as_ref())
            .with_context(|| format!("repositório {} não encontrado", repository.as_ref().display()))?;
        std::fs::create_dir_all(root.as_ref())?;
        let root = std::fs::canonicalize(root.as_ref())?;
        if root.starts_with(&repository) {
            bail!(
                "a pasta de worktrees {} não pode ficar dentro do repositório {}",
                root.display(),
                repository.display()
            );
        }

        Ok(Self {
            repository,
            root,
            base_branch: base_branch.to_owned(),
        })
    }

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
        let mut command = vec![
            "git".to_owned(),
            "-C".to_owned(),
            self.repository.display().to_string(),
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

#[async_trait]
impl Workspaces for GitWorktrees {
    async fn prepare(&self, request: WorkspaceRequest) -> PortResult<Workspace> {
        let item = &request.ticket.item;
        let branch = item.branch_name();
        let base_branch = request.base_branch.unwrap_or_else(|| self.base_branch.clone());
        let Some(base_commit) = self.commit_of(&base_branch).await? else {
            bail!("A branch base {base_branch} não existe no repositório");
        };

        self.git(["worktree", "prune"]).await?;
        let path = match self.checked_out_at(&branch).await? {
            Some(path) if path == self.repository => {
                bail!(
                    "A branch {branch} está em uso no checkout principal de {}",
                    path.display()
                )
            }
            Some(path) => path,
            None => {
                let path = self.root.join(&request.run_id).join(branch.trim_start_matches("auto/"));
                let target = path.display().to_string();
                if self.commit_of(&format!("refs/heads/{branch}")).await?.is_some() {
                    self.git(["worktree", "add", &target, &branch]).await?;
                } else {
                    self.git(["worktree", "add", "-b", &branch, &target, &base_commit])
                        .await?;
                }
                path
            }
        };

        Ok(Workspace {
            path: path.display().to_string(),
            branch,
            base_branch,
            base_commit,
        })
    }
}
