//! Appends common tool install folders to `PATH` when launched from a desktop launcher.

use std::path::PathBuf;

const SYSTEM_TOOL_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/opt/homebrew/sbin",
    "/usr/local/bin",
    "/opt/local/bin",
    "/home/linuxbrew/.linuxbrew/bin",
    "/snap/bin",
];

const HOME_TOOL_DIRS: &[&str] = &[".local/bin", ".claude/local", ".npm-global/bin", ".cargo/bin", "bin"];
const DEFAULT_PATH: &[&str] = &["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

pub fn extend_tool_path() {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from);
    let current = std::env::var_os("PATH");
    let mut dirs: Vec<PathBuf> = match &current {
        Some(path) => std::env::split_paths(path).collect(),
        None => DEFAULT_PATH.iter().map(PathBuf::from).collect(),
    };
    let known = dirs.len();
    let candidates = SYSTEM_TOOL_DIRS
        .iter()
        .map(PathBuf::from)
        .chain(home.iter().flat_map(|h| HOME_TOOL_DIRS.iter().map(move |d| h.join(d))));
    for dir in candidates {
        if !dirs.contains(&dir) && dir.is_dir() {
            dirs.push(dir);
        }
    }
    if (dirs.len() > known || current.is_none())
        && let Ok(path) = std::env::join_paths(dirs)
    {
        unsafe { std::env::set_var("PATH", path) };
    }
}
