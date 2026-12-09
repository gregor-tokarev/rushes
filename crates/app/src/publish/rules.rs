//! YouTube's limits on upload metadata, checked before any quota is spent.

use std::fmt;

use chrono::{DateTime, Utc};
use rushes_core::{Privacy, Video};
use rushes_pipeline::VideoDetails;
use rushes_youtube::{Details, VideoMetadata};

use crate::ui::group_thousands;

pub const TITLE_MAX_CHARS: usize = 100;
pub const DESCRIPTION_MAX_BYTES: usize = 5000;
pub const TAGS_MAX_CHARS: usize = 500;
pub const THUMBNAIL_MAX_BYTES: u64 = 2 * 1024 * 1024;
pub const DEFAULT_CATEGORY: &str = "22";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Category {
    pub id: &'static str,
    pub label: &'static str,
}

pub const CATEGORIES: [Category; 15] = [
    Category { id: "1", label: "Film & Animation" },
    Category { id: "2", label: "Autos & Vehicles" },
    Category { id: "10", label: "Music" },
    Category { id: "15", label: "Pets & Animals" },
    Category { id: "17", label: "Sports" },
    Category { id: "19", label: "Travel & Events" },
    Category { id: "20", label: "Gaming" },
    Category { id: "22", label: "People & Blogs" },
    Category { id: "23", label: "Comedy" },
    Category { id: "24", label: "Entertainment" },
    Category { id: "25", label: "News & Politics" },
    Category { id: "26", label: "Howto & Style" },
    Category { id: "27", label: "Education" },
    Category { id: "28", label: "Science & Technology" },
    Category { id: "29", label: "Nonprofits & Activism" },
];

pub fn tags_length(tags: &[String]) -> usize {
    let quoted: usize = tags.iter().map(|t| t.chars().count() + if t.contains(' ') { 2 } else { 0 }).sum();
    quoted + tags.len().saturating_sub(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountAccess {
    Connected,
    NeedsSignIn,
    SigningIn,
    NotConnected,
    Gone,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockingReason {
    NotConnected,
    NeedsSignIn,
    SigningIn,
    AccountGone(String),
    NoFile,
    FileMissing,
    EmptyTitle,
    TitleTooLong(usize),
    TitleHasBrackets,
    DescriptionTooLong(usize),
    DescriptionHasBrackets,
    TagsTooLong(usize),
    TagsHaveBrackets,
    ScheduledNotPrivate,
    ScheduleInPast,
}

impl fmt::Display for BlockingReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => write!(f, "Connect a YouTube account."),
            Self::NeedsSignIn => write!(f, "Sign in to YouTube again to upload."),
            Self::SigningIn => write!(f, "Finish signing in with your browser."),
            Self::AccountGone(name) => write!(f, "“{name}” isn’t connected. Connect it again or choose another account."),
            Self::NoFile => write!(f, "Choose the video file to upload."),
            Self::FileMissing => write!(f, "The chosen video file no longer exists. Choose it again."),
            Self::EmptyTitle => write!(f, "Add a title."),
            Self::TitleTooLong(len) => write!(f, "Shorten the title to {TITLE_MAX_CHARS} characters (it has {len})."),
            Self::TitleHasBrackets => write!(f, "Remove < and > from the title."),
            Self::DescriptionTooLong(len) => {
                write!(f, "Shorten the description to 5,000 bytes (it has {}).", group_thousands(&len.to_string()))
            }
            Self::DescriptionHasBrackets => write!(f, "Remove < and > from the description."),
            Self::TagsTooLong(len) => {
                write!(f, "Shorten the tags to {TAGS_MAX_CHARS} characters in total (they have {len}).")
            }
            Self::TagsHaveBrackets => write!(f, "Remove < and > from the tags."),
            Self::ScheduledNotPrivate => write!(f, "Scheduled videos must stay private until they go live."),
            Self::ScheduleInPast => write!(f, "Pick a publish time in the future."),
        }
    }
}

pub fn blocking_reasons(
    video: &Video,
    account: AccountAccess,
    file_exists: bool,
    now: DateTime<Utc>,
) -> Vec<BlockingReason> {
    let publish = &video.publish;
    let has_brackets = |text: &str| text.contains(['<', '>']);
    let mut reasons = Vec::new();
    match account {
        AccountAccess::Connected => {}
        AccountAccess::NeedsSignIn => reasons.push(BlockingReason::NeedsSignIn),
        AccountAccess::SigningIn => reasons.push(BlockingReason::SigningIn),
        AccountAccess::NotConnected => reasons.push(BlockingReason::NotConnected),
        AccountAccess::Gone => reasons.push(BlockingReason::AccountGone(
            publish.channel.as_ref().map_or_else(|| "The chosen account".to_owned(), |c| c.name.clone()),
        )),
    }
    match (&publish.file, file_exists) {
        (None, _) => reasons.push(BlockingReason::NoFile),
        (Some(_), false) => reasons.push(BlockingReason::FileMissing),
        (Some(_), true) => {}
    }
    let title = video.upload_title();
    let title_len = title.chars().count();
    if title.trim().is_empty() {
        reasons.push(BlockingReason::EmptyTitle);
    } else if title_len > TITLE_MAX_CHARS {
        reasons.push(BlockingReason::TitleTooLong(title_len));
    }
    if has_brackets(title) {
        reasons.push(BlockingReason::TitleHasBrackets);
    }
    if publish.description.len() > DESCRIPTION_MAX_BYTES {
        reasons.push(BlockingReason::DescriptionTooLong(publish.description.len()));
    }
    if has_brackets(&publish.description) {
        reasons.push(BlockingReason::DescriptionHasBrackets);
    }
    let tags_len = tags_length(&publish.tags);
    if tags_len > TAGS_MAX_CHARS {
        reasons.push(BlockingReason::TagsTooLong(tags_len));
    }
    if publish.tags.iter().any(|t| has_brackets(t)) {
        reasons.push(BlockingReason::TagsHaveBrackets);
    }
    if let Some(publish_at) = publish.publish_at {
        if publish.privacy != Privacy::Private {
            reasons.push(BlockingReason::ScheduledNotPrivate);
        }
        if publish_at <= now {
            reasons.push(BlockingReason::ScheduleInPast);
        }
    }
    reasons
}

pub fn fit_details(details: VideoDetails, description_max: usize) -> VideoDetails {
    let clean = |text: &str| text.replace(['<', '>'], "");
    let title = clean(details.title.trim());
    let description = clean(details.description.trim());
    let mut tags: Vec<String> = Vec::new();
    for tag in &details.tags {
        let tag = clean(tag.trim().trim_start_matches('#').trim());
        if tag.is_empty() || tags.iter().any(|k| k.eq_ignore_ascii_case(&tag)) {
            continue;
        }
        tags.push(tag);
        if tags_length(&tags) > TAGS_MAX_CHARS {
            tags.pop();
        }
    }
    VideoDetails {
        title: cut_at_word(&title, |t| t.chars().count() <= TITLE_MAX_CHARS),
        description: cut_at_word(&description, |t| t.len() <= description_max),
        tags,
    }
}

fn cut_at_word(text: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_owned();
    }
    let mut cut = String::new();
    for (ix, ch) in text.char_indices() {
        if ch.is_whitespace() && fits(text[..ix].trim_end()) {
            cut = text[..ix].trim_end().to_owned();
        }
        if !fits(&text[..ix]) {
            break;
        }
    }
    if cut.is_empty() {
        let end = text.char_indices().map(|(ix, _)| ix).take_while(|ix| fits(&text[..*ix])).last().unwrap_or(0);
        cut = text[..end].to_owned();
    }
    cut
}

pub fn details(video: &Video) -> Details {
    let publish = &video.publish;
    Details {
        title: video.upload_title().trim().to_owned(),
        description: publish.description.clone(),
        tags: publish.tags.clone(),
        category_id: if publish.category_id.is_empty() {
            DEFAULT_CATEGORY.to_owned()
        } else {
            publish.category_id.clone()
        },
    }
}

pub fn metadata(video: &Video) -> VideoMetadata {
    let publish = &video.publish;
    let Details { title, description, tags, category_id } = details(video);
    VideoMetadata {
        title,
        description,
        tags,
        category_id,
        privacy: youtube_privacy(publish.privacy),
        publish_at: publish.publish_at,
        made_for_kids: publish.made_for_kids,
    }
}

pub fn youtube_privacy(privacy: Privacy) -> rushes_youtube::Privacy {
    match privacy {
        Privacy::Private => rushes_youtube::Privacy::Private,
        Privacy::Unlisted => rushes_youtube::Privacy::Unlisted,
        Privacy::Public => rushes_youtube::Privacy::Public,
    }
}

pub fn core_privacy(privacy: rushes_youtube::Privacy) -> Privacy {
    match privacy {
        rushes_youtube::Privacy::Private => Privacy::Private,
        rushes_youtube::Privacy::Unlisted => Privacy::Unlisted,
        rushes_youtube::Privacy::Public => Privacy::Public,
    }
}
