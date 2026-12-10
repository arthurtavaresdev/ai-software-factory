use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use app::services::ports::{ChangePublisher, Workspaces};
use app::services::pull_requests::{GitHubPublisher, pull_request_body};
use app::services::signing::SigningKey;
use app::services::worktrees::GitWorktrees;
use app::support::factory::{PublishRequest, TicketContext, WorkItem, Workspace, WorkspaceRequest};
use laravel::testing::prelude::*;

const PASSPHRASE: &str = "senha-de-teste-123";

#[laravel::test]
fn the_body_follows_the_repository_template_sections_in_order() {
    let request = publish_request(
        Workspace {
            path: String::new(),
            branch: "auto/feat-2".to_owned(),
            base_branch: "auto/feat-1".to_owned(),
            base_commit: String::new(),
        },
        vec!["Implement por claude-work: Criou o endpoint de solicitação".to_owned()],
    );

    let body = pull_request_body(
        &request,
        "A\tsrc/Api/Endpoints/Advances.cs\nM\ttests/UnitTests/AdvanceTests.cs\n",
    );

    let headings: Vec<&str> = body.lines().filter(|l| l.starts_with("## ")).collect();
    assert_eq!(
        headings,
        [
            "## 🔍 Descrição do Pull Request",
            "## 🏷️ Ticket",
            "## 📝 Mudanças",
            "## 🪄 Como testar",
            "## 🔦 Observações",
        ]
    );
    assert!(body.contains("Criou o endpoint de solicitação"));
    assert!(body.contains("- [FEAT-2 Criar solicitação](https://app.clickup.com/t/feat-2)"));
    assert!(body.contains("- [x] Adicionado `src/Api/Endpoints/Advances.cs`"));
    assert!(body.contains("- [x] Testes adicionados/corrigidos"));
    assert!(body.contains("1. Verificar: Retorna 201"));
    assert!(body.contains("PR empilhada sobre `auto/feat-1`"));
    assert!(!body.contains("(informe o passo a passo"));
}

#[laravel::test]
async fn publishing_signs_one_commit_pushes_and_opens_the_pull_request(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("publish").await;
    let workspace = sandbox.workspace("FEAT-1", None).await;
    std::fs::write(Path::new(&workspace.path).join("feature.txt"), "nova").unwrap();
    git(Path::new(&workspace.path), ["add", "feature.txt"]);
    git(
        Path::new(&workspace.path),
        ["commit", "-q", "--no-gpg-sign", "-m", "wip do agente"],
    );
    std::fs::write(Path::new(&workspace.path).join("extra.txt"), "pendente").unwrap();

    let change = sandbox
        .publisher()
        .publish(publish_request(workspace.clone(), Vec::new()))
        .await
        .unwrap();

    assert_eq!(change.url, "https://github.com/acme/repo/pull/1");
    assert_eq!(git(&sandbox.origin, ["rev-parse", "auto/feat-1"]), change.commit);
    assert_eq!(
        git(Path::new(&workspace.path), ["rev-list", "--count", "main..HEAD"]),
        "1"
    );
    assert!(
        sandbox
            .key
            .signed(Path::new(&workspace.path), &change.commit)
            .await
            .unwrap()
    );
    let calls = sandbox.gh_calls();
    assert!(calls.contains("pr create --base main --head auto/feat-1 --title FEAT-1: Criar solicitação"));
    assert!(calls.contains("## 🏷️ Ticket"));

    let again = sandbox
        .publisher()
        .publish(publish_request(workspace, Vec::new()))
        .await
        .unwrap();
    assert_eq!(again.commit, change.commit);
    assert_eq!(again.url, change.url);
    assert!(sandbox.gh_calls().contains("pr edit auto/feat-1 --base main"));
    Ok(())
}

#[laravel::test]
async fn a_relative_signing_directory_still_signs_inside_the_worktree(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("relative-signing").await;
    let workspace = sandbox.workspace("FEAT-1", None).await;
    std::fs::write(Path::new(&workspace.path).join("feature.txt"), "nova").unwrap();
    let signing = PathBuf::from(format!("target/signing-relative-{}", std::process::id()));
    let key = SigningKey::new(sandbox.gnupg.to_str().unwrap(), sandbox.key.fingerprint()).unwrap();
    let publisher = GitHubPublisher::new(key, &signing, sandbox.root.join("gh").to_str().unwrap()).unwrap();

    let change = publisher.publish(publish_request(workspace.clone(), Vec::new())).await;

    let _ = std::fs::remove_dir_all(&signing);
    let change = change.unwrap();
    assert!(
        sandbox
            .key
            .signed(Path::new(&workspace.path), &change.commit)
            .await
            .unwrap()
    );
    Ok(())
}

#[laravel::test]
async fn a_stacked_pull_request_targets_the_previous_branch(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("stacked-pr").await;
    let first = sandbox.workspace("FEAT-1", None).await;
    std::fs::write(Path::new(&first.path).join("um.txt"), "1").unwrap();
    sandbox
        .publisher()
        .publish(publish_request(first.clone(), Vec::new()))
        .await
        .unwrap();

    let second = sandbox.workspace("FEAT-2", Some(&first.branch)).await;
    std::fs::write(Path::new(&second.path).join("dois.txt"), "2").unwrap();
    sandbox
        .publisher()
        .publish(publish_request(second.clone(), Vec::new()))
        .await
        .unwrap();

    assert!(
        sandbox
            .gh_calls()
            .contains("pr create --base auto/feat-1 --head auto/feat-2")
    );
    assert_eq!(
        git(Path::new(&second.path), ["rev-list", "--count", "auto/feat-1..HEAD"]),
        "1"
    );
    Ok(())
}

#[laravel::test]
async fn nothing_to_publish_is_an_error(_app: Application) -> laravel::Result<()> {
    let sandbox = Sandbox::new("empty").await;
    let workspace = sandbox.workspace("FEAT-1", None).await;

    let error = sandbox
        .publisher()
        .publish(publish_request(workspace, Vec::new()))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("Nenhuma alteração"), "{error}");
    assert!(!sandbox.gh_calls().contains("pr create"));
    Ok(())
}

struct Sandbox {
    root: PathBuf,
    origin: PathBuf,
    repository: PathBuf,
    gnupg: PathBuf,
    key: SigningKey,
}

impl Sandbox {
    async fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("factory-pr-{name}-{}", std::process::id()));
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
                "#!/bin/sh\necho \"$*\" >> {root}/gh.log\ncat >> {root}/gh.log\ncase \"$2\" in\n  list) cat \"{root}/pr-$(echo \"$4\" | tr / _)\" 2>/dev/null || true ;;\n  create) n=$(ls {root} | grep -c '^pr-'); echo \"https://github.com/acme/repo/pull/$((n+1))\" | tee \"{root}/pr-$(echo \"$6\" | tr / _)\" ;;\nesac\n",
                root = root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o700)).unwrap();

        Self {
            root,
            origin,
            repository,
            gnupg,
            key,
        }
    }

    async fn workspace(&self, display_id: &str, base: Option<&str>) -> Workspace {
        GitWorktrees::new(&self.repository, self.root.join("worktrees"), "main")
            .unwrap()
            .prepare(WorkspaceRequest {
                run_id: "run-1".to_owned(),
                ticket: ticket(display_id),
                base_branch: base.map(ToOwned::to_owned),
            })
            .await
            .unwrap()
    }

    fn publisher(&self) -> GitHubPublisher {
        let key = SigningKey::new(self.gnupg.to_str().unwrap(), self.key.fingerprint()).unwrap();
        GitHubPublisher::new(key, &self.root.join("signing"), self.root.join("gh").to_str().unwrap()).unwrap()
    }

    fn gh_calls(&self) -> String {
        std::fs::read_to_string(self.root.join("gh.log")).unwrap_or_default()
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

fn publish_request(workspace: Workspace, notes: Vec<String>) -> PublishRequest {
    let display_id = if workspace.branch.ends_with('2') {
        "FEAT-2"
    } else {
        "FEAT-1"
    };
    PublishRequest {
        run_id: "run-1".to_owned(),
        ticket: ticket(display_id),
        workspace,
        test_summary: Some("tests: ok".to_owned()),
        corrections: 0,
        notes,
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
