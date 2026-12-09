//! Resumable YouTube video uploads.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;
use ureq::SendBody;
use url::Url;

use crate::client::{YoutubeClient, extension};
use crate::config::UPLOAD_BASE;
use crate::error::{Error, Result, RetryCause, api_error};
use crate::http::{self, HttpResponse, bearer, body_text};
use crate::types::{Privacy, UploadStatus, VideoResource, watch_url};

const CHUNK_SIZE: u64 = 8 * 1024 * 1024;
const PROGRESS_STEP: usize = 256 * 1024;
const MIN_UPLOAD_SPEED: u64 = 32 * 1024;
const MAX_RETRIES: u32 = 5;
const INITIAL_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(32);
const CANCEL_POLL: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct VideoMetadata {
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub category_id: String,
    pub privacy: Privacy,
    pub publish_at: Option<DateTime<Utc>>,
    pub made_for_kids: bool,
}

impl VideoMetadata {
    fn resource(&self) -> VideoInsert<'_> {
        VideoInsert {
            snippet: SnippetInsert {
                title: &self.title,
                description: &self.description,
                tags: &self.tags,
                category_id: Some(self.category_id.as_str()).filter(|id| !id.is_empty()),
            },
            status: StatusInsert {
                privacy_status: self.privacy,
                publish_at: self.publish_at,
                self_declared_made_for_kids: self.made_for_kids,
            },
        }
    }
}

#[derive(Serialize)]
struct VideoInsert<'a> {
    snippet: SnippetInsert<'a>,
    status: StatusInsert,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnippetInsert<'a> {
    title: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    tags: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    category_id: Option<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusInsert {
    privacy_status: Privacy,
    #[serde(skip_serializing_if = "Option::is_none")]
    publish_at: Option<DateTime<Utc>>,
    self_declared_made_for_kids: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadProgress {
    Started { session_url: String },
    Bytes { sent: u64, total: u64 },
    Retrying { attempt: u32, max_retries: u32, wait: Duration, cause: RetryCause },
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadedVideo {
    pub id: String,
    pub url: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub category_id: String,
    pub privacy: Privacy,
    pub publish_at: Option<DateTime<Utc>>,
    pub upload_status: UploadStatus,
}

enum Step {
    Offset(u64),
    Done(UploadedVideo),
}

impl YoutubeClient {
    pub fn upload_video(
        &self,
        path: &Path,
        metadata: &VideoMetadata,
        progress: &mut dyn FnMut(UploadProgress),
        cancel: &AtomicBool,
    ) -> Result<UploadedVideo> {
        let mut file = VideoFile::open(path)?;
        let session_url = self.start_session(metadata, &file, progress, cancel)?;
        progress(UploadProgress::Started { session_url: session_url.clone() });
        self.transfer(&session_url, &mut file, Some(0), progress, cancel)
    }

    pub fn resume_upload(
        &self,
        session_url: &str,
        path: &Path,
        progress: &mut dyn FnMut(UploadProgress),
        cancel: &AtomicBool,
    ) -> Result<UploadedVideo> {
        check_session_origin(session_url)?;
        let mut file = VideoFile::open(path)?;
        progress(UploadProgress::Started { session_url: session_url.to_owned() });
        self.transfer(session_url, &mut file, None, progress, cancel)
    }

    fn start_session(
        &self,
        metadata: &VideoMetadata,
        file: &VideoFile,
        progress: &mut dyn FnMut(UploadProgress),
        cancel: &AtomicBool,
    ) -> Result<String> {
        let url = format!("{UPLOAD_BASE}/videos");
        let body = serde_json::to_vec(&metadata.resource())?;
        let mut failures = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled { session_url: None });
            }
            let result = self
                .authorized(|token| {
                    self.agent
                        .post(&url)
                        .query("uploadType", "resumable")
                        .query("part", "snippet,status")
                        .header("Authorization", bearer(token))
                        .header("Content-Type", "application/json; charset=UTF-8")
                        .header("X-Upload-Content-Length", file.len.to_string())
                        .header("X-Upload-Content-Type", file.content_type)
                        .send(&body[..])
                })
                .and_then(session_location);
            match result {
                Err(error) if error.is_transient() && failures < MAX_RETRIES => {
                    retry_wait(failures, error.retry_cause(), progress, cancel, None)?;
                    failures += 1;
                }
                result => return result,
            }
        }
    }

    fn transfer(
        &self,
        session_url: &str,
        file: &mut VideoFile,
        mut offset: Option<u64>,
        progress: &mut dyn FnMut(UploadProgress),
        cancel: &AtomicBool,
    ) -> Result<UploadedVideo> {
        let total = file.len;
        let mut failures = 0;
        let mut confirmed = offset.unwrap_or(0);
        let mut chunk = Vec::new();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(cancelled(session_url));
            }
            let step = match offset {
                None => self.query_session(session_url, total),
                Some(start) => {
                    progress(UploadProgress::Bytes { sent: start, total });
                    file.read_chunk(start, CHUNK_SIZE.min(total - start), &mut chunk)?;
                    self.put_chunk(session_url, &chunk, start, total, progress, cancel)
                }
            };
            match step {
                Ok(Step::Done(video)) => {
                    progress(UploadProgress::Bytes { sent: total, total });
                    progress(UploadProgress::Finished);
                    return Ok(video);
                }
                Ok(Step::Offset(next)) => {
                    if next >= total {
                        return Err(Error::Protocol(format!(
                            "the upload server holds {next} of {total} bytes but did not finish"
                        )));
                    }
                    if next > confirmed {
                        failures = 0;
                    } else if offset.is_some() {
                        if failures >= MAX_RETRIES {
                            return Err(Error::Protocol(format!(
                                "the upload server keeps rejecting data at byte {next}"
                            )));
                        }
                        progress(UploadProgress::Bytes { sent: next, total });
                        retry_wait(failures, RetryCause::Server, progress, cancel, Some(session_url))?;
                        failures += 1;
                    }
                    confirmed = next;
                    offset = Some(next);
                }
                Err(_) if cancel.load(Ordering::Relaxed) => return Err(cancelled(session_url)),
                Err(error) if error.is_transient() && failures < MAX_RETRIES => {
                    progress(UploadProgress::Bytes { sent: confirmed, total });
                    retry_wait(failures, error.retry_cause(), progress, cancel, Some(session_url))?;
                    failures += 1;
                    offset = None;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn put_chunk(
        &self,
        session_url: &str,
        chunk: &[u8],
        start: u64,
        total: u64,
        progress: &mut dyn FnMut(UploadProgress),
        cancel: &AtomicBool,
    ) -> Result<Step> {
        let range = format!("bytes {start}-{}/{total}", start + chunk.len() as u64 - 1);
        let timeout = Duration::from_secs(30 + chunk.len() as u64 / MIN_UPLOAD_SPEED);
        let response = self.authorized(|token| {
            let mut body =
                ProgressReader { chunk, position: 0, reported: 0, start, total, progress: &mut *progress, cancel };
            self.agent
                .put(session_url)
                .config()
                .timeout_send_body(Some(timeout))
                .build()
                .header("Authorization", bearer(token))
                .header("Content-Length", chunk.len().to_string())
                .header("Content-Range", &range)
                .send(SendBody::from_reader(&mut body))
        })?;
        upload_step(response)
    }

    fn query_session(&self, session_url: &str, total: u64) -> Result<Step> {
        let range = format!("bytes */{total}");
        let response = self.authorized(|token| {
            self.agent
                .put(session_url)
                .header("Authorization", bearer(token))
                .header("Content-Length", "0")
                .header("Content-Range", &range)
                .send_empty()
        })?;
        upload_step(response)
    }
}

fn check_session_origin(session_url: &str) -> Result<()> {
    let origin = |url: &str| Url::parse(url).map(|u| u.origin());
    match (origin(session_url), origin(UPLOAD_BASE)) {
        (Ok(session), Ok(server)) if session == server => Ok(()),
        _ => Err(Error::InvalidInput(format!("{session_url} is not a YouTube upload session"))),
    }
}

fn session_location(mut response: HttpResponse) -> Result<String> {
    let status = response.status().as_u16();
    if !response.status().is_success() {
        return Err(api_error(status, &body_text(&mut response)));
    }
    let location = response
        .headers()
        .get("Location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| Error::Protocol("upload session response has no Location header".to_owned()))?;
    let base = Url::parse(UPLOAD_BASE).expect("valid UPLOAD_BASE");
    base.join(location)
        .map(String::from)
        .map_err(|e| Error::Protocol(format!("invalid upload session URL {location}: {e}")))
}

fn retry_wait(
    failures: u32,
    cause: RetryCause,
    progress: &mut dyn FnMut(UploadProgress),
    cancel: &AtomicBool,
    session_url: Option<&str>,
) -> Result<()> {
    let wait = INITIAL_BACKOFF.saturating_mul(2u32.saturating_pow(failures)).min(MAX_BACKOFF);
    progress(UploadProgress::Retrying { attempt: failures + 1, max_retries: MAX_RETRIES, wait, cause });
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled { session_url: session_url.map(str::to_owned) });
        }
        thread::sleep(CANCEL_POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
    Ok(())
}

fn cancelled(session_url: &str) -> Error {
    Error::Cancelled { session_url: Some(session_url.to_owned()) }
}

fn upload_step(mut response: HttpResponse) -> Result<Step> {
    match response.status().as_u16() {
        308 => {
            let range = response.headers().get("Range").and_then(|v| v.to_str().ok());
            Ok(Step::Offset(persisted_bytes(range)?))
        }
        200 | 201 => {
            let video: VideoResource = http::json(response)?;
            let snippet = video.snippet.ok_or_else(|| Error::Protocol("uploaded video has no snippet".to_owned()))?;
            let status = video.status.ok_or_else(|| Error::Protocol("uploaded video has no status".to_owned()))?;
            Ok(Step::Done(UploadedVideo {
                url: watch_url(&video.id),
                id: video.id,
                channel_id: snippet.channel_id,
                title: snippet.title,
                description: snippet.description,
                tags: snippet.tags,
                category_id: snippet.category_id,
                privacy: status.privacy_status,
                publish_at: status.publish_at,
                upload_status: status.upload_status,
            }))
        }
        404 | 410 => Err(Error::SessionExpired),
        status => Err(api_error(status, &body_text(&mut response))),
    }
}

fn persisted_bytes(range: Option<&str>) -> Result<u64> {
    let Some(range) = range else { return Ok(0) };
    range
        .trim()
        .strip_prefix("bytes=")
        .unwrap_or(range)
        .strip_prefix("0-")
        .and_then(|end| end.parse::<u64>().ok())
        .map(|end| end + 1)
        .ok_or_else(|| Error::Protocol(format!("unexpected Range header from upload server: {range}")))
}

fn video_content_type(path: &Path) -> &'static str {
    match extension(path).as_deref() {
        Some("mp4") => "video/mp4",
        Some("m4v") => "video/x-m4v",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        _ => "application/octet-stream",
    }
}

struct VideoFile {
    file: File,
    len: u64,
    content_type: &'static str,
    path: String,
}

impl VideoFile {
    fn open(path: &Path) -> Result<Self> {
        let display = path.display().to_string();
        let file = File::open(path).map_err(|e| Error::io(format!("opening {display}"), e))?;
        let len = file.metadata().map_err(|e| Error::io(format!("reading {display}"), e))?.len();
        if len == 0 {
            return Err(Error::InvalidInput(format!("{display} is empty")));
        }
        Ok(Self { file, len, content_type: video_content_type(path), path: display })
    }

    fn read_chunk(&mut self, start: u64, len: u64, buffer: &mut Vec<u8>) -> Result<()> {
        let len =
            usize::try_from(len).map_err(|_| Error::InvalidInput("chunk size does not fit in memory".to_owned()))?;
        buffer.resize(len, 0);
        self.file
            .seek(SeekFrom::Start(start))
            .and_then(|_| self.file.read_exact(buffer))
            .map_err(|e| Error::io(format!("reading {}", self.path), e))
    }
}

struct ProgressReader<'a> {
    chunk: &'a [u8],
    position: usize,
    reported: usize,
    start: u64,
    total: u64,
    progress: &'a mut dyn FnMut(UploadProgress),
    cancel: &'a AtomicBool,
}

impl Read for ProgressReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("upload cancelled"));
        }
        let n = buf.len().min(self.chunk.len() - self.position);
        buf[..n].copy_from_slice(&self.chunk[self.position..self.position + n]);
        self.position += n;
        if self.position - self.reported >= PROGRESS_STEP || (n > 0 && self.position == self.chunk.len()) {
            self.reported = self.position;
            (self.progress)(UploadProgress::Bytes { sent: self.start + self.position as u64, total: self.total });
        }
        Ok(n)
    }
}
