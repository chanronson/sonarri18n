//! Embedded web GUI: auth, read API, and static assets (spec §5, §8).

pub mod auth;

pub use auth::{
    clear_session_cookie_header, require_auth, require_csrf, session_cookie_header,
    session_from_headers, ApiError, GuiAuth, Session, SessionStore, CSRF_HEADER_NAME,
    SESSION_COOKIE_NAME,
};

use crate::config::{Config, ConfigError, EngineMode};
use crate::health::InstanceHealthState;
use crate::live::LiveState;
use crate::redact::{redact, RedactSet};
use crate::server::AppState;
use crate::store::{ActionRow, ActionWithItem, FileCheckRow, GuiOverrideRow, ItemFilter, ItemRow};
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use tokio::sync::Notify;

const INDEX_HTML: &str = include_str!("assets/index.html");
const GUI_CSS: &str = include_str!("assets/gui.css");
const GUI_JS: &str = include_str!("assets/gui.js");
const RECENT_ACTIONS_LIMIT: u32 = 20;
const ACTIONS_DEFAULT_LIMIT: u32 = 100;

pub struct GuiRuntime {
    pub auth: Arc<GuiAuth>,
    pub sessions: SessionStore,
    pub live: Arc<RwLock<LiveState>>,
    pub poll_trigger: Arc<Notify>,
    pub redactor: Arc<RedactSet>,
}

pub fn runtime_from_config(
    config: &Config,
    env: &std::collections::HashMap<String, String>,
    live: Arc<RwLock<LiveState>>,
    poll_trigger: Arc<Notify>,
    redactor: Arc<RedactSet>,
) -> Result<Option<Arc<GuiRuntime>>, ConfigError> {
    let Some(auth) = GuiAuth::from_config(config, env)? else {
        return Ok(None);
    };
    Ok(Some(Arc::new(GuiRuntime {
        auth,
        sessions: SessionStore::new(),
        live,
        poll_trigger,
        redactor,
    })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(index_html))
        .route("/assets/gui.css", get(gui_css))
        .route("/assets/gui.js", get(gui_js))
        .route("/api/auth/login", post(login))
        .route("/api/auth/session", get(session_info))
        .route("/api/auth/logout", post(logout))
        .route("/api/overview", get(overview))
        .route("/api/items", get(list_items))
        .route("/api/items/{item_key}", get(item_detail))
        .route("/api/actions", get(list_actions))
        .route("/api/overrides", get(list_overrides))
}

#[derive(Debug, Clone, Serialize)]
pub struct FileCheckView {
    pub file_fingerprint: String,
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub evidence_source: Option<String>,
    pub corroboration_json: Option<String>,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemView {
    pub item_key: String,
    pub instance: String,
    pub kind: String,
    pub media_id: i64,
    pub title: String,
    pub episode_label: Option<String>,
    pub path: Option<String>,
    pub state: String,
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub evidence_source: Option<String>,
    pub expected: Vec<String>,
    pub check_mode: String,
    pub probe_retries: u32,
    pub remediation_attempts: u32,
    pub guard_stops: u32,
    pub next_action_at: Option<i64>,
    pub cache_incomplete: bool,
    pub annotation: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionView {
    pub id: i64,
    pub attempt_no: u32,
    pub step: String,
    pub outcome: String,
    pub detail_json: String,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OverrideView {
    pub id: i64,
    pub scope: String,
    pub instance: String,
    pub kind: String,
    pub match_type: String,
    pub match_value: String,
    pub languages: Option<Vec<String>>,
    pub check_mode: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Serialize)]
struct OverviewInstanceView {
    name: String,
    kind: String,
    base_url: String,
    health: String,
    consecutive_failures: u32,
    next_poll_at_ms: Option<i64>,
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn require_gui(state: &AppState) -> Result<&Arc<GuiRuntime>, ApiError> {
    state.gui.as_ref().ok_or_else(ApiError::not_found)
}

fn red_string(value: &str, redactor: &RedactSet) -> String {
    redact(value, redactor)
}

fn red_opt(value: Option<String>, redactor: &RedactSet) -> Option<String> {
    value.map(|text| redact(&text, redactor))
}

fn enum_string<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(text)) => text,
        _ => String::new(),
    }
}

fn mode_str(mode: EngineMode) -> &'static str {
    match mode {
        EngineMode::DryRun => "dry_run",
        EngineMode::Enforce => "enforce",
    }
}

fn store_error(rt: &GuiRuntime, error: impl std::fmt::Display) -> ApiError {
    ApiError::internal(&rt.redactor, format!("store error: {error}"))
}

fn item_view(row: &ItemRow, redactor: &RedactSet) -> Result<ItemView, ApiError> {
    let expected: Vec<String> = serde_json::from_str(&row.expected_json)
        .map_err(|error| ApiError::internal(redactor, format!("invalid expected_json: {error}")))?;
    Ok(ItemView {
        item_key: red_string(&row.item_key, redactor),
        instance: red_string(&row.instance, redactor),
        kind: enum_string(&row.kind),
        media_id: row.media_id,
        title: red_string(&row.title, redactor),
        episode_label: red_opt(row.episode_label.clone(), redactor),
        path: red_opt(row.path.clone(), redactor),
        state: row.state.as_str().to_string(),
        verdict: row.verdict.as_ref().map(enum_string),
        reason: row.reason.as_ref().map(enum_string),
        evidence_source: row.evidence_source.as_ref().map(enum_string),
        expected: expected
            .into_iter()
            .map(|code| red_string(&code, redactor))
            .collect(),
        check_mode: enum_string(&row.check_mode),
        probe_retries: row.probe_retries,
        remediation_attempts: row.remediation_attempts,
        guard_stops: row.guard_stops,
        next_action_at: row.next_action_at,
        cache_incomplete: row.cache_incomplete,
        annotation: red_opt(row.annotation.clone(), redactor),
        updated_at: row.updated_at,
    })
}

fn file_check_view(row: &FileCheckRow, redactor: &RedactSet) -> FileCheckView {
    FileCheckView {
        file_fingerprint: red_string(&row.file_fingerprint, redactor),
        verdict: row.verdict.as_ref().map(enum_string),
        reason: row.reason.as_ref().map(enum_string),
        evidence_source: row.evidence_source.as_ref().map(enum_string),
        corroboration_json: red_opt(row.corroboration_json.clone(), redactor),
        at: row.at,
    }
}

fn action_view(row: &ActionRow, redactor: &RedactSet) -> ActionView {
    ActionView {
        id: row.id,
        attempt_no: row.attempt_no,
        step: red_string(&row.step, redactor),
        outcome: row.outcome.as_str().to_string(),
        detail_json: red_string(&row.detail_json, redactor),
        at: row.at,
    }
}

fn override_view(row: &GuiOverrideRow, redactor: &RedactSet) -> Result<OverrideView, ApiError> {
    let languages = match &row.languages_json {
        Some(text) => {
            let parsed: Vec<String> = serde_json::from_str(text).map_err(|error| {
                ApiError::internal(redactor, format!("invalid languages_json: {error}"))
            })?;
            Some(
                parsed
                    .into_iter()
                    .map(|code| red_string(&code, redactor))
                    .collect(),
            )
        }
        None => None,
    };
    Ok(OverrideView {
        id: row.id,
        scope: red_string(&row.scope, redactor),
        instance: red_string(&row.instance, redactor),
        kind: red_string(&row.kind, redactor),
        match_type: red_string(&row.match_type, redactor),
        match_value: red_string(&row.match_value, redactor),
        languages,
        check_mode: red_opt(row.check_mode.clone(), redactor),
        updated_at: row.updated_at,
    })
}

fn static_response(
    state: &AppState,
    body: &'static str,
    content_type: &'static str,
) -> Result<Response, ApiError> {
    require_gui(state)?;
    let mut response = body.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    Ok(response)
}

async fn index_html(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(&state, INDEX_HTML, "text/html; charset=utf-8")
}

async fn gui_css(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(&state, GUI_CSS, "text/css; charset=utf-8")
}

async fn gui_js(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(&state, GUI_JS, "application/javascript; charset=utf-8")
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(
    State(state): State<AppState>,
    body: Result<Json<LoginBody>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Some(rt) = state.gui.as_ref() else {
        return Err(ApiError::not_found());
    };
    let Json(body) = body.map_err(|_| ApiError::bad_request("invalid request body"))?;
    if !rt.auth.verify_credentials(&body.username, &body.password) {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        return Err(ApiError::unauthorized("invalid credentials"));
    }
    let current = now_ms();
    rt.sessions.prune(current);
    let session = rt
        .sessions
        .create(&body.username, rt.auth.session_ttl_secs, current)?;
    let cookie = session_cookie_header(&session.token);
    let mut response = Json(json!({
        "authenticated": true,
        "username": session.username,
        "csrf_token": session.csrf_token,
    }))
    .into_response();
    let value = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::internal(&rt.redactor, "invalid cookie header"))?;
    response.headers_mut().insert(header::SET_COOKIE, value);
    Ok(response)
}

async fn session_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (session, _rt) = require_auth(&state, &headers, now_ms())?;
    Ok(Json(json!({
        "authenticated": true,
        "username": session.username,
        "csrf_token": session.csrf_token,
    })))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    rt.sessions.remove(&session.token);
    let cookie = clear_session_cookie_header();
    let mut response = Json(json!({"authenticated": false})).into_response();
    let value = HeaderValue::from_str(&cookie)
        .map_err(|_| ApiError::bad_request("invalid cookie header"))?;
    response.headers_mut().insert(header::SET_COOKIE, value);
    Ok(response)
}

async fn overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let redactor = &rt.redactor;
    let live_mode = state
        .live
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .mode;
    let config_mode = state.config.engine.mode;
    let (mode, mode_source) = match live_mode {
        Some(mode) => (mode, "live"),
        None => (config_mode, "config"),
    };
    let mut instances = Vec::with_capacity(state.config.instances.len());
    for instance in &state.config.instances {
        let snapshot = state.health.snapshot(&instance.name);
        let health = match &snapshot {
            Some(snapshot) if snapshot.state == InstanceHealthState::Healthy => "ok",
            _ => "unreachable",
        };
        let consecutive_failures = snapshot
            .as_ref()
            .map(|snapshot| snapshot.consecutive_failures)
            .unwrap_or(0);
        let next_poll_at_ms = snapshot
            .as_ref()
            .map(|snapshot| snapshot.next_poll_at_ms)
            .filter(|value| *value != 0);
        instances.push(OverviewInstanceView {
            name: red_string(&instance.name, redactor),
            kind: enum_string(&instance.kind),
            base_url: red_string(&instance.base_url, redactor),
            health: health.to_string(),
            consecutive_failures,
            next_poll_at_ms,
        });
    }
    let counts: BTreeMap<String, i64> = state
        .store
        .state_counts()
        .await
        .map_err(|error| store_error(&rt, error))?;
    let recent = state
        .store
        .list_recent_actions(RECENT_ACTIONS_LIMIT)
        .await
        .map_err(|error| store_error(&rt, error))?;
    let recent_actions: Vec<ActionView> = recent
        .iter()
        .map(|entry| action_view(&entry.action, redactor))
        .collect();
    Ok(Json(json!({
        "mode": mode_str(mode),
        "mode_source": mode_source,
        "config_mode": mode_str(config_mode),
        "gui": {
            "enabled": true,
            "session_ttl_secs": rt.auth.session_ttl_secs,
        },
        "instances": instances,
        "counts": counts,
        "recent_actions": recent_actions,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct ItemsQuery {
    instance: Option<String>,
    state: Option<String>,
    verdict: Option<String>,
    limit: Option<String>,
    offset: Option<String>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

fn parse_u32_query(
    raw: Option<&str>,
    field: &str,
    redactor: &RedactSet,
) -> Result<Option<u32>, ApiError> {
    let Some(raw) = raw.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    raw.parse::<u32>().map(Some).map_err(|_| {
        ApiError::bad_request(redact(
            &format!("invalid query value for {field}: {raw}"),
            redactor,
        ))
    })
}

async fn list_items(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<ItemsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let Query(query) = query.map_err(|_| ApiError::bad_request("invalid query string"))?;
    let limit = parse_u32_query(query.limit.as_deref(), "limit", &rt.redactor)?.unwrap_or(0);
    let offset = parse_u32_query(query.offset.as_deref(), "offset", &rt.redactor)?.unwrap_or(0);
    let filter = ItemFilter {
        instance: non_empty(query.instance),
        state: non_empty(query.state),
        verdict: non_empty(query.verdict),
        limit,
        offset,
    };
    let (rows, total) = state
        .store
        .list_items_filtered(&filter)
        .await
        .map_err(|error| store_error(&rt, error))?;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(item_view(row, &rt.redactor)?);
    }
    Ok(Json(json!({"items": items, "total": total})))
}

async fn item_detail(
    State(state): State<AppState>,
    Path(item_key): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let row = state
        .store
        .get_item(&item_key)
        .await
        .map_err(|error| store_error(&rt, error))?
        .ok_or_else(ApiError::not_found)?;
    let files = state
        .store
        .list_file_checks(row.pk)
        .await
        .map_err(|error| store_error(&rt, error))?;
    let actions = state
        .store
        .list_actions(row.pk)
        .await
        .map_err(|error| store_error(&rt, error))?;
    let files: Vec<FileCheckView> = files
        .iter()
        .map(|check| file_check_view(check, &rt.redactor))
        .collect();
    let actions: Vec<ActionView> = actions
        .iter()
        .map(|action| action_view(action, &rt.redactor))
        .collect();
    Ok(Json(json!({
        "item": item_view(&row, &rt.redactor)?,
        "files": files,
        "actions": actions,
    })))
}

#[derive(Debug, Default, Deserialize)]
struct ActionsQuery {
    limit: Option<String>,
}

fn action_with_item_json(entry: &ActionWithItem, redactor: &RedactSet) -> Value {
    let action = action_view(&entry.action, redactor);
    let mut value = serde_json::to_value(action).unwrap_or_else(|_| json!({}));
    if let Value::Object(map) = &mut value {
        map.insert(
            "item_key".to_string(),
            Value::String(red_string(&entry.item_key, redactor)),
        );
        map.insert(
            "title".to_string(),
            Value::String(red_string(&entry.title, redactor)),
        );
        map.insert(
            "kind".to_string(),
            Value::String(red_string(&entry.kind, redactor)),
        );
        map.insert(
            "instance".to_string(),
            Value::String(red_string(&entry.instance, redactor)),
        );
    }
    value
}

async fn list_actions(
    State(state): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<ActionsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let Query(query) = query.map_err(|_| ApiError::bad_request("invalid query string"))?;
    let limit = parse_u32_query(query.limit.as_deref(), "limit", &rt.redactor)?;
    let limit = match limit {
        None | Some(0) => ACTIONS_DEFAULT_LIMIT,
        Some(value) => value.clamp(1, 500),
    };
    let rows = state
        .store
        .list_recent_actions(limit)
        .await
        .map_err(|error| store_error(&rt, error))?;
    let actions: Vec<Value> = rows
        .iter()
        .map(|entry| action_with_item_json(entry, &rt.redactor))
        .collect();
    Ok(Json(json!({"actions": actions})))
}

async fn list_overrides(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let rows = state
        .store
        .list_gui_overrides()
        .await
        .map_err(|error| store_error(&rt, error))?;
    let mut overrides = Vec::with_capacity(rows.len());
    for row in &rows {
        overrides.push(override_view(row, &rt.redactor)?);
    }
    let mode_override = rt
        .live
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .mode
        .map(mode_str);
    Ok(Json(json!({
        "mode_override": mode_override,
        "overrides": overrides,
    })))
}
