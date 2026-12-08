//! Data returned by the client and YouTube Data API wire types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Privacy {
    #[default]
    Private,
    Unlisted,
    Public,
}

impl Privacy {
    pub fn as_str(self) -> &'static str {
        match self {
            Privacy::Private => "private",
            Privacy::Unlisted => "unlisted",
            Privacy::Public => "public",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UploadStatus {
    Uploaded,
    Processed,
    Failed,
    Rejected,
    Deleted,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessingStatus {
    Processing,
    Succeeded,
    Failed,
    Terminated,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoogleUser {
    pub sub: String,
    pub email: String,
    pub name: Option<String>,
    pub picture: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub title: String,
    pub custom_url: Option<String>,
    pub thumbnail_url: Option<String>,
    pub subscriber_count: Option<u64>,
    pub video_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub category_id: String,
    pub privacy: Privacy,
    pub publish_at: Option<DateTime<Utc>>,
    pub upload_status: UploadStatus,
    pub processing_status: Option<ProcessingStatus>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub category_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DetailsChange {
    pub title: Option<String>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    pub category_id: Option<String>,
}

impl DetailsChange {
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.description.is_none() && self.tags.is_none() && self.category_id.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Visibility {
    #[serde(rename = "privacyStatus")]
    pub privacy: Privacy,
    pub publish_at: Option<DateTime<Utc>>,
}

pub fn watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

#[derive(Deserialize)]
pub(crate) struct ListResponse<T> {
    #[serde(default = "Vec::new")]
    pub items: Vec<T>,
}

#[derive(Default, Deserialize)]
pub(crate) struct Thumbnails {
    default: Option<Thumbnail>,
    medium: Option<Thumbnail>,
    high: Option<Thumbnail>,
    standard: Option<Thumbnail>,
    maxres: Option<Thumbnail>,
}

#[derive(Deserialize)]
struct Thumbnail {
    url: String,
}

impl Thumbnails {
    pub fn best(&self) -> Option<String> {
        [&self.maxres, &self.standard, &self.high, &self.medium, &self.default]
            .into_iter()
            .flatten()
            .next()
            .map(|t| t.url.clone())
    }
}

#[derive(Deserialize)]
pub(crate) struct ChannelResource {
    id: String,
    snippet: Option<ChannelSnippet>,
    statistics: Option<ChannelStatistics>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelSnippet {
    title: String,
    custom_url: Option<String>,
    #[serde(default)]
    thumbnails: Thumbnails,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChannelStatistics {
    subscriber_count: Option<String>,
    #[serde(default)]
    hidden_subscriber_count: bool,
    video_count: Option<String>,
}

impl From<ChannelResource> for Channel {
    fn from(resource: ChannelResource) -> Self {
        let count = |v: Option<&String>| v.and_then(|s| s.parse::<u64>().ok());
        Channel {
            id: resource.id,
            title: resource.snippet.as_ref().map(|s| s.title.clone()).unwrap_or_default(),
            custom_url: resource.snippet.as_ref().and_then(|s| s.custom_url.clone()),
            thumbnail_url: resource.snippet.as_ref().and_then(|s| s.thumbnails.best()),
            subscriber_count: resource
                .statistics
                .as_ref()
                .filter(|s| !s.hidden_subscriber_count)
                .and_then(|s| count(s.subscriber_count.as_ref())),
            video_count: resource.statistics.as_ref().and_then(|s| count(s.video_count.as_ref())).unwrap_or(0),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoResource {
    pub id: String,
    pub snippet: Option<VideoSnippet>,
    pub status: Option<VideoStatus>,
    processing_details: Option<ProcessingDetails>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoSnippet {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub category_id: String,
    pub channel_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoStatus {
    pub upload_status: UploadStatus,
    pub privacy_status: Privacy,
    pub publish_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProcessingDetails {
    processing_status: ProcessingStatus,
}

impl From<VideoResource> for VideoInfo {
    fn from(resource: VideoResource) -> Self {
        VideoInfo {
            id: resource.id,
            title: resource.snippet.as_ref().map(|s| s.title.clone()).unwrap_or_default(),
            description: resource.snippet.as_ref().map(|s| s.description.clone()).unwrap_or_default(),
            tags: resource.snippet.as_ref().map(|s| s.tags.clone()).unwrap_or_default(),
            category_id: resource.snippet.as_ref().map(|s| s.category_id.clone()).unwrap_or_default(),
            privacy: resource.status.as_ref().map(|s| s.privacy_status).unwrap_or_default(),
            publish_at: resource.status.as_ref().and_then(|s| s.publish_at),
            upload_status: resource.status.as_ref().map_or(UploadStatus::Unknown, |s| s.upload_status),
            processing_status: resource.processing_details.map(|d| d.processing_status),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct StatusPart<T> {
    pub status: T,
}

#[derive(Deserialize)]
pub(crate) struct SnippetPart<T> {
    pub snippet: T,
}

#[derive(Deserialize)]
pub(crate) struct ThumbnailSetResponse {
    #[serde(default)]
    pub items: Vec<Thumbnails>,
}
