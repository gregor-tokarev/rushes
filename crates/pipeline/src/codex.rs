//! The Codex adapter for editing and writing YouTube details.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::Value;

use crate::agent::{AgentConfig, AgentRun, Invocation, ProcessSpec, run_process};
use crate::event::parse_codex_line;
use crate::exec::run_captured_checked;
use crate::{AgentEvent, PipelineError};

const MODELS_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexModel {
    pub slug: String,
    pub display_name: String,
}

pub fn codex_models(config: &AgentConfig) -> Result<Vec<CodexModel>, String> {
    let program = config.resolve_command().ok_or_else(|| format!("{} not found", config.command.display()))?;
    let output = run_captured_checked(&program, ["debug", "models"], &config.env, MODELS_TIMEOUT)?;
    parse_models(&output).ok_or_else(|| "Codex printed no model catalog".to_owned())
}

fn parse_models(output: &str) -> Option<Vec<CodexModel>> {
    let catalog: Value = serde_json::from_str(output.trim()).ok()?;
    let mut models: Vec<(i64, CodexModel)> = catalog
        .get("models")?
        .as_array()?
        .iter()
        .filter(|m| m.get("visibility").and_then(Value::as_str).is_none_or(|v| v == "list"))
        .filter_map(|m| {
            let slug = m.get("slug")?.as_str()?.trim();
            if slug.is_empty() {
                return None;
            }
            let display_name = m
                .get("display_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or(slug);
            let priority = m.get("priority").and_then(Value::as_i64).unwrap_or(i64::MAX);
            Some((priority, CodexModel { slug: slug.to_owned(), display_name: display_name.to_owned() }))
        })
        .collect();
    models.sort_by_key(|(priority, _)| *priority);
    let mut seen = std::collections::HashSet::new();
    Some(models.into_iter().map(|(_, m)| m).filter(|m| seen.insert(m.slug.clone())).collect())
}

pub(crate) fn run(
    config: &AgentConfig,
    program: &Path,
    invocation: &Invocation,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<(ExitStatus, AgentRun), PipelineError> {
    let env: Vec<_> = invocation.env.iter().chain(&config.env).cloned().collect();
    let mut args: Vec<OsString> = [
        "exec",
        "--json",
        "--skip-git-repo-check",
        if invocation.one_off { "--sandbox=read-only" } else { "--sandbox=workspace-write" },
        "--config=approval_policy=\"never\"",
        "--config=features.plugins=false",
        "--config=features.apps=false",
        "--config=web_search=\"disabled\"",
    ]
    .map(OsString::from)
    .to_vec();
    let mut cd = OsString::from("--cd=");
    cd.push(&invocation.cwd);
    args.push(cd);
    if let Some(model) = &config.model {
        args.push(format!("--model={model}").into());
    }
    if let Some(configured) = invocation
        .mcp_config
        .as_deref()
        .and_then(|json| serde_json::from_str::<Value>(json).ok())
        .and_then(|mut json| json.get_mut("mcpServers").map(Value::take))
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        })
    {
        let mut servers = serde_json::Map::new();
        for (name, value) in configured {
            let Some(mut server) = value.as_object().cloned() else { continue };
            server.remove("type");
            server.insert("tool_timeout_sec".to_owned(), 3600.into());
            server.insert("enabled".to_owned(), true.into());
            server.insert("required".to_owned(), true.into());
            server.insert("default_tools_approval_mode".to_owned(), "approve".into());
            let mut names: Vec<_> = config.env.iter().chain(&invocation.env).map(|(k, _)| k.clone()).collect();
            names.push("ELEVENLABS_API_KEY".to_owned());
            names.sort();
            names.dedup();
            server.insert("env_vars".to_owned(), serde_json::json!(names));
            servers.insert(name, Value::Object(server));
        }
        if !servers.is_empty() {
            args.push(format!("--config=mcp_servers={}", toml_literal(&Value::Object(servers))).into());
        }
    }
    if invocation.one_off {
        args.push("--ephemeral".into());
        args.push("--config=features.shell_tool=false".into());
    } else {
        args.push("--config=sandbox_workspace_write.network_access=true".into());
    }
    let mut schema_file = invocation.json_schema.as_ref().map(|_| tempfile::NamedTempFile::new()).transpose()?;
    if let (Some(schema), Some(file)) = (&invocation.json_schema, &mut schema_file) {
        file.write_all(schema.as_bytes())?;
        let mut arg = OsString::from("--output-schema=");
        arg.push(file.path());
        args.push(arg);
    }
    if let Some(session_id) = &invocation.resume {
        args.extend(["resume", "--", session_id, "-"].map(OsString::from));
    } else {
        args.push("-".into());
    }
    let prompt = [invocation.system_prompt.as_deref(), Some(invocation.prompt.as_str())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut parse = |line: Option<&str>| line.map(parse_codex_line).unwrap_or_default();
    run_process(
        ProcessSpec { program, args, cwd: &invocation.cwd, env: &env, stdin: Some(prompt), parse: &mut parse },
        on_event,
        cancel,
    )
}

fn toml_literal(value: &Value) -> String {
    match value {
        Value::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(k, v)| format!("{}={}", serde_json::json!(k), toml_literal(v)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Array(values) => format!("[{}]", values.iter().map(toml_literal).collect::<Vec<_>>().join(",")),
        value => value.to_string(),
    }
}
