//! Normalisation of paths, links, titles and numbers typed by the creator.

use std::path::{Path, PathBuf};

const ALLOWED_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathInputError {
    #[error("Enter a folder path.")]
    Empty,
    #[error("Use a full path, like ~/Videos/Rushes or /home/you/Videos.")]
    Relative,
    #[error("Couldn’t find your home folder to expand “~”. Type the full path instead.")]
    NoHome,
}

/// Turns a typed path into an absolute one: trims whitespace, strips matching
/// quotes, expands leading `~` / `~/`, and rejects empty or relative paths.
pub fn expand_user_path(input: &str) -> Result<PathBuf, PathInputError> {
    let mut input = input.trim();
    if let Some(unquoted) = ['"', '\''].into_iter().find_map(|q| input.strip_prefix(q)?.strip_suffix(q)) {
        input = unquoted.trim();
    }
    if input.is_empty() {
        return Err(PathInputError::Empty);
    }
    let path = if input == "~" {
        dirs::home_dir().ok_or(PathInputError::NoHome)?
    } else if let Some(rest) = input.strip_prefix("~/").or_else(|| input.strip_prefix("~\\")) {
        dirs::home_dir().ok_or(PathInputError::NoHome)?.join(rest)
    } else {
        PathBuf::from(input)
    };
    if path.is_absolute() { Ok(path) } else { Err(PathInputError::Relative) }
}

/// Shortens a path under the home directory to `~/…` for display.
pub fn display_user_path(path: &Path) -> String {
    let Some(home) = dirs::home_dir() else { return path.display().to_string() };
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Normalises a link before it is opened: adds `https://` to bare domains and
/// rejects anything outside http(s) / mailto.
pub fn normalize_link(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() || input.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = input.split_once(':') {
        let is_scheme = !scheme.is_empty()
            && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        let looks_like_port = rest.chars().next().is_some_and(|c| c.is_ascii_digit());
        if is_scheme && !looks_like_port {
            let scheme = scheme.to_ascii_lowercase();
            return ALLOWED_SCHEMES.contains(&scheme.as_str()).then(|| input.to_string());
        }
    }
    if input.starts_with("//") {
        return Some(format!("https:{input}"));
    }
    let host = input.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h).split(':').next().unwrap_or_default();
    let is_host = host == "localhost"
        || (host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-')));
    is_host.then(|| format!("https://{input}"))
}

/// Normalises a video title to a single trimmed line, or `None` if blank.
pub fn normalize_title(input: &str) -> Option<String> {
    let title = input.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then_some(title)
}

/// Parses a finite number typed into a Number property (allows grouping commas).
pub fn parse_number(input: &str) -> Option<f64> {
    let cleaned = input.trim().replace(',', "");
    if cleaned.is_empty() {
        return None;
    }
    cleaned.parse::<f64>().ok().filter(|n| n.is_finite())
}
