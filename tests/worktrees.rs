use std::path::{Path, PathBuf};
use std::process::Command;

use app::services::ports::Workspaces;
use app::services::worktrees::GitWorktrees;
use app::support::factory::{TicketContext, WorkItem, WorkspaceRequest};
use laravel::testing::prelude::*;

#[laravel::test]
async fn each_ticket_gets_its_own_worktree_and_branch_from_the_base(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("own-worktree");
    let worktrees = sandbox.worktrees();

    let workspace = worktrees.prepare(request("run-1", "FEAT-1", None)).await.unwrap();

    assert_eq!(workspace.branch, "auto/feat-1");
    assert_eq!(workspace.base_branch, "main");
    assert_eq!(workspace.base_commit, sandbox.head("main"));
    assert_eq!(
        git(Path::new(&workspace.path), ["branch", "--show-current"]),
        "auto/feat-1"
    );
    assert_ne!(PathBuf::from(&workspace.path), sandbox.repository);
    assert_eq!(git(&sandbox.repository, ["branch", "--show-current"]), "main");
    Ok(())
}

#[laravel::test]
async fn a_stacked_ticket_starts_from_the_previous_branch(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("stacked");
    let worktrees = sandbox.worktrees();

    let first = worktrees.prepare(request("run-1", "FEAT-1", None)).await.unwrap();
    commit(Path::new(&first.path), "primeiro.txt");
    let second = worktrees
        .prepare(request("run-1", "FEAT-2", Some(&first.branch)))
        .await
        .unwrap();

    assert_eq!(second.base_branch, "auto/feat-1");
    assert_eq!(second.base_commit, sandbox.head("auto/feat-1"));
    assert!(Path::new(&second.path).join("primeiro.txt").exists());
    Ok(())
}

#[laravel::test]
async fn preparing_again_reuses_the_existing_worktree(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("reuse");
    let worktrees = sandbox.worktrees();

    let first = worktrees.prepare(request("run-1", "FEAT-1", None)).await.unwrap();
    commit(Path::new(&first.path), "progresso.txt");
    let again = worktrees.prepare(request("run-2", "FEAT-1", None)).await.unwrap();

    assert_eq!(again.path, first.path);
    assert!(Path::new(&again.path).join("progresso.txt").exists());
    Ok(())
}

#[laravel::test]
async fn a_missing_base_branch_is_reported(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("missing-base");

    let error = sandbox
        .worktrees()
        .prepare(request("run-1", "FEAT-2", Some("auto/feat-1")))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("auto/feat-1 não existe"), "{error}");
    Ok(())
}

#[laravel::test]
async fn a_branch_checked_out_in_the_main_checkout_is_refused(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("main-checkout");
    git(&sandbox.repository, ["checkout", "-q", "-b", "auto/feat-1"]);

    let error = sandbox
        .worktrees()
        .prepare(request("run-1", "FEAT-1", Some("main")))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("checkout principal"), "{error}");
    Ok(())
}

#[laravel::test]
fn the_worktree_root_cannot_live_inside_the_repository() {
    let sandbox = Sandbox::new("nested-root");

    let result = GitWorktrees::new(&sandbox.repository, sandbox.repository.join("worktrees"), "main");

    assert!(result.is_err());
}

struct Sandbox {
    root: PathBuf,
    repository: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("factory-worktrees-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repository = root.join("repo");
        std::fs::create_dir_all(&repository).unwrap();
        git(&repository, ["init", "-q", "-b", "main"]);
        commit(&repository, "README.md");

        Self { root, repository }
    }

    fn worktrees(&self) -> GitWorktrees {
        GitWorktrees::new(&self.repository, self.root.join("worktrees"), "main").unwrap()
    }

    fn head(&self, reference: &str) -> String {
        git(&self.repository, ["rev-parse", reference])
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn request(run_id: &str, display_id: &str, base: Option<&str>) -> WorkspaceRequest {
    WorkspaceRequest {
        run_id: run_id.to_owned(),
        ticket: TicketContext {
            item: WorkItem {
                task_id: display_id.to_lowercase(),
                custom_id: Some(display_id.to_owned()),
                name: display_id.to_owned(),
                url: String::new(),
                status: "to do".to_owned(),
                parent_id: None,
                description: String::new(),
                acceptance_criteria: Vec::new(),
                depends_on: Vec::new(),
                tags: Vec::new(),
                dependency_notes: None,
            },
            ancestors: Vec::new(),
        },
        base_branch: base.map(ToOwned::to_owned),
    }
}

fn commit(directory: &Path, file: &str) {
    std::fs::write(directory.join(file), file).unwrap();
    git(directory, ["add", file]);
    git(directory, ["commit", "-q", "--no-gpg-sign", "-m", file]);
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
