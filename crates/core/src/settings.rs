//! Typed application settings and data locations.

use std::fmt;
use std::path::{Path, PathBuf};

use chrono::Weekday;
use serde::{Deserialize, Serialize};

use crate::media;

pub const DATA_DIR_ENV: &str = "RUSHES_DATA_DIR";
pub const DATABASE_FILE: &str = "rushes.db";
pub const LEGACY_DATABASE_FILE: &str = "videocrm.db";
pub const ELEVENLABS_KEY_FILE: &str = "elevenlabs-key";

pub const DEFAULT_AGENT_COMMAND: &str = "claude";
pub const DEFAULT_CODEX_COMMAND: &str = "codex";
pub const DEFAULT_ANTIGRAVITY_COMMAND: &str = "agy";

/// `$RUSHES_DATA_DIR` when set and non-empty, otherwise `<platform data dir>/rushes`.
pub fn data_dir() -> PathBuf {
    match std::env::var_os(DATA_DIR_ENV) {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("rushes"),
    }
}

/// Pre-rename VideoCRM data directory, or `None` when `$RUSHES_DATA_DIR` overrides it.
pub fn legacy_data_dir() -> Option<PathBuf> {
    match std::env::var_os(DATA_DIR_ENV) {
        Some(dir) if !dir.is_empty() => None,
        _ => Some(dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("videocrm")),
    }
}

pub fn database_path() -> PathBuf {
    data_dir().join(DATABASE_FILE)
}

pub fn read_elevenlabs_key(data_dir: &Path) -> Option<String> {
    let key = std::fs::read_to_string(data_dir.join(ELEVENLABS_KEY_FILE)).ok()?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

pub fn write_elevenlabs_key(data_dir: &Path, key: &str) -> std::io::Result<()> {
    let path = data_dir.join(ELEVENLABS_KEY_FILE);
    let key = key.trim();
    if key.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(data_dir)?;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(&tmp)?, key.as_bytes())?;
    std::fs::rename(&tmp, &path)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppSettings {
    pub media_root: Option<PathBuf>,
    pub youtube: YoutubeSettings,
    pub pipeline: PipelineSettings,
    pub onboarding_completed: bool,
    pub theme: ThemeMode,
    pub week_start: WeekStart,
    pub updates: UpdateSettings,
    pub properties_collapsed: bool,
}

impl AppSettings {
    pub fn resolved_media_root(&self) -> PathBuf {
        self.media_root.clone().unwrap_or_else(media::default_media_root)
    }
}

/// Google OAuth Desktop app credentials configured by the creator.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct YoutubeSettings {
    pub client_id: String,
    pub client_secret: String,
}

impl fmt::Debug for YoutubeSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("YoutubeSettings")
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentHarness {
    #[default]
    Claude,
    Codex,
    #[serde(alias = "gemini")]
    Antigravity,
}

impl AgentHarness {
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity CLI",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineSettings {
    pub agent_harness: AgentHarness,
    pub agent_command: String,
    pub model: Option<String>,
    pub codex_model: Option<String>,
    pub antigravity_model: Option<String>,
    pub extra_instructions: String,
    pub auto_approve: bool,
    pub default_preferences: EditPreferences,
    pub codex_command: String,
    pub antigravity_command: String,
}

impl Default for PipelineSettings {
    fn default() -> Self {
        Self {
            agent_harness: AgentHarness::default(),
            agent_command: DEFAULT_AGENT_COMMAND.to_string(),
            model: None,
            codex_model: None,
            antigravity_model: None,
            extra_instructions: String::new(),
            auto_approve: false,
            default_preferences: EditPreferences::default(),
            codex_command: DEFAULT_CODEX_COMMAND.to_string(),
            antigravity_command: DEFAULT_ANTIGRAVITY_COMMAND.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditPreferences {
    pub remove_fillers: bool,
    pub subtitles: bool,
    pub color_grade: String,
    pub target_length: String,
}

impl Default for EditPreferences {
    fn default() -> Self {
        Self { remove_fillers: true, subtitles: false, color_grade: "none".to_string(), target_length: String::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub automatic: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self { automatic: true }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
            ThemeMode::System => "System",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WeekStart {
    #[default]
    Sunday,
    Monday,
}

impl WeekStart {
    pub const ALL: [WeekStart; 2] = [WeekStart::Sunday, WeekStart::Monday];

    pub fn label(self) -> &'static str {
        match self {
            WeekStart::Sunday => "Sunday",
            WeekStart::Monday => "Monday",
        }
    }

    pub fn weekday(self) -> Weekday {
        match self {
            WeekStart::Sunday => Weekday::Sun,
            WeekStart::Monday => Weekday::Mon,
        }
    }
}
