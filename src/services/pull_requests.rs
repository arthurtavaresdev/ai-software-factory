use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure};
use async_trait::async_trait;
use laravel::process::{Process, ProcessResult};
use laravel::time::ToSpan;

use crate::services::ports::{ChangePublisher, PortResult};
use crate::services::signing::SigningKey;
use crate::support::factory::{PublishRequest, PublishedChange};

/// Squashes the ticket's work into one commit signed with the factory key, pushes the branch and opens a
/// pull request against the branch underneath it, filled in from the repository's template sections.
pub struct GitHubPublisher {
    signing: SigningKey,
    signing_options: Vec<String>,
    gh: String,
}

impl GitHubPublisher {
    pub fn new(signing: SigningKey, wrapper_dir: &Path, gh: &str) -> anyhow::Result<Self> {
        let signing_options = signing.git_options(wrapper_dir)?;
        Ok(Self {
            signing,
            signing_options,
            gh: gh.to_owned(),
        })
    }

    async fn commit(&self, worktree: &Path, request: &PublishRequest) -> anyhow::Result<String> {
        let base = &request.workspace.base_branch;
        let fork = self.git(worktree, &["merge-base", base, "HEAD"]).await?;
        let commits = self.git(worktree, &["rev-list", &format!("{fork}..HEAD")]).await?;
        let commits: Vec<&str> = commits.lines().collect();
        let dirty = !self.git(worktree, &["status", "--porcelain"]).await?.is_empty();

        let published = !dirty && commits.len() == 1 && self.signing.signed(worktree, commits[0]).await?;
        if !published {
            if !commits.is_empty() {
                self.git(worktree, &["reset", "--soft", &fork]).await?;
            }
            self.git(worktree, &["add", "--all"]).await?;
            ensure!(
                !self
                    .git(worktree, &["diff", "--cached", "--name-only"])
                    .await?
                    .is_empty(),
                "Nenhuma alteração para publicar em {}",
                request.workspace.branch
            );

            let item = &request.ticket.item;
            let message = format!("{}: {}\n\n{}", item.display_id(), item.name, item.url);
            let mut args: Vec<&str> = self.signing_options.iter().map(String::as_str).collect();
            args.extend(["commit", "--quiet", "-m", &message]);
            self.git(worktree, &args).await?;
        }

        let commit = self.git(worktree, &["rev-parse", "HEAD"]).await?;
        ensure!(
            self.signing.signed(worktree, &commit).await?,
            "O commit {commit} não ficou assinado pela chave da automação"
        );
        Ok(commit)
    }

    async fn open_pull_request(
        &self,
        worktree: &Path,
        request: &PublishRequest,
        body: String,
    ) -> anyhow::Result<String> {
        let workspace = &request.workspace;
        let existing = self
            .gh(
                worktree,
                &[
                    "pr",
                    "list",
                    "--head",
                    &workspace.branch,
                    "--state",
                    "open",
                    "--json",
                    "url",
                    "--jq",
                    ".[0].url",
                ],
                None,
            )
            .await?;
        if !existing.is_empty() {
            self.gh(
                worktree,
                &[
                    "pr",
                    "edit",
                    &workspace.branch,
                    "--base",
                    &workspace.base_branch,
                    "--body-file",
                    "-",
                ],
                Some(body),
            )
            .await?;
            return Ok(existing);
        }

        let item = &request.ticket.item;
        let title = format!("{}: {}", item.display_id(), item.name);
        let output = self
            .gh(
                worktree,
                &[
                    "pr",
                    "create",
                    "--base",
                    &workspace.base_branch,
                    "--head",
                    &workspace.branch,
                    "--title",
                    &title,
                    "--body-file",
                    "-",
                ],
                Some(body),
            )
            .await?;

        output
            .lines()
            .rev()
            .find(|line| line.starts_with("https://"))
            .map(ToOwned::to_owned)
            .ok_or_else(|| anyhow::anyhow!("gh pr create não devolveu a URL da PR: {output}"))
    }

    async fn git(&self, worktree: &Path, args: &[&str]) -> anyhow::Result<String> {
        let mut command = vec!["git", "-c", "core.hooksPath=/dev/null"];
        command.extend_from_slice(args);
        let result = run(self.process(worktree, &command)).await?;
        if !result.successful() {
            bail!("git {} falhou: {}", args.join(" "), result.error_output().trim());
        }
        Ok(result.output().trim().to_owned())
    }

    async fn gh(&self, worktree: &Path, args: &[&str], input: Option<String>) -> anyhow::Result<String> {
        let mut command = vec![self.gh.as_str()];
        command.extend_from_slice(args);
        let mut process = self.process(worktree, &command);
        if let Some(input) = input {
            process = process.input(input);
        }

        let result = run(process).await?;
        if !result.successful() {
            bail!("gh {} falhou: {}", args.join(" "), result.error_output().trim());
        }
        Ok(result.output().trim().to_owned())
    }

    fn process(&self, worktree: &Path, command: &[&str]) -> Process {
        Process::new(command.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
            .path(worktree)
            .env("GNUPGHOME", self.signing.home().display().to_string())
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_PROMPT_DISABLED", "1")
            .timeout(180.seconds())
    }
}

#[async_trait]
impl ChangePublisher for GitHubPublisher {
    async fn publish(&self, request: PublishRequest) -> PortResult<PublishedChange> {
        let worktree = PathBuf::from(&request.workspace.path);
        let commit = self.commit(&worktree, &request).await?;
        let files = self
            .git(
                &worktree,
                &[
                    "diff",
                    "--name-status",
                    &format!("{}...HEAD", request.workspace.base_branch),
                ],
            )
            .await?;

        self.git(
            &worktree,
            &[
                "push",
                "--quiet",
                "--force-with-lease",
                "--set-upstream",
                "origin",
                &request.workspace.branch,
            ],
        )
        .await?;
        let body = pull_request_body(&request, &files);
        let url = self.open_pull_request(&worktree, &request, body).await?;

        Ok(PublishedChange {
            branch: request.workspace.branch.clone(),
            commit,
            url,
        })
    }
}

/// Follows the sections of `.github/pull_request_template.md` used by the webapi repositories.
pub fn pull_request_body(request: &PublishRequest, name_status: &str) -> String {
    let item = &request.ticket.item;
    let workspace = &request.workspace;
    let mut body = String::new();

    let _ = writeln!(body, "## 🔍 Descrição do Pull Request\n");
    let context: Vec<&str> = request.ticket.ancestors.iter().map(|a| a.name.as_str()).collect();
    if !context.is_empty() {
        let _ = writeln!(body, "Parte de: {}.\n", context.join(" › "));
    }
    let _ = writeln!(body, "{}.", item.name);
    if let Some(summary) = request
        .notes
        .iter()
        .rev()
        .find_map(|n| n.strip_prefix("Implement por "))
    {
        let _ = writeln!(body, "\n{}", summary.split_once(": ").map_or(summary, |(_, s)| s));
    }

    let _ = writeln!(body, "\n## 🏷️ Ticket\n");
    let _ = writeln!(body, "- [{} {}]({})", item.display_id(), item.name, item.url);

    let _ = writeln!(body, "\n## 📝 Mudanças\n");
    let mut touched_tests = false;
    for line in name_status.lines() {
        let Some((status, path)) = line.split_once('\t') else {
            continue;
        };
        touched_tests |= path.to_lowercase().contains("test");
        let action = match status.chars().next() {
            Some('A') => "Adicionado",
            Some('D') => "Removido",
            Some('R') => "Renomeado",
            _ => "Alterado",
        };
        let _ = writeln!(body, "- [x] {action} `{}`", path.replace('\t', "` → `"));
    }
    let _ = writeln!(
        body,
        "- [{}] Testes adicionados/corrigidos",
        if touched_tests { "x" } else { " " }
    );

    let _ = writeln!(body, "\n## 🪄 Como testar\n");
    let mut step = 0;
    for criterion in &item.acceptance_criteria {
        step += 1;
        let _ = writeln!(body, "{step}. Verificar: {criterion}");
    }
    if let Some(tests) = &request.test_summary {
        let _ = writeln!(body, "{}. Quality gates da automação: {tests}", step + 1);
    }

    let _ = writeln!(body, "\n## 🔦 Observações\n");
    if workspace.base_branch.starts_with("auto/") {
        let _ = writeln!(
            body,
            "- PR empilhada sobre `{}`. Revise e faça o merge daquela PR antes desta; ao apagar a branch de baixo no merge, o GitHub aponta esta PR para a base seguinte.",
            workspace.base_branch
        );
    }
    let _ = writeln!(
        body,
        "- Aberta pela automação na rodada `{}`, com {} correção(ões) após quality gates e revisão.",
        request.run_id, request.corrections
    );
    for note in request.notes.iter().filter(|n| n.contains("atingiu o limite")) {
        let _ = writeln!(body, "- {note}");
    }

    body
}

async fn run(process: Process) -> anyhow::Result<ProcessResult> {
    process.run().await.map_err(|error| anyhow::anyhow!(error.to_string()))
}
