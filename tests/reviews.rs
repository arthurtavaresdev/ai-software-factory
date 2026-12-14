use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use app::services::ports::{PullRequestReviews, ReviewThreads};
use app::services::reviews::{GitHubReviews, GitHubThreads, open_threads, pull_request_parts};
use app::services::signing::SigningKey;
use app::services::worktrees::GitWorktrees;
use app::support::factory::{PushRequest, ReplyRequest, TicketContext, WorkItem, Workspace, WorkspaceRequest};
use laravel::testing::prelude::*;
use serde_json::json;

const PASSPHRASE: &str = "senha-de-teste-123";

#[laravel::test]
fn a_pull_request_link_names_owner_repository_and_number() {
    assert_eq!(
        pull_request_parts("https://github.com/acme/api/pull/42").unwrap(),
        ("acme".to_owned(), "api".to_owned(), 42)
    );
    assert_eq!(
        pull_request_parts("https://github.com/acme/api/pull/42/files#diff")
            .unwrap()
            .2,
        42
    );
    assert!(pull_request_parts("https://github.com/acme/api/tree/auto/x").is_err());
    assert!(pull_request_parts("https://gitlab.com/acme/api/pull/1").is_err());
}

#[laravel::test]
fn only_unresolved_threads_are_offered() {
    let response = json!({"data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": [
        {"id": "T1", "isResolved": false, "isOutdated": false, "path": "src/a.rs", "line": 10,
         "comments": {"nodes": [{"author": {"login": "ana"}, "body": "Renomeie", "url": "https://x/1"}]}},
        {"id": "T2", "isResolved": true, "isOutdated": false, "path": "src/b.rs", "line": 3,
         "comments": {"nodes": []}},
        {"id": "T3", "isResolved": false, "isOutdated": true, "path": "src/c.rs", "line": null, "originalLine": 7,
         "comments": {"nodes": [{"author": null, "body": "Falta teste", "url": ""}]}}
    ]}}}}});

    let threads = open_threads(&response);

    let ids: Vec<&str> = threads.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["T1", "T3"]);
    assert_eq!(threads[0].comments[0].author, "ana");
    assert_eq!(threads[1].line, Some(7));
    assert!(threads[1].outdated);
    assert_eq!(threads[1].comments[0].author, "ghost");
}

#[laravel::test]
async fn threads_are_read_with_the_pull_request_coordinates(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("threads").await;
    std::fs::write(
        sandbox.root.join("threads.json"),
        json!({"data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": [
            {"id": "T1", "isResolved": false, "path": "src/a.rs", "line": 1, "comments": {"nodes": []}}
        ]}}}}})
        .to_string(),
    )
    .unwrap();

    let threads = GitHubThreads::new(sandbox.gh().to_str().unwrap())
        .threads("https://github.com/acme/api/pull/7", "feat-1")
        .await
        .unwrap();

    assert_eq!(threads.len(), 1);
    let calls = sandbox.gh_calls();
    assert!(calls.contains("owner=acme"), "{calls}");
    assert!(calls.contains("repo=api"));
    assert!(calls.contains("number=7"));
    Ok(())
}

#[laravel::test]
async fn syncing_brings_the_branch_from_origin_and_drops_leftover_work(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("sync").await;
    let workspace = sandbox.published("FEAT-1").await;
    let elsewhere = sandbox.other_clone();
    git(&elsewhere, ["fetch", "-q", "origin"]);
    git(&elsewhere, ["checkout", "-q", "auto/feat-1"]);
    std::fs::write(elsewhere.join("revisor.txt"), "ajuste do revisor").unwrap();
    git(&elsewhere, ["add", "revisor.txt"]);
    git(&elsewhere, ["commit", "-q", "--no-gpg-sign", "-m", "ajuste"]);
    git(&elsewhere, ["push", "-q", "origin", "auto/feat-1"]);
    std::fs::write(Path::new(&workspace.path).join("sobra.txt"), "rodada anterior").unwrap();

    let synced = sandbox.reviews().sync(request("FEAT-1")).await.unwrap();

    assert_eq!(synced.path, workspace.path);
    assert_eq!(synced.branch, "auto/feat-1");
    assert!(Path::new(&synced.path).join("revisor.txt").exists());
    assert!(!Path::new(&synced.path).join("sobra.txt").exists());
    assert_eq!(synced.base_commit, git(&sandbox.repository, ["rev-parse", "main"]));
    Ok(())
}

#[laravel::test]
async fn syncing_checks_out_a_branch_that_only_origin_has(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("sync-remote").await;
    let elsewhere = sandbox.other_clone();
    git(&elsewhere, ["checkout", "-q", "-b", "auto/feat-1"]);
    std::fs::write(elsewhere.join("feature.txt"), "da fábrica").unwrap();
    git(&elsewhere, ["add", "feature.txt"]);
    git(&elsewhere, ["commit", "-q", "--no-gpg-sign", "-m", "feature"]);
    git(&elsewhere, ["push", "-q", "origin", "auto/feat-1"]);

    let synced = sandbox.reviews().sync(request("FEAT-1")).await.unwrap();

    assert!(Path::new(&synced.path).join("feature.txt").exists());
    assert_eq!(
        git(Path::new(&synced.path), ["branch", "--show-current"]),
        "auto/feat-1"
    );
    Ok(())
}

#[laravel::test]
async fn a_local_branch_that_diverged_from_origin_is_not_synced(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("diverged").await;
    let workspace = sandbox.published("FEAT-1").await;
    let elsewhere = sandbox.other_clone();
    git(&elsewhere, ["fetch", "-q", "origin"]);
    git(&elsewhere, ["checkout", "-q", "auto/feat-1"]);
    git(
        &elsewhere,
        ["commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "remoto"],
    );
    git(&elsewhere, ["push", "-q", "origin", "auto/feat-1"]);
    git(
        Path::new(&workspace.path),
        ["commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "local"],
    );

    let error = sandbox.reviews().sync(request("FEAT-1")).await.unwrap_err();

    assert!(format!("{error:#}").contains("divergiu"), "{error:#}");
    Ok(())
}

#[laravel::test]
async fn pushing_adds_one_signed_commit_on_top_without_rewriting_the_branch(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("push").await;
    sandbox.published("FEAT-1").await;
    let reviews = sandbox.reviews();
    let workspace = reviews.sync(request("FEAT-1")).await.unwrap();
    let before = git(&sandbox.origin, ["rev-parse", "auto/feat-1"]);
    std::fs::write(Path::new(&workspace.path).join("ajuste.txt"), "corrigido").unwrap();

    let commit = reviews.push(push_request(&workspace)).await.unwrap().unwrap();

    assert_eq!(git(&sandbox.origin, ["rev-parse", "auto/feat-1"]), commit);
    assert_eq!(git(&sandbox.origin, ["rev-parse", &format!("{commit}^")]), before);
    assert!(sandbox.key.signed(Path::new(&workspace.path), &commit).await.unwrap());
    let message = git(Path::new(&workspace.path), ["log", "-1", "--format=%B"]);
    assert!(message.contains("Factory-Round: 20261214-120000"), "{message}");

    let again = reviews.push(push_request(&workspace)).await.unwrap();
    assert_eq!(again.as_deref(), Some(commit.as_str()));
    assert_eq!(
        git(
            &sandbox.origin,
            ["rev-list", "--count", &format!("{before}..auto/feat-1")]
        ),
        "1"
    );
    Ok(())
}

#[laravel::test]
async fn a_round_without_changes_pushes_nothing(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("unchanged").await;
    sandbox.published("FEAT-1").await;
    let reviews = sandbox.reviews();
    let workspace = reviews.sync(request("FEAT-1")).await.unwrap();
    let before = git(&sandbox.origin, ["rev-parse", "auto/feat-1"]);

    let commit = reviews.push(push_request(&workspace)).await.unwrap();

    assert_eq!(commit, None);
    assert_eq!(git(&sandbox.origin, ["rev-parse", "auto/feat-1"]), before);
    Ok(())
}

#[laravel::test]
async fn a_branch_that_moved_on_origin_is_never_overwritten(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("moved").await;
    sandbox.published("FEAT-1").await;
    let reviews = sandbox.reviews();
    let workspace = reviews.sync(request("FEAT-1")).await.unwrap();
    let elsewhere = sandbox.other_clone();
    git(&elsewhere, ["fetch", "-q", "origin"]);
    git(&elsewhere, ["checkout", "-q", "auto/feat-1"]);
    git(
        &elsewhere,
        ["commit", "-q", "--allow-empty", "--no-gpg-sign", "-m", "do revisor"],
    );
    git(&elsewhere, ["push", "-q", "origin", "auto/feat-1"]);
    let remote = git(&sandbox.origin, ["rev-parse", "auto/feat-1"]);
    std::fs::write(Path::new(&workspace.path).join("ajuste.txt"), "corrigido").unwrap();

    assert!(reviews.push(push_request(&workspace)).await.is_err());
    assert_eq!(git(&sandbox.origin, ["rev-parse", "auto/feat-1"]), remote);
    Ok(())
}

#[laravel::test]
async fn a_reply_is_posted_once_and_only_fixed_threads_are_resolved(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("reply").await;
    let reviews = sandbox.reviews();
    sandbox.thread(false, &[]);

    reviews.reply(reply_request("T1", true)).await.unwrap();

    let calls = sandbox.gh_calls();
    assert!(calls.contains("addPullRequestReviewThreadReply"));
    assert!(
        calls.contains("Ajustado.\n\n<!-- factory:20261214-120000:T1 -->"),
        "{calls}"
    );
    assert!(calls.contains("resolveReviewThread"));

    sandbox.clear_calls();
    sandbox.thread(true, &["Ajustado.\n\n<!-- factory:20261214-120000:T1 -->"]);
    reviews.reply(reply_request("T1", true)).await.unwrap();
    let calls = sandbox.gh_calls();
    assert!(!calls.contains("addPullRequestReviewThreadReply"), "{calls}");
    assert!(!calls.contains("resolveReviewThread"));

    sandbox.clear_calls();
    sandbox.thread(false, &[]);
    reviews.reply(reply_request("T2", false)).await.unwrap();
    let calls = sandbox.gh_calls();
    assert!(calls.contains("addPullRequestReviewThreadReply"));
    assert!(!calls.contains("resolveReviewThread"));
    Ok(())
}

struct Sandbox {
    root: PathBuf,
    origin: PathBuf,
    repository: PathBuf,
    gnupg: PathBuf,
    key: SigningKey,
    worktrees: Arc<GitWorktrees>,
}

impl Sandbox {
    async fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("factory-reviews-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let origin = root.join("origin.git");
        git(&root, ["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        let repository = root.join("repo");
        git(
            &root,
            ["clone", "-q", origin.to_str().unwrap(), repository.to_str().unwrap()],
        );
        std::fs::write(repository.join("README.md"), "repo").unwrap();
        git(&repository, ["add", "README.md"]);
        git(&repository, ["commit", "-q", "--no-gpg-sign", "-m", "init"]);
        git(&repository, ["push", "-q", "origin", "main"]);
        git(&repository, ["config", "user.name", "Factory"]);
        git(&repository, ["config", "user.email", "factory@example.invalid"]);

        let gnupg = root.join("gnupg");
        std::fs::create_dir(&gnupg).unwrap();
        std::fs::set_permissions(&gnupg, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(
            gnupg.join("gpg-agent.conf"),
            "allow-preset-passphrase\nmax-cache-ttl 31536000\n",
        )
        .unwrap();
        let fingerprint = generate_key(&gnupg);
        let key = SigningKey::new(gnupg.to_str().unwrap(), &fingerprint).unwrap();
        key.unlock(PASSPHRASE).await.unwrap();

        let gh = root.join("gh");
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> {root}/gh.log\ncase \"$*\" in\n  *reviewThreads*) cat {root}/threads.json ;;\n  *'node(id'*) cat {root}/thread.json ;;\n  *) echo '{{\"data\": {{}}}}' ;;\nesac\n",
                root = root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();

        let worktrees = Arc::new(GitWorktrees::new(&repository, root.join("worktrees"), "main").unwrap());
        Self {
            root,
            origin,
            repository,
            gnupg,
            key,
            worktrees,
        }
    }

    fn gh(&self) -> PathBuf {
        self.root.join("gh")
    }

    fn reviews(&self) -> GitHubReviews {
        let key = SigningKey::new(self.gnupg.to_str().unwrap(), self.key.fingerprint()).unwrap();
        GitHubReviews::new(
            self.worktrees.clone(),
            key,
            &self.root.join("signing"),
            self.gh().to_str().unwrap(),
        )
        .unwrap()
    }

    /// A ticket branch the factory already pushed, with its worktree.
    async fn published(&self, display_id: &str) -> Workspace {
        use app::services::ports::Workspaces;
        let workspace = self.worktrees.prepare(request(display_id)).await.unwrap();
        let path = Path::new(&workspace.path);
        std::fs::write(path.join("feature.txt"), "feature").unwrap();
        git(path, ["add", "feature.txt"]);
        git(path, ["commit", "-q", "--no-gpg-sign", "-m", "feature"]);
        git(path, ["push", "-q", "origin", &workspace.branch]);
        workspace
    }

    fn other_clone(&self) -> PathBuf {
        let clone = self
            .root
            .join(format!("other-{}", std::fs::read_dir(&self.root).unwrap().count()));
        git(
            &self.root,
            ["clone", "-q", self.origin.to_str().unwrap(), clone.to_str().unwrap()],
        );
        clone
    }

    fn thread(&self, resolved: bool, bodies: &[&str]) {
        let comments: Vec<_> = bodies.iter().map(|b| json!({"body": b})).collect();
        std::fs::write(
            self.root.join("thread.json"),
            json!({"data": {"node": {"isResolved": resolved, "comments": {"nodes": comments}}}}).to_string(),
        )
        .unwrap();
    }

    fn gh_calls(&self) -> String {
        std::fs::read_to_string(self.root.join("gh.log")).unwrap_or_default()
    }

    fn clear_calls(&self) {
        let _ = std::fs::remove_file(self.root.join("gh.log"));
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .env("GNUPGHOME", &self.gnupg)
            .args(["--kill", "gpg-agent"])
            .status();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn ticket(display_id: &str) -> TicketContext {
    TicketContext {
        item: WorkItem {
            task_id: display_id.to_lowercase(),
            custom_id: Some(display_id.to_owned()),
            name: "Criar solicitação".to_owned(),
            url: format!("https://app.clickup.com/t/{}", display_id.to_lowercase()),
            status: "ready for development".to_owned(),
            parent_id: None,
            description: String::new(),
            acceptance_criteria: vec!["Retorna 201".to_owned()],
            depends_on: Vec::new(),
            tags: Vec::new(),
            dependency_notes: None,
        },
        ancestors: Vec::new(),
    }
}

fn request(display_id: &str) -> WorkspaceRequest {
    WorkspaceRequest {
        run_id: "run-1".to_owned(),
        ticket: ticket(display_id),
        base_branch: Some("main".to_owned()),
    }
}

fn push_request(workspace: &Workspace) -> PushRequest {
    PushRequest {
        run_id: "run-1".to_owned(),
        round: "20261214-120000".to_owned(),
        ticket: ticket("FEAT-1"),
        workspace: workspace.clone(),
    }
}

fn reply_request(thread_id: &str, resolve: bool) -> ReplyRequest {
    ReplyRequest {
        run_id: "run-1".to_owned(),
        round: "20261214-120000".to_owned(),
        task_id: "feat-1".to_owned(),
        pr_url: "https://github.com/acme/repo/pull/1".to_owned(),
        thread_id: thread_id.to_owned(),
        body: "Ajustado.".to_owned(),
        resolve,
    }
}

fn generate_key(home: &Path) -> String {
    let status = Command::new("gpg")
        .env("GNUPGHOME", home)
        .args(["--batch", "--pinentry-mode", "loopback", "--passphrase", PASSPHRASE])
        .args([
            "--quick-gen-key",
            "Factory <factory@example.invalid>",
            "ed25519",
            "sign",
            "never",
        ])
        .output()
        .unwrap();
    assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));

    let listing = Command::new("gpg")
        .env("GNUPGHOME", home)
        .args(["--with-colons", "--list-secret-keys"])
        .output()
        .unwrap();
    String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("fpr:").map(|rest| rest.trim_matches(':').to_owned()))
        .unwrap()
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
