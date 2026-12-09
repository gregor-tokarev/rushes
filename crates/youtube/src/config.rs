use std::fmt;

use serde::{Deserialize, Serialize};

pub const MANAGE_SCOPE: &str = "https://www.googleapis.com/auth/youtube.force-ssl";

pub(crate) const SCOPES: [&str; 6] = [
    "openid",
    "email",
    "profile",
    "https://www.googleapis.com/auth/youtube.upload",
    "https://www.googleapis.com/auth/youtube.readonly",
    MANAGE_SCOPE,
];

pub(crate) const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub(crate) const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub(crate) const USERINFO_URL: &str = "https://openidconnect.googleapis.com/v1/userinfo";
pub(crate) const REVOKE_URL: &str = "https://oauth2.googleapis.com/revoke";
pub(crate) const API_BASE: &str = "https://www.googleapis.com/youtube/v3";
pub(crate) const UPLOAD_BASE: &str = "https://www.googleapis.com/upload/youtube/v3";

/// Google Desktop OAuth client credentials.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YoutubeConfig {
    pub client_id: String,
    pub client_secret: Option<String>,
}

impl YoutubeConfig {
    pub fn google(client_id: impl Into<String>, client_secret: Option<String>) -> Self {
        Self { client_id: client_id.into(), client_secret: client_secret.filter(|s| !s.is_empty()) }
    }
}

impl fmt::Debug for YoutubeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("YoutubeConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}
