//! Locating and running ffmpeg and ffprobe.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{EditError, Result};

const ERROR_TAIL_CHARS: usize = 1500;

pub(crate) fn ffmpeg() -> Result<PathBuf> {
    find("ffmpeg").ok_or(EditError::ToolMissing("ffmpeg"))
}

pub(crate) fn ffprobe() -> Result<PathBuf> {
    find("ffprobe").ok_or(EditError::ToolMissing("ffprobe"))
}

pub fn find(name: &str) -> Option<PathBuf> {
    find_in(name, std::env::var_os("PATH").as_deref())
}

/// Locates `program` (either a path containing a separator or a name on `path_var`).
pub fn find_in(program: impl AsRef<Path>, path_var: Option<&OsStr>) -> Option<PathBuf> {
    let candidate = program.as_ref();
    if candidate.components().count() > 1 || candidate.is_absolute() {
        let abs = std::path::absolute(candidate).ok()?;
        return resolve_executable(&abs);
    }
    let path_var = path_var?;
    std::env::split_paths(path_var)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| resolve_executable(&dir.join(candidate)))
}

#[cfg(unix)]
fn resolve_executable(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).then(|| path.to_owned())
}

#[cfg(not(unix))]
fn resolve_executable(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_owned());
    }
    let exe = path.with_extension("exe");
    exe.is_file().then_some(exe)
}

pub(crate) fn run<I, S>(program: &Path, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Ok(run_in(program, args, None)?.0)
}

pub(crate) fn run_with_stderr<I, S>(program: &Path, args: I) -> Result<(Vec<u8>, String)>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    run_in(program, args, None)
}

pub(crate) fn run_in<I, S>(program: &Path, args: I, cwd: Option<&Path>) -> Result<(Vec<u8>, String)>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let output = cmd.output()?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        let name = program.file_name().map_or_else(|| program.display().to_string(), |n| n.to_string_lossy().into_owned());
        let trimmed = stderr.trim();
        let start = trimmed.char_indices().rev().nth(ERROR_TAIL_CHARS).map_or(0, |(i, _)| i);
        return Err(EditError::ToolFailed { program: name, detail: trimmed[start..].to_owned() });
    }
    Ok((output.stdout, stderr))
}

pub(crate) fn secs(value: f64) -> String {
    format!("{:.6}", value.max(0.0))
}
