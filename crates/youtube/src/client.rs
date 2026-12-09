use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use ureq::Agent;
use ureq::http::StatusCode;

use crate::config::{API_BASE, UPLOAD_BASE, USERINFO_URL, YoutubeConfig};
use crate::error::{Error, Result};
use crate::http::{self, HttpResponse, bearer};
use crate::oauth::{self, Credentials};
use crate::types::{
    Channel, ChannelResource, Details, DetailsChange, GoogleUser, ListResponse, Privacy, SnippetPart, StatusPart,
    ThumbnailSetResponse, Thumbnails, VideoInfo, VideoResource, Visibility,
};

const REFRESH_MARGIN: Duration = Duration::from_secs(60);
const MAX_THUMBNAIL_BYTES: u64 = 2 * 1024 * 1024;

type RefreshCallback = Box<dyn Fn(&Credentials) + Send + Sync>;

pub struct YoutubeClient {
    config: YoutubeConfig,
    pub(crate) agent: Agent,
    credentials: Mutex<Credentials>,
    on_refresh: RefreshCallback,
}

impl YoutubeClient {
    pub fn new(
        config: YoutubeConfig,
        credentials: Credentials,
        on_refresh: impl Fn(&Credentials) + Send + Sync + 'static,
    ) -> Self {
        Self { config, agent: http::agent(), credentials: Mutex::new(credentials), on_refresh: Box::new(on_refresh) }
    }

    pub fn credentials(&self) -> Credentials {
        self.credentials.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn userinfo(&self) -> Result<GoogleUser> {
        self.get_json(USERINFO_URL, &[])
    }

    pub fn my_channel(&self) -> Result<Channel> {
        let url = format!("{API_BASE}/channels");
        let list: ListResponse<ChannelResource> =
            self.get_json(&url, &[("part", "snippet,statistics"), ("mine", "true")])?;
        list.items.into_iter().next().map(Channel::from).ok_or(Error::NoChannel)
    }

    pub fn get_video(&self, id: &str) -> Result<Option<VideoInfo>> {
        let url = format!("{API_BASE}/videos");
        let list: ListResponse<VideoResource> =
            self.get_json(&url, &[("part", "snippet,status,processingDetails"), ("id", id)])?;
        Ok(list.items.into_iter().next().map(VideoInfo::from))
    }

    pub fn set_thumbnail(&self, video_id: &str, path: &Path) -> Result<String> {
        let content_type = match extension(path).as_deref() {
            Some("png") => "image/png",
            Some("jpg" | "jpeg") => "image/jpeg",
            _ => return Err(Error::InvalidInput("the thumbnail must be a PNG or JPEG file".to_owned())),
        };
        let size = std::fs::metadata(path).map_err(|e| Error::io(format!("reading {}", path.display()), e))?.len();
        if size > MAX_THUMBNAIL_BYTES {
            return Err(Error::InvalidInput("the thumbnail is larger than YouTube’s 2 MB limit".to_owned()));
        }
        let image = std::fs::read(path).map_err(|e| Error::io(format!("reading {}", path.display()), e))?;
        let url = format!("{UPLOAD_BASE}/thumbnails/set");
        let response = self.authorized(|token| {
            self.agent
                .post(&url)
                .query("videoId", video_id)
                .query("uploadType", "media")
                .header("Authorization", bearer(token))
                .header("Content-Type", content_type)
                .send(&image[..])
        })?;
        let set: ThumbnailSetResponse = http::json(response).map_err(|error| match error {
            Error::Api { status: 403, ref reason, .. } if reason == "forbidden" => Error::ThumbnailsNotAllowed,
            error => error,
        })?;
        set.items
            .first()
            .and_then(Thumbnails::best)
            .ok_or_else(|| Error::Protocol("thumbnails.set returned no thumbnail".to_owned()))
    }

    pub fn set_visibility(&self, video_id: &str, visibility: Visibility) -> Result<Option<Visibility>> {
        if let Some(publish_at) = visibility.publish_at {
            if visibility.privacy != Privacy::Private {
                return Err(Error::InvalidInput("a scheduled video must be private until it is published".to_owned()));
            }
            if publish_at <= Utc::now() {
                return Err(Error::InvalidInput("the scheduled publish time is in the past".to_owned()));
            }
        }
        let url = format!("{API_BASE}/videos");
        let list: ListResponse<StatusPart<Map<String, Value>>> =
            self.get_json(&url, &[("part", "status"), ("id", video_id)])?;
        let Some(current) = list.items.into_iter().next() else { return Ok(None) };
        let body = serde_json::to_vec(&json!({"id": video_id, "status": status_update(current.status, visibility)}))?;
        let response = self.authorized(|token| {
            self.agent
                .put(&url)
                .query("part", "status")
                .header("Authorization", bearer(token))
                .header("Content-Type", "application/json; charset=UTF-8")
                .send(&body[..])
        })?;
        let updated: StatusPart<Visibility> = http::json(response)?;
        Ok(Some(updated.status))
    }

    pub fn set_details(&self, video_id: &str, change: &DetailsChange) -> Result<Option<Details>> {
        let url = format!("{API_BASE}/videos");
        let list: ListResponse<SnippetPart<Map<String, Value>>> =
            self.get_json(&url, &[("part", "snippet"), ("id", video_id)])?;
        let Some(current) = list.items.into_iter().next() else { return Ok(None) };
        let current = writable_snippet(current.snippet);
        let snippet = snippet_update(current.clone(), change);
        if snippet == current {
            let unchanged: Details = serde_json::from_value(Value::Object(snippet))?;
            return Ok(Some(unchanged));
        }
        let body = serde_json::to_vec(&json!({"id": video_id, "snippet": snippet}))?;
        let response = self.authorized(|token| {
            self.agent
                .put(&url)
                .query("part", "snippet")
                .header("Authorization", bearer(token))
                .header("Content-Type", "application/json; charset=UTF-8")
                .send(&body[..])
        })?;
        let updated: SnippetPart<Details> = http::json(response)?;
        Ok(Some(updated.snippet))
    }

    pub fn revoke(&self) -> Result<()> {
        oauth::revoke_with(&self.agent, &self.credentials())
    }

    fn get_json<T: DeserializeOwned>(&self, url: &str, query: &[(&str, &str)]) -> Result<T> {
        let response = self.authorized(|token| {
            self.agent.get(url).query_pairs(query.iter().copied()).header("Authorization", bearer(token)).call()
        })?;
        http::json(response)
    }

    pub(crate) fn authorized(
        &self,
        mut send: impl FnMut(&str) -> std::result::Result<HttpResponse, ureq::Error>,
    ) -> Result<HttpResponse> {
        let token = self.access_token(false)?;
        let response = send(&token)?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        let fresh = self.access_token(true)?;
        if fresh == token { Ok(response) } else { Ok(send(&fresh)?) }
    }

    fn access_token(&self, force_refresh: bool) -> Result<String> {
        let mut creds = self.credentials.lock().unwrap_or_else(PoisonError::into_inner);
        if creds.refresh_token.is_some() && (force_refresh || creds.expires_within(REFRESH_MARGIN)) {
            let fresh = oauth::refresh_with(&self.agent, &self.config, &creds)?;
            (self.on_refresh)(&fresh);
            *creds = fresh;
        }
        Ok(creds.access_token.clone())
    }
}

fn status_update(mut status: Map<String, Value>, visibility: Visibility) -> Map<String, Value> {
    for key in ["uploadStatus", "failureReason", "rejectionReason", "madeForKids"] {
        status.remove(key);
    }
    status.insert("privacyStatus".to_owned(), visibility.privacy.as_str().into());
    match visibility.publish_at {
        Some(at) => status.insert("publishAt".to_owned(), at.to_rfc3339_opts(SecondsFormat::Secs, true).into()),
        None => status.remove("publishAt"),
    };
    status
}

fn writable_snippet(mut snippet: Map<String, Value>) -> Map<String, Value> {
    for key in ["publishedAt", "channelId", "channelTitle", "thumbnails", "liveBroadcastContent", "localized"] {
        snippet.remove(key);
    }
    snippet
}

fn snippet_update(mut snippet: Map<String, Value>, change: &DetailsChange) -> Map<String, Value> {
    if let Some(title) = &change.title {
        snippet.insert("title".to_owned(), title.as_str().into());
    }
    if let Some(description) = &change.description {
        snippet.insert("description".to_owned(), description.as_str().into());
    }
    match &change.tags {
        Some(tags) if tags.is_empty() => snippet.remove("tags"),
        Some(tags) => snippet.insert("tags".to_owned(), tags.clone().into()),
        None => None,
    };
    if let Some(category_id) = &change.category_id {
        snippet.insert("categoryId".to_owned(), category_id.as_str().into());
    }
    snippet
}

pub(crate) fn extension(path: &Path) -> Option<String> {
    path.extension().and_then(|ext| ext.to_str()).map(str::to_ascii_lowercase)
}
