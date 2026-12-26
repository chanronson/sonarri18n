//! Bulk item action API tests: per-item results, validation, mode guard,
//! auth, and CSRF.

mod common;

use async_trait::async_trait;
use serde_json::{json, Value};
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrLanguage, CommandStatus, CustomFormat, DeleteOutcome,
    Episode, EpisodeFile, HistoryPage, HistoryQuery, Movie, MovieFile, QualityProfile, QueueItem,
    ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::Engine;
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::gui::runtime_from_config;
use sonarri18n::health::HealthRegistry;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::poller::Poller;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::new_redact_set;
use sonarri18n::server::{router, AppState};
use sonarri18n::store::{make_item_key, ItemRow, ItemSeed, ItemState, Store};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use tokio_util::sync::CancellationToken;

const USERNAME: &str = "admin";
const PASSWORD: &str = "gui-super-secret-pw";
const SONARR_KEY: &str = "arr-super-secret-111";
const RADARR_KEY: &str = "arr-super-secret-222";

struct ScriptedArr {
    state: Mutex<()>,
}

impl ScriptedArr {
    fn new() -> Self {
        ScriptedArr {
            state: Mutex::new(()),
        }
    }
}

#[async_trait]
impl ArrClient for ScriptedArr {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }
    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }
    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        Ok(Vec::new())
    }
    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(Vec::new())
    }
    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }
    async fn series(&self, _id: i64) -> Result<Series, ArrError> {
        Ok(Series::default())
    }
    async fn movie(&self, _id: i64) -> Result<Movie, ArrError> {
        Ok(Movie::default())
    }
    async fn episode(&self, _id: i64) -> Result<Episode, ArrError> {
        Ok(Episode::default())
    }
    async fn episodes_for_series(&self, _series_id: i64) -> Result<Vec<Episode>, ArrError> {
        Ok(Vec::new())
    }
    async fn episode_file(&self, _id: i64) -> Result<EpisodeFile, ArrError> {
        Ok(EpisodeFile::default())
    }
    async fn movie_file(&self, _id: i64) -> Result<MovieFile, ArrError> {
        Ok(MovieFile::default())
    }
    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        let _guard = self.state.lock().unwrap();
        Ok(HistoryPage::default())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(Vec::new())
    }
    async fn mark_failed(&self, _history_id: i64) -> Result<(), ArrError> {
        Err(ArrError::unsupported("mark_failed"))
    }
    async fn delete_file(
        &self,
        _kind: InstanceKind,
        _file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        Ok(DeleteOutcome::Deleted)
    }
    async fn search_episodes(&self, _episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        Err(ArrError::unsupported("search_episodes"))
    }
    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        Err(ArrError::unsupported("search_movies"))
    }
    async fn command_status(&self, _command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus::default())
    }
    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        Err(ArrError::unsupported("release_push"))
    }
}

fn env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("SONARRI18N_GUI_USERNAME".to_string(), USERNAME.to_string());
    env.insert("SONARRI18N_GUI_PASSWORD".to_string(), PASSWORD.to_string());
    env.insert("SONARR_API_KEY".to_string(), SONARR_KEY.to_string());
    env.insert("RADARR_API_KEY".to_string(), RADARR_KEY.to_string());
    env
}

fn instance(kind: InstanceKind, name: &str, key_env: &str) -> InstanceConfig {
    InstanceConfig {
        kind,
        name: name.to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: key_env.to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn config() -> Config {
    let mut config = Config::default();
    config.gui.enabled = true;
    config.gui.session_ttl_secs = 3600;
    config.language.default_languages.clear();
    config.instances.push(instance(
        InstanceKind::Sonarr,
        "sonarr-main",
        "SONARR_API_KEY",
    ));
    config.instances.push(instance(
        InstanceKind::Radarr,
        "radarr-main",
        "RADARR_API_KEY",
    ));
    config
}

struct TestServer {
    base_url: String,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    live: Arc<RwLock<LiveState>>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server(config: Config) -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let probe = Arc::new(
        ProbeService::new(&config.probe, &config.language, &config.path_map, None).unwrap(),
    );
    let config = Arc::new(config);
    let health = Arc::new(HealthRegistry::new(&config.instances));
    let arr = Arc::new(ScriptedArr::new());
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    for instance in &config.instances {
        clients.insert(instance.name.clone(), arr.clone());
    }
    let env = env();
    let redactor = Arc::new(new_redact_set(&config, &env));
    let live = Arc::new(RwLock::new(LiveState::default()));
    let engine = Arc::new(
        Engine::new(
            store.clone(),
            config.clone(),
            probe.clone(),
            clients.clone(),
        )
        .await
        .unwrap()
        .with_health_registry(health.clone())
        .with_redactor(redactor.clone())
        .with_live_state(live.clone()),
    );
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    let poller = Poller::new(
        store.clone(),
        engine.clone(),
        config.clone(),
        clients.clone(),
        health.clone(),
        notify.clone(),
    );
    let poll_trigger = poller.trigger_handle();
    let gui =
        runtime_from_config(&config, &env, live.clone(), poll_trigger.clone(), redactor).unwrap();
    let state = AppState {
        config,
        store: store.clone(),
        instances: engine.instance_manager(),
        engine,
        probe,
        health,
        notify,
        live: live.clone(),
        poll_trigger,
        gui,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    tokio::spawn(async move {
        axum::serve(listener, router(state))
            .with_graceful_shutdown(async move {
                token.cancelled().await;
            })
            .await
            .unwrap();
    });
    TestServer {
        base_url: format!("http://127.0.0.1:{port}"),
        shutdown,
        _dir: dir,
        store,
        live,
    }
}

async fn login(base: &str) -> (String, String) {
    let response = reqwest::Client::new()
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"username": USERNAME, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let header = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let token = header
        .strip_prefix("sonarri18n_gui_session=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let body: Value = response.json().await.unwrap();
    (token, body["csrf_token"].as_str().unwrap().to_string())
}

fn cookie(token: &str) -> String {
    format!("sonarri18n_gui_session={token}")
}

fn seed(
    item_key: &str,
    instance: &str,
    kind: InstanceKind,
    file_id: Option<i64>,
    title: &str,
    expected_json: &str,
    state: ItemState,
) -> ItemSeed {
    ItemSeed {
        item_key: item_key.to_string(),
        instance: instance.to_string(),
        kind,
        media_id: 101,
        title: title.to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids_json: "[]".to_string(),
        file_id,
        download_id: Some("dl-1".to_string()),
        history_id: Some(7),
        path: Some("/media/file.mkv".to_string()),
        size: Some(100),
        mtime_ns: Some(111),
        inode: Some(222),
        ctime_ns: Some(333),
        file_fingerprint: Some(format!("L|{item_key}")),
        expected_json: expected_json.to_string(),
        check_mode: CheckMode::Any,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        state,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    }
}

fn keys(value: &Value) -> std::collections::HashSet<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

fn key_set(names: &[&str]) -> std::collections::HashSet<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

fn result_key_set() -> std::collections::HashSet<String> {
    key_set(&[
        "item_key",
        "status",
        "error",
        "message",
        "item",
        "notifications",
    ])
}

async fn get_row(store: &Store, key: &str) -> ItemRow {
    store.get_item(key).await.unwrap().unwrap()
}

#[tokio::test]
async fn bulk_recheck_returns_per_item_results_and_skips_busy() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let pending_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 201, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &pending_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "No expected",
                "[]",
                ItemState::Pending,
            ),
            now,
        )
        .await
        .unwrap();
    let busy_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 202, &[2]);
    server
        .store
        .upsert_item(
            &seed(
                &busy_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "Busy",
                "[\"en\"]",
                ItemState::InProgress,
            ),
            now,
        )
        .await
        .unwrap();
    let busy_before = get_row(&server.store, &busy_key).await;
    let (token, csrf) = login(base).await;
    let response = reqwest::Client::new()
        .post(format!("{base}/api/items/bulk/recheck"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"item_keys": [pending_key, busy_key, "missing-key"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(keys(&body), key_set(&["results"]));
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    for result in results {
        assert_eq!(keys(result), result_key_set());
    }

    let first = &results[0];
    assert_eq!(first["item_key"], pending_key.as_str());
    assert_eq!(first["status"], 200);
    assert!(first["error"].is_null());
    assert!(first["message"].is_null());
    assert_eq!(first["item"]["state"], "DoneUnknown");
    let notifications = first["notifications"].as_array().unwrap();
    assert!(!notifications.is_empty());
    assert_eq!(notifications[0]["event"], "unknown_final");

    let second = &results[1];
    assert_eq!(second["item_key"], busy_key.as_str());
    assert_eq!(second["status"], 409);
    assert_eq!(second["error"], "item_busy");
    assert_eq!(second["message"], "item is busy");
    assert!(second["item"].is_null());
    assert_eq!(second["notifications"], json!([]));

    let third = &results[2];
    assert_eq!(third["item_key"], "missing-key");
    assert_eq!(third["status"], 404);
    assert_eq!(third["error"], "not_found");
    assert!(third["item"].is_null());
    assert_eq!(third["notifications"], json!([]));

    let busy_after = get_row(&server.store, &busy_key).await;
    assert_eq!(busy_after.state, ItemState::InProgress);
    assert_eq!(busy_after.probe_retries, busy_before.probe_retries);
    assert_eq!(
        busy_after.remediation_attempts,
        busy_before.remediation_attempts
    );
    assert_eq!(busy_after.guard_stops, busy_before.guard_stops);
    assert_eq!(busy_after.updated_at, busy_before.updated_at);
}

#[tokio::test]
async fn bulk_recheck_validates_body_without_mutation() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let target_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 211, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &target_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "Target",
                "[\"en\"]",
                ItemState::Pending,
            ),
            now,
        )
        .await
        .unwrap();
    let before = get_row(&server.store, &target_key).await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();
    let too_many: Vec<String> = (0..101).map(|index| format!("k{index}")).collect();
    let cases = vec![
        json!({"item_keys": []}),
        json!({"item_keys": too_many}),
        json!({"item_keys": ["a", "a"]}),
        json!({"item_keys": [""]}),
        json!({"item_keys": ["a"], "extra": true}),
    ];
    for body in cases {
        let response = client
            .post(format!("{base}/api/items/bulk/recheck"))
            .header("cookie", cookie(&token))
            .header("x-csrf-token", &csrf)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 400, "body: {body}");
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["error"], "bad_request", "body: {body}");
        assert_eq!(keys(&error), key_set(&["error", "message"]));
    }
    let allowed: Vec<String> = (0..100).map(|index| format!("absent-{index}")).collect();
    let response = client
        .post(format!("{base}/api/items/bulk/recheck"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"item_keys": allowed}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 100);
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["item_key"], allowed[index].as_str());
        assert_eq!(result["status"], 404);
        assert_eq!(result["error"], "not_found");
    }
    let after = get_row(&server.store, &target_key).await;
    assert_eq!(after, before);
}

#[tokio::test]
async fn bulk_force_requires_enforce_and_returns_per_item_results() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let target_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 221, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &target_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "Force",
                "[]",
                ItemState::WouldRemediate,
            ),
            now,
        )
        .await
        .unwrap();
    let busy_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 222, &[2]);
    server
        .store
        .upsert_item(
            &seed(
                &busy_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "Busy",
                "[\"en\"]",
                ItemState::InProgress,
            ),
            now,
        )
        .await
        .unwrap();
    let target_before = get_row(&server.store, &target_key).await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let dry = client
        .post(format!("{base}/api/items/bulk/force-remediate"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"item_keys": [target_key]}))
        .send()
        .await
        .unwrap();
    assert_eq!(dry.status().as_u16(), 409);
    let dry: Value = dry.json().await.unwrap();
    assert_eq!(dry["error"], "dry_run_active");
    assert_eq!(keys(&dry), key_set(&["error", "message"]));
    let target_after_dry = get_row(&server.store, &target_key).await;
    assert_eq!(target_after_dry, target_before);

    server.live.write().unwrap().mode = Some(EngineMode::Enforce);
    let response = client
        .post(format!("{base}/api/items/bulk/force-remediate"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"item_keys": [target_key, busy_key]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(keys(&body), key_set(&["results"]));
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    for result in results {
        assert_eq!(keys(result), result_key_set());
    }

    let first = &results[0];
    assert_eq!(first["item_key"], target_key.as_str());
    assert_eq!(first["status"], 200);
    assert!(first["error"].is_null());
    assert!(first["message"].is_null());
    assert!(!first["item"].is_null());
    let notifications = first["notifications"].as_array().unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["event"], "unknown_final");

    let second = &results[1];
    assert_eq!(second["item_key"], busy_key.as_str());
    assert_eq!(second["status"], 409);
    assert_eq!(second["error"], "item_busy");
    assert_eq!(second["message"], "item is busy");
    assert!(second["item"].is_null());
    assert_eq!(second["notifications"], json!([]));
}

#[tokio::test]
async fn bulk_routes_require_auth_and_csrf() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let target_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 231, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &target_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "Target",
                "[]",
                ItemState::Pending,
            ),
            now,
        )
        .await
        .unwrap();
    let before = get_row(&server.store, &target_key).await;
    let client = reqwest::Client::new();

    for route in ["/api/items/bulk/recheck", "/api/items/bulk/force-remediate"] {
        let response = client
            .post(format!("{base}{route}"))
            .json(&json!({"item_keys": [target_key]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 401, "route: {route}");
    }

    let (token, _csrf) = login(base).await;
    for route in ["/api/items/bulk/recheck", "/api/items/bulk/force-remediate"] {
        let response = client
            .post(format!("{base}{route}"))
            .header("cookie", cookie(&token))
            .json(&json!({"item_keys": [target_key]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 403, "route: {route}");
    }
    let after = get_row(&server.store, &target_key).await;
    assert_eq!(after, before);
}

#[tokio::test]
async fn bulk_results_redact_configured_secrets() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let secret_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 241, &[1]);
    let mut item_seed = seed(
        &secret_key,
        "sonarr-main",
        InstanceKind::Sonarr,
        Some(42),
        &format!("Secret title {SONARR_KEY} {PASSWORD}"),
        "[]",
        ItemState::Pending,
    );
    item_seed.path = Some(format!("/media/{RADARR_KEY}/file.mkv"));
    item_seed.annotation = Some(format!("note {SONARR_KEY}"));
    server.store.upsert_item(&item_seed, now).await.unwrap();
    let (token, csrf) = login(base).await;
    let secret_request_key = format!("key-with-{SONARR_KEY}");
    let response = reqwest::Client::new()
        .post(format!("{base}/api/items/bulk/recheck"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"item_keys": [secret_key, secret_request_key]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    let rendered = body.to_string();
    for secret in [SONARR_KEY, RADARR_KEY, PASSWORD] {
        assert!(!rendered.contains(secret), "bulk response leaked a secret");
    }
    assert!(rendered.contains("REDACTED"));
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["status"], 200);
    let item = results[0]["item"].to_string();
    assert!(item.contains("REDACTED"));
    assert!(!item.contains(SONARR_KEY));
    assert!(!item.contains(RADARR_KEY));
    assert!(!item.contains(PASSWORD));
    let notifications = results[0]["notifications"].to_string();
    assert!(!notifications.contains(SONARR_KEY));
    assert_eq!(results[1]["item_key"], "key-with-REDACTED");
    assert_eq!(results[1]["status"], 404);
}
