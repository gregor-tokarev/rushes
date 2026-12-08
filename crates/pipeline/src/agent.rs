//! Running Claude Code, Codex or Antigravity CLI and streaming their events.

use std::ffi::OsString;
use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::PipelineError;
use crate::event::{AgentEvent, parse_line};
use crate::exec::find_executable;

pub const DEFAULT_COMMAND: &str = "claude";
pub const KILL_GRACE: Duration = Duration::from_secs(5);

const STDERR_TAIL_LINES: usize = 20;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
    Antigravity,
}

#[derive(Clone, PartialEq)]
pub struct AgentConfig {
    pub kind: AgentKind,
    pub command: PathBuf,
    pub model: Option<String>,
    pub env: Vec<(String, String)>,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self { kind: AgentKind::default(), command: PathBuf::from(DEFAULT_COMMAND), model: None, env: Vec::new() }
    }
}

impl fmt::Debug for AgentConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env: Vec<&str> = self.env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("AgentConfig")
            .field("kind", &self.kind)
            .field("command", &self.command)
            .field("model", &self.model)
            .field("env", &env)
            .finish()
    }
}

impl AgentConfig {
    pub fn resolve_command(&self) -> Option<PathBuf> {
        find_executable(&self.command, self.env_var("PATH").as_deref())
    }

    pub(crate) fn env_var(&self, key: &str) -> Option<OsString> {
        self.env
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| OsString::from(value))
            .or_else(|| std::env::var_os(key))
    }

    fn claude_args(&self, invocation: &Invocation) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["-p".into()];
        if !invocation.prompt_on_stdin {
            args.push(invocation.prompt.clone().into());
        }
        args.extend([
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--permission-mode".into(),
            "acceptEdits".into(),
        ]);
        if let Some(session_id) = &invocation.resume {
            args.push(format!("--resume={session_id}").into());
        }
        if let Some(model) = &self.model {
            args.extend(["--model".into(), model.into()]);
        }
        if !invocation.allowed_tools.is_empty() {
            args.push(format!("--allowedTools={}", invocation.allowed_tools.join(",")).into());
        }
        if let Some(tools) = &invocation.tools {
            args.push(format!("--tools={}", tools.join(",")).into());
        }
        if let Some(config) = &invocation.mcp_config {
            args.push(format!("--mcp-config={config}").into());
            args.push("--strict-mcp-config".into());
        }
        if let Some(schema) = &invocation.json_schema {
            args.push(format!("--json-schema={schema}").into());
        }
        if invocation.one_off {
            args.push("--no-session-persistence".into());
            if invocation.mcp_config.is_none() {
                args.push("--strict-mcp-config".into());
            }
        }
        if let Some(system_prompt) = &invocation.system_prompt {
            args.push(format!("--append-system-prompt={system_prompt}").into());
        }
        args
    }
}

#[derive(Default)]
pub(crate) struct Invocation {
    pub cwd: PathBuf,
    pub prompt: String,
    pub prompt_on_stdin: bool,
    pub resume: Option<String>,
    pub mcp_config: Option<String>,
    pub allowed_tools: Vec<String>,
    pub system_prompt: Option<String>,
    pub env: Vec<(String, String)>,
    pub tools: Option<Vec<String>>,
    pub json_schema: Option<String>,
    pub one_off: bool,
}

#[derive(Debug, Default)]
pub(crate) struct AgentRun {
    pub session_id: Option<String>,
    pub result: Option<AgentEvent>,
    pub last_text: Option<String>,
    pub stderr_tail: Vec<String>,
}

impl AgentRun {
    fn observe(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::Init { session_id, .. } if !session_id.is_empty() => {
                self.session_id = Some(session_id.clone());
            }
            AgentEvent::AssistantText { text } => self.last_text = Some(text.clone()),
            AgentEvent::Result { session_id, .. } => {
                if !session_id.is_empty() {
                    self.session_id = Some(session_id.clone());
                }
                self.result = Some(event.clone());
            }
            AgentEvent::Stderr { line } => {
                if self.stderr_tail.len() == STDERR_TAIL_LINES {
                    self.stderr_tail.remove(0);
                }
                self.stderr_tail.push(line.clone());
            }
            _ => {}
        }
    }
}

enum Line {
    Stdout(String),
    Stderr(String),
}

pub(crate) fn run_agent(
    config: &AgentConfig,
    program: &Path,
    invocation: &Invocation,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<(ExitStatus, AgentRun), PipelineError> {
    match config.kind {
        AgentKind::Codex => return crate::codex::run(config, program, invocation, on_event, cancel),
        AgentKind::Antigravity => return crate::antigravity::run(config, program, invocation, on_event, cancel),
        AgentKind::Claude => {}
    }
    let env: Vec<(String, String)> = invocation.env.iter().chain(&config.env).cloned().collect();
    let mut parse = |line: Option<&str>| line.map(parse_line).unwrap_or_default();
    run_process(
        ProcessSpec {
            program,
            args: config.claude_args(invocation),
            cwd: &invocation.cwd,
            env: &env,
            stdin: invocation.prompt_on_stdin.then(|| invocation.prompt.clone()),
            parse: &mut parse,
        },
        on_event,
        cancel,
    )
}

pub(crate) struct ProcessSpec<'a> {
    pub program: &'a Path,
    pub args: Vec<OsString>,
    pub cwd: &'a Path,
    pub env: &'a [(String, String)],
    pub stdin: Option<String>,
    pub parse: &'a mut dyn FnMut(Option<&str>) -> Vec<AgentEvent>,
}

pub(crate) fn run_process(
    spec: ProcessSpec<'_>,
    on_event: &mut dyn FnMut(&AgentEvent),
    cancel: &AtomicBool,
) -> Result<(ExitStatus, AgentRun), PipelineError> {
    let mut command = Command::new(spec.program);
    command
        .args(&spec.args)
        .current_dir(spec.cwd)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(if spec.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let child =
        command.spawn().map_err(|source| PipelineError::Spawn { command: spec.program.to_owned(), source })?;
    let mut agent = RunningAgent { child };

    if let (Some(input), Some(stdin)) = (spec.stdin.clone(), agent.child.stdin.take()) {
        spawn_writer(stdin, input)?;
    }
    let (tx, rx) = mpsc::channel();
    let readers = [
        agent.child.stdout.take().map(|out| spawn_reader(out, tx.clone(), Line::Stdout)),
        agent.child.stderr.take().map(|err| spawn_reader(err, tx, Line::Stderr)),
    ];
    if let Some(error) = readers.into_iter().flatten().find_map(Result::err) {
        return Err(error.into());
    }

    let parse = spec.parse;
    let mut run = AgentRun::default();
    let mut emit = |events: Vec<AgentEvent>, run: &mut AgentRun| {
        for event in &events {
            run.observe(event);
            on_event(event);
        }
    };

    let mut streams_open = true;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(PipelineError::Cancelled);
        }
        if streams_open {
            match rx.recv_timeout(POLL_INTERVAL) {
                Ok(Line::Stdout(line)) => emit(parse(Some(&line)), &mut run),
                Ok(Line::Stderr(line)) => emit(vec![AgentEvent::Stderr { line }], &mut run),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => streams_open = false,
            }
        } else {
            thread::sleep(POLL_INTERVAL);
        }
        if let Some(status) = agent.child.try_wait()? {
            break status;
        }
    };
    drop(agent);

    let deadline = Instant::now() + DRAIN_TIMEOUT;
    while streams_open && let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(Line::Stdout(line)) => emit(parse(Some(&line)), &mut run),
            Ok(Line::Stderr(line)) => emit(vec![AgentEvent::Stderr { line }], &mut run),
            Err(_) => streams_open = false,
        }
    }
    emit(parse(None), &mut run);
    Ok((status, run))
}

fn spawn_writer(mut stdin: impl std::io::Write + Send + 'static, input: String) -> std::io::Result<()> {
    thread::Builder::new()
        .name("agent-input".to_owned())
        .spawn(move || {
            _ = stdin.write_all(input.as_bytes());
        })
        .map(drop)
}

fn spawn_reader(stream: impl Read + Send + 'static, tx: Sender<Line>, wrap: fn(String) -> Line) -> std::io::Result<()> {
    thread::Builder::new()
        .name("agent-output".to_owned())
        .spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_owned();
                        if tx.send(wrap(line)).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .map(drop)
}

struct RunningAgent {
    child: Child,
}

impl Drop for RunningAgent {
    fn drop(&mut self) {
        terminate(&mut self.child, KILL_GRACE);
    }
}

#[cfg(unix)]
fn terminate(child: &mut Child, grace: Duration) {
    let group = child.id() as libc::pid_t;
    unsafe {
        libc::killpg(group, libc::SIGTERM);
    }
    let deadline = Instant::now() + grace;
    loop {
        let _ = child.try_wait();
        if unsafe { libc::killpg(group, 0) } != 0 {
            break;
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::killpg(group, libc::SIGKILL);
            }
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminate(child: &mut Child, _grace: Duration) {
    let _ = child.kill();
    let _ = child.wait();
}
