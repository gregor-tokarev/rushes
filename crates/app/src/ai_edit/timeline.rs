//! A run's event log and how it folds into timeline rows.

use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rushes_core::RunEvent;
use rushes_pipeline::AgentEvent;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhaseKind {
    Plan,
    Revise,
    Approve,
    Feedback,
    Auto,
}

impl PhaseKind {
    pub fn renders(self) -> bool {
        matches!(self, Self::Approve | Self::Feedback | Self::Auto)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "phase_started")]
pub struct PhaseStarted {
    pub phase: PhaseKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retry: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerKind {
    Cancelled,
    Interrupted,
    Discarded,
    Restored,
    CutKept,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "run_marker")]
pub struct RunMarker {
    pub kind: MarkerKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<PathBuf>,
}

impl RunMarker {
    pub fn new(kind: MarkerKind) -> Self {
        Self { kind, cut: None }
    }

    pub fn cut_kept(cut: PathBuf) -> Self {
        Self { kind: MarkerKind::CutKept, cut: Some(cut) }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LogEvent {
    Agent(AgentEvent),
    Phase(PhaseStarted),
    Marker(RunMarker),
}

impl LogEvent {
    pub fn to_payload(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TimelineEntry {
    pub seq: u32,
    pub at: DateTime<Utc>,
    pub event: LogEvent,
}

impl From<RunEvent> for TimelineEntry {
    fn from(event: RunEvent) -> Self {
        let parsed = serde_json::from_value(event.payload.clone()).unwrap_or_else(|_| {
            LogEvent::Agent(AgentEvent::Unknown { kind: "unreadable".to_owned(), excerpt: event.payload.to_string() })
        });
        Self { seq: event.seq, at: event.at, event: parsed }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolOutput {
    pub is_error: bool,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimelineItem {
    Phase { seq: u32, phase: PhaseKind, text: Option<String>, retry: bool },
    Marker { seq: u32, kind: MarkerKind, cut: Option<PathBuf> },
    Message { seq: u32, text: String },
    Thinking { seq: u32, text: String },
    Tool { seq: u32, name: String, summary: String, output: Option<ToolOutput> },
    Problem { seq: u32, title: String, detail: String },
    Finished { seq: u32, cost_usd: Option<f64>, duration_ms: Option<u64> },
    Background { seq: u32, lines: Vec<String> },
}

impl TimelineItem {
    pub fn seq(&self) -> u32 {
        match self {
            Self::Phase { seq, .. }
            | Self::Marker { seq, .. }
            | Self::Message { seq, .. }
            | Self::Thinking { seq, .. }
            | Self::Tool { seq, .. }
            | Self::Problem { seq, .. }
            | Self::Finished { seq, .. }
            | Self::Background { seq, .. } => *seq,
        }
    }

    pub fn is_expandable(&self) -> bool {
        match self {
            Self::Tool { output, .. } => output.as_ref().is_some_and(|o| !o.summary.is_empty()),
            Self::Thinking { .. } | Self::Background { .. } => true,
            _ => false,
        }
    }
}

pub fn fold_timeline(entries: &[TimelineEntry]) -> Vec<TimelineItem> {
    let mut items: Vec<TimelineItem> = Vec::new();
    for (ix, entry) in entries.iter().enumerate() {
        let seq = entry.seq;
        let agent = match &entry.event {
            LogEvent::Phase(s) => {
                items.push(TimelineItem::Phase { seq, phase: s.phase, text: s.text.clone(), retry: s.retry });
                continue;
            }
            LogEvent::Marker(m) => {
                items.push(TimelineItem::Marker { seq, kind: m.kind, cut: m.cut.clone() });
                continue;
            }
            LogEvent::Agent(event) => event,
        };
        match agent {
            AgentEvent::Init { .. } => {}
            AgentEvent::AssistantText { text } => items.push(TimelineItem::Message { seq, text: text.clone() }),
            AgentEvent::Thinking { text } => items.push(TimelineItem::Thinking { seq, text: text.clone() }),
            AgentEvent::ToolUse { name, summary, .. } => {
                items.push(TimelineItem::Tool { seq, name: name.clone(), summary: summary.clone(), output: None })
            }
            AgentEvent::ToolResult { tool_use_id, is_error, summary } => {
                let output = ToolOutput { is_error: *is_error, summary: summary.clone() };
                match tool_call(&entries[..ix], &mut items, tool_use_id) {
                    Some(slot) => *slot = Some(output),
                    None => background(&mut items, seq, format!("tool result: {summary}")),
                }
            }
            AgentEvent::PermissionDenied { tool_name, message } => items.push(TimelineItem::Problem {
                seq,
                title: format!("{tool_name} was not allowed"),
                detail: message.clone(),
            }),
            AgentEvent::Result { is_error: true, result_text, .. } => items.push(TimelineItem::Problem {
                seq,
                title: "The agent reported an error".to_owned(),
                detail: result_text.clone(),
            }),
            AgentEvent::Result { cost_usd, duration_ms, .. } => {
                items.push(TimelineItem::Finished { seq, cost_usd: *cost_usd, duration_ms: *duration_ms })
            }
            AgentEvent::Stderr { line } => background(&mut items, seq, line.clone()),
            AgentEvent::Unknown { kind, .. } => background(&mut items, seq, kind.clone()),
        }
    }
    items
}

pub fn agent_time(entries: &[TimelineEntry], now: Option<DateTime<Utc>>) -> Duration {
    let mut total = Duration::ZERO;
    let mut phases = entries.iter().enumerate().filter(|(_, e)| matches!(e.event, LogEvent::Phase(_))).peekable();
    while let Some((start_ix, start)) = phases.next() {
        let end_ix = phases.peek().map_or(entries.len(), |(ix, _)| *ix);
        let phase = &entries[start_ix + 1..end_ix];
        let reported: Option<u64> = phase
            .iter()
            .filter_map(|e| match &e.event {
                LogEvent::Agent(AgentEvent::Result { duration_ms, .. }) => *duration_ms,
                _ => None,
            })
            .reduce(|a, b| a + b);
        let running = end_ix == entries.len() && now.is_some();
        let end = match (reported, running) {
            (Some(ms), false) => {
                total += Duration::from_millis(ms);
                continue;
            }
            (_, true) => now,
            (None, false) => phase
                .iter()
                .rev()
                .find(|e| !matches!(&e.event, LogEvent::Marker(RunMarker { kind: MarkerKind::Interrupted, .. })))
                .map(|e| e.at),
        };
        total += end.and_then(|end| (end - start.at).to_std().ok()).unwrap_or_default();
    }
    total
}

fn tool_call<'a>(
    earlier: &[TimelineEntry],
    items: &'a mut [TimelineItem],
    tool_use_id: &str,
) -> Option<&'a mut Option<ToolOutput>> {
    let call_seq = earlier.iter().rev().find_map(|e| match &e.event {
        LogEvent::Agent(AgentEvent::ToolUse { id, .. }) if id == tool_use_id => Some(e.seq),
        _ => None,
    })?;
    items.iter_mut().rev().take_while(|i| !matches!(i, TimelineItem::Phase { .. })).find_map(|i| match i {
        TimelineItem::Tool { seq, output, .. } if *seq == call_seq && output.is_none() => Some(output),
        _ => None,
    })
}

fn background(items: &mut Vec<TimelineItem>, seq: u32, line: String) {
    match items.last_mut() {
        Some(TimelineItem::Background { lines, .. }) => lines.push(line),
        _ => items.push(TimelineItem::Background { seq, lines: vec![line] }),
    }
}
