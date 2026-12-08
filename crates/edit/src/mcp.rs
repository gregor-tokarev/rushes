//! Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0).

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::tools::{Tools, definitions};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Rushes editing tools for the footage folder you are in. Work through them: \
inventory, transcribe, read_transcript, silences and look to understand the material; plan_cut to \
set the cut by phrase ids; render a preview, check it, fix, then render final.";

pub fn serve(footage_dir: &Path, input: impl BufRead, output: impl Write + Send) -> std::io::Result<()> {
    let output = Mutex::new(output);
    let send = |message: &Value| {
        let mut out = output.lock().unwrap();
        let _ = writeln!(out, "{message}");
        let _ = out.flush();
    };
    let mut tools = Tools::new(footage_dir);
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            send(&json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}));
            continue;
        };
        let Some(method) = message["method"].as_str() else { continue };
        let Some(id) = message.get("id").cloned() else { continue };
        let params = &message["params"];
        let result = match method {
            "initialize" => {
                let requested = params["protocolVersion"].as_str().unwrap_or_default();
                let version =
                    PROTOCOL_VERSIONS.iter().find(|v| **v == requested).copied().unwrap_or(PROTOCOL_VERSIONS[1]);
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "rushes", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": definitions()})),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default().to_owned();
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let token = params["_meta"].get("progressToken").cloned();
                let counter = Mutex::new(0u64);
                let progress = |text: &str| {
                    if let Some(token) = &token {
                        let mut n = counter.lock().unwrap();
                        *n += 1;
                        send(&json!({"jsonrpc": "2.0", "method": "notifications/progress",
                            "params": {"progressToken": token, "progress": *n, "message": text}}));
                    }
                };
                Ok(tools.call(&name, arguments, &progress).to_json())
            }
            _ => Err(json!({"code": -32601, "message": format!("method not found: {method}")})),
        };
        match result {
            Ok(result) => send(&json!({"jsonrpc": "2.0", "id": id, "result": result})),
            Err(error) => send(&json!({"jsonrpc": "2.0", "id": id, "error": error})),
        }
    }
    Ok(())
}
