use std::path::{Path, PathBuf};
use std::process::Command;

use app::services::gates::{CheckConfig, GateConfig, SandboxedGates, diagnostics, failed_tests};
use app::services::ports::QualityGates;
use app::support::factory::{GateRequest, Workspace};
use laravel::testing::prelude::*;

#[laravel::test]
fn failed_test_names_are_read_from_dotnet_output() {
    let output = "  Failed Notes.Tests.NoteTests.Update_ShouldWork [12 ms]\n  Error Message:\n   Assert.True() Failure\n  Passed Notes.Tests.Other [1 ms]\nFailed!  - Failed:     1, Passed:    26";

    let failing = failed_tests(output);

    assert_eq!(
        failing.into_iter().collect::<Vec<_>>(),
        ["Notes.Tests.NoteTests.Update_ShouldWork"]
    );
}

#[laravel::test]
fn diagnostics_keep_the_error_lines() {
    let output = "Restoring\nsrc/A.cs(10,5): error CS1002: ; expected\nBuild FAILED.\nsrc/A.cs(10,5): error CS1002: ; expected\n";

    assert_eq!(diagnostics(output), "src/A.cs(10,5): error CS1002: ; expected");
}

#[laravel::test]
async fn tests_already_failing_on_the_base_do_not_fail_the_gate(_app: Application) -> laravel::Result<()> {
    let repo = Repo::new("known-failure", "Known.Test");
    let workspace = repo.branch_with_failures("Known.Test");

    let report = repo.gates().run(request(&workspace, &repo.base)).await.unwrap();

    assert!(report.passed, "{}", report.summary());
    assert!(report.checks[1].summary.contains("já falhavam na base"));
    Ok(())
}

#[laravel::test]
async fn a_relative_baselines_path_still_finds_the_base_failures(_app: Application) -> laravel::Result<()> {
    let repo = Repo::new("relative-baselines", "Known.Test");
    let workspace = repo.branch_with_failures("Known.Test");
    let baselines = PathBuf::from(format!("target/gates-relative-{}", std::process::id()));

    let report = repo
        .gates_with_baselines(baselines.clone())
        .run(request(&workspace, &repo.base))
        .await
        .unwrap();

    let _ = std::fs::remove_dir_all(&baselines);
    assert!(report.passed, "{}", report.summary());
    assert!(
        !repo.path.join("target").exists(),
        "a base foi criada dentro do repositório"
    );
    Ok(())
}

#[laravel::test]
async fn the_baseline_comes_from_the_repository_of_each_workspace(_app: Application) -> laravel::Result<()> {
    let first = Repo::new("baseline-first", "First.Test");
    let second = Repo::new("baseline-second", "Second.Test");
    let gates = first.gates();
    let first_workspace = first.branch_with_failures("First.Test");
    let second_workspace = second.branch_with_failures("Second.Test");

    let in_first = gates.run(request(&first_workspace, &first.base)).await.unwrap();
    let in_second = gates.run(request(&second_workspace, &second.base)).await.unwrap();

    assert!(in_first.passed, "{}", in_first.summary());
    assert!(in_second.passed, "{}", in_second.summary());
    assert!(in_second.checks[1].summary.contains("já falhavam na base"));
    Ok(())
}

#[laravel::test]
async fn a_new_failing_test_fails_the_gate_and_names_it(_app: Application) -> laravel::Result<()> {
    let repo = Repo::new("new-failure", "Known.Test");
    let workspace = repo.branch_with_failures("Known.Test\nNew.Test");

    let report = repo.gates().run(request(&workspace, &repo.base)).await.unwrap();

    assert!(!report.passed);
    assert!(
        report.checks[1].summary.contains("1 teste(s) novos falhando: New.Test"),
        "{}",
        report.summary()
    );
    Ok(())
}

#[laravel::test]
async fn a_test_that_passes_on_the_second_run_is_flaky_not_broken(_app: Application) -> laravel::Result<()> {
    let repo = Repo::new("flaky", "");
    let workspace = repo.branch_with_failures("");
    std::fs::write(workspace.join("flaky.txt"), "Flaky.Test").unwrap();

    let report = repo.gates().run(request(&workspace, &repo.base)).await.unwrap();

    assert!(report.passed, "{}", report.summary());
    assert!(
        report.checks[1]
            .summary
            .contains("1 teste(s) instáveis passaram na segunda execução: Flaky.Test"),
        "{}",
        report.summary()
    );
    Ok(())
}

#[laravel::test]
async fn a_failing_build_stops_before_the_tests(_app: Application) -> laravel::Result<()> {
    let repo = Repo::new("broken-build", "");
    let workspace = repo.branch_with_failures("");
    std::fs::write(workspace.join("broken"), "").unwrap();

    let report = repo.gates().run(request(&workspace, &repo.base)).await.unwrap();

    assert!(!report.passed);
    assert_eq!(report.checks.len(), 1);
    assert!(report.checks[0].summary.contains("error CS1002"));
    Ok(())
}

#[laravel::test]
async fn checks_run_without_network(_app: Application) -> laravel::Result<()> {
    let repo = Repo::new("offline", "");
    let workspace = repo.branch_with_failures("");
    let gates = SandboxedGates::new(
        GateConfig {
            timeout_secs: 30,
            env: Default::default(),
            mounts: Vec::new(),
            checks: vec![CheckConfig {
                name: "network".to_owned(),
                command: sh("test \"$(cat /proc/net/dev | grep -c :)\" -le 1"),
                tests: false,
            }],
        },
        repo.root.join("baselines"),
    );

    let report = gates.run(request(&workspace, &repo.base)).await.unwrap();

    assert!(report.passed, "{}", report.summary());
    Ok(())
}

struct Repo {
    root: PathBuf,
    path: PathBuf,
    base: String,
}

impl Repo {
    /// A repository whose "tests" fail for every name listed in `failing.txt`.
    fn new(name: &str, base_failures: &str) -> Self {
        let root = std::env::temp_dir().join(format!("factory-gates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("repo");
        std::fs::create_dir_all(&path).unwrap();
        git(&path, ["init", "-q", "-b", "main"]);
        std::fs::write(path.join("failing.txt"), base_failures).unwrap();
        git(&path, ["add", "."]);
        git(&path, ["commit", "-q", "--no-gpg-sign", "-m", "base"]);
        let base = git(&path, ["rev-parse", "HEAD"]);

        Self { root, path, base }
    }

    fn branch_with_failures(&self, failures: &str) -> PathBuf {
        let workspace = self.root.join("worktree");
        if !workspace.exists() {
            git(
                &self.path,
                ["worktree", "add", "-q", "-b", "auto/x", workspace.to_str().unwrap()],
            );
        }
        std::fs::write(workspace.join("failing.txt"), failures).unwrap();
        workspace
    }

    fn gates(&self) -> SandboxedGates {
        self.gates_with_baselines(self.root.join("baselines"))
    }

    fn gates_with_baselines(&self, baselines: PathBuf) -> SandboxedGates {
        SandboxedGates::new(
            GateConfig {
                timeout_secs: 30,
                env: Default::default(),
                mounts: Vec::new(),
                checks: vec![
                    CheckConfig {
                        name: "build".to_owned(),
                        command: sh(
                            "if [ -e broken ]; then echo 'src/A.cs(10,5): error CS1002: ; expected'; exit 1; fi",
                        ),
                        tests: false,
                    },
                    CheckConfig {
                        name: "tests".to_owned(),
                        command: sh(
                            "status=0; list=failing.txt; if [ -e flaky.txt ] && [ ! -e .ran ]; then touch .ran; list='failing.txt flaky.txt'; fi; for t in $(cat $list); do echo \"  Failed $t [1 ms]\"; status=1; done; exit $status",
                        ),
                        tests: true,
                    },
                ],
            },
            baselines,
        )
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn request(workspace: &Path, base: &str) -> GateRequest {
    GateRequest {
        task_id: "feat-1".to_owned(),
        workspace: Workspace {
            path: workspace.display().to_string(),
            branch: "auto/x".to_owned(),
            base_branch: "main".to_owned(),
            base_commit: base.to_owned(),
        },
        run_id: None,
    }
}

fn sh(script: &str) -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()]
}

fn git<const N: usize>(directory: &Path, args: [&str; N]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["-c", "user.name=Teste", "-c", "user.email=teste@example.com"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// Runs `policies/gates.json` for real: `FACTORY_GATES_SMOKE_REPO=/path/to/clone cargo test --test gates -- --ignored`.
#[laravel::test]
#[ignore = "roda o build e os testes reais do repositório"]
async fn smoke_real_gates_on_a_clean_branch(_app: Application) -> laravel::Result<()> {
    let repository = PathBuf::from(std::env::var("FACTORY_GATES_SMOKE_REPO").expect("FACTORY_GATES_SMOKE_REPO"));
    let root = std::env::temp_dir().join(format!("factory-gates-smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let workspace = root.join("worktree");
    git(
        &repository,
        ["worktree", "add", "-q", "--detach", workspace.to_str().unwrap(), "HEAD"],
    );
    let base = git(&repository, ["rev-parse", "HEAD"]);

    let gates = SandboxedGates::load(Path::new("policies/gates.json"), root.join("baselines")).unwrap();
    let report = gates.run(request(&workspace, &base)).await.unwrap();

    println!("{}", report.summary());
    git(
        &repository,
        ["worktree", "remove", "--force", workspace.to_str().unwrap()],
    );
    let _ = std::fs::remove_dir_all(&root);
    assert!(report.passed, "{}", report.summary());
    Ok(())
}
