//! Embedded web GUI: auth, read API, and static assets (spec §5, §8).

pub mod auth;

pub use auth::{
    clear_session_cookie_header, require_auth, require_csrf, session_cookie_header,
    session_from_headers, ApiError, GuiAuth, Session, SessionStore, CSRF_HEADER_NAME,
    SESSION_COOKIE_NAME,
};

use crate::config::{
    validate_instance_name, Config, ConfigError, EngineConfig, EngineMode, ForceImportConfig,
    InstanceConfig, InstanceKind, LanguageConfig, NotifyConfig, PollingConfig, ProbeConfig,
    RemediationConfig, RuntimeHydraConfig, RuntimeSettings,
};
use crate::engine::{EngineError, ProcessResult};
use crate::evidence::CheckMode;
use crate::health::InstanceHealthState;
use crate::instances::TestConnectionResult;
use crate::lang::{normalise_config_language, normalise_language, ChineseFamily};
use crate::library::{scan_library, LibraryScanReport};
use crate::live::{load_live_state, LiveState};
use crate::redact::{redact, RedactSet};
use crate::server::AppState;
use crate::store::{
    ActionRow, ActionWithItem, FileCheckRow, GuiInstanceRow, GuiInstanceWrite, GuiOverrideRow,
    GuiOverrideWrite, ItemFilter, ItemRow, StoreError,
};
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::Notify;

const INDEX_HTML: &str = include_str!("assets/index.html");
const GUI_CSS: &str = include_str!("assets/gui.css");
const GUI_JS: &str = include_str!("assets/gui.js");
const LOGO_WEBP: &[u8] = include_bytes!("assets/logo.webp");
const RECENT_ACTIONS_LIMIT: u32 = 20;
const ACTIONS_DEFAULT_LIMIT: u32 = 100;
const BULK_ITEMS_MAX: usize = 100;

#[derive(Default)]
pub struct LibraryScanRuntime {
    pub running: bool,
    pub report: Option<LibraryScanReport>,
}

pub struct GuiRuntime {
    pub auth: Arc<GuiAuth>,
    pub sessions: SessionStore,
    pub live: Arc<RwLock<LiveState>>,
    pub poll_trigger: Arc<Notify>,
    pub redactor: Arc<RedactSet>,
    pub library_scan: Mutex<LibraryScanRuntime>,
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
        library_scan: Mutex::new(LibraryScanRuntime::default()),
    })))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(index_html))
        .route("/assets/gui.css", get(gui_css))
        .route("/assets/gui.js", get(gui_js))
        .route("/assets/logo.webp", get(gui_logo))
        .route("/api/auth/login", post(login))
        .route("/api/auth/session", get(session_info))
        .route("/api/auth/logout", post(logout))
        .route("/api/overview", get(overview))
        .route("/api/items", get(list_items))
        .route("/api/items/bulk/recheck", post(bulk_recheck_items))
        .route(
            "/api/items/bulk/force-remediate",
            post(bulk_force_remediate_items),
        )
        .route("/api/items/{item_key}", get(item_detail))
        .route("/api/items/{item_key}/recheck", post(recheck_item))
        .route(
            "/api/items/{item_key}/force-remediate",
            post(force_remediate_item),
        )
        .route("/api/items/{item_key}/delete-file", post(delete_item_file))
        .route("/api/actions", get(list_actions))
        .route("/api/overrides", get(list_overrides).post(write_override))
        .route("/api/overrides/mode", post(set_mode_override))
        .route("/api/overrides/{id}", delete(delete_override))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/instances", get(list_instances).post(create_instance))
        .route("/api/instances/test", post(test_instance))
        .route(
            "/api/instances/{name}",
            put(update_instance).delete(delete_instance),
        )
        .route("/api/poll/now", post(poll_now))
        .route("/api/library/scan", post(scan_library_now))
        .route("/api/library/scan/status", get(scan_library_status))
}

#[derive(Debug, Clone, Serialize)]
pub struct FileCheckView {
    pub file_fingerprint: String,
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub evidence_source: Option<String>,
    pub corroboration_json: Option<String>,
    pub audio: Vec<String>,
    pub subtitles: Vec<String>,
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
    pub audio: Vec<String>,
    pub subtitles: Vec<String>,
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

#[derive(Debug, Clone, Deserialize)]
pub struct InstanceInput {
    #[serde(default)]
    pub name: Option<String>,
    pub kind: String,
    pub base_url: String,
    #[serde(default)]
    pub url_base: String,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub default_languages: Option<Vec<String>>,
    #[serde(default)]
    pub check_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InstanceView {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub url_base: String,
    pub default_languages: Option<Vec<String>>,
    pub check_mode: Option<String>,
    pub api_key_set: bool,
    pub health: String,
    pub consecutive_failures: u32,
    pub next_poll_at_ms: Option<i64>,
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

fn red_languages(
    raw: &str,
    field: &str,
    redactor: &RedactSet,
    family: ChineseFamily,
) -> Result<Vec<String>, ApiError> {
    let codes: Vec<String> = serde_json::from_str(raw)
        .map_err(|error| ApiError::internal(redactor, format!("invalid {field}: {error}")))?;
    Ok(codes
        .into_iter()
        .map(|code| {
            let redacted = red_string(&code, redactor);
            if redacted != code {
                return redacted;
            }
            let canonical = normalise_language(&code, family, None).unwrap_or(code);
            red_string(&canonical, redactor)
        })
        .collect())
}

fn item_view(
    row: &ItemRow,
    redactor: &RedactSet,
    family: ChineseFamily,
) -> Result<ItemView, ApiError> {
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
        expected: red_languages(&row.expected_json, "expected_json", redactor, family)?,
        audio: red_languages(&row.audio_json, "audio_json", redactor, family)?,
        subtitles: red_languages(&row.subtitles_json, "subtitles_json", redactor, family)?,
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

fn file_check_view(
    row: &FileCheckRow,
    redactor: &RedactSet,
    family: ChineseFamily,
) -> Result<FileCheckView, ApiError> {
    Ok(FileCheckView {
        file_fingerprint: red_string(&row.file_fingerprint, redactor),
        verdict: row.verdict.as_ref().map(enum_string),
        reason: row.reason.as_ref().map(enum_string),
        evidence_source: row.evidence_source.as_ref().map(enum_string),
        corroboration_json: red_opt(row.corroboration_json.clone(), redactor),
        audio: red_languages(&row.audio_json, "audio_json", redactor, family)?,
        subtitles: red_languages(&row.subtitles_json, "subtitles_json", redactor, family)?,
        at: row.at,
    })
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

fn no_store(response: &mut Response) {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

fn static_response(
    state: &AppState,
    body: &'static [u8],
    content_type: &'static str,
) -> Result<Response, ApiError> {
    require_gui(state)?;
    let mut response = Response::new(axum::body::Body::from(body));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("frame-ancestors 'none'"),
    );
    Ok(response)
}

async fn index_html(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(&state, INDEX_HTML.as_bytes(), "text/html; charset=utf-8")
}

async fn gui_css(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(&state, GUI_CSS.as_bytes(), "text/css; charset=utf-8")
}

async fn gui_js(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(
        &state,
        GUI_JS.as_bytes(),
        "application/javascript; charset=utf-8",
    )
}

async fn gui_logo(State(state): State<AppState>) -> Result<Response, ApiError> {
    static_response(&state, LOGO_WEBP, "image/webp")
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
    no_store(&mut response);
    Ok(response)
}

async fn session_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (session, _rt) = require_auth(&state, &headers, now_ms())?;
    let mut response = Json(json!({
        "authenticated": true,
        "username": session.username,
        "csrf_token": session.csrf_token,
    }))
    .into_response();
    no_store(&mut response);
    Ok(response)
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
    no_store(&mut response);
    Ok(response)
}

async fn overview(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let redactor = &rt.redactor;
    let (live_mode, has_settings, mode, config_mode) = {
        let live = state
            .live
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let effective = live.effective_config(&state.config);
        let config_mode = match &live.settings {
            Some(settings) => settings.engine.mode,
            None => state.config.engine.mode,
        };
        (
            live.mode,
            live.settings.is_some(),
            effective.engine.mode,
            config_mode,
        )
    };
    let mode_source = if live_mode.is_some() {
        "live"
    } else if has_settings {
        "settings"
    } else {
        "config"
    };
    let managed_instances = state.instances.configs();
    let mut instances = Vec::with_capacity(managed_instances.len());
    for instance in &managed_instances {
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
    let family = effective_language_family(&state);
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        items.push(item_view(row, &rt.redactor, family)?);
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
    let family = effective_language_family(&state);
    let files: Vec<FileCheckView> = files
        .iter()
        .map(|check| file_check_view(check, &rt.redactor, family))
        .collect::<Result<Vec<_>, _>>()?;
    let actions: Vec<ActionView> = actions
        .iter()
        .map(|action| action_view(action, &rt.redactor))
        .collect();
    Ok(Json(json!({
        "item": item_view(&row, &rt.redactor, family)?,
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

async fn overrides_json(state: &AppState, rt: &GuiRuntime) -> Result<Value, ApiError> {
    let rows = state
        .store
        .list_gui_overrides()
        .await
        .map_err(|error| store_error(rt, error))?;
    let mut overrides = Vec::with_capacity(rows.len());
    for row in &rows {
        overrides.push(override_view(row, &rt.redactor)?);
    }
    let mode_override = state
        .live
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .mode
        .map(mode_str);
    Ok(json!({
        "mode_override": mode_override,
        "overrides": overrides,
    }))
}

async fn list_overrides(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    Ok(Json(overrides_json(&state, &rt).await?))
}

fn bad_request(rt: &GuiRuntime, message: &str) -> ApiError {
    ApiError::bad_request(redact(message, &rt.redactor))
}

fn effective_language_family(state: &AppState) -> ChineseFamily {
    let live = state
        .live
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    live.effective_config(&state.config).language.chinese_family
}

async fn reload_live(state: &AppState, rt: &GuiRuntime) -> Result<(), ApiError> {
    let loaded = load_live_state(&state.store)
        .await
        .map_err(|error| store_error(rt, error))?;
    *state
        .live
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = loaded;
    Ok(())
}

fn engine_error(rt: &GuiRuntime, error: EngineError) -> ApiError {
    match error {
        EngineError::ItemNotFound(_) => ApiError::not_found(),
        EngineError::Conflict(code) => match code.as_str() {
            "item_busy" => ApiError::new(StatusCode::CONFLICT, "item_busy", "item is busy"),
            "dry_run_active" => {
                ApiError::new(StatusCode::CONFLICT, "dry_run_active", "dry run is active")
            }
            "no_file_id" => {
                ApiError::new(StatusCode::CONFLICT, "no_file_id", "item has no file id")
            }
            _ => ApiError::internal(&rt.redactor, format!("conflict: {code}")),
        },
        other => ApiError::internal(&rt.redactor, other.to_string()),
    }
}

#[derive(Deserialize)]
struct ModeBody {
    mode: String,
}

async fn set_mode_override(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ModeBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(body) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;
    let value = match body.mode.as_str() {
        "dry_run" | "enforce" | "inherit" => body.mode,
        _ => return Err(bad_request(&rt, "invalid mode")),
    };
    let stored = if value == "inherit" {
        None
    } else {
        Some(value.as_str())
    };
    state
        .store
        .set_gui_setting("engine_mode", stored, now_ms())
        .await
        .map_err(|error| store_error(&rt, error))?;
    reload_live(&state, &rt).await?;
    Ok(Json(overrides_json(&state, &rt).await?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsPutBody {
    #[serde(default)]
    webhook_token: Option<String>,
    #[serde(default)]
    clear_webhook_token: bool,
    path_map: BTreeMap<String, String>,
    language: LanguageConfig,
    engine: EngineConfig,
    probe: ProbeConfig,
    remediation: RemediationConfig,
    polling: PollingConfig,
    notify: NotifyConfig,
    force_import: ForceImportConfig,
    hydra: SettingsHydraInput,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsHydraInput {
    enabled: bool,
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    tv_categories: Vec<u32>,
    movie_categories: Vec<u32>,
}

fn redact_value(value: &mut Value, redactor: &RedactSet) {
    match value {
        Value::String(text) => *text = redact(text, redactor),
        Value::Array(items) => {
            for item in items {
                redact_value(item, redactor);
            }
        }
        Value::Object(map) => {
            let entries = std::mem::take(map);
            for (key, mut item) in entries {
                redact_value(&mut item, redactor);
                map.insert(redact(&key, redactor), item);
            }
        }
        _ => {}
    }
}

fn settings_body(state: &AppState, redactor: &RedactSet) -> Value {
    let (live, baseline) = {
        let live = state
            .live
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let baseline = live.runtime_settings(&state.config);
        (live, baseline)
    };
    let webhook_token_set = !baseline.webhook_token.is_empty();
    let suffix = if webhook_token_set { "/<token>" } else { "" };
    let webhook_path_template = format!("/webhook/{{instance_name}}{suffix}");
    let webhook_paths: Vec<Value> = state
        .instances
        .configs()
        .into_iter()
        .map(|instance| {
            json!({
                "instance": instance.name,
                "path": format!("/webhook/{}{suffix}", instance.name),
            })
        })
        .collect();
    let hydra_enabled = baseline.hydra.is_some();
    let hydra_cfg = baseline
        .hydra
        .clone()
        .unwrap_or_else(|| RuntimeHydraConfig {
            base_url: String::new(),
            api_key: String::new(),
            tv_categories: vec![5030, 5040],
            movie_categories: vec![2000],
        });
    let hydra_api_key_set = match &live.settings {
        Some(settings) => settings
            .hydra
            .as_ref()
            .is_some_and(|hydra| !hydra.api_key.trim().is_empty()),
        None => state.engine.static_hydra_api_key().is_some(),
    };
    let mut body = json!({
        "server": {
            "webhook_token_set": webhook_token_set,
            "webhook_path_template": webhook_path_template,
            "webhook_paths": webhook_paths,
        },
        "path_map": baseline.path_map,
        "language": baseline.language,
        "engine": baseline.engine,
        "probe": baseline.probe,
        "remediation": baseline.remediation,
        "polling": baseline.polling,
        "notify": baseline.notify,
        "force_import": baseline.force_import,
        "hydra": {
            "enabled": hydra_enabled,
            "base_url": hydra_cfg.base_url,
            "tv_categories": hydra_cfg.tv_categories,
            "movie_categories": hydra_cfg.movie_categories,
            "api_key_set": hydra_api_key_set,
        },
    });
    redact_value(&mut body, redactor);
    body
}

async fn get_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    Ok(Json(settings_body(&state, &rt.redactor)))
}

async fn put_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<SettingsPutBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(body) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;

    let (current_token, current_hydra_key) = {
        let live = state
            .live
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let effective_token = live.effective_config(&state.config).server.webhook_token;
        let stored_key = live
            .settings
            .as_ref()
            .and_then(|settings| settings.hydra.as_ref())
            .map(|hydra| hydra.api_key.clone())
            .filter(|key| !key.trim().is_empty());
        let hydra_key = match &live.settings {
            Some(_) => stored_key,
            None => state.engine.static_hydra_api_key(),
        };
        (effective_token, hydra_key)
    };

    let webhook_token = if body.clear_webhook_token {
        String::new()
    } else {
        match body
            .webhook_token
            .as_ref()
            .filter(|token| !token.is_empty())
        {
            Some(token) => token.clone(),
            None => current_token,
        }
    };

    let hydra = if body.hydra.enabled {
        let new_key = body
            .hydra
            .api_key
            .as_deref()
            .filter(|key| !key.trim().is_empty())
            .map(str::to_string);
        let api_key = new_key
            .or(current_hydra_key)
            .ok_or_else(|| bad_request(&rt, "hydra.api_key is required when hydra is enabled"))?;
        Some(RuntimeHydraConfig {
            base_url: body.hydra.base_url,
            api_key,
            tv_categories: body.hydra.tv_categories,
            movie_categories: body.hydra.movie_categories,
        })
    } else {
        None
    };

    let mut settings = RuntimeSettings {
        webhook_token,
        path_map: body.path_map,
        language: body.language,
        engine: body.engine,
        probe: body.probe,
        remediation: body.remediation,
        polling: body.polling,
        notify: body.notify,
        force_import: body.force_import,
        hydra,
    };
    if let Err(error) = settings.validate() {
        let mut secrets = rt.redactor.secrets();
        if !settings.webhook_token.is_empty() {
            secrets.push(settings.webhook_token.clone());
        }
        if let Some(hydra) = &settings.hydra {
            if !hydra.api_key.is_empty() {
                secrets.push(hydra.api_key.clone());
            }
        }
        let candidate_redactor = RedactSet::from_values(secrets);
        return Err(ApiError::bad_request(redact(
            &error.to_string(),
            &candidate_redactor,
        )));
    }

    let json = serde_json::to_string(&settings)
        .map_err(|error| ApiError::internal(&rt.redactor, error.to_string()))?;
    state
        .store
        .set_gui_setting("runtime_settings", Some(&json), now_ms())
        .await
        .map_err(|error| store_error(&rt, error))?;
    if !settings.webhook_token.is_empty() {
        rt.redactor.add_secret(settings.webhook_token.clone());
    }
    if let Some(hydra) = &settings.hydra {
        if !hydra.api_key.is_empty() {
            rt.redactor.add_secret(hydra.api_key.clone());
        }
    }
    reload_live(&state, &rt).await?;
    state.poll_trigger.notify_one();
    Ok(Json(settings_body(&state, &rt.redactor)))
}

#[derive(Deserialize)]
struct OverrideWriteBody {
    scope: String,
    #[serde(default)]
    instance: Option<String>,
    kind: String,
    match_type: String,
    match_value: String,
    #[serde(default)]
    languages: Option<Vec<String>>,
    #[serde(default)]
    check_mode: Option<String>,
}

async fn write_override(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<OverrideWriteBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(body) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;

    let scope = match body.scope.as_str() {
        "global" | "instance" => body.scope,
        _ => return Err(bad_request(&rt, "invalid scope")),
    };
    let kind = match body.kind.as_str() {
        "sonarr" | "radarr" => body.kind,
        _ => return Err(bad_request(&rt, "invalid kind")),
    };
    let match_type = match body.match_type.as_str() {
        "id" | "title" => body.match_type,
        _ => return Err(bad_request(&rt, "invalid match_type")),
    };
    match match_type.as_str() {
        "id" => {
            if body.match_value.is_empty()
                || !body.match_value.bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err(bad_request(&rt, "invalid id match_value"));
            }
        }
        "title" => {
            if body.match_value.trim().is_empty() {
                return Err(bad_request(&rt, "title match_value must not be empty"));
            }
        }
        _ => unreachable!(),
    }
    let instance = if scope == "instance" {
        let name = body.instance.as_deref().unwrap_or("");
        let Some(configured) = state.instances.config(name) else {
            return Err(bad_request(&rt, "unknown instance"));
        };
        if enum_string(&configured.kind) != kind {
            return Err(bad_request(&rt, "instance kind mismatch"));
        }
        name.to_string()
    } else {
        String::new()
    };

    let languages_json = match body.languages {
        Some(raw_languages) => {
            if raw_languages.is_empty() {
                return Err(bad_request(&rt, "languages must not be empty"));
            }
            let family = effective_language_family(&state);
            let mut codes = Vec::with_capacity(raw_languages.len());
            for raw in &raw_languages {
                let code = normalise_config_language(raw, family)
                    .ok_or_else(|| bad_request(&rt, "invalid language"))?;
                codes.push(code);
            }
            Some(
                serde_json::to_string(&codes)
                    .map_err(|error| ApiError::internal(&rt.redactor, error.to_string()))?,
            )
        }
        None => None,
    };
    let check_mode = match body.check_mode {
        Some(raw) => match raw.as_str() {
            "audio" | "subtitles" | "any" | "all" => Some(raw),
            _ => return Err(bad_request(&rt, "invalid check_mode")),
        },
        None => None,
    };
    if languages_json.is_none() && check_mode.is_none() {
        return Err(bad_request(
            &rt,
            "at least one of languages or check_mode is required",
        ));
    }

    let write = GuiOverrideWrite {
        scope,
        instance,
        kind,
        match_type,
        match_value: body.match_value,
        languages_json,
        check_mode,
    };
    let row = state
        .store
        .upsert_gui_override(&write, now_ms())
        .await
        .map_err(|error| store_error(&rt, error))?;
    reload_live(&state, &rt).await?;
    let view = override_view(&row, &rt.redactor)?;
    Ok(Json(json!({"override": view})))
}

async fn delete_override(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Ok(id) = id.parse::<i64>() else {
        return Err(ApiError::not_found());
    };
    let deleted = state
        .store
        .delete_gui_override(id)
        .await
        .map_err(|error| store_error(&rt, error))?;
    if !deleted {
        return Err(ApiError::not_found());
    }
    reload_live(&state, &rt).await?;
    Ok(Json(json!({"deleted": true})))
}

fn instance_kind_text(kind: InstanceKind) -> &'static str {
    match kind {
        InstanceKind::Sonarr => "sonarr",
        InstanceKind::Radarr => "radarr",
    }
}

fn parse_check_mode_text(value: &str) -> Option<CheckMode> {
    match value {
        "audio" => Some(CheckMode::Audio),
        "subtitles" => Some(CheckMode::Subtitles),
        "any" => Some(CheckMode::Any),
        "all" => Some(CheckMode::All),
        _ => None,
    }
}

/// Converts a stored GUI instance row into the runtime instance config.
/// Used by main boot wiring and GUI handlers.
pub fn instance_config_from_row(row: &GuiInstanceRow) -> Result<InstanceConfig, String> {
    let kind = match row.kind.as_str() {
        "sonarr" => InstanceKind::Sonarr,
        "radarr" => InstanceKind::Radarr,
        other => return Err(format!("invalid instance kind {other:?}")),
    };
    let default_languages = match &row.default_languages_json {
        Some(text) => Some(
            serde_json::from_str::<Vec<String>>(text)
                .map_err(|error| format!("invalid default_languages_json: {error}"))?,
        ),
        None => None,
    };
    let check_mode = match row.check_mode.as_deref() {
        Some(value) => Some(
            parse_check_mode_text(value).ok_or_else(|| format!("invalid check_mode {value:?}"))?,
        ),
        None => None,
    };
    Ok(InstanceConfig {
        kind,
        name: row.name.clone(),
        base_url: row.base_url.clone(),
        url_base: row.url_base.clone(),
        api_key_env: String::new(),
        default_languages,
        check_mode,
    })
}

fn build_instance_config(
    name: String,
    kind: InstanceKind,
    base_url: String,
    url_base: String,
    default_languages: Option<Vec<String>>,
    check_mode: Option<String>,
) -> InstanceConfig {
    InstanceConfig {
        kind,
        name,
        base_url,
        url_base,
        api_key_env: String::new(),
        default_languages,
        check_mode: check_mode.as_deref().and_then(parse_check_mode_text),
    }
}

fn validate_instance_kind(rt: &GuiRuntime, raw: &str) -> Result<InstanceKind, ApiError> {
    match raw {
        "sonarr" => Ok(InstanceKind::Sonarr),
        "radarr" => Ok(InstanceKind::Radarr),
        _ => Err(bad_request(rt, "invalid kind")),
    }
}

fn validate_base_url(rt: &GuiRuntime, value: &str) -> Result<(), ApiError> {
    let parsed = reqwest::Url::parse(value)
        .map_err(|error| bad_request(rt, &format!("invalid base_url: {error}")))?;
    let empty_authority = value
        .split_once("://")
        .is_none_or(|(_, rest)| rest.starts_with('/'));
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || empty_authority
    {
        return Err(bad_request(
            rt,
            "invalid base_url (must be absolute http or https URL)",
        ));
    }
    Ok(())
}

fn validate_url_base(rt: &GuiRuntime, value: &str) -> Result<String, ApiError> {
    if !value.is_empty() && !value.starts_with('/') {
        return Err(bad_request(
            rt,
            "invalid url_base (must be empty or start with '/')",
        ));
    }
    Ok(value.trim_end_matches('/').to_string())
}

fn validate_instance_languages(
    state: &AppState,
    rt: &GuiRuntime,
    raw: Option<Vec<String>>,
) -> Result<(Option<Vec<String>>, Option<String>), ApiError> {
    let Some(values) = raw else {
        return Ok((None, None));
    };
    if values.is_empty() {
        return Err(bad_request(rt, "default_languages must not be empty"));
    }
    let family = effective_language_family(state);
    let mut codes: Vec<String> = Vec::with_capacity(values.len());
    for raw in &values {
        let code = normalise_config_language(raw, family)
            .ok_or_else(|| bad_request(rt, "invalid default_languages entry"))?;
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    let json = serde_json::to_string(&codes)
        .map_err(|error| ApiError::internal(&rt.redactor, error.to_string()))?;
    Ok((Some(codes), Some(json)))
}

fn validate_instance_check_mode(
    rt: &GuiRuntime,
    raw: Option<String>,
) -> Result<Option<String>, ApiError> {
    match raw {
        Some(value) if parse_check_mode_text(&value).is_some() => Ok(Some(value)),
        Some(_) => Err(bad_request(rt, "invalid check_mode")),
        None => Ok(None),
    }
}

fn instance_store_error(rt: &GuiRuntime, error: StoreError) -> ApiError {
    match error {
        StoreError::Invalid(message) => bad_request(rt, &message),
        other => store_error(rt, other),
    }
}

fn instance_view(
    row: &GuiInstanceRow,
    state: &AppState,
    redactor: &RedactSet,
) -> Result<InstanceView, ApiError> {
    let default_languages = match &row.default_languages_json {
        Some(text) => Some(serde_json::from_str::<Vec<String>>(text).map_err(|error| {
            ApiError::internal(redactor, format!("invalid default_languages_json: {error}"))
        })?),
        None => None,
    };
    let snapshot = state.health.snapshot(&row.name);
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
    Ok(InstanceView {
        name: red_string(&row.name, redactor),
        kind: row.kind.clone(),
        base_url: red_string(&row.base_url, redactor),
        url_base: red_string(&row.url_base, redactor),
        default_languages: default_languages.map(|codes| {
            codes
                .into_iter()
                .map(|code| red_string(&code, redactor))
                .collect()
        }),
        check_mode: red_opt(row.check_mode.clone(), redactor),
        api_key_set: !row.api_key.is_empty(),
        health: health.to_string(),
        consecutive_failures,
        next_poll_at_ms,
    })
}

async fn probe_instance_health(
    state: &AppState,
    rt: &GuiRuntime,
    name: &str,
) -> (bool, Option<String>) {
    let Some(entry) = state.instances.get(name) else {
        return (true, None);
    };
    match entry.client.api_version().await {
        Ok(info) => {
            tracing::info!(
                instance = %name,
                version = %info.current,
                deprecated = ?info.deprecated,
                "arr api version detected"
            );
        }
        Err(err) => {
            tracing::info!(
                instance = %name,
                error = %redact(&err.to_string(), &rt.redactor),
                "arr api version unavailable; using /api/v3"
            );
        }
    }
    let outcome = match entry.client.status().await {
        Ok(_) => Ok(()),
        Err(err) => Err(Some(err.kind().health_kind().to_string())),
    };
    match outcome {
        Ok(()) => {
            state.health.record_boot(name, true, None);
            (true, None)
        }
        Err(error_kind) => {
            state.health.record_boot(name, false, error_kind.clone());
            (false, error_kind)
        }
    }
}

async fn list_instances(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let rows = state
        .store
        .list_gui_instances()
        .await
        .map_err(|error| store_error(&rt, error))?;
    let mut instances = Vec::with_capacity(rows.len());
    for row in &rows {
        instances.push(instance_view(row, &state, &rt.redactor)?);
    }
    Ok(Json(json!({"instances": instances})))
}

async fn create_instance(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<InstanceInput>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(input) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;
    let InstanceInput {
        name: input_name,
        kind: kind_raw,
        base_url,
        url_base: url_base_raw,
        api_key: api_key_raw,
        default_languages: languages_raw,
        check_mode: check_mode_raw,
    } = input;
    let name = input_name.unwrap_or_default();
    validate_instance_name(&name).map_err(|error| bad_request(&rt, &error.to_string()))?;
    let kind = validate_instance_kind(&rt, &kind_raw)?;
    validate_base_url(&rt, &base_url)?;
    let url_base = validate_url_base(&rt, &url_base_raw)?;
    let api_key = match api_key_raw {
        Some(key) if !key.is_empty() => key,
        _ => return Err(bad_request(&rt, "api_key is required")),
    };
    let (default_languages, default_languages_json) =
        validate_instance_languages(&state, &rt, languages_raw)?;
    let check_mode = validate_instance_check_mode(&rt, check_mode_raw)?;
    let write = GuiInstanceWrite {
        name: name.clone(),
        kind: instance_kind_text(kind).to_string(),
        base_url,
        url_base: url_base.clone(),
        api_key: Some(api_key),
        default_languages_json,
        check_mode: check_mode.clone(),
    };
    let row = state
        .store
        .create_gui_instance(&write, now_ms())
        .await
        .map_err(|error| instance_store_error(&rt, error))?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "conflict",
                "instance name already exists",
            )
        })?;
    let config = build_instance_config(
        row.name.clone(),
        kind,
        row.base_url.clone(),
        row.url_base.clone(),
        default_languages,
        check_mode,
    );
    state.instances.upsert_config(config, row.api_key.clone());
    let (boot_ok, boot_error) = probe_instance_health(&state, &rt, &row.name).await;
    state
        .engine
        .reload_instance_cache(&row.name, now_ms())
        .await;
    reapply_boot_health(&state, &row.name, boot_ok, boot_error);
    let view = instance_view(&row, &state, &rt.redactor)?;
    Ok(Json(json!({"instance": view})))
}

async fn update_instance(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: Result<Json<InstanceInput>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(input) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;
    let InstanceInput {
        name: input_name,
        kind: kind_raw,
        base_url,
        url_base: url_base_raw,
        api_key: api_key_raw,
        default_languages: languages_raw,
        check_mode: check_mode_raw,
    } = input;
    validate_instance_name(&name).map_err(|error| bad_request(&rt, &error.to_string()))?;
    if let Some(body_name) = input_name.as_deref() {
        if body_name != name {
            return Err(bad_request(&rt, "instance name mismatch"));
        }
    }
    if state
        .store
        .get_gui_instance(&name)
        .await
        .map_err(|error| store_error(&rt, error))?
        .is_none()
    {
        return Err(ApiError::not_found());
    }
    let kind = validate_instance_kind(&rt, &kind_raw)?;
    validate_base_url(&rt, &base_url)?;
    let url_base = validate_url_base(&rt, &url_base_raw)?;
    let api_key = api_key_raw.filter(|key| !key.is_empty());
    let (default_languages, default_languages_json) =
        validate_instance_languages(&state, &rt, languages_raw)?;
    let check_mode = validate_instance_check_mode(&rt, check_mode_raw)?;
    let write = GuiInstanceWrite {
        name: name.clone(),
        kind: instance_kind_text(kind).to_string(),
        base_url,
        url_base: url_base.clone(),
        api_key,
        default_languages_json,
        check_mode: check_mode.clone(),
    };
    let row = state
        .store
        .upsert_gui_instance(&write, now_ms())
        .await
        .map_err(|error| instance_store_error(&rt, error))?;
    let config = build_instance_config(
        row.name.clone(),
        kind,
        row.base_url.clone(),
        row.url_base.clone(),
        default_languages,
        check_mode,
    );
    state.instances.upsert_config(config, row.api_key.clone());
    let (boot_ok, boot_error) = probe_instance_health(&state, &rt, &row.name).await;
    state
        .engine
        .reload_instance_cache(&row.name, now_ms())
        .await;
    reapply_boot_health(&state, &row.name, boot_ok, boot_error);
    let view = instance_view(&row, &state, &rt.redactor)?;
    Ok(Json(json!({"instance": view})))
}

fn reapply_boot_health(state: &AppState, name: &str, boot_ok: bool, boot_error: Option<String>) {
    // Cache reload calls the health-wrapped metadata client and can change
    // the tracker or queue transition events. Restore the boot outcome from
    // the status probe and drop boot-era events for this instance.
    state.health.record_boot(name, boot_ok, boot_error);
    state.health.discard_events_for(name);
}

async fn delete_instance(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let deleted = state
        .store
        .delete_gui_instance(&name)
        .await
        .map_err(|error| store_error(&rt, error))?;
    if !deleted {
        return Err(ApiError::not_found());
    }
    state.instances.remove(&name);
    state.engine.forget_instance_cache(&name);
    Ok(Json(json!({"deleted": true})))
}

async fn test_instance(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<InstanceInput>, JsonRejection>,
) -> Result<Json<TestConnectionResult>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(input) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;
    let InstanceInput {
        name: input_name,
        kind: kind_raw,
        base_url,
        url_base: url_base_raw,
        api_key: api_key_raw,
        default_languages: languages_raw,
        check_mode: check_mode_raw,
    } = input;
    if let Some(name) = input_name.as_deref() {
        validate_instance_name(name).map_err(|error| bad_request(&rt, &error.to_string()))?;
    }
    let kind = validate_instance_kind(&rt, &kind_raw)?;
    validate_base_url(&rt, &base_url)?;
    let url_base = validate_url_base(&rt, &url_base_raw)?;
    let (default_languages, _default_languages_json) =
        validate_instance_languages(&state, &rt, languages_raw)?;
    let check_mode = validate_instance_check_mode(&rt, check_mode_raw)?;
    let api_key = match api_key_raw {
        Some(key) if !key.is_empty() => key,
        _ => {
            let Some(name) = input_name.as_deref() else {
                return Err(bad_request(&rt, "api_key is required"));
            };
            match state
                .store
                .get_gui_instance(name)
                .await
                .map_err(|error| store_error(&rt, error))?
            {
                Some(row) if !row.api_key.is_empty() => row.api_key,
                Some(_) | None => return Err(bad_request(&rt, "api_key is required")),
            }
        }
    };
    let config = build_instance_config(
        input_name.unwrap_or_default(),
        kind,
        base_url,
        url_base,
        default_languages,
        check_mode,
    );
    let result = state.instances.test_connection(&config, api_key).await;
    Ok(Json(result))
}

async fn item_action_payload(
    state: &AppState,
    rt: &GuiRuntime,
    item_key: &str,
    result: ProcessResult,
) -> Result<Value, ApiError> {
    // Dispatch each trigger once. The engine transaction already wrote the
    // notify_log dedup row; dispatch only sends the outbound HTTP request
    // (same contract as the webhook and poller paths).
    for trigger in &result.notifications {
        if let Err(err) = state.notify.dispatch(trigger).await {
            tracing::warn!(
                item = %trigger.item_key,
                event = trigger.event.as_str(),
                error = %redact(&err.to_string(), &rt.redactor),
                "GUI outbound notify failed"
            );
        }
    }
    let row = state
        .store
        .get_item(item_key)
        .await
        .map_err(|error| store_error(rt, error))?
        .ok_or_else(ApiError::not_found)?;
    let notifications: Vec<Value> = result
        .notifications
        .iter()
        .map(|trigger| {
            json!({
                "event": trigger.event.as_str(),
                "state": red_string(&trigger.state, &rt.redactor),
                "reason": red_string(&trigger.reason, &rt.redactor),
                "actions": trigger
                    .actions
                    .iter()
                    .map(|action| red_string(action, &rt.redactor))
                    .collect::<Vec<_>>(),
            })
        })
        .collect();
    let family = effective_language_family(state);
    Ok(json!({
        "item": item_view(&row, &rt.redactor, family)?,
        "notifications": notifications,
    }))
}

async fn item_action_response(
    state: &AppState,
    rt: &GuiRuntime,
    item_key: &str,
    result: ProcessResult,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        item_action_payload(state, rt, item_key, result).await?,
    ))
}

async fn recheck_item(
    State(state): State<AppState>,
    Path(item_key): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let result = state
        .engine
        .gui_recheck(&item_key, now_ms())
        .await
        .map_err(|error| engine_error(&rt, error))?;
    item_action_response(&state, &rt, &item_key, result).await
}

async fn force_remediate_item(
    State(state): State<AppState>,
    Path(item_key): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let result = state
        .engine
        .gui_force_remediate(&item_key, now_ms())
        .await
        .map_err(|error| engine_error(&rt, error))?;
    item_action_response(&state, &rt, &item_key, result).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BulkItemsBody {
    item_keys: Vec<String>,
}

fn validate_bulk_item_keys(rt: &GuiRuntime, keys: Vec<String>) -> Result<Vec<String>, ApiError> {
    if keys.is_empty() {
        return Err(bad_request(rt, "item_keys must not be empty"));
    }
    if keys.len() > BULK_ITEMS_MAX {
        return Err(bad_request(rt, "too many item_keys"));
    }
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::with_capacity(keys.len());
    for key in keys {
        if key.is_empty() {
            return Err(bad_request(rt, "item_key must not be empty"));
        }
        if !seen.insert(key.clone()) {
            return Err(bad_request(rt, "duplicate item_key"));
        }
        ordered.push(key);
    }
    Ok(ordered)
}

fn item_result_json(
    item_key: String,
    status: u16,
    error: Option<String>,
    message: Option<String>,
    payload: Option<Value>,
) -> Value {
    let (item, notifications) = match payload {
        Some(payload) => (payload["item"].clone(), payload["notifications"].clone()),
        None => (Value::Null, json!([])),
    };
    json!({
        "item_key": item_key,
        "status": status,
        "error": error,
        "message": message,
        "item": item,
        "notifications": notifications,
    })
}

#[derive(Clone, Copy)]
enum BulkItemAction {
    Recheck,
    ForceRemediate,
}

async fn run_bulk_item_action(
    state: &AppState,
    rt: &GuiRuntime,
    keys: Vec<String>,
    action: BulkItemAction,
) -> Value {
    let mut results = Vec::with_capacity(keys.len());
    for key in keys {
        let item_key = red_string(&key, &rt.redactor);
        let now = now_ms();
        let outcome = match action {
            BulkItemAction::Recheck => state.engine.gui_recheck(&key, now).await,
            BulkItemAction::ForceRemediate => state.engine.gui_force_remediate(&key, now).await,
        };
        let result = match outcome {
            Ok(result) => match item_action_payload(state, rt, &key, result).await {
                Ok(payload) => item_result_json(item_key, 200, None, None, Some(payload)),
                Err(api) => item_result_json(
                    item_key,
                    api.status.as_u16(),
                    Some(api.code),
                    Some(api.message),
                    None,
                ),
            },
            Err(error) => {
                let api = engine_error(rt, error);
                item_result_json(
                    item_key,
                    api.status.as_u16(),
                    Some(api.code),
                    Some(api.message),
                    None,
                )
            }
        };
        results.push(result);
    }
    json!({"results": results})
}

async fn bulk_recheck_items(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<BulkItemsBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(body) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;
    let keys = validate_bulk_item_keys(&rt, body.item_keys)?;
    Ok(Json(
        run_bulk_item_action(&state, &rt, keys, BulkItemAction::Recheck).await,
    ))
}

async fn bulk_force_remediate_items(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<BulkItemsBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let Json(body) = body.map_err(|_| bad_request(&rt, "invalid request body"))?;
    let keys = validate_bulk_item_keys(&rt, body.item_keys)?;
    if state.engine.effective_mode() != EngineMode::Enforce {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "dry_run_active",
            "dry run is active",
        ));
    }
    Ok(Json(
        run_bulk_item_action(&state, &rt, keys, BulkItemAction::ForceRemediate).await,
    ))
}

#[derive(Deserialize)]
struct DeleteFileBody {
    #[serde(default)]
    confirm: Option<String>,
}

async fn delete_item_file(
    State(state): State<AppState>,
    Path(item_key): Path<String>,
    headers: HeaderMap,
    body: Result<Json<DeleteFileBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let confirmed = match body {
        Ok(Json(body)) => body.confirm.as_deref() == Some("DELETE"),
        Err(_) => false,
    };
    if !confirmed {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "confirm_required",
            "delete confirmation required",
        ));
    }
    let result = state
        .engine
        .gui_delete_file(&item_key, now_ms())
        .await
        .map_err(|error| engine_error(&rt, error))?;
    Ok(Json(json!({
        "outcome": result.outcome,
        "message": red_string(&result.message, &rt.redactor),
    })))
}

async fn poll_now(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    state.poll_trigger.notify_one();
    Ok((StatusCode::ACCEPTED, Json(json!({"triggered": true}))))
}

fn library_scan_report_json(report: &LibraryScanReport, redactor: &RedactSet) -> Value {
    let instances: Vec<Value> = report
        .instances
        .iter()
        .map(|entry| {
            json!({
                "instance": red_string(&entry.instance, redactor),
                "kind": entry.kind,
                "scanned": entry.scanned,
                "created": entry.created,
                "revived": entry.revived,
                "unchanged": entry.unchanged,
                "failed": entry.failed,
                "error": entry.error.as_deref().map(|error| red_string(error, redactor)),
            })
        })
        .collect();
    json!({
        "scanned": report.scanned,
        "created": report.created,
        "revived": report.revived,
        "unchanged": report.unchanged,
        "failed": report.failed,
        "instances": instances,
    })
}

async fn scan_library_now(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (session, rt) = require_auth(&state, &headers, now_ms())?;
    require_csrf(&rt, &headers, &session)?;
    let already_running = {
        let mut guard = rt
            .library_scan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.running {
            true
        } else {
            guard.running = true;
            guard.report = None;
            false
        }
    };
    if already_running {
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({"started": false, "running": true})),
        ));
    }

    let engine = state.engine.clone();
    let redactor = rt.redactor.clone();
    let trigger = state.poll_trigger.clone();
    let rt_task = rt.clone();
    tokio::spawn(async move {
        let report = scan_library(&engine, &redactor, now_ms()).await;
        {
            let mut guard = rt_task
                .library_scan
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.report = Some(report);
            guard.running = false;
        }
        trigger.notify_one();
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"started": true, "running": true})),
    ))
}

async fn scan_library_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (_session, rt) = require_auth(&state, &headers, now_ms())?;
    let guard = rt
        .library_scan
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let report = guard
        .report
        .as_ref()
        .map(|report| library_scan_report_json(report, &rt.redactor));
    Ok(Json(json!({
        "running": guard.running,
        "report": report,
    })))
}
