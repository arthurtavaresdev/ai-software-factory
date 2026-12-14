use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::support::factory::AgentRequest;

const MAX_BODY_BYTES: usize = 20_000;
const MAX_RETRIES: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Text,
    Thinking,
    ToolCall,
    ToolResult,
    Command,
    Error,
    System,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub kind: EntryKind,
    pub title: String,
    pub body: String,
}

/// The files of one agent run. The raw stream is claimed with `create_new`, so a repeated activity
/// gets its own `.retry-N` set and the previous attempt stays readable.
pub struct TranscriptFiles {
    /// Path of the `.jsonl`, relative to the artifacts directory, as stored in `AgentOutcome.transcript`.
    pub relative: String,
    pub stream: File,
    pub prompt: PathBuf,
    pub stderr: PathBuf,
}

impl TranscriptFiles {
    pub fn reserve(artifacts: &Path, request: &AgentRequest) -> std::io::Result<Self> {
        let mut directory = PathBuf::from("runs")
            .join(segment(&request.run_id))
            .join("transcripts")
            .join(segment(&request.task_id));
        if let Some(round) = &request.round {
            directory = directory.join(format!("comments-{}", segment(round)));
        }
        std::fs::create_dir_all(artifacts.join(&directory))?;

        let base = format!(
            "{:02}-{}-{}",
            request.step,
            format!("{:?}", request.role).to_lowercase(),
            segment(&request.profile.name)
        );
        for attempt in 1..=MAX_RETRIES {
            let stem = match attempt {
                1 => base.clone(),
                n => format!("{base}.retry-{n}"),
            };
            let relative = directory.join(format!("{stem}.jsonl"));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(artifacts.join(&relative))
            {
                Ok(stream) => {
                    return Ok(Self {
                        relative: relative.display().to_string(),
                        stream,
                        prompt: artifacts.join(&directory).join(format!("{stem}.prompt.md")),
                        stderr: artifacts.join(&directory).join(format!("{stem}.stderr.log")),
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(std::io::Error::other(format!(
            "mais de {MAX_RETRIES} transcripts para {base}"
        )))
    }
}

/// Keeps ids coming from the tracker or the policy from walking out of the transcripts directory.
fn segment(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    match cleaned.trim_matches('-') {
        "" => "_".to_owned(),
        trimmed => trimmed.to_owned(),
    }
}

/// Turns the raw stream of a Claude Code or Codex run into entries a person can read.
pub fn normalize(provider: &str, jsonl: &str) -> Vec<TranscriptEntry> {
    let mut entries = Vec::new();
    for line in jsonl.lines().filter(|l| !l.trim().is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(event) if provider == "codex" => codex(&event, &mut entries),
            Ok(event) => claude(&event, &mut entries),
            Err(_) => entries.push(entry(EntryKind::System, "Saída", line)),
        }
    }
    entries
}

fn claude(event: &Value, entries: &mut Vec<TranscriptEntry>) {
    match event["type"].as_str().unwrap_or_default() {
        "system" => entries.push(entry(
            EntryKind::System,
            &format!("Sistema: {}", event["subtype"].as_str().unwrap_or("evento")),
            event["model"].as_str().unwrap_or_default(),
        )),
        "assistant" | "user" => {
            for block in event["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str().unwrap_or_default() {
                    "text" => entries.push(entry(EntryKind::Text, "Agente", text(&block["text"]).as_str())),
                    "thinking" => entries.push(entry(
                        EntryKind::Thinking,
                        "Pensamento",
                        text(&block["thinking"]).as_str(),
                    )),
                    "tool_use" => entries.push(entry(
                        EntryKind::ToolCall,
                        block["name"].as_str().unwrap_or("ferramenta"),
                        &pretty(&block["input"]),
                    )),
                    "tool_result" => entries.push(entry(
                        if block["is_error"] == true {
                            EntryKind::Error
                        } else {
                            EntryKind::ToolResult
                        },
                        "Resultado da ferramenta",
                        &text(&block["content"]),
                    )),
                    _ => {}
                }
            }
            if let Some(error) = event.get("error").filter(|e| !e.is_null()) {
                entries.push(entry(EntryKind::Error, "Erro", &text(error)));
            }
        }
        "result" => {
            let failed = event["subtype"] != "success" || event["is_error"] == true;
            entries.push(entry(
                if failed { EntryKind::Error } else { EntryKind::System },
                if failed { "Resultado com erro" } else { "Resultado" },
                &text(&event["result"]),
            ));
        }
        "rate_limit_event" => entries.push(entry(
            EntryKind::System,
            "Limite de uso",
            &pretty(&event["rate_limit_info"]),
        )),
        _ => {}
    }
}

fn codex(event: &Value, entries: &mut Vec<TranscriptEntry>) {
    match event["type"].as_str().unwrap_or_default() {
        "item.completed" => {
            let item = &event["item"];
            match item["type"].as_str().unwrap_or_default() {
                "agent_message" => entries.push(entry(EntryKind::Text, "Agente", &text(&item["text"]))),
                "reasoning" => entries.push(entry(EntryKind::Thinking, "Pensamento", &text(&item["text"]))),
                "command_execution" => {
                    let exit = item["exit_code"]
                        .as_i64()
                        .map(|c| format!(" (saída {c})"))
                        .unwrap_or_default();
                    entries.push(entry(
                        if item["exit_code"].as_i64().is_some_and(|c| c != 0) {
                            EntryKind::Error
                        } else {
                            EntryKind::Command
                        },
                        &format!("$ {}{exit}", item["command"].as_str().unwrap_or_default()),
                        &text(&item["aggregated_output"]),
                    ));
                }
                "file_change" => {
                    let changes: Vec<String> = item["changes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| {
                            format!(
                                "{} {}",
                                c["kind"].as_str().unwrap_or("update"),
                                c["path"].as_str().unwrap_or_default()
                            )
                        })
                        .collect();
                    entries.push(entry(EntryKind::ToolCall, "Arquivos alterados", &changes.join("\n")));
                }
                "mcp_tool_call" | "web_search" => entries.push(entry(
                    EntryKind::ToolCall,
                    item["type"].as_str().unwrap_or_default(),
                    &pretty(item),
                )),
                "error" => entries.push(entry(EntryKind::Error, "Erro", &text(&item["message"]))),
                _ => {}
            }
        }
        "turn.completed" => entries.push(entry(EntryKind::System, "Turno concluído", &pretty(&event["usage"]))),
        "turn.failed" | "error" => {
            let message = event["error"]["message"]
                .as_str()
                .or(event["message"].as_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| pretty(&event["error"]));
            entries.push(entry(EntryKind::Error, "Erro", &message));
        }
        _ => {}
    }
}

/// Reads a field that is a string, a list of text blocks (Claude's tool results) or anything else.
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Array(items) => items
            .iter()
            .map(|item| match &item["text"] {
                Value::String(s) => s.clone(),
                _ => pretty(item),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => pretty(other),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

fn entry(kind: EntryKind, title: &str, body: &str) -> TranscriptEntry {
    TranscriptEntry {
        kind,
        title: title.to_owned(),
        body: truncate(body.trim()),
    }
}

fn truncate(body: &str) -> String {
    if body.len() <= MAX_BODY_BYTES {
        return body.to_owned();
    }
    let mut cut = MAX_BODY_BYTES;
    while !body.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n[truncado: {} bytes omitidos]", &body[..cut], body.len() - cut)
}
