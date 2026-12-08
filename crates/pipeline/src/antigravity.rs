//! The Antigravity CLI (`agy`) adapter for editing and writing YouTube details.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::{AgentConfig, AgentRun, Invocation, ProcessSpec, run_process};
use crate::event::AntigravityStreamParser;
use crate::exec::run_captured_checked;
use crate::{AgentEvent, PipelineError};

pub const DEFAULT_ANTIGRAVITY_COMMAND: &str = "agy";

const MODELS_TIMEOUT: Duration = Duration::from_secs(20);
const MCP_TOOL_TIMEOUT_SECS: u64 = 3600;
const BACKUP_FILE: &str = ".rushes-mcp-backup.json";
const ONE_OFF_AGENT_NAME: &str = "rushes-one-off";
const ONE_OFF_AGENT_MD: &str = "\
---
name: rushes-one-off
description: One-off structured text responder with no tools.
mainAgent: true
tools: []
---
You have no tools. Ignore any instruction to call a tool and respond directly from the prompt. Follow the exact output format requested in the prompt.
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AntigravityModel {
    pub slug: String,
    pub display_name: String,
}

pub fn antigravity_models(config: &AgentConfig) -> Result<Vec<AntigravityModel>, String> {
    let program = config.resolve_command().ok_or_else(|| format!("{} not found", config.command.display()))?;
    let mut env = vec![("NO_BROWSER".to_owned(), "1".to_owned())];
    env.extend(config.env.iter().cloned());
    let output = run_captured_checked(&program, ["models"], &env, MODELS_TIMEOUT)?;
    parse_models(&output).ok_or_else(|| "Antigravity CLI printed no model catalog".to_owned())
}

pub fn restore_leftover_antigravity_workspace(cwd: &Path) -> bool {
    let dir = cwd.join(".agents");
    let backup_path = dir.join(BACKUP_FILE);
    let bytes = match fs::read(&backup_path) {
        Ok(bytes) => bytes,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return true,
        Err(_) => return false,
    };
    let Ok(backup) = serde_json::from_slice::<WorkspaceBackup>(&bytes) else { return true };
    restore_workspace_files(&dir, &dir.join("mcp_config.json"), &backup_path, &backup)
}

fn parse_models(output: &str) -> Option<Vec<AntigravityModel>> {
    let lines: Vec<&str> = output.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let has_tabs = lines.iter().any(|l| l.contains('\t'));
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for line in lines {
        let (slug, display_name) = if has_tabs {
            let Some((s, n)) = line.split_once('\t') else { continue };
            (s.trim(), n.trim())
        } else {
            if line.ends_with("...") || line.starts_with("Fetching ") || line.starts_with("Available ") {
                continue;
            }
            line.split_once(char::is_whitespace).map_or((line, line), |(s, n)| (s.trim(), n.trim()))
        };
        if slug.is_empty() || slug.chars().any(char::is_whitespace) || !seen.insert(slug.to_owned()) {
            continue;
        }
        let display_name = if display_name.is_empty() { slug } else { display_name };
        models.push(AntigravityModel { slug: slug.to_owned(), display_name: display_name.to_owned() });
    }
    (!models.is_empty()).then_some(models)
}

pub(crate) fn run(
    config: &AgentConfig,
    program: &Path,
    invocation: &Invocation,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<(ExitStatus, AgentRun), PipelineError> {
    let mut env = vec![("NO_BROWSER".to_owned(), "1".to_owned())];
    env.extend(invocation.env.iter().cloned());
    env.extend(config.env.iter().cloned());

    let mut args: Vec<OsString> = vec![
        "--input-format=stream-json".into(),
        "--output-format=stream-json".into(),
        "--disable-slash-commands".into(),
    ];
    if let Some(model) = &config.model {
        args.push(format!("--model={model}").into());
    }
    if let Some(session_id) = &invocation.resume {
        args.push(format!("--conversation={session_id}").into());
    }

    let _one_off_dir;
    let _workspace_guard;
    let cwd: PathBuf;

    if invocation.one_off {
        let dir = tempfile::tempdir()?;
        let agent_dir = dir.path().join(".agents").join("agents").join(ONE_OFF_AGENT_NAME);
        fs::create_dir_all(&agent_dir)?;
        fs::write(agent_dir.join("agent.md"), ONE_OFF_AGENT_MD)?;
        args.push(format!("--agent={ONE_OFF_AGENT_NAME}").into());
        let settings = serde_json::json!({
            "toolPermission": "strict",
            "allowNonWorkspaceAccess": false,
            "notifications": false,
            "showFeedbackSurvey": false,
            "permissions": {
                "deny": ["command(*)", "read_file(*)", "write_file(*)", "read_url(*)", "execute_url(*)", "mcp(*)"]
            }
        });
        args.push(format!("--settings={settings}").into());
        cwd = dir.path().to_path_buf();
        _one_off_dir = Some(dir);
        _workspace_guard = None;
    } else {
        if let Some(schema) = &invocation.json_schema {
            args.push(format!("--json-schema={schema}").into());
        }
        let servers = antigravity_mcp_servers(invocation);
        let settings = serde_json::json!({
            "agentMode": "accept-edits",
            "toolPermission": "always-proceed",
            "artifactReviewPolicy": "always-proceed",
            "enableTerminalSandbox": false,
            "notifications": false,
            "showFeedbackSurvey": false,
        });
        args.push(format!("--settings={settings}").into());
        _workspace_guard =
            if servers.is_empty() { None } else { Some(WorkspaceMcpGuard::install(&invocation.cwd, servers)?) };
        cwd = invocation.cwd.clone();
        _one_off_dir = None;
    }

    let mut parts: Vec<String> = [invocation.system_prompt.as_deref(), Some(invocation.prompt.as_str())]
        .into_iter()
        .flatten()
        .map(str::to_owned)
        .collect();
    if invocation.one_off
        && let Some(schema) = &invocation.json_schema
    {
        parts.push(format!(
            "Respond with a single JSON object matching this JSON Schema, with no extra text:\n{schema}"
        ));
    }
    let stdin_line = format!("{}\n", serde_json::json!({ "event": "user", "message": { "content": parts.join("\n\n") } }));
    let mut parser = AntigravityStreamParser::new();
    let mut parse = |line: Option<&str>| match line {
        Some(line) => parser.parse_line(line),
        None => parser.finish(),
    };
    run_process(
        ProcessSpec { program, args, cwd: &cwd, env: &env, stdin: Some(stdin_line), parse: &mut parse },
        on_event,
        cancel,
    )
}

fn antigravity_mcp_servers(invocation: &Invocation) -> Map<String, Value> {
    let Some(configured) = invocation
        .mcp_config
        .as_deref()
        .and_then(|json| serde_json::from_str::<Value>(json).ok())
        .and_then(|mut json| json.get_mut("mcpServers").map(Value::take))
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
    else {
        return Map::new();
    };
    let mut servers = Map::new();
    for (name, value) in configured {
        let Some(mut server) = value.as_object().cloned() else { continue };
        server.remove("type");
        server.insert("timeoutSeconds".to_owned(), MCP_TOOL_TIMEOUT_SECS.into());
        if name == rushes_edit::SERVER_NAME {
            let tools: Map<String, Value> =
                rushes_edit::TOOL_NAMES.iter().map(|t| ((*t).to_owned(), serde_json::json!({ "eager": true }))).collect();
            server.insert("tools".to_owned(), Value::Object(tools));
        }
        servers.insert(name, Value::Object(server));
    }
    servers
}

#[derive(Clone, Serialize, Deserialize)]
struct WorkspaceBackup {
    created_dir: bool,
    original: Option<Vec<u8>>,
}

struct WorkspaceMcpGuard {
    agents_dir: PathBuf,
    config_path: PathBuf,
    backup_path: PathBuf,
    backup: WorkspaceBackup,
}

impl WorkspaceMcpGuard {
    fn install(cwd: &Path, servers: Map<String, Value>) -> std::io::Result<Self> {
        let agents_dir = cwd.join(".agents");
        let config_path = agents_dir.join("mcp_config.json");
        let backup_path = agents_dir.join(BACKUP_FILE);
        let backup = match fs::read(&backup_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let created_dir = !agents_dir.exists();
                let original = match fs::read(&config_path) {
                    Ok(bytes) => Some(bytes),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(e) => return Err(e),
                };
                let backup = WorkspaceBackup { created_dir, original };
                fs::create_dir_all(&agents_dir)?;
                fs::write(&backup_path, serde_json::to_vec(&backup).map_err(std::io::Error::other)?)?;
                backup
            }
            Err(e) => return Err(e),
        };
        let merged = merge_workspace_mcp_config(backup.original.as_deref(), servers);
        fs::write(&config_path, serde_json::to_vec_pretty(&merged).map_err(std::io::Error::other)?)?;
        Ok(Self { agents_dir, config_path, backup_path, backup })
    }
}

impl Drop for WorkspaceMcpGuard {
    fn drop(&mut self) {
        _ = restore_workspace_files(&self.agents_dir, &self.config_path, &self.backup_path, &self.backup);
    }
}

fn restore_workspace_files(
    agents_dir: &Path,
    config_path: &Path,
    backup_path: &Path,
    backup: &WorkspaceBackup,
) -> bool {
    let restored = match &backup.original {
        Some(bytes) => fs::write(config_path, bytes).is_ok(),
        None => matches!(fs::remove_file(config_path), Ok(()) | Err(_)) && !config_path.exists(),
    };
    if !restored {
        return false;
    }
    let removed = match fs::remove_file(backup_path) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    };
    if removed && backup.created_dir {
        _ = fs::remove_dir(agents_dir);
    }
    removed
}

fn merge_workspace_mcp_config(original: Option<&[u8]>, servers: Map<String, Value>) -> Value {
    let mut root = original
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    let entry = root.entry("mcpServers".to_owned()).or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Some(existing) = entry.as_object_mut() {
        for (name, server) in servers {
            existing.insert(name, server);
        }
    }
    Value::Object(root)
}
