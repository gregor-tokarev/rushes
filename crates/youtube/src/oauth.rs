//! Installed-app OAuth: loopback redirect on `127.0.0.1:<random port>` with PKCE.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ureq::Agent;
use url::Url;

use crate::config::{AUTH_URL, REVOKE_URL, SCOPES, TOKEN_URL, YoutubeConfig};
use crate::error::{Error, Result, api_error, oauth_error};
use crate::http::{self, HttpResponse, body_text};

const POLL_INTERVAL: Duration = Duration::from_millis(50);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: DateTime<Utc>,
    pub scope: String,
}

impl Credentials {
    pub fn expires_within(&self, margin: Duration) -> bool {
        let margin = TimeDelta::from_std(margin).unwrap_or(TimeDelta::MAX);
        Utc::now().checked_add_signed(margin).is_none_or(|limit| self.expires_at <= limit)
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        self.scope.split_whitespace().any(|granted| granted == scope)
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("access_token", &"<redacted>")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "<redacted>"))
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    expires_in: i64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

impl TokenResponse {
    fn into_credentials(self, previous: Option<&Credentials>) -> Credentials {
        let lifetime = TimeDelta::try_seconds(self.expires_in.clamp(0, 365 * 24 * 3600)).unwrap_or_default();
        Credentials {
            access_token: self.access_token,
            refresh_token: self.refresh_token.or_else(|| previous.and_then(|p| p.refresh_token.clone())),
            expires_at: Utc::now() + lifetime,
            scope: self.scope.or_else(|| previous.map(|p| p.scope.clone())).unwrap_or_default(),
        }
    }
}

pub struct PendingAuthorization {
    listener: TcpListener,
    config: YoutubeConfig,
    redirect_uri: String,
    state: String,
    verifier: String,
    authorize_url: String,
}

pub fn begin_authorization(config: &YoutubeConfig) -> Result<PendingAuthorization> {
    if config.client_id.trim().is_empty() {
        return Err(Error::InvalidInput("the OAuth client id is empty".to_owned()));
    }
    if config.client_secret.is_none() {
        return Err(Error::InvalidInput(
            "Google also needs the OAuth client secret of the Desktop app client".to_owned(),
        ));
    }
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| Error::io("binding the sign-in redirect port", e))?;
    let port = listener.local_addr().map_err(|e| Error::io("reading the sign-in redirect port", e))?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}");
    let verifier = random_token(48)?;
    let state = random_token(24)?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let scope = SCOPES.join(" ");
    let authorize_url: String = Url::parse_with_params(
        AUTH_URL,
        [
            ("client_id", config.client_id.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("response_type", "code"),
            ("scope", scope.as_str()),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("include_granted_scopes", "true"),
        ],
    )
    .map_err(|e| Error::InvalidInput(format!("invalid authorization URL: {e}")))?
    .into();
    Ok(PendingAuthorization { listener, config: config.clone(), redirect_uri, state, verifier, authorize_url })
}

impl PendingAuthorization {
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    pub fn wait(self, timeout: Duration, cancel: &AtomicBool) -> Result<Credentials> {
        self.listener.set_nonblocking(true).map_err(|e| Error::io("configuring the sign-in redirect listener", e))?;
        let deadline = Instant::now().checked_add(timeout);
        let agent = http::agent();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled { session_url: None });
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(Error::Timeout);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(outcome) = self.handle_connection(&agent, stream) {
                        return outcome;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => thread::sleep(POLL_INTERVAL),
                Err(e) => return Err(Error::io("accepting the sign-in redirect", e)),
            }
        }
    }

    fn handle_connection(&self, agent: &Agent, mut stream: TcpStream) -> Option<Result<Credentials>> {
        let target = read_request_target(&stream)?;
        let url = Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
        let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
        let (code, error) = (param("code"), param("error"));
        if url.path() != "/" || (code.is_none() && error.is_none()) {
            respond(&mut stream, "404 Not Found", "Not found.");
            return None;
        }
        if param("state").as_deref() != Some(self.state.as_str()) {
            respond(&mut stream, "400 Bad Request", "Sign-in link expired. Start again from Rushes.");
            return None;
        }
        let outcome = if let Some(error) = error {
            Err(match error.as_str() {
                "access_denied" => Error::AccessDenied,
                _ => Error::OAuth { error, description: param("error_description") },
            })
        } else {
            exchange_code(agent, &self.config, &code.unwrap_or_default(), &self.redirect_uri, &self.verifier)
        };
        let message = match &outcome {
            Ok(_) => "You’re signed in. You can close this tab and return to Rushes.",
            Err(_) => "Sign-in didn’t finish. Return to Rushes and try again.",
        };
        respond(&mut stream, "200 OK", message);
        Some(outcome)
    }
}

fn random_token(bytes: usize) -> Result<String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(|e| Error::io("generating random sign-in values", e.into()))?;
    Ok(URL_SAFE_NO_PAD.encode(buffer))
}

fn read_request_target(stream: &TcpStream) -> Option<String> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(REQUEST_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT)).ok()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?, parts.next()?);
    (method == "GET").then(|| target.to_owned())
}

fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Rushes</title>\
         <body style='font-family:system-ui;padding:3rem;text-align:center'><p>{message}</p></body>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).and_then(|()| stream.flush());
}

fn token_request(mut response: HttpResponse, previous: Option<&Credentials>) -> Result<Credentials> {
    let status = response.status().as_u16();
    if !response.status().is_success() {
        return Err(oauth_error(status, &body_text(&mut response)));
    }
    let token: TokenResponse = http::json(response)?;
    Ok(token.into_credentials(previous))
}

fn exchange_code(
    agent: &Agent,
    config: &YoutubeConfig,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Credentials> {
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("client_id", config.client_id.as_str()),
        ("code_verifier", verifier),
    ];
    if let Some(secret) = &config.client_secret {
        form.push(("client_secret", secret));
    }
    token_request(agent.post(TOKEN_URL).send_form(form)?, None)
}

pub(crate) fn refresh_with(agent: &Agent, config: &YoutubeConfig, credentials: &Credentials) -> Result<Credentials> {
    let refresh_token = credentials.refresh_token.as_deref().ok_or(Error::NoRefreshToken)?;
    let mut form = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", config.client_id.as_str()),
    ];
    if let Some(secret) = &config.client_secret {
        form.push(("client_secret", secret));
    }
    token_request(agent.post(TOKEN_URL).send_form(form)?, Some(credentials))
}

pub(crate) fn revoke_with(agent: &Agent, credentials: &Credentials) -> Result<()> {
    for token in std::iter::once(credentials.access_token.as_str()).chain(credentials.refresh_token.as_deref()) {
        let mut response = agent.post(REVOKE_URL).send_form([("token", token)])?;
        let status = response.status().as_u16();
        if response.status().is_success() {
            continue;
        }
        let body = body_text(&mut response);
        if status == 400 && body.contains("invalid_token") {
            continue;
        }
        return Err(api_error(status, &body));
    }
    Ok(())
}
