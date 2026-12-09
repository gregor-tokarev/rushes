use serde::Deserialize;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(#[from] ureq::Error),

    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    #[error("{}", describe_api_error(*.status, .reason, .message))]
    Api { status: u16, reason: String, message: String },

    #[error("Google sign-in failed ({error}){}", .description.as_deref().map(|d| format!(": {d}")).unwrap_or_default())]
    OAuth { error: String, description: Option<String> },

    #[error("sign-in was cancelled in the browser")]
    AccessDenied,

    #[error("timed out waiting for the browser sign-in")]
    Timeout,

    #[error("cancelled")]
    Cancelled { session_url: Option<String> },

    #[error("the upload session expired; start the upload again")]
    SessionExpired,

    #[error("the access token expired and there is no refresh token; sign in again")]
    NoRefreshToken,

    #[error("{0}")]
    InvalidInput(String),

    #[error("this Google account has no YouTube channel yet; create one on youtube.com first")]
    NoChannel,

    #[error(
        "YouTube allows custom thumbnails only on verified channels; verify the channel at https://www.youtube.com/verify"
    )]
    ThumbnailsNotAllowed,

    #[error("unexpected response: {0}")]
    Protocol(String),

    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

impl Error {
    pub(crate) fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Error::Io { context: context.into(), source }
    }

    pub fn needs_sign_in(&self) -> bool {
        match self {
            Error::Api { status, reason, .. } => {
                *status == 401 || (*status == 403 && reason == "insufficientPermissions")
            }
            Error::OAuth { error, .. } => error == "invalid_grant",
            Error::NoRefreshToken => true,
            _ => false,
        }
    }

    pub fn is_network(&self) -> bool {
        matches!(self, Error::Http(_))
    }

    pub fn is_invalid_client(&self) -> bool {
        matches!(self, Error::OAuth { error, .. } if error == "invalid_client")
            || matches!(self, Error::Api { reason, .. } if reason == "invalid_client")
    }

    pub fn api_message(&self) -> Option<&'static str> {
        match self {
            Error::Api { status, reason, .. } => api_message(*status, reason),
            _ => None,
        }
    }

    pub(crate) fn is_transient(&self) -> bool {
        self.is_network()
            || matches!(self, Error::Api { status, reason, .. } if is_server_trouble(*status) || is_rate_limit(*status, reason))
    }

    pub(crate) fn retry_cause(&self) -> RetryCause {
        match self {
            Error::Api { status, reason, .. } if is_rate_limit(*status, reason) => RetryCause::RateLimited,
            Error::Api { .. } => RetryCause::Server,
            _ => RetryCause::Network,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetryCause {
    Network,
    Server,
    RateLimited,
}

fn is_server_trouble(status: u16) -> bool {
    matches!(status, 408 | 500..=599)
}

fn is_rate_limit(status: u16, reason: &str) -> bool {
    status == 429 || (status == 403 && matches!(reason, "rateLimitExceeded" | "userRateLimitExceeded"))
}

fn describe_api_error(status: u16, reason: &str, message: &str) -> String {
    match api_message(status, reason) {
        Some(sentence) => sentence.to_owned(),
        None => format!("{message} (HTTP {status}, {reason})"),
    }
}

fn api_message(status: u16, reason: &str) -> Option<&'static str> {
    Some(match reason {
        "quotaExceeded" => {
            "The YouTube API quota for today is used up. It resets at midnight Pacific time; \
             each upload costs about 1,600 of the default 10,000 daily units."
        }
        "uploadLimitExceeded" => "This channel reached YouTube’s upload limit. Try again in about 24 hours.",
        "insufficientPermissions" => {
            "Rushes is missing permission to manage your YouTube videos. Connect the account \
             again and leave every permission box ticked."
        }
        _ if is_rate_limit(status, reason) => "YouTube is limiting requests right now. Try again in a few minutes.",
        _ if is_server_trouble(status) => "YouTube is having problems right now. Try again in a few minutes.",
        _ => return None,
    })
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ErrorBody {
    Api { error: ApiErrorBody },
    OAuth { error: String, error_description: Option<String> },
}

#[derive(Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: String,
    #[serde(default)]
    errors: Vec<ApiErrorItem>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct ApiErrorItem {
    reason: Option<String>,
}

pub(crate) fn api_error(status: u16, body: &str) -> Error {
    match serde_json::from_str::<ErrorBody>(body) {
        Ok(ErrorBody::Api { error }) => Error::Api {
            status,
            reason: error
                .errors
                .into_iter()
                .find_map(|item| item.reason)
                .or(error.status)
                .unwrap_or_else(|| "unknown".to_owned()),
            message: error.message,
        },
        Ok(ErrorBody::OAuth { error, error_description }) => {
            Error::Api { status, message: error_description.unwrap_or_else(|| error.clone()), reason: error }
        }
        Err(_) => Error::Api { status, reason: "unknown".to_owned(), message: body.trim().chars().take(200).collect() },
    }
}

pub(crate) fn oauth_error(status: u16, body: &str) -> Error {
    match serde_json::from_str::<ErrorBody>(body) {
        Ok(ErrorBody::OAuth { error, error_description }) => Error::OAuth { error, description: error_description },
        _ => api_error(status, body),
    }
}
