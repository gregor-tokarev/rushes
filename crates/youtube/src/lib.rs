//! Google sign-in and YouTube Data API v3 client for Rushes.

mod client;
mod config;
mod credentials;
mod error;
mod http;
mod oauth;
mod types;
mod upload;

pub use client::YoutubeClient;
pub use config::{MANAGE_SCOPE, YoutubeConfig};
pub use credentials::{Account, CredentialStore, SavedLogin};
pub use error::{Error, Result, RetryCause};
pub use oauth::{Credentials, PendingAuthorization, begin_authorization};
pub use types::{
    Channel, Details, DetailsChange, GoogleUser, Privacy, ProcessingStatus, UploadStatus, VideoInfo, Visibility,
    watch_url,
};
pub use upload::{UploadProgress, UploadedVideo, VideoMetadata};
