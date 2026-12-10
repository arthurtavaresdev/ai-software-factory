use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use async_trait::async_trait;
use laravel::process::Process;
use laravel::time::ToSpan;
use serde::Deserialize;

use crate::services::ports::{PortResult, QualityGates};
use crate::services::sandbox::{Sandbox, expand_home};
use crate::support::factory::{GateCheck, GateReport, GateRequest};

const DIAGNOSTIC_LINES: usize = 60;

#[derive(Debug, Clone, Deserialize)]
pub struct GateConfig {
    pub timeout_secs: u64,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub mounts: Vec<Mount>,
    pub checks: Vec<CheckConfig>,
}

/// Read-only mounts (host, target) and environment variables.
pub type Toolchain = (Vec<(PathBuf, String)>, Vec<(String, String)>);

impl GateConfig {
    pub fn read(path: &Path) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path).with_context(
            || format!("config dos quality gates {}", path.display()),
        )?)?)
    }

    /// The mounts and environment of the toolchain, so the agents' shell builds and tests the same way the
    /// gates do.
    pub fn toolchain(&self) -> Toolchain {
        let mounts = self
            .mounts
            .iter()
            .map(|mount| (expand_home(&mount.host), mount.target.clone()))
            .collect();
        let env = self
            .env
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        (mounts, env)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Mount {
    pub host: String,
    pub target: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CheckConfig {
    pub name: String,
    pub command: Vec<String>,
    /// Test checks pass when every failing test also fails on the base commit.
    #[serde(default)]
    pub tests: bool,
}

/// Runs the repository's checks offline inside bubblewrap. Code written by the agents never executes with
/// network access or with anything from the host besides the worktree and the read-only package cache.
pub struct SandboxedGates {
    config: GateConfig,
    repository: PathBuf,
    baselines: PathBuf,
}

struct Execution {
    success: bool,
    output: String,
}

impl SandboxedGates {
    pub fn new(config: GateConfig, repository: impl Into<PathBuf>, baselines: impl Into<PathBuf>) -> Self {
        Self {
            config,
            repository: absolute(repository.into()),
            baselines: absolute(baselines.into()),
        }
    }

    pub fn load(path: &Path, repository: impl Into<PathBuf>, baselines: impl Into<PathBuf>) -> anyhow::Result<Self> {
        Ok(Self::new(GateConfig::read(path)?, repository, baselines))
    }

    async fn execute(&self, workspace: &Path, command: &[String]) -> Execution {
        let mut sandbox = Sandbox::new(workspace).writable(true);
        for mount in &self.config.mounts {
            sandbox = sandbox.read_only(expand_home(&mount.host), &mount.target);
        }
        for (name, value) in &self.config.env {
            sandbox = sandbox.env(name, value);
        }

        let result = Process::new(sandbox.command(command))
            .without_inheriting_env()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .timeout((self.config.timeout_secs as i64).seconds())
            .run()
            .await;

        match result {
            Ok(result) => Execution {
                success: result.successful(),
                output: format!("{}\n{}", result.output(), result.error_output()),
            },
            Err(error) => Execution {
                success: false,
                output: format!("O comando não terminou: {error}"),
            },
        }
    }

    /// Failing tests on the base commit, computed once per commit in a detached worktree.
    async fn baseline(&self, commit: &str) -> anyhow::Result<BTreeSet<String>> {
        let cache = self.baselines.join(format!("{commit}.json"));
        if let Ok(cached) = std::fs::read_to_string(&cache) {
            return Ok(serde_json::from_str(&cached)?);
        }

        std::fs::create_dir_all(&self.baselines)?;
        let tree = self.baselines.join(commit);
        let tree_path = tree.display().to_string();
        let repository = self.repository.display().to_string();
        let git = |args: Vec<&str>| {
            let mut command = vec!["git", "-C", repository.as_str(), "-c", "core.hooksPath=/dev/null"];
            command.extend(args);
            Process::new(command.into_iter().map(ToOwned::to_owned).collect::<Vec<_>>())
                .timeout(120.seconds())
                .run()
        };
        let _ = git(vec!["worktree", "remove", "--force", &tree_path]).await;
        let added = git(vec!["worktree", "add", "--detach", &tree_path, commit])
            .await
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        anyhow::ensure!(
            added.successful(),
            "Falha ao preparar a base {commit}: {}",
            added.error_output()
        );

        let mut failing = BTreeSet::new();
        let mut complete = true;
        for check in &self.config.checks {
            let execution = self.execute(&tree, &check.command).await;
            if check.tests {
                failing.extend(failed_tests(&execution.output));
            }
            if !execution.success && !check.tests {
                complete = false;
                break;
            }
        }

        let _ = git(vec!["worktree", "remove", "--force", &tree_path]).await;
        // A base that does not build says nothing about which tests fail there, so it is not remembered.
        if complete {
            std::fs::write(&cache, serde_json::to_string(&failing)?)?;
        }
        Ok(failing)
    }
}

#[async_trait]
impl QualityGates for SandboxedGates {
    async fn run(&self, request: GateRequest) -> PortResult<GateReport> {
        let workspace = PathBuf::from(&request.workspace.path);
        let mut checks = Vec::new();

        for check in &self.config.checks {
            tracing::info!(task_id = %request.task_id, check = %check.name, "quality gate iniciado");
            let execution = self.execute(&workspace, &check.command).await;
            let mut gate = GateCheck {
                name: check.name.clone(),
                passed: execution.success,
                summary: if execution.success {
                    "ok".to_owned()
                } else {
                    diagnostics(&execution.output)
                },
            };

            if !execution.success && check.tests {
                let failing = failed_tests(&execution.output);
                if !failing.is_empty() {
                    let known = self.baseline(&request.workspace.base_commit).await?;
                    self.judge_tests(&workspace, &check.command, &failing, &known, &mut gate)
                        .await;
                }
            }

            let passed = gate.passed;
            checks.push(gate);
            if !passed {
                break;
            }
        }

        Ok(GateReport {
            passed: checks.iter().all(|c| c.passed),
            checks,
        })
    }
}

impl SandboxedGates {
    /// Tests that already failed on the base are ignored, and a test that fails only on the branch gets a
    /// second run: one that passes then is flaky, not broken by the change.
    async fn judge_tests(
        &self,
        workspace: &Path,
        command: &[String],
        failing: &BTreeSet<String>,
        known: &BTreeSet<String>,
        gate: &mut GateCheck,
    ) {
        let mut new: BTreeSet<String> = failing.difference(known).cloned().collect();
        let mut flaky = BTreeSet::new();
        if !new.is_empty() {
            let again = self.execute(workspace, command).await;
            let failing_again = failed_tests(&again.output);
            if !again.success && failing_again.is_empty() {
                gate.summary = diagnostics(&again.output);
                return;
            }
            flaky = new.difference(&failing_again).cloned().collect();
            new.retain(|test| failing_again.contains(test));
        }

        let list = |tests: &BTreeSet<String>| tests.iter().cloned().collect::<Vec<_>>().join(", ");
        if new.is_empty() {
            gate.passed = true;
            let mut notes = vec!["ok".to_owned()];
            let ignored: BTreeSet<String> = failing.intersection(known).cloned().collect();
            if !ignored.is_empty() {
                notes.push(format!(
                    "{} teste(s) já falhavam na base e foram ignorados: {}",
                    ignored.len(),
                    list(&ignored)
                ));
            }
            if !flaky.is_empty() {
                notes.push(format!(
                    "{} teste(s) instáveis passaram na segunda execução: {}",
                    flaky.len(),
                    list(&flaky)
                ));
            }
            gate.summary = notes.join("; ");
        } else {
            gate.summary = format!(
                "{} teste(s) novos falhando: {}\n{}",
                new.len(),
                list(&new),
                gate.summary
            );
        }
    }
}

/// Relative to the worker's directory: git resolves a relative worktree path against the repository instead.
fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().map(|dir| dir.join(&path)).unwrap_or(path)
    }
}

/// Test names from `dotnet test` (`  Failed Namespace.Class.Method [12 ms]`).
pub fn failed_tests(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("Failed "))
        .filter_map(|rest| rest.rsplit_once(" [").map(|(name, _)| name.trim().to_owned()))
        .filter(|name| !name.is_empty() && !name.contains(' '))
        .collect()
}

pub fn diagnostics(output: &str) -> String {
    let relevant: Vec<&str> = {
        let mut seen = BTreeSet::new();
        output
            .lines()
            .filter(|l| {
                let lower = l.to_lowercase();
                lower.contains("error") || l.trim_start().starts_with("Failed ") || lower.contains("assert")
            })
            .filter(|l| seen.insert(l.trim().to_owned()))
            .collect()
    };
    let lines: Vec<&str> = if relevant.is_empty() {
        output.lines().filter(|l| !l.trim().is_empty()).collect()
    } else {
        relevant
    };
    let start = lines.len().saturating_sub(DIAGNOSTIC_LINES);
    lines[start..].join("\n")
}
