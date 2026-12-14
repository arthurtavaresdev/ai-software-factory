use app::services::transcripts::{EntryKind, TranscriptFiles, normalize};
use app::support::factory::{AgentProfile, AgentRequest, AgentRole, TicketContext, WorkItem, Workspace};

#[laravel::test]
fn a_claude_stream_becomes_text_thinking_tools_and_the_result() {
    let jsonl = [
        r#"{"type":"system","subtype":"init","model":"claude-opus-5-5"}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"Vou ler o AGENTS.md"},{"type":"text","text":"Começando"},{"type":"tool_use","name":"Bash","input":{"command":"dotnet test"}}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","content":[{"type":"text","text":"Passed: 12"}]},{"type":"tool_result","is_error":true,"content":"exit 1"}]}}"#,
        r#"{"type":"result","subtype":"success","is_error":false,"result":"Feito."}"#,
    ]
    .join("\n");

    let entries = normalize("claude", &jsonl);

    let kinds: Vec<_> = entries.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            EntryKind::System,
            EntryKind::Thinking,
            EntryKind::Text,
            EntryKind::ToolCall,
            EntryKind::ToolResult,
            EntryKind::Error,
            EntryKind::System,
        ]
    );
    assert_eq!(entries[0].body, "claude-opus-5-5");
    assert_eq!(entries[1].body, "Vou ler o AGENTS.md");
    assert_eq!(entries[3].title, "Bash");
    assert!(entries[3].body.contains("dotnet test"));
    assert_eq!(entries[4].body, "Passed: 12");
    assert_eq!(entries[6].body, "Feito.");
}

#[laravel::test]
fn a_codex_stream_becomes_reasoning_commands_file_changes_and_messages() {
    let jsonl = [
        r#"{"type":"thread.started","thread_id":"x"}"#,
        r#"{"type":"item.started","item":{"type":"command_execution","command":"dotnet build"}}"#,
        r#"{"type":"item.completed","item":{"type":"reasoning","text":"Preciso do build"}}"#,
        r#"{"type":"item.completed","item":{"type":"command_execution","command":"dotnet build","aggregated_output":"Build succeeded","exit_code":0}}"#,
        r#"{"type":"item.completed","item":{"type":"command_execution","command":"dotnet test","aggregated_output":"1 failed","exit_code":1}}"#,
        r#"{"type":"item.completed","item":{"type":"file_change","changes":[{"path":"src/A.cs","kind":"update"},{"path":"src/B.cs","kind":"add"}]}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Corrigido."}}"#,
        r#"{"type":"turn.completed","usage":{"input_tokens":10}}"#,
    ]
    .join("\n");

    let entries = normalize("codex", &jsonl);

    let kinds: Vec<_> = entries.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            EntryKind::Thinking,
            EntryKind::Command,
            EntryKind::Error,
            EntryKind::ToolCall,
            EntryKind::Text,
            EntryKind::System,
        ]
    );
    assert_eq!(entries[1].title, "$ dotnet build (saída 0)");
    assert_eq!(entries[1].body, "Build succeeded");
    assert_eq!(entries[3].body, "update src/A.cs\nadd src/B.cs");
    assert_eq!(entries[4].body, "Corrigido.");
}

#[laravel::test]
fn lines_that_are_not_json_are_kept_as_raw_output() {
    let entries = normalize("claude", "Error: Invalid API key\n\n");

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, EntryKind::System);
    assert_eq!(entries[0].body, "Error: Invalid API key");
}

#[laravel::test]
fn a_huge_tool_output_is_truncated() {
    let output = "é".repeat(30_000);
    let line = serde_json::json!({"type": "item.completed", "item": {"type": "command_execution", "command": "cat", "aggregated_output": output, "exit_code": 0}});

    let entries = normalize("codex", &line.to_string());

    assert!(entries[0].body.len() < 21_000);
    assert!(entries[0].body.contains("[truncado:"));
}

#[laravel::test]
fn ids_from_the_tracker_cannot_escape_the_transcripts_directory() {
    let artifacts = std::env::temp_dir().join(format!("factory-transcripts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&artifacts);
    let mut request = request();
    request.run_id = "../../etc".to_owned();
    request.task_id = "a/b".to_owned();
    request.profile.name = "../x".to_owned();

    let files = TranscriptFiles::reserve(&artifacts, &request).unwrap();

    assert_eq!(files.relative, "runs/etc/transcripts/a-b/02-review-x.jsonl");
    assert!(artifacts.join(&files.relative).is_file());
    assert!(files.prompt.starts_with(&artifacts));
    assert!(files.stderr.ends_with("02-review-x.stderr.log"));
    let _ = std::fs::remove_dir_all(&artifacts);
}

#[laravel::test]
fn a_comments_round_keeps_its_transcripts_apart_from_the_ticket_steps() {
    let artifacts = std::env::temp_dir().join(format!("factory-transcripts-round-{}", std::process::id()));
    let mut request = request();
    request.role = AgentRole::AddressComments;
    request.step = 0;
    request.round = Some("20261214-120000".to_owned());

    let files = TranscriptFiles::reserve(&artifacts, &request).unwrap();

    assert_eq!(
        files.relative,
        "runs/run-1/transcripts/feat-1/comments-20261214-120000/00-addresscomments-claude.jsonl"
    );
    let _ = std::fs::remove_dir_all(&artifacts);
}

fn request() -> AgentRequest {
    AgentRequest {
        run_id: "run-1".to_owned(),
        task_id: "feat-1".to_owned(),
        profile: AgentProfile {
            name: "claude".to_owned(),
            provider: "claude".to_owned(),
            home: None,
        },
        role: AgentRole::Review,
        workspace: Workspace {
            path: "/tmp/x".to_owned(),
            branch: "auto/x".to_owned(),
            base_branch: "main".to_owned(),
            base_commit: "abc".to_owned(),
        },
        ticket: TicketContext {
            item: WorkItem {
                task_id: "feat-1".to_owned(),
                custom_id: None,
                name: "x".to_owned(),
                url: String::new(),
                status: String::new(),
                parent_id: None,
                description: String::new(),
                acceptance_criteria: Vec::new(),
                depends_on: Vec::new(),
                tags: Vec::new(),
                dependency_notes: None,
            },
            ancestors: Vec::new(),
        },
        handoff: Vec::new(),
        diagnostics: None,
        step: 2,
        threads: Vec::new(),
        round: None,
    }
}
