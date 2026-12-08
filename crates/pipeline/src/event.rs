//! Agent `stream-json` event parsers for Claude Code, Codex and Antigravity CLI.

use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const RUSHES_TOOL_PREFIX: &str = "mcp__rushes__";

const TOOL_SUMMARY_CHARS: usize = 120;
const RESULT_SUMMARY_CHARS: usize = 300;
const UNKNOWN_EXCERPT_CHARS: usize = 200;
const ANTIGRAVITY_RUSHES_TOOL_PREFIX: &str = "mcp_rushes_";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Init {
        session_id: String,
        model: String,
        cwd: PathBuf,
        tools: Vec<String>,
    },
    AssistantText {
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        summary: String,
    },
    ToolResult {
        tool_use_id: String,
        is_error: bool,
        summary: String,
    },
    PermissionDenied {
        tool_name: String,
        message: String,
    },
    Result {
        is_error: bool,
        result_text: String,
        session_id: String,
        cost_usd: Option<f64>,
        duration_ms: Option<u64>,
        num_turns: Option<u32>,
    },
    Stderr {
        line: String,
    },
    Unknown {
        kind: String,
        excerpt: String,
    },
}

pub(crate) fn parse_line(line: &str) -> Vec<AgentEvent> {
    let line = line.trim();
    if line.is_empty() {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return vec![unknown("non_json", line)];
    };
    match str_field(&value, "type") {
        "system" => parse_system(&value, line),
        "assistant" => parse_assistant(&value),
        "user" => parse_user(&value),
        "result" => vec![parse_result(&value)],
        "rate_limit_event" | "tool_progress" => Vec::new(),
        "" => vec![unknown("untyped", line)],
        kind => vec![unknown(kind, line)],
    }
}

fn parse_system(value: &Value, line: &str) -> Vec<AgentEvent> {
    match str_field(value, "subtype") {
        "init" => vec![AgentEvent::Init {
            session_id: str_field(value, "session_id").to_owned(),
            model: str_field(value, "model").to_owned(),
            cwd: PathBuf::from(str_field(value, "cwd")),
            tools: value
                .get("tools")
                .and_then(Value::as_array)
                .map(|t| t.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
        }],
        "permission_denied" => vec![AgentEvent::PermissionDenied {
            tool_name: str_field(value, "tool_name").to_owned(),
            message: str_field(value, "message").to_owned(),
        }],
        "thinking_tokens" => Vec::new(),
        subtype => vec![unknown(&format!("system/{subtype}"), line)],
    }
}

fn parse_assistant(value: &Value) -> Vec<AgentEvent> {
    content_blocks(value)
        .filter_map(|block| match str_field(block, "type") {
            "text" => non_empty(str_field(block, "text")).map(|t| AgentEvent::AssistantText { text: t.to_owned() }),
            "thinking" => non_empty(str_field(block, "thinking")).map(|t| AgentEvent::Thinking { text: t.to_owned() }),
            "redacted_thinking" => None,
            "tool_use" | "server_tool_use" => {
                let name = str_field(block, "name");
                Some(AgentEvent::ToolUse {
                    id: str_field(block, "id").to_owned(),
                    name: name.to_owned(),
                    summary: tool_use_summary(name, block.get("input").unwrap_or(&Value::Null)),
                })
            }
            kind => Some(unknown(&format!("assistant/{kind}"), &block.to_string())),
        })
        .collect()
}

fn parse_user(value: &Value) -> Vec<AgentEvent> {
    content_blocks(value)
        .filter_map(|block| match str_field(block, "type") {
            "tool_result" => Some(AgentEvent::ToolResult {
                tool_use_id: str_field(block, "tool_use_id").to_owned(),
                is_error: block.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                summary: truncate(&content_text(block.get("content").unwrap_or(&Value::Null)), RESULT_SUMMARY_CHARS),
            }),
            "text" => None,
            kind => Some(unknown(&format!("user/{kind}"), &block.to_string())),
        })
        .collect()
}

fn parse_result(value: &Value) -> AgentEvent {
    let errors = value
        .get("errors")
        .and_then(Value::as_array)
        .map(|e| e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "))
        .unwrap_or_default();
    let result_text =
        non_empty(str_field(value, "result")).or(non_empty(&errors)).unwrap_or(str_field(value, "subtype")).to_owned();
    AgentEvent::Result {
        is_error: value.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        result_text,
        session_id: str_field(value, "session_id").to_owned(),
        cost_usd: value.get("total_cost_usd").and_then(Value::as_f64),
        duration_ms: value.get("duration_ms").and_then(Value::as_u64),
        num_turns: value.get("num_turns").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()),
    }
}

pub(crate) fn parse_codex_line(line: &str) -> Vec<AgentEvent> {
    let line = line.trim();
    if line.is_empty() {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return vec![unknown("non_json", line)];
    };
    let item = value.get("item").unwrap_or(&Value::Null);
    let item_id = || str_field(item, "id").to_owned();
    let result = |is_error: bool, result_text: &str| AgentEvent::Result {
        is_error,
        result_text: result_text.to_owned(),
        session_id: String::new(),
        cost_usd: None,
        duration_ms: None,
        num_turns: None,
    };
    match (str_field(&value, "type"), str_field(item, "type")) {
        ("thread.started", _) => vec![AgentEvent::Init {
            session_id: str_field(&value, "thread_id").to_owned(),
            model: String::new(),
            cwd: PathBuf::new(),
            tools: Vec::new(),
        }],
        ("turn.started", _) => Vec::new(),
        ("turn.completed", _) => vec![result(false, "")],
        ("turn.failed", _) => {
            let message = value.pointer("/error/message").and_then(Value::as_str).unwrap_or("the turn failed");
            vec![result(true, message)]
        }
        ("error", _) => vec![AgentEvent::Stderr { line: str_field(&value, "message").to_owned() }],
        ("item.started", "command_execution") => {
            vec![AgentEvent::ToolUse { id: item_id(), name: "Shell".to_owned(), summary: first_command_line(str_field(item, "command")) }]
        }
        ("item.completed", "command_execution") => vec![AgentEvent::ToolResult {
            tool_use_id: item_id(),
            is_error: item.get("exit_code").and_then(Value::as_i64).is_none_or(|c| c != 0),
            summary: truncate(str_field(item, "aggregated_output"), RESULT_SUMMARY_CHARS),
        }],
        ("item.started", "mcp_tool_call") => {
            let name = format!("mcp__{}__{}", str_field(item, "server"), str_field(item, "tool"));
            vec![AgentEvent::ToolUse {
                id: item_id(),
                summary: tool_use_summary(&name, item.get("arguments").unwrap_or(&Value::Null)),
                name,
            }]
        }
        ("item.completed", "mcp_tool_call") => {
            let result = item.get("result").filter(|r| !r.is_null());
            let error = item.get("error").filter(|e| !e.is_null());
            let summary = error
                .and_then(|e| e.get("message").and_then(Value::as_str).map(str::to_owned))
                .or_else(|| result.map(|r| content_text(r.get("content").unwrap_or(r))))
                .or_else(|| error.map(Value::to_string))
                .unwrap_or_default();
            vec![AgentEvent::ToolResult {
                tool_use_id: item_id(),
                is_error: error.is_some()
                    || str_field(item, "status") == "failed"
                    || result.and_then(|r| r.get("isError")).and_then(Value::as_bool).unwrap_or(false),
                summary: truncate(&summary, RESULT_SUMMARY_CHARS),
            }]
        }
        ("item.completed", "agent_message") => non_empty(str_field(item, "text"))
            .map(|t| AgentEvent::AssistantText { text: t.to_owned() })
            .into_iter()
            .collect(),
        ("item.completed", "reasoning") => non_empty(str_field(item, "text"))
            .map(|t| AgentEvent::Thinking { text: t.to_owned() })
            .into_iter()
            .collect(),
        ("item.started" | "item.updated", _) => Vec::new(),
        ("item.completed", kind) => {
            let summary = match kind {
                "file_change" => item.get("changes").and_then(Value::as_array).map(|c| {
                    c.iter().map(|ch| str_field(ch, "path")).collect::<Vec<_>>().join(", ")
                }),
                "web_search" => non_empty(str_field(item, "query")).map(str::to_owned),
                _ => None,
            };
            match summary {
                Some(summary) => vec![AgentEvent::ToolUse {
                    id: item_id(),
                    name: kind.to_owned(),
                    summary: truncate(&summary, TOOL_SUMMARY_CHARS),
                }],
                None => vec![unknown(&format!("item/{kind}"), line)],
            }
        }
        ("", _) => vec![unknown("untyped", line)],
        (kind, _) => vec![unknown(kind, line)],
    }
}

#[derive(Debug, Default)]
pub(crate) struct AntigravityStreamParser {
    pending_assistant: String,
    pending_step: Option<u64>,
    started_tools: HashSet<u64>,
    finished_tools: HashSet<u64>,
    has_json_schema: bool,
}

impl AntigravityStreamParser {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn parse_line(&mut self, line: &str) -> Vec<AgentEvent> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return vec![unknown("non_json", line)];
        };
        match str_field(&value, "event") {
            "init" => {
                let mut events = self.flush_assistant();
                let init = value.get("init").unwrap_or(&Value::Null);
                let session_id = non_empty(str_field(&value, "conversation_id"))
                    .or_else(|| non_empty(str_field(init, "conversation_id")))
                    .unwrap_or_default()
                    .to_owned();
                self.has_json_schema = init.get("json_schema").is_some_and(|s| !s.is_null());
                let tools = init
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|t| t.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
                events.push(AgentEvent::Init {
                    session_id,
                    model: str_field(init, "model").to_owned(),
                    cwd: PathBuf::from(str_field(init, "cwd")),
                    tools,
                });
                events
            }
            "step_update" => self.parse_step_update(value.get("step_update").unwrap_or(&Value::Null), line),
            "result" => {
                let mut events = self.flush_assistant();
                let res = value.get("result").unwrap_or(&Value::Null);
                let status = str_field(res, "status");
                let is_error = status != "SUCCESS";
                let session_id = non_empty(str_field(res, "conversation_id"))
                    .or_else(|| non_empty(str_field(&value, "conversation_id")))
                    .unwrap_or_default()
                    .to_owned();
                let result_text = if is_error {
                    non_empty(str_field(res, "error"))
                        .or_else(|| non_empty(str_field(res, "response")))
                        .or_else(|| non_empty(status))
                        .unwrap_or("the turn failed")
                        .to_owned()
                } else {
                    let structured = res.get("structured_output").filter(|s| !s.is_null()).map(Value::to_string);
                    let response = non_empty(str_field(res, "response")).map(str::to_owned);
                    if self.has_json_schema { structured.or(response) } else { response.or(structured) }.unwrap_or_default()
                };
                let duration_ms = res
                    .get("duration_seconds")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s >= 0.0)
                    .map(|s| (s * 1000.0).round() as u64);
                let num_turns = res.get("num_turns").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
                events.push(AgentEvent::Result {
                    is_error,
                    result_text,
                    session_id,
                    cost_usd: None,
                    duration_ms,
                    num_turns,
                });
                events
            }
            "" => vec![unknown("untyped", line)],
            kind => vec![unknown(kind, line)],
        }
    }

    fn parse_step_update(&mut self, step: &Value, line: &str) -> Vec<AgentEvent> {
        let state = str_field(step, "state");
        let step_index = step.get("step_index").and_then(Value::as_u64);
        match str_field(step, "step_type") {
            "agent_response" => {
                let mut events = Vec::new();
                if self.pending_step != step_index {
                    events.extend(self.flush_assistant());
                    self.pending_step = step_index;
                }
                self.pending_assistant.push_str(str_field(step, "text_delta"));
                if state != "ACTIVE" {
                    events.extend(self.flush_assistant());
                }
                events
            }
            "tool" => {
                let mut events = self.flush_assistant();
                let info = step.get("tool_info").unwrap_or(&Value::Null);
                let raw_name = non_empty(str_field(step, "tool_name"))
                    .or_else(|| non_empty(str_field(info, "name")))
                    .unwrap_or("tool");
                let params = info.get("parameters").unwrap_or(&Value::Null);
                let (name, input) = normalize_antigravity_tool(raw_name, params);
                let id = step_index.map_or_else(|| "tool".to_owned(), |idx| format!("step-{idx}"));
                if step_index.is_none_or(|idx| self.started_tools.insert(idx)) {
                    let summary = tool_use_summary(&name, input);
                    events.push(AgentEvent::ToolUse { id: id.clone(), name, summary });
                }
                if !matches!(state, "ACTIVE" | "PENDING" | "WAITING")
                    && step_index.is_none_or(|idx| self.finished_tools.insert(idx))
                {
                    let error = info.get("error").filter(|e| !e.is_null());
                    let is_error = state != "DONE" || error.is_some();
                    let raw_summary = error
                        .and_then(|e| non_empty(str_field(e, "message")).map(str::to_owned))
                        .or_else(|| non_empty(str_field(info, "output")).map(str::to_owned))
                        .or_else(|| error.map(Value::to_string))
                        .unwrap_or_default();
                    events.push(AgentEvent::ToolResult {
                        tool_use_id: id,
                        is_error,
                        summary: truncate(&raw_summary, RESULT_SUMMARY_CHARS),
                    });
                }
                events
            }
            "user_input" | "checkpoint" | "finish" | "system_message" => Vec::new(),
            "error_message" => {
                let mut events = self.flush_assistant();
                if let Some(msg) = non_empty(str_field(step, "message")).or_else(|| non_empty(str_field(step, "error"))) {
                    events.push(AgentEvent::Stderr { line: msg.to_owned() });
                }
                events
            }
            other => vec![unknown(&format!("step_update/{other}"), line)],
        }
    }

    pub(crate) fn finish(&mut self) -> Vec<AgentEvent> {
        self.flush_assistant()
    }

    fn flush_assistant(&mut self) -> Vec<AgentEvent> {
        self.pending_step = None;
        let text = std::mem::take(&mut self.pending_assistant);
        if text.trim().is_empty() { Vec::new() } else { vec![AgentEvent::AssistantText { text }] }
    }
}

fn normalize_antigravity_tool<'a>(raw: &str, params: &'a Value) -> (String, &'a Value) {
    if raw == "call_mcp_tool"
        && str_field(params, "ServerName") == rushes_edit::SERVER_NAME
        && let Some(tool) = non_empty(str_field(params, "ToolName"))
    {
        return (format!("{RUSHES_TOOL_PREFIX}{tool}"), params.get("Arguments").unwrap_or(&Value::Null));
    }
    if let Some(tool) = raw.strip_prefix(ANTIGRAVITY_RUSHES_TOOL_PREFIX) {
        return (format!("{RUSHES_TOOL_PREFIX}{tool}"), params);
    }
    (raw.to_owned(), params)
}

fn content_blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value.pointer("/message/content").and_then(Value::as_array).into_iter().flatten()
}

fn rushes_tool_summary(tool: &str, input: &Value) -> Option<String> {
    let number = |key: &str| input.get(key).and_then(Value::as_f64);
    let text = |key: &str| non_empty(str_field(input, key)).map(str::to_owned);
    match tool {
        "inventory" => Some(String::new()),
        "add_footage" => Some(text("name").or_else(|| text("path")).unwrap_or_default()),
        "transcribe" => Some(text("language").map(|l| format!("language {l}")).unwrap_or_default()),
        "read_transcript" => Some(match (text("take"), text("from")) {
            (_, Some(from)) => format!("from {from}"),
            (Some(take), None) => format!("take {take}"),
            (None, None) => String::new(),
        }),
        "phrase_words" => input
            .get("phrases")
            .and_then(Value::as_array)
            .map(|p| p.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")),
        "silences" => Some(text("take").map(|t| format!("take {t}")).unwrap_or_default()),
        "look" => {
            let what = text("output").or_else(|| text("take").map(|t| format!("take {t}"))).unwrap_or_default();
            match (number("start"), number("end")) {
                (Some(s), Some(e)) => Some(format!("{what} {s:.1}-{e:.1} s").trim().to_owned()),
                _ => Some(what),
            }
        }
        "plan_cut" => input.get("segments").and_then(Value::as_array).map(|s| match s.len() {
            1 => "1 segment".to_owned(),
            n => format!("{n} segments"),
        }),
        "render" => Some(text("quality").unwrap_or_default()),
        "check" => Some(text("output").unwrap_or_default()),
        _ => None,
    }
}

fn tool_use_summary(name: &str, input: &Value) -> String {
    let summary = name
        .strip_prefix(RUSHES_TOOL_PREFIX)
        .and_then(|tool| rushes_tool_summary(tool, input))
        .or_else(|| {
            ["CommandLine", "command"]
                .into_iter()
                .find_map(|k| non_empty(str_field(input, k)))
                .map(first_command_line)
        })
        .or_else(|| {
            [
                "Path", "file_path", "TargetFile", "AbsolutePath", "DirectoryPath", "Pattern", "Query", "pattern",
                "query", "Url", "url", "description", "Role", "subject",
            ]
            .into_iter()
            .find_map(|k| non_empty(str_field(input, k)).map(str::to_owned))
        })
        .unwrap_or_else(|| match input {
            Value::Null => String::new(),
            Value::Object(map) if map.is_empty() => String::new(),
            input => input.to_string(),
        });
    truncate(&summary, TOOL_SUMMARY_CHARS)
}

fn first_command_line(command: &str) -> String {
    let inner = command
        .split_once(" -lc ")
        .map(|(_, inner)| inner.trim().trim_matches(['\'', '"']))
        .unwrap_or(command);
    let mut lines = inner.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or_default();
    truncate(&if lines.next().is_some() { format!("{first} …") } else { first.to_owned() }, TOOL_SUMMARY_CHARS)
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|b| match str_field(b, "type") {
                "text" => str_field(b, "text").to_owned(),
                kind => format!("[{kind}]"),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn unknown(kind: &str, raw: &str) -> AgentEvent {
    AgentEvent::Unknown { kind: kind.to_owned(), excerpt: truncate(raw, UNKNOWN_EXCERPT_CHARS) }
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn non_empty(text: &str) -> Option<&str> {
    (!text.trim().is_empty()).then_some(text)
}

fn truncate(text: &str, max: usize) -> String {
    let text = text.trim();
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some(_) => {
            let cut: String = text.chars().take(max.saturating_sub(1)).collect();
            format!("{}…", cut.trim_end())
        }
    }
}
