use app::services::agents::{outcome, prompt, review_findings};
use app::services::sandbox::Sandbox;
use app::support::factory::{
    AgentOutcomeStatus, AgentProfile, AgentRequest, AgentRole, TicketContext, WorkItem, Workspace,
};

const NOW: u64 = 1_800_000_000;

#[laravel::test]
fn a_successful_claude_run_returns_its_final_message() {
    let stdout = [
        r#"{"type":"system","subtype":"init"}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Lendo o CLAUDE.md"}]}}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"Criei o endpoint e os testes."}"#,
    ]
    .join("\n");

    let result = outcome("claude", AgentRole::Implement, &stdout, "", true, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::Completed);
    assert_eq!(result.summary, "Criei o endpoint e os testes.");
}

#[laravel::test]
fn a_rejected_claude_rate_limit_reports_when_it_resets() {
    let stdout = [
        r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1800003600}}"#,
        r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Claude AI usage limit reached"}"#,
    ]
    .join("\n");

    let result = outcome("claude", AgentRole::Implement, &stdout, "", false, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::RateLimited);
    assert_eq!(result.retry_after_secs, Some(3600));
}

#[laravel::test]
fn codex_usage_limits_are_detected_from_its_events() {
    let stdout = r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit. Try again later."}}"#;

    let result = outcome("codex", AgentRole::Fix, stdout, "", false, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::RateLimited);
    assert_eq!(result.retry_after_secs, None);
}

#[laravel::test]
fn a_successful_codex_run_returns_the_last_agent_message() {
    let stdout = [
        r#"{"type":"thread.started"}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Corrigi o teste quebrado."}}"#,
        r#"{"type":"turn.completed","usage":{}}"#,
    ]
    .join("\n");

    let result = outcome("codex", AgentRole::Fix, &stdout, "", true, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::Completed);
    assert_eq!(result.summary, "Corrigi o teste quebrado.");
}

#[laravel::test]
fn other_failures_carry_the_reason() {
    let result = outcome("claude", AgentRole::Implement, "", "Error: Invalid API key", false, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::Failed);
    assert!(result.summary.contains("Invalid API key"));
}

#[laravel::test]
fn a_review_returns_the_findings_from_its_json_block() {
    let message = "Revisei a mudança.\n```json\n{\"findings\": [{\"severity\": \"high\", \"message\": \"Falta o filtro de tenant\", \"file\": \"src/Data/Db.cs\", \"line\": 12}, {\"severity\": \"info\", \"message\": \"Nome ok\", \"file\": null, \"line\": null}]}\n```";
    let stdout = format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":{}}}"#,
        serde_json::to_string(message).unwrap()
    );

    let result = outcome("claude", AgentRole::Review, &stdout, "", true, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::Completed);
    assert_eq!(result.findings.len(), 2);
    assert!(result.findings[0].is_blocking());
    assert!(!result.findings[1].is_blocking());
}

#[laravel::test]
fn a_review_without_findings_json_fails_instead_of_approving() {
    let stdout = r#"{"type":"result","subtype":"success","is_error":false,"result":"Parece tudo certo."}"#;

    let result = outcome("claude", AgentRole::Review, stdout, "", true, NOW);

    assert_eq!(result.status, AgentOutcomeStatus::Failed);
}

#[laravel::test]
fn findings_are_read_without_a_fence_too() {
    assert_eq!(review_findings("ok {\"findings\": []}").map(|f| f.len()), Some(0));
    assert!(review_findings("sem json").is_none());
}

#[laravel::test]
fn the_prompt_carries_the_ticket_the_handoff_and_the_role_instructions() {
    let mut request = request(AgentRole::Fix);
    request.handoff = vec!["claude-work atingiu o limite de uso durante Implement".to_owned()];
    request.diagnostics = Some("tests: 2 falharam".to_owned());

    let text = prompt(&request, None);

    assert!(text.contains("# Ticket FEAT-1: Criar solicitação"));
    assert!(text.contains("- Retorna 201"));
    assert!(text.contains("Contexto (FEAT-0): Antecipação PJ"));
    assert!(text.contains("claude-work atingiu o limite"));
    assert!(text.contains("tests: 2 falharam"));
    assert!(text.contains("Não rode git"));
}

#[laravel::test]
fn the_review_prompt_includes_the_diff() {
    let text = prompt(&request(AgentRole::Review), Some("+ novo código"));

    assert!(text.contains("```diff\n+ novo código"));
    assert!(text.contains("\"findings\""));
}

#[laravel::test]
fn the_sandbox_only_mounts_the_worktree_and_what_is_asked() {
    let workspace = std::env::temp_dir().join(format!("factory-sandbox-{}", std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join(".git"), "gitdir: /repo/.git/worktrees/x").unwrap();

    let args = Sandbox::new(&workspace)
        .writable(true)
        .bind("/profiles/claude-work", "/profile")
        .env("CLAUDE_CONFIG_DIR", "/profile")
        .command(&["claude".to_owned(), "-p".to_owned()]);
    let joined = args.join(" ");

    assert!(joined.starts_with("bwrap --unshare-all"));
    assert!(joined.contains(&format!("--bind {} /work", workspace.display())));
    assert!(joined.contains(&format!("--ro-bind {} /work/.git", workspace.join(".git").display())));
    assert!(joined.contains("--bind /profiles/claude-work /profile"));
    assert!(!joined.contains("--share-net"));
    assert!(joined.ends_with("-- claude -p"));
    let _ = std::fs::remove_dir_all(&workspace);
}

#[laravel::test]
fn a_networked_sandbox_resolves_names_like_the_host() {
    let workspace = std::env::temp_dir().join(format!("factory-sandbox-net-{}", std::process::id()));
    std::fs::create_dir_all(&workspace).unwrap();

    let joined = Sandbox::new(&workspace)
        .network(true)
        .command(&["true".to_owned()])
        .join(" ");

    assert!(joined.contains("--share-net"));
    assert!(joined.contains("--ro-bind /etc/nsswitch.conf /etc/nsswitch.conf"));
    if std::path::Path::new("/run/systemd/resolve").exists() {
        assert!(joined.contains("--ro-bind /run/systemd/resolve /run/systemd/resolve"));
    }
    let _ = std::fs::remove_dir_all(&workspace);
}

fn request(role: AgentRole) -> AgentRequest {
    let item = |id: &str, name: &str| WorkItem {
        task_id: id.to_lowercase(),
        custom_id: Some(id.to_owned()),
        name: name.to_owned(),
        url: format!("https://app.clickup.com/t/{}", id.to_lowercase()),
        status: "ready for development".to_owned(),
        parent_id: None,
        description: "Descrição do ticket".to_owned(),
        acceptance_criteria: vec!["Retorna 201".to_owned()],
        depends_on: Vec::new(),
        tags: Vec::new(),
        dependency_notes: None,
    };
    AgentRequest {
        run_id: "run-1".to_owned(),
        task_id: "feat-1".to_owned(),
        profile: AgentProfile {
            name: "claude-work".to_owned(),
            provider: "claude".to_owned(),
            home: Some("~/.claude-work".to_owned()),
        },
        role,
        workspace: Workspace {
            path: "/tmp/feat-1".to_owned(),
            branch: "auto/feat-1".to_owned(),
            base_branch: "main".to_owned(),
            base_commit: "abc".to_owned(),
        },
        ticket: TicketContext {
            item: item("FEAT-1", "Criar solicitação"),
            ancestors: vec![item("FEAT-0", "Antecipação PJ")],
        },
        handoff: Vec::new(),
        diagnostics: None,
        step: 0,
    }
}

#[laravel::test]
async fn an_implementation_that_changes_nothing_fails(
    _app: laravel::testing::prelude::Application,
) -> laravel::Result<()> {
    use app::services::agents::CliAgents;
    use app::services::ports::AgentRunner;

    let (root, request) = fake_agent_request("noop");
    let result = CliAgents::new(60, Vec::new(), Vec::new())
        .execute(request)
        .await
        .unwrap();

    assert_eq!(result.status, AgentOutcomeStatus::Failed);
    assert!(
        result
            .summary
            .starts_with("O agente terminou sem alterar o código. Nada a fazer."),
        "{}",
        result.summary
    );
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

#[laravel::test]
async fn cancelling_the_activity_kills_the_running_agent(
    _app: laravel::testing::prelude::Application,
) -> laravel::Result<()> {
    use app::services::agents::CliAgents;
    use app::services::simulation::Simulation;
    use app::workflows::FactoryActivities;
    use std::sync::Arc;
    use temporalio_sdk::testing::ActivityEnvironment;

    let (root, request) = fake_agent_request("cancel");
    let workspace = std::path::PathBuf::from(&request.workspace.path);
    std::fs::write(workspace.join("hang"), "").unwrap();
    let simulation = Simulation::load(
        std::path::Path::new("tickets/simulation.json"),
        root.join("artifacts"),
        std::time::Duration::ZERO,
    )
    .unwrap();
    let env = ActivityEnvironment::builder_with_default()
        .register_activities(FactoryActivities {
            tracker: simulation.clone(),
            workspaces: simulation.clone(),
            agents: Arc::new(CliAgents::new(60, Vec::new(), Vec::new())),
            gates: simulation.clone(),
            publisher: simulation,
            reports: Arc::new(app::services::reports::MarkdownReports {
                directory: root.join("reports"),
            }),
            context: None,
        })
        .build();

    let started = std::time::Instant::now();
    let (result, ()) = tokio::join!(env.run(FactoryActivities::execute_agent, request), async {
        while !workspace.join("started").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        env.cancel();
    });

    assert!(result.is_err(), "a atividade deveria ter sido cancelada");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    assert!(
        !workspace.join("survived").exists(),
        "o agente continuou rodando depois do cancelamento"
    );
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

/// Puts a fake `claude` on PATH, shared by every test in this file because PATH is process-wide: it
/// answers at once, or, when the worktree has a `hang` file, keeps working for a few seconds first.
fn fake_agent_request(name: &str) -> (std::path::PathBuf, AgentRequest) {
    use std::os::unix::fs::PermissionsExt;

    let bin = std::env::temp_dir().join(format!("factory-fake-bin-{}", std::process::id()));
    std::fs::create_dir_all(&bin).unwrap();
    let claude = bin.join("claude");
    let script = bin.join(format!("claude.{name}"));
    std::fs::write(
        &script,
        "#!/bin/sh\ncat >/dev/null\nif [ -f /work/hang ]; then touch /work/started; sleep 3; touch /work/survived; fi\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"Nada a fazer.\"}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&script, &claude).unwrap();
    let path = std::env::var("PATH").unwrap_or_default();
    if !path.starts_with(&bin.display().to_string()) {
        unsafe { std::env::set_var("PATH", format!("{}:{path}", bin.display())) };
    }

    let root = std::env::temp_dir().join(format!("factory-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (home, workspace) = (root.join("home"), root.join("work"));
    for dir in [&home, &workspace] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&workspace)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    std::fs::write(workspace.join("README.md"), "base").unwrap();
    git(&["add", "."]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base"]);

    let mut request = request(AgentRole::Implement);
    request.profile.home = Some(home.display().to_string());
    request.workspace.path = workspace.display().to_string();
    request.workspace.base_commit = git(&["rev-parse", "HEAD"]);
    (root, request)
}

/// Talks to a real CLI with a real login: `FACTORY_SMOKE_PROFILE=claude-work cargo test --test agents -- --ignored`.
#[laravel::test]
#[ignore = "usa a conta real do perfil"]
async fn smoke_a_real_profile_edits_only_its_worktree(
    _app: laravel::testing::prelude::Application,
) -> laravel::Result<()> {
    use app::services::agents::CliAgents;
    use app::services::ports::AgentRunner;

    let name = std::env::var("FACTORY_SMOKE_PROFILE").unwrap_or_else(|_| "claude-work".to_owned());
    let (provider, home) = match name.as_str() {
        "claude-work" => ("claude", "~/.claude-work"),
        "claude" => ("claude", "~/.claude"),
        _ => ("codex", "~/.codex"),
    };
    let workspace = std::env::temp_dir().join(format!("factory-smoke-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("CLAUDE.md"), "Responda sempre em português.\n").unwrap();

    let mut request = request(AgentRole::Implement);
    request.profile = AgentProfile {
        name: name.clone(),
        provider: provider.to_owned(),
        home: Some(home.to_owned()),
    };
    request.workspace.path = workspace.display().to_string();
    request.ticket.item.name = "Criar arquivo de saudação".to_owned();
    request.ticket.item.description = "Crie o arquivo hello.txt na raiz com exatamente o texto: olá".to_owned();
    request.ticket.item.acceptance_criteria = vec!["hello.txt contém olá".to_owned()];
    request.ticket.ancestors.clear();

    let result = CliAgents::new(300, Vec::new(), Vec::new())
        .execute(request)
        .await
        .unwrap();

    println!("{name}: {:?} {}", result.status, result.summary);
    assert_eq!(result.status, AgentOutcomeStatus::Completed, "{}", result.summary);
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap().trim(),
        "olá"
    );
    let _ = std::fs::remove_dir_all(&workspace);
    Ok(())
}
