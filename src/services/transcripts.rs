use serde::{Deserialize, Serialize};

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

/// Turns the raw stream of a Claude Code or Codex run into entries a person can read.
pub fn normalize(_provider: &str, jsonl: &str) -> Vec<TranscriptEntry> {
    jsonl
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| TranscriptEntry {
            kind: EntryKind::System,
            title: String::new(),
            body: line.to_owned(),
        })
        .collect()
}
