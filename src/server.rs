//! axum webhook/health routes, `check` and `healthcheck` CLI implementations,
//! and the server entry point (§14).

use crate::config::{
    effective_port, load_check_config, load_config_with_env, CheckConfig, Config, InstanceConfig,
    InstanceKind,
};
use crate::engine::{format_episode_label, DownloadPayload, Engine};
use crate::evidence::{
    CheckMode, Corroboration, EvidenceSource, ExpectedLanguages, ReasonCode, Verdict,
};
use crate::gui::GuiRuntime;
use crate::health::{HealthRegistry, InstanceHealthState};
use crate::instances::InstanceManager;
use crate::lang::{normalise_config_language, ChineseFamily};
use crate::live::LiveState;
use crate::notify::{NotifyError, NotifyService};
use crate::probe::{ProbeError, ProbeService};
use crate::redact::{redact, RedactSet};
use crate::store::{make_item_key, Store, StoreError};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use thiserror::Error;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const DEFAULT_CONFIG_PATH: &str = "/config/config.toml";
const CONFIG_PATH_ENV: &str = "SONARRI18N_CONFIG";

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("config error: {0}")]
    Config(#[from] crate::config::ConfigError),
    #[error("probe error: {0}")]
    Probe(#[from] ProbeError),
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("notify error: {0}")]
    Notify(#[from] NotifyError),
    #[error("usage error: {0}")]
    Usage(String),
    #[error("server IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("server error: {0}")]
    Other(String),
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub store: Arc<Store>,
    pub engine: Arc<Engine>,
    pub probe: Arc<ProbeService>,
    pub health: Arc<HealthRegistry>,
    pub instances: Arc<InstanceManager>,
    pub notify: Arc<NotifyService>,
    pub live: Arc<RwLock<LiveState>>,
    pub poll_trigger: Arc<Notify>,
    pub gui: Option<Arc<GuiRuntime>>,
}

/// Exact §14 `check` CLI JSON shape. `corroboration` is omitted when disabled.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckOutput {
    pub verdict: Verdict,
    pub reason: ReasonCode,
    pub evidence_source: EvidenceSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corroboration: Option<Corroboration>,
    pub expected: Vec<String>,
    pub audio: Vec<String>,
    pub subtitles: Vec<String>,
    pub path: String,
}

pub fn router(state: AppState) -> Router {
    router_with_redactor(state, Arc::new(RedactSet::empty()))
}

/// Builds the router with the shared redaction set attached to the HTTP
/// access logger. Webhook token paths are logged only as
/// `/webhook/<instance_name>/[TOKEN]` (§14).
pub fn router_with_redactor(state: AppState, redactor: Arc<RedactSet>) -> Router {
    Router::new()
        .route("/webhook/{instance_name}", post(webhook_bare))
        .route("/webhook/{instance_name}/{token}", post(webhook_with_token))
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(crate::gui::routes())
        .layer(axum::middleware::from_fn_with_state(redactor, access_log))
        .with_state(state)
}

async fn access_log(
    State(redactor): State<Arc<RedactSet>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let safe_uri = redact(&uri.to_string(), &redactor);
    let response = next.run(request).await;
    let status = response.status().as_u16();
    tracing::info!(
        method = %method,
        path = %safe_uri,
        status,
        "http access"
    );
    response
}

/// Constant-time comparison of the path token with the configured token.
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

async fn webhook_bare(
    State(state): State<AppState>,
    Path(instance_name): Path<String>,
    body: Bytes,
) -> StatusCode {
    handle_webhook(state, instance_name, None, &body).await
}

async fn webhook_with_token(
    State(state): State<AppState>,
    Path((instance_name, token)): Path<(String, String)>,
    body: Bytes,
) -> StatusCode {
    handle_webhook(state, instance_name, Some(&token), &body).await
}

async fn handle_webhook(
    state: AppState,
    instance_name: String,
    token: Option<&str>,
    body: &[u8],
) -> StatusCode {
    // 1. Exact runtime instance name first, before any token work.
    let Some(instance_config) = state.instances.config(&instance_name) else {
        tracing::debug!(instance = %instance_name, "unknown webhook instance");
        return StatusCode::NOT_FOUND;
    };

    // 2. Path token check. The token value is never logged.
    let configured_token = {
        let live = state
            .live
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        live.effective_config(&state.config).server.webhook_token
    };
    if configured_token.is_empty() {
        if token.is_some() {
            return StatusCode::NOT_FOUND;
        }
    } else {
        match token {
            Some(provided) if constant_time_eq(provided, &configured_token) => {}
            _ => return StatusCode::FORBIDDEN,
        }
    }

    // 3. Tolerate non-Download events with 200; bad JSON with 400.
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(err) => {
            tracing::debug!(instance = %instance_name, error = %err, "invalid webhook JSON");
            return StatusCode::BAD_REQUEST;
        }
    };
    let event_type = value
        .get("eventType")
        .or_else(|| value.get("event_type"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if !event_type.eq_ignore_ascii_case("Download") {
        tracing::debug!(
            instance = %instance_name,
            event = %event_type,
            "ignoring non-Download webhook event"
        );
        return StatusCode::OK;
    }
    let payload = match parse_webhook_download_for_instance(&value, &instance_config) {
        Ok(payload) => payload,
        Err(err) => {
            tracing::debug!(instance = %instance_name, error = %err, "invalid Download payload");
            return StatusCode::BAD_REQUEST;
        }
    };

    // 4. Engine consumes the ledger and returns pinned notification triggers.
    let now_ms = Utc::now().timestamp_millis();
    let result = match state.engine.accept_download(&payload, now_ms).await {
        Ok(result) => result,
        Err(err) => {
            tracing::error!(instance = %instance_name, error = %err, "webhook engine error");
            return StatusCode::INTERNAL_SERVER_ERROR;
        }
    };

    // 5. Dispatch each trigger; dispatch only sends HTTP and never inserts
    // notify_log rows (the engine transaction owns those).
    for trigger in result.notifications {
        if let Err(err) = state.notify.dispatch(&trigger).await {
            tracing::warn!(
                instance = %instance_name,
                event = trigger.event.as_str(),
                error = %err,
                "outbound notify failed"
            );
        }
    }

    // 6. Accepted.
    StatusCode::OK
}

fn get_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn get_i64(value: &Value, key: &str) -> Option<i64> {
    let field = value.get(key)?;
    field.as_i64().or_else(|| {
        field
            .as_u64()
            .and_then(|number| i64::try_from(number).ok())
            .or_else(|| field.as_str().and_then(|text| text.parse::<i64>().ok()))
    })
}

fn parse_language_ref(value: &Value) -> Option<crate::arr::LanguageRef> {
    use crate::arr::LanguageRef;
    match value {
        Value::Object(map) => Some(LanguageRef::Object {
            id: map.get("id").and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
            }),
            name: map.get("name").and_then(Value::as_str).map(str::to_string),
        }),
        Value::String(text) => Some(LanguageRef::Name(text.clone())),
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_u64().and_then(|v| i64::try_from(v).ok()))
            .map(LanguageRef::Id),
        _ => None,
    }
}

fn parse_language_refs(value: &Value, key: &str) -> Vec<crate::arr::LanguageRef> {
    let Some(field) = value.get(key) else {
        return Vec::new();
    };
    match field {
        Value::Array(items) => items.iter().filter_map(parse_language_ref).collect(),
        Value::String(text) => text
            .split('/')
            .map(|part| crate::arr::LanguageRef::Name(part.trim().to_string()))
            .filter(|item| match item {
                crate::arr::LanguageRef::Name(name) => !name.is_empty(),
                _ => false,
            })
            .collect(),
        other => parse_language_ref(other).into_iter().collect(),
    }
}

fn episode_numbers(file: &Value) -> Vec<(i64, i64)> {
    let mut pairs = Vec::new();
    if let Some(episodes) = file.get("episodes").and_then(Value::as_array) {
        for episode in episodes {
            let season =
                get_i64(episode, "seasonNumber").or_else(|| get_i64(episode, "season_number"));
            let number =
                get_i64(episode, "episodeNumber").or_else(|| get_i64(episode, "episode_number"));
            if let (Some(season), Some(number)) = (season, number) {
                pairs.push((season, number));
            }
        }
    }
    if pairs.is_empty() {
        if let (Some(season), Some(number)) = (
            get_i64(file, "seasonNumber").or_else(|| get_i64(file, "season_number")),
            get_i64(file, "episodeNumber").or_else(|| get_i64(file, "episode_number")),
        ) {
            pairs.push((season, number));
        }
    }
    pairs
}

fn episode_ids(file: &Value) -> Vec<i64> {
    let mut ids = Vec::new();
    if let Some(episodes) = file.get("episodes").and_then(Value::as_array) {
        for episode in episodes {
            if let Some(id) = get_i64(episode, "id") {
                ids.push(id);
            }
        }
    }
    if ids.is_empty() {
        ids.extend(get_i64(file, "episodeId"));
        ids.extend(get_i64(file, "episode_id"));
        if let Some(episode) = file.get("episode") {
            ids.extend(get_i64(episode, "id"));
        }
    }
    ids
}

/// Tolerantly parses a *arr `Download` webhook into a [`DownloadPayload`].
/// The instance configuration (URL name) decides `kind` and `item_key`.
pub fn parse_webhook_download(
    value: &Value,
    config: &Config,
    instance_name: &str,
) -> Result<DownloadPayload, String> {
    let instance = config
        .instance_by_name(instance_name)
        .ok_or_else(|| format!("unknown instance {instance_name:?}"))?;
    parse_webhook_download_for_instance(value, instance)
}

fn parse_webhook_download_for_instance(
    value: &Value,
    instance: &InstanceConfig,
) -> Result<DownloadPayload, String> {
    let instance_name = instance.name.as_str();
    let kind = instance.kind;

    let (media_obj, file_key) = match kind {
        InstanceKind::Sonarr => (value.get("series"), "episodeFile"),
        InstanceKind::Radarr => (value.get("movie"), "movieFile"),
    };
    let media_obj = media_obj.unwrap_or(&Value::Null);
    let file = value.get(file_key).unwrap_or(&Value::Null);

    let media_id = get_i64(media_obj, "id")
        .or_else(|| {
            get_i64(
                value,
                match kind {
                    InstanceKind::Sonarr => "seriesId",
                    InstanceKind::Radarr => "movieId",
                },
            )
        })
        .ok_or_else(|| "missing media id".to_string())?;
    let title = get_str(media_obj, "title").unwrap_or("").to_string();
    let quality_profile_id =
        get_i64(media_obj, "qualityProfileId").or_else(|| get_i64(media_obj, "quality_profile_id"));
    let original_language = media_obj
        .get("originalLanguage")
        .or_else(|| media_obj.get("original_language"))
        .and_then(parse_language_ref);
    let languages = parse_language_refs(file, "languages");
    let media_info = file
        .get("mediaInfo")
        .or_else(|| file.get("media_info"))
        .and_then(|raw| serde_json::from_value::<crate::evidence::RawMediaInfo>(raw.clone()).ok());

    let episodes = episode_ids(file);
    let episode_label = match kind {
        InstanceKind::Sonarr => format_episode_label(&episode_numbers(file)),
        InstanceKind::Radarr => None,
    };

    Ok(DownloadPayload {
        kind,
        instance: instance_name.to_string(),
        item_key: make_item_key(instance_name, kind, media_id, &episodes),
        media_id,
        title,
        episode_label,
        episode_ids: episodes,
        download_id: get_str(value, "downloadId")
            .or_else(|| get_str(value, "download_id"))
            .map(str::to_string),
        file_id: get_i64(file, "id"),
        path: get_str(file, "path").map(str::to_string),
        size: get_i64(file, "size"),
        mtime: get_i64(file, "mtime").or_else(|| get_i64(file, "mtimeUnix")),
        languages,
        media_info,
        quality_profile_id,
        original_language,
    })
}

async fn healthz() -> Json<Value> {
    Json(serde_json::json!({"status": "ok"}))
}

async fn readyz(State(state): State<AppState>) -> (StatusCode, Json<Value>) {
    let managed_instances = state.instances.configs();
    let config_ok = !managed_instances.is_empty();
    let db_ok = state.store.ping().await.is_ok();
    let ffprobe_ok = state.probe.ffprobe_version().is_some();

    let mut arr = BTreeMap::new();
    for instance in &managed_instances {
        let status = match state.health.snapshot(&instance.name) {
            Some(snapshot) if snapshot.state == InstanceHealthState::Healthy => "ok",
            _ => "unreachable",
        };
        arr.insert(instance.name.clone(), status);
    }
    let ready = config_ok && db_ok && ffprobe_ok;
    let body = serde_json::json!({
        "status": if ready { "ready" } else { "not_ready" },
        "checks": {
            "config": if config_ok { "ok" } else { "error" },
            "db": if db_ok { "ok" } else { "error" },
            "ffprobe": if ffprobe_ok { "ok" } else { "error" },
            "arr": arr,
        }
    });
    (
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(body),
    )
}

fn check_mode(value: &str) -> Result<CheckMode, ServerError> {
    match value.to_ascii_lowercase().as_str() {
        "audio" => Ok(CheckMode::Audio),
        "subtitles" => Ok(CheckMode::Subtitles),
        "any" => Ok(CheckMode::Any),
        "all" => Ok(CheckMode::All),
        _ => Err(ServerError::Usage(format!("invalid --mode {value:?}"))),
    }
}

fn check_expected(
    expected: &[String],
    family: ChineseFamily,
) -> Result<ExpectedLanguages, ServerError> {
    if expected.is_empty() {
        return Err(ServerError::Usage(
            "--expected requires language codes".into(),
        ));
    }
    let mut codes = BTreeSet::new();
    for raw in expected {
        let code = normalise_config_language(raw, family)
            .ok_or_else(|| ServerError::Usage(format!("invalid --expected language {raw:?}")))?;
        codes.insert(code);
    }
    Ok(ExpectedLanguages { codes })
}

/// Runs the `check` subcommand with limited config validation, probe-only
/// evaluation, no *arr calls, and no ledger writes. Returns output plus
/// exit code (`0=Pass`, `1=Fail`, `2=Unknown`); `Err` maps to exit `3`.
pub async fn run_check(
    env: &HashMap<String, String>,
    path: &str,
    expected: &[String],
    mode: Option<&str>,
) -> Result<(CheckOutput, u8), ServerError> {
    let check_config: CheckConfig = load_check_config(env)?;
    let expected_languages = check_expected(expected, check_config.language.chinese_family)?;
    let mode = match mode {
        Some(value) => check_mode(value)?,
        None => check_config.check_mode,
    };
    let probe = ProbeService::from_check_config(&check_config)?;
    let outcome = probe
        .inspect(None, path, None, &expected_languages, mode, None)
        .await;
    let output = CheckOutput {
        verdict: outcome.verdict,
        reason: outcome.reason,
        evidence_source: outcome.evidence_source,
        corroboration: outcome.corroboration,
        expected: expected_languages.codes.into_iter().collect(),
        audio: outcome.audio,
        subtitles: outcome.subtitles,
        path: path.to_string(),
    };
    let exit_code = match outcome.verdict {
        Verdict::Pass => 0,
        Verdict::Fail => 1,
        Verdict::Unknown | Verdict::SkippedManual => 2,
    };
    Ok((output, exit_code))
}

fn config_port(env: &HashMap<String, String>) -> u16 {
    if let Ok(config) = load_config_with_env(env) {
        return config.server.port;
    }
    let path = env
        .get(CONFIG_PATH_ENV)
        .filter(|value| !value.is_empty())
        .map(String::as_str)
        .unwrap_or(DEFAULT_CONFIG_PATH);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.parse::<toml::Value>().ok())
        .and_then(|doc| {
            doc.get("server")
                .and_then(|server| server.get("port"))
                .and_then(toml::Value::as_integer)
        })
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .unwrap_or(8080)
}

/// Runs the `healthcheck` subcommand: `0` on HTTP 200, `1` otherwise.
pub async fn run_healthcheck(env: &HashMap<String, String>) -> Result<u8, ServerError> {
    let port = effective_port(env, config_port(env));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let ok = match client
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .send()
        .await
    {
        Ok(response) => response.status().as_u16() == 200,
        Err(err) => {
            tracing::debug!(error = %err, "healthcheck request failed");
            false
        }
    };
    Ok(if ok { 0 } else { 1 })
}

/// Serves the HTTP API until `shutdown` is cancelled.
pub async fn run_server(state: AppState, shutdown: CancellationToken) -> Result<(), ServerError> {
    run_server_with_redactor(state, Arc::new(RedactSet::empty()), shutdown).await
}

/// Serves the HTTP API with the shared redaction set on the access logger.
pub async fn run_server_with_redactor(
    state: AppState,
    redactor: Arc<RedactSet>,
    shutdown: CancellationToken,
) -> Result<(), ServerError> {
    let addr = format!("{}:{}", state.config.server.host, state.config.server.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!(addr = %addr, "server listening");
    axum::serve(listener, router_with_redactor(state, redactor))
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
        })
        .await?;
    Ok(())
}
