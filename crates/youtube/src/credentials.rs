use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::oauth::Credentials;
use crate::types::{Channel, GoogleUser};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub email: String,
    pub name: Option<String>,
    pub picture: Option<String>,
    pub channel_id: Option<String>,
    pub channel_title: Option<String>,
    pub channel_handle: Option<String>,
    pub channel_thumbnail: Option<String>,
    pub subscriber_count: Option<u64>,
    pub video_count: Option<u64>,
}

impl Account {
    pub fn new(user: &GoogleUser, channel: Option<&Channel>) -> Self {
        Self {
            email: user.email.clone(),
            name: user.name.clone(),
            picture: user.picture.clone(),
            channel_id: channel.map(|c| c.id.clone()),
            channel_title: channel.map(|c| c.title.clone()),
            channel_handle: channel.and_then(|c| c.custom_url.clone()),
            channel_thumbnail: channel.and_then(|c| c.thumbnail_url.clone()),
            subscriber_count: channel.and_then(|c| c.subscriber_count),
            video_count: channel.map(|c| c.video_count),
        }
    }

    pub fn key(&self) -> &str {
        self.channel_id.as_deref().unwrap_or(&self.email)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedLogin {
    pub credentials: Credentials,
    pub account: Option<Account>,
}

#[derive(Clone, Debug)]
pub struct CredentialStore {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl CredentialStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into(), lock: Arc::default() }
    }

    pub fn load(&self) -> Result<Option<SavedLogin>> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::io(format!("reading {}", self.path.display()), e)),
        }
    }

    pub fn save(&self, login: &SavedLogin) -> Result<()> {
        let _guard = self.locked();
        self.write(login)
    }

    pub fn save_credentials(&self, credentials: &Credentials) -> Result<()> {
        let _guard = self.locked();
        let account = self.load()?.and_then(|login| login.account);
        self.write(&SavedLogin { credentials: credentials.clone(), account })
    }

    pub fn clear(&self) -> Result<()> {
        let _guard = self.locked();
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                Err(Error::io(format!("removing {}", self.path.display()), e))
            }
            _ => Ok(()),
        }
    }

    fn locked(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self, login: &SavedLogin) -> Result<()> {
        let json = serde_json::to_vec_pretty(login)?;
        write_private(&self.path, &json).map_err(|e| Error::io(format!("writing {}", self.path.display()), e))
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(bytes)?;
    fs::rename(&temp, path)
}
