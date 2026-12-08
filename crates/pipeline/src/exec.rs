//! Small helpers for locating and running external tools.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(20);

pub(crate) fn find_executable(program: &Path, path_var: Option<&OsStr>) -> Option<PathBuf> {
    rushes_edit::find_tool_in(program, path_var)
}

pub(crate) fn run_captured<I, S>(program: &Path, args: I, env: &[(String, String)], timeout: Duration) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_captured_checked(program, args, env, timeout).ok()
}

pub(crate) fn run_captured_checked<I, S>(
    program: &Path,
    args: I,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<String, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_captured_streams(program, args, env, timeout, 4096).map(|(stdout, _)| stdout)
}

pub(crate) fn run_captured_combined<I, S>(
    program: &Path,
    args: I,
    env: &[(String, String)],
    timeout: Duration,
) -> Result<String, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_captured_streams(program, args, env, timeout, 65_536).map(|(stdout, stderr)| match (stdout.is_empty(), stderr.is_empty()) {
        (true, _) => stderr,
        (_, true) => stdout,
        _ => format!("{stdout}\n{stderr}"),
    })
}

fn run_captured_streams<I, S>(
    program: &Path,
    args: I,
    env: &[(String, String)],
    timeout: Duration,
    stderr_limit: u64,
) -> Result<(String, String), String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let stdout = capture_stream(child.stdout.take().expect("piped stdout"), u64::MAX);
    let stderr = capture_stream(child.stderr.take().expect("piped stderr"), stderr_limit);
    let deadline = Instant::now() + timeout;
    let timed_out = || format!("timed out after {} seconds", timeout.as_secs());
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(POLL_INTERVAL),
            result => {
                stop_capture(&mut child);
                return Err(result.err().map_or_else(timed_out, |e| e.to_string()));
            }
        }
    };
    let receive = |stream: mpsc::Receiver<std::io::Result<Vec<u8>>>| {
        stream
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| timed_out())?
            .map_err(|e| e.to_string())
    };
    let (stdout, stderr) = receive(stdout)
        .and_then(|out| receive(stderr).map(|err| (out, err)))
        .inspect_err(|_| stop_capture(&mut child))?;
    if status.success() {
        Ok((String::from_utf8_lossy(&stdout).into_owned(), String::from_utf8_lossy(&stderr).into_owned()))
    } else {
        let stderr = String::from_utf8_lossy(&stderr);
        let detail: String =
            stderr.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().chars().take(500).collect();
        Err(if detail.is_empty() { status.to_string() } else { format!("{status}: {detail}") })
    }
}

fn capture_stream(mut stream: impl Read + Send + 'static, limit: u64) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let result = stream
            .by_ref()
            .take(limit)
            .read_to_end(&mut buf)
            .and_then(|_| std::io::copy(&mut stream, &mut std::io::sink()).map(|_| buf));
        _ = tx.send(result);
    });
    rx
}

fn stop_capture(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    _ = child.kill();
    _ = child.wait();
}
