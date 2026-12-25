//! GUI authentication, in-memory sessions, cookies, and CSRF checks (§5).

use crate::config::{Config, ConfigError};
use crate::gui::GuiRuntime;
use crate::redact::{redact, RedactSet};
use crate::server::AppState;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const SESSION_COOKIE_NAME: &str = "sonarri18n_gui_session";
pub const CSRF_HEADER_NAME: &str = "x-csrf-token";

/// GUI API error with the exact `{"error":"<code>","message":"<text>"}` shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        ApiError {
            status,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", "not found")
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub fn internal(redactor: &RedactSet, message: impl AsRef<str>) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            redact(message.as_ref(), redactor),
        )
    }

    pub fn internal_message(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({
                "error": self.code,
                "message": self.message,
            })),
        )
            .into_response()
    }
}

/// Constant-time comparison for credentials and CSRF tokens.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let mut diff = a.len() ^ b.len();
    for index in 0..a.len().max(b.len()) {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        diff |= (left ^ right) as usize;
    }
    diff == 0
}

pub struct GuiAuth {
    pub username: String,
    password: String,
    pub session_ttl_secs: u64,
}

impl GuiAuth {
    pub fn from_config(
        config: &Config,
        env: &HashMap<String, String>,
    ) -> Result<Option<Arc<GuiAuth>>, ConfigError> {
        let Some((username, password)) = config.gui_credentials(env)? else {
            return Ok(None);
        };
        if config.gui.session_ttl_secs == 0 {
            return Err(ConfigError::Validation(
                "invalid gui.session_ttl_secs (must be >= 1)".to_string(),
            ));
        }
        Ok(Some(Arc::new(GuiAuth {
            username,
            password,
            session_ttl_secs: config.gui.session_ttl_secs,
        })))
    }

    pub fn verify_credentials(&self, username: &str, password: &str) -> bool {
        let user_match = constant_time_eq(username, &self.username);
        let password_match = constant_time_eq(password, &self.password);
        user_match & password_match
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub token: String,
    pub csrf_token: String,
    pub username: String,
    pub expires_at_ms: i64,
}

#[derive(Default)]
pub struct SessionStore {
    sessions: Mutex<HashMap<String, Session>>,
}

impl SessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Session>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn create(&self, username: &str, ttl_secs: u64, now_ms: i64) -> Result<Session, ApiError> {
        let token = random_hex_32()?;
        let csrf_token = random_hex_32()?;
        let ttl_ms = i64::try_from(ttl_secs.saturating_mul(1000)).unwrap_or(i64::MAX);
        let session = Session {
            token: token.clone(),
            csrf_token,
            username: username.to_string(),
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        };
        let mut guard = self.lock();
        guard.retain(|_, existing| existing.expires_at_ms > now_ms);
        guard.insert(token, session.clone());
        Ok(session)
    }

    pub fn get_valid(&self, token: &str, now_ms: i64) -> Option<Session> {
        let mut guard = self.lock();
        if let Some(session) = guard.get(token).cloned() {
            if session.expires_at_ms > now_ms {
                return Some(session);
            }
            guard.remove(token);
        }
        None
    }

    pub fn remove(&self, token: &str) {
        self.lock().remove(token);
    }

    pub fn prune(&self, now_ms: i64) {
        self.lock()
            .retain(|_, session| session.expires_at_ms > now_ms);
    }
}

fn random_hex_32() -> Result<String, ApiError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| ApiError::internal_message("failed to generate random session token"))?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(out)
}

pub fn session_cookie_header(token: &str) -> String {
    format!("{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Path=/")
}

pub fn clear_session_cookie_header() -> String {
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
}

fn session_token_from_headers(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(';') {
            let Some((name, value)) = part.trim().split_once('=') else {
                continue;
            };
            if name.trim() == SESSION_COOKIE_NAME {
                let token = value.trim();
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }
    None
}

pub fn session_from_headers(
    rt: &GuiRuntime,
    headers: &HeaderMap,
    now_ms: i64,
) -> Result<Session, ApiError> {
    rt.sessions.prune(now_ms);
    let token = session_token_from_headers(headers)
        .ok_or_else(|| ApiError::unauthorized("missing or invalid session"))?;
    rt.sessions
        .get_valid(&token, now_ms)
        .ok_or_else(|| ApiError::unauthorized("missing or invalid session"))
}

pub fn require_auth(
    state: &AppState,
    headers: &HeaderMap,
    now_ms: i64,
) -> Result<(Session, Arc<GuiRuntime>), ApiError> {
    let Some(rt) = state.gui.as_ref() else {
        return Err(ApiError::not_found());
    };
    let session = session_from_headers(rt, headers, now_ms)?;
    Ok((session, rt.clone()))
}

pub fn require_csrf(
    _rt: &GuiRuntime,
    headers: &HeaderMap,
    session: &Session,
) -> Result<(), ApiError> {
    let provided = headers
        .get(CSRF_HEADER_NAME)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if provided.is_empty() || !constant_time_eq(provided, &session.csrf_token) {
        return Err(ApiError::forbidden("missing or invalid CSRF token"));
    }
    Ok(())
}
