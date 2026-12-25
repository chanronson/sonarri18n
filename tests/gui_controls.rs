//! T5: GUI mutation API, live override writes, engine controls, poll trigger,
//! and redaction.

mod common;

use async_trait::async_trait;
use serde_json::{json, Value};
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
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
use sonarri18n::store::{
    make_item_key, ActionOutcome, GuiOverrideWrite, ItemSeed, ItemState, NewAction, Store,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const USERNAME: &str = "admin";
const PASSWORD: &str = "gui-super-secret-pw";
const SONARR_KEY: &str = "arr-super-secret-111";
const RADARR_KEY: &str = "arr-super-secret-222";

#[derive(Default)]
struct ArrState {
    delete_result: Option<Result<DeleteOutcome, ArrError>>,
    delete_calls: Vec<(InstanceKind, i64)>,
    history_calls: usize,
    mutating_log: Vec<String>,
}

struct ScriptedArr {
    state: Mutex<ArrState>,
}

impl ScriptedArr {
    fn new() -> Self {
        ScriptedArr {
            state: Mutex::new(ArrState::default()),
        }
    }

    fn set_delete_result(&self, result: Result<DeleteOutcome, ArrError>) {
        self.state.lock().unwrap().delete_result = Some(result);
    }

    fn delete_calls(&self) -> Vec<(InstanceKind, i64)> {
        self.state.lock().unwrap().delete_calls.clone()
    }

    fn history_calls(&self) -> usize {
        self.state.lock().unwrap().history_calls
    }

    fn mutating_calls(&self) -> Vec<String> {
        self.state.lock().unwrap().mutating_log.clone()
    }

    fn mutate(&self, name: &str) {
        self.state
            .lock()
            .unwrap()
            .mutating_log
            .push(name.to_string());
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
        self.state.lock().unwrap().history_calls += 1;
        Ok(HistoryPage::default())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(Vec::new())
    }
    async fn mark_failed(&self, _history_id: i64) -> Result<(), ArrError> {
        self.mutate("mark_failed");
        Err(ArrError::unsupported("mark_failed"))
    }
    async fn delete_file(
        &self,
        kind: InstanceKind,
        file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.delete_calls.push((kind, file_id));
        state
            .delete_result
            .clone()
            .unwrap_or(Ok(DeleteOutcome::Deleted))
    }
    async fn search_episodes(&self, _episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.mutate("search_episodes");
        Err(ArrError::unsupported("search_episodes"))
    }
    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.mutate("search_movies");
        Err(ArrError::unsupported("search_movies"))
    }
    async fn command_status(&self, _command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus::default())
    }
    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        self.mutate("release_push");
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
    // These tests use explicit per-item expected values only.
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
    arr: Arc<ScriptedArr>,
    live: Arc<RwLock<LiveState>>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server_with(
    live: Arc<RwLock<LiveState>>,
    config: Config,
    spawn_poller: bool,
) -> TestServer {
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
    if spawn_poller {
        tokio::spawn(poller.run(shutdown.clone()));
    }
    TestServer {
        base_url: format!("http://127.0.0.1:{port}"),
        shutdown,
        _dir: dir,
        store,
        arr,
        live,
    }
}

async fn start_server(config: Config) -> TestServer {
    start_server_with(Arc::new(RwLock::new(LiveState::default())), config, false).await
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

fn encode_segment(raw: &str) -> String {
    let mut out = String::new();
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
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

#[tokio::test]
async fn mode_override_set_and_inherit() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    server
        .store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "sonarr".to_string(),
                match_type: "id".to_string(),
                match_value: "123".to_string(),
                languages_json: Some("[\"en\"]".to_string()),
                check_mode: Some("audio".to_string()),
            },
            now,
        )
        .await
        .unwrap();
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{base}/api/overrides/mode"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"mode": "enforce"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(keys(&body), key_set(&["mode_override", "overrides"]));
    assert_eq!(body["mode_override"], "enforce");
    let overrides = body["overrides"].as_array().unwrap();
    assert_eq!(overrides.len(), 1);
    assert_eq!(
        keys(&overrides[0]),
        key_set(&[
            "id",
            "scope",
            "instance",
            "kind",
            "match_type",
            "match_value",
            "languages",
            "check_mode",
            "updated_at"
        ])
    );
    assert_eq!(
        server.store.get_gui_setting("engine_mode").await.unwrap(),
        Some("enforce".to_string())
    );
    assert_eq!(server.live.read().unwrap().mode, Some(EngineMode::Enforce));

    let response = client
        .post(format!("{base}/api/overrides/mode"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"mode": "inherit"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(keys(&body), key_set(&["mode_override", "overrides"]));
    assert!(body["mode_override"].is_null());
    assert_eq!(body["overrides"].as_array().unwrap().len(), 1);
    assert_eq!(
        server.store.get_gui_setting("engine_mode").await.unwrap(),
        None
    );
    assert_eq!(server.live.read().unwrap().mode, None);

    let bad = client
        .post(format!("{base}/api/overrides/mode"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"mode": "bogus"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status().as_u16(), 400);
    let bad_body: Value = bad.json().await.unwrap();
    assert_eq!(bad_body["error"], "bad_request");
}

#[tokio::test]
async fn override_validation_and_upsert_delete() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();
    let post = |body: Value| {
        client
            .post(format!("{base}/api/overrides"))
            .header("cookie", cookie(&token))
            .header("x-csrf-token", &csrf)
            .json(&body)
            .send()
    };

    let created = post(json!({
        "scope": "global",
        "kind": "sonarr",
        "match_type": "id",
        "match_value": "123",
        "languages": ["eng", "jpn"],
        "check_mode": "audio"
    }))
    .await
    .unwrap();
    assert_eq!(created.status().as_u16(), 200);
    let created: Value = created.json().await.unwrap();
    assert_eq!(keys(&created), key_set(&["override"]));
    let first = &created["override"];
    assert_eq!(
        keys(first),
        key_set(&[
            "id",
            "scope",
            "instance",
            "kind",
            "match_type",
            "match_value",
            "languages",
            "check_mode",
            "updated_at"
        ])
    );
    let first_id = first["id"].as_i64().unwrap();
    assert_eq!(first["scope"], "global");
    assert_eq!(first["instance"], "");
    assert_eq!(first["kind"], "sonarr");
    assert_eq!(first["match_type"], "id");
    assert_eq!(first["match_value"], "123");
    assert_eq!(first["languages"], json!(["en", "ja"]));
    assert_eq!(first["check_mode"], "audio");
    {
        let live = server.live.read().unwrap();
        assert_eq!(
            live.overrides.sonarr_ids.get("123"),
            Some(&vec!["en".to_string(), "ja".to_string()])
        );
        assert_eq!(
            live.overrides.sonarr_check_mode_ids.get("123"),
            Some(&CheckMode::Audio)
        );
    }

    // Duplicate upsert updates the same row and replaces its fields.
    let updated = post(json!({
        "scope": "global",
        "kind": "sonarr",
        "match_type": "id",
        "match_value": "123",
        "languages": ["de"]
    }))
    .await
    .unwrap();
    assert_eq!(updated.status().as_u16(), 200);
    let updated: Value = updated.json().await.unwrap();
    assert_eq!(updated["override"]["id"].as_i64(), Some(first_id));
    assert_eq!(updated["override"]["languages"], json!(["de"]));
    assert!(updated["override"]["check_mode"].is_null());
    assert_eq!(server.store.list_gui_overrides().await.unwrap().len(), 1);
    {
        let live = server.live.read().unwrap();
        assert_eq!(
            live.overrides.sonarr_ids.get("123"),
            Some(&vec!["de".to_string()])
        );
        assert!(!live.overrides.sonarr_check_mode_ids.contains_key("123"));
    }

    let inst = post(json!({
        "scope": "instance",
        "instance": "radarr-main",
        "kind": "radarr",
        "match_type": "title",
        "match_value": "Some Movie",
        "check_mode": "subtitles"
    }))
    .await
    .unwrap();
    assert_eq!(inst.status().as_u16(), 200);
    let inst: Value = inst.json().await.unwrap();
    assert_eq!(inst["override"]["scope"], "instance");
    assert_eq!(inst["override"]["instance"], "radarr-main");
    assert_eq!(inst["override"]["kind"], "radarr");
    assert_eq!(inst["override"]["match_type"], "title");
    assert_eq!(inst["override"]["languages"], Value::Null);
    assert_eq!(inst["override"]["check_mode"], "subtitles");
    let inst_id = inst["override"]["id"].as_i64().unwrap();
    {
        let live = server.live.read().unwrap();
        assert_eq!(
            live.overrides
                .instance
                .get("radarr-main")
                .unwrap()
                .radarr_check_mode_titles
                .get("Some Movie"),
            Some(&CheckMode::Subtitles)
        );
    }

    let invalid_cases = vec![
        json!({"scope":"nope","kind":"sonarr","match_type":"id","match_value":"1","languages":["en"]}),
        json!({"scope":"global","kind":"lidarr","match_type":"id","match_value":"1","languages":["en"]}),
        json!({"scope":"global","kind":"sonarr","match_type":"name","match_value":"1","languages":["en"]}),
        json!({"scope":"instance","instance":"unknown","kind":"sonarr","match_type":"id","match_value":"1","languages":["en"]}),
        json!({"scope":"instance","kind":"sonarr","match_type":"id","match_value":"1","languages":["en"]}),
        json!({"scope":"instance","instance":"radarr-main","kind":"sonarr","match_type":"id","match_value":"1","languages":["en"]}),
        json!({"scope":"global","kind":"sonarr","match_type":"id","match_value":"12a","languages":["en"]}),
        json!({"scope":"global","kind":"sonarr","match_type":"title","match_value":"","languages":["en"]}),
        json!({"scope":"global","kind":"sonarr","match_type":"title","match_value":"   ","languages":["en"]}),
        json!({"scope":"global","kind":"sonarr","match_type":"id","match_value":"1","languages":[],"check_mode":"audio"}),
        json!({"scope":"global","kind":"sonarr","match_type":"id","match_value":"1","languages":["not-a-language"]}),
        json!({"scope":"global","kind":"sonarr","match_type":"id","match_value":"1","check_mode":"bogus"}),
        json!({"scope":"global","kind":"sonarr","match_type":"id","match_value":"1"}),
    ];
    for body in invalid_cases {
        let response = post(body.clone()).await.unwrap();
        assert_eq!(response.status().as_u16(), 400, "body: {body}");
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["error"], "bad_request", "body: {body}");
        assert_eq!(keys(&error), key_set(&["error", "message"]));
    }
    assert_eq!(server.store.list_gui_overrides().await.unwrap().len(), 2);

    let deleted = client
        .delete(format!("{base}/api/overrides/{inst_id}"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status().as_u16(), 200);
    let deleted: Value = deleted.json().await.unwrap();
    assert_eq!(deleted, json!({"deleted": true}));
    assert!(!server
        .live
        .read()
        .unwrap()
        .overrides
        .instance
        .contains_key("radarr-main"));

    let missing = client
        .delete(format!("{base}/api/overrides/{inst_id}"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 404);
    let missing_body: Value = missing.json().await.unwrap();
    assert_eq!(missing_body["error"], "not_found");
}

#[tokio::test]
async fn delete_confirm_and_missing_file_id_guards() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 101, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "Show",
                "[\"en\"]",
                ItemState::DonePass,
            ),
            now,
        )
        .await
        .unwrap();
    let no_file_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 102, &[2]);
    server
        .store
        .upsert_item(
            &seed(
                &no_file_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                None,
                "No file",
                "[\"en\"]",
                ItemState::DonePass,
            ),
            now,
        )
        .await
        .unwrap();
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();
    let delete = |item_key: &str, body: Value| {
        client
            .post(format!(
                "{base}/api/items/{}/delete-file",
                encode_segment(item_key)
            ))
            .header("cookie", cookie(&token))
            .header("x-csrf-token", &csrf)
            .json(&body)
            .send()
    };

    let wrong = delete(&key, json!({"confirm": "delete"})).await.unwrap();
    assert_eq!(wrong.status().as_u16(), 400);
    let wrong_body: Value = wrong.json().await.unwrap();
    assert_eq!(wrong_body["error"], "confirm_required");
    assert_eq!(keys(&wrong_body), key_set(&["error", "message"]));
    let missing_field = delete(&key, json!({})).await.unwrap();
    assert_eq!(missing_field.status().as_u16(), 400);
    let missing_body: Value = missing_field.json().await.unwrap();
    assert_eq!(missing_body["error"], "confirm_required");
    assert_eq!(server.arr.delete_calls().len(), 0);

    server.arr.set_delete_result(Ok(DeleteOutcome::Deleted));
    let deleted = delete(&key, json!({"confirm": "DELETE"})).await.unwrap();
    assert_eq!(deleted.status().as_u16(), 200);
    let deleted: Value = deleted.json().await.unwrap();
    assert_eq!(keys(&deleted), key_set(&["outcome", "message"]));
    assert_eq!(deleted["outcome"], "deleted");
    assert_eq!(deleted["message"], "");
    assert_eq!(server.arr.delete_calls(), vec![(InstanceKind::Sonarr, 42)]);

    server.arr.set_delete_result(Ok(DeleteOutcome::AlreadyGone));
    let gone = delete(&key, json!({"confirm": "DELETE"})).await.unwrap();
    assert_eq!(gone.status().as_u16(), 200);
    let gone: Value = gone.json().await.unwrap();
    assert_eq!(gone["outcome"], "already_gone");
    assert_eq!(gone["message"], "");

    server.arr.set_delete_result(Ok(DeleteOutcome::Rejected {
        status: 400,
        message: format!("bad {SONARR_KEY}"),
    }));
    let rejected = delete(&key, json!({"confirm": "DELETE"})).await.unwrap();
    assert_eq!(rejected.status().as_u16(), 200);
    let rejected_text = rejected.text().await.unwrap();
    assert!(
        !rejected_text.contains(SONARR_KEY),
        "rejected leaked key: {rejected_text}"
    );
    let rejected: Value = serde_json::from_str(&rejected_text).unwrap();
    assert_eq!(rejected["outcome"], "rejected");
    assert!(rejected["message"].as_str().unwrap().contains("REDACTED"));

    server.arr.set_delete_result(Err(ArrError::new(
        ArrErrorKind::Http5xx,
        Some(500),
        format!("boom {SONARR_KEY}"),
    )));
    let errored = delete(&key, json!({"confirm": "DELETE"})).await.unwrap();
    assert_eq!(errored.status().as_u16(), 200);
    let errored_text = errored.text().await.unwrap();
    assert!(
        !errored_text.contains(SONARR_KEY),
        "error leaked key: {errored_text}"
    );
    let errored: Value = serde_json::from_str(&errored_text).unwrap();
    assert_eq!(errored["outcome"], "error");
    assert!(errored["message"].as_str().unwrap().contains("REDACTED"));
    assert_eq!(server.arr.delete_calls().len(), 4);

    server.arr.set_delete_result(Ok(DeleteOutcome::Deleted));
    let calls_before = server.arr.delete_calls().len();
    let no_file = delete(&no_file_key, json!({"confirm": "DELETE"}))
        .await
        .unwrap();
    assert_eq!(no_file.status().as_u16(), 409);
    let no_file: Value = no_file.json().await.unwrap();
    assert_eq!(no_file["error"], "no_file_id");
    assert_eq!(server.arr.delete_calls().len(), calls_before);

    let unknown = delete("missing-key", json!({"confirm": "DELETE"}))
        .await
        .unwrap();
    assert_eq!(unknown.status().as_u16(), 404);
    let unknown: Value = unknown.json().await.unwrap();
    assert_eq!(unknown["error"], "not_found");
}

#[tokio::test]
async fn recheck_force_and_busy_mapping() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let unknown_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 201, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &unknown_key,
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
    let force_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 203, &[3]);
    server
        .store
        .upsert_item(
            &seed(
                &force_key,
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
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let recheck = client
        .post(format!(
            "{base}/api/items/{}/recheck",
            encode_segment(&unknown_key)
        ))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(recheck.status().as_u16(), 200);
    let recheck: Value = recheck.json().await.unwrap();
    assert_eq!(keys(&recheck), key_set(&["item", "notifications"]));
    assert_eq!(recheck["item"]["state"], "DoneUnknown");
    let notifications = recheck["notifications"].as_array().unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(
        keys(&notifications[0]),
        key_set(&["event", "state", "reason", "actions"])
    );
    assert_eq!(notifications[0]["event"], "unknown_final");
    assert_eq!(notifications[0]["state"], "DoneUnknown");
    assert_eq!(notifications[0]["reason"], "no_expected_language");
    assert!(notifications[0]["actions"].is_array());

    let busy = client
        .post(format!(
            "{base}/api/items/{}/recheck",
            encode_segment(&busy_key)
        ))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(busy.status().as_u16(), 409);
    let busy: Value = busy.json().await.unwrap();
    assert_eq!(busy["error"], "item_busy");
    assert_eq!(keys(&busy), key_set(&["error", "message"]));

    let missing = client
        .post(format!("{base}/api/items/missing-key/recheck"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 404);
    let missing: Value = missing.json().await.unwrap();
    assert_eq!(missing["error"], "not_found");

    let dry = client
        .post(format!(
            "{base}/api/items/{}/force-remediate",
            encode_segment(&force_key)
        ))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(dry.status().as_u16(), 409);
    let dry: Value = dry.json().await.unwrap();
    assert_eq!(dry["error"], "dry_run_active");

    server.live.write().unwrap().mode = Some(EngineMode::Enforce);
    let force = client
        .post(format!(
            "{base}/api/items/{}/force-remediate",
            encode_segment(&force_key)
        ))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(force.status().as_u16(), 200);
    let force: Value = force.json().await.unwrap();
    assert_eq!(keys(&force), key_set(&["item", "notifications"]));
    let notifications = force["notifications"].as_array().unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(
        keys(&notifications[0]),
        key_set(&["event", "state", "reason", "actions"])
    );
    assert_eq!(notifications[0]["event"], "unknown_final");

    let force_busy = client
        .post(format!(
            "{base}/api/items/{}/force-remediate",
            encode_segment(&busy_key)
        ))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(force_busy.status().as_u16(), 409);
    let force_busy: Value = force_busy.json().await.unwrap();
    assert_eq!(force_busy["error"], "item_busy");
}

#[tokio::test]
async fn poll_now_triggers_sweep_with_polling_disabled() {
    let mut cfg = config();
    cfg.polling.enabled = false;
    cfg.polling.interval_secs = 3600;
    let live = Arc::new(RwLock::new(LiveState::default()));
    let server = start_server_with(live, cfg, true).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    assert_eq!(server.arr.history_calls(), 0);

    let response = reqwest::Client::new()
        .post(format!("{base}/api/poll/now"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 202);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body, json!({"triggered": true}));
    assert_eq!(keys(&body), key_set(&["triggered"]));

    let mut waited = Duration::ZERO;
    while server.arr.history_calls() == 0 && waited < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        waited += Duration::from_millis(20);
    }
    assert!(
        server.arr.history_calls() >= 1,
        "trigger did not cause an immediate sweep with polling disabled"
    );

    let before = server.arr.history_calls();
    let response = reqwest::Client::new()
        .post(format!("{base}/api/poll/now"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 202);
    let mut waited = Duration::ZERO;
    while server.arr.history_calls() <= before && waited < Duration::from_secs(3) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        waited += Duration::from_millis(20);
    }
    assert!(
        server.arr.history_calls() > before,
        "second trigger did not cause another sweep"
    );
}

#[tokio::test]
async fn gui_responses_redact_password_and_api_keys() {
    let server = start_server(config()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 301, &[1]);
    let row = server
        .store
        .upsert_item(
            &seed(
                &key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                &format!("Title {PASSWORD} {SONARR_KEY}"),
                "[\"en\"]",
                ItemState::DonePass,
            ),
            now,
        )
        .await
        .unwrap();
    server
        .store
        .insert_action(&NewAction {
            item_pk: row.pk,
            attempt_no: 0,
            step: "arr_search".to_string(),
            outcome: ActionOutcome::Error,
            detail_json: format!("{{\"message\":\"failed {PASSWORD} {SONARR_KEY} {RADARR_KEY}\"}}"),
            at: now + 5,
        })
        .await
        .unwrap();
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();
    let cookie = cookie(&token);

    let detail_text = client
        .get(format!("{base}/api/items/{}", encode_segment(&key)))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for secret in [PASSWORD, SONARR_KEY, RADARR_KEY] {
        assert!(!detail_text.contains(secret), "item leaked {secret}");
    }
    assert!(detail_text.contains("REDACTED"));

    let actions_text = client
        .get(format!("{base}/api/actions"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for secret in [PASSWORD, SONARR_KEY, RADARR_KEY] {
        assert!(!actions_text.contains(secret), "actions leaked {secret}");
    }
    assert!(actions_text.contains("REDACTED"));

    server.arr.set_delete_result(Ok(DeleteOutcome::Rejected {
        status: 400,
        message: format!("reject {PASSWORD} {SONARR_KEY} {RADARR_KEY}"),
    }));
    let rejected_text = client
        .post(format!(
            "{base}/api/items/{}/delete-file",
            encode_segment(&key)
        ))
        .header("cookie", &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({"confirm": "DELETE"}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for secret in [PASSWORD, SONARR_KEY, RADARR_KEY] {
        assert!(!rejected_text.contains(secret), "delete leaked {secret}");
    }
    let rejection: Value = serde_json::from_str(&rejected_text).unwrap();
    assert_eq!(rejection["outcome"], "rejected");
    assert!(rejection["message"].as_str().unwrap().contains("REDACTED"));

    let detail_after_text = client
        .get(format!("{base}/api/items/{}", encode_segment(&key)))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    for secret in [PASSWORD, SONARR_KEY, RADARR_KEY] {
        assert!(
            !detail_after_text.contains(secret),
            "delete action leaked {secret}"
        );
    }
    assert!(detail_after_text.contains("delete_file"));
    assert!(detail_after_text.contains("REDACTED"));

    // No local mutation of the item and the fake *arr delete was recorded.
    assert_eq!(server.arr.delete_calls(), vec![(InstanceKind::Sonarr, 42)]);
    assert!(server.arr.mutating_calls().is_empty());
}

#[tokio::test]
async fn gui_actions_dispatch_outbound_notifications_once() {
    let notify_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;
    let mut cfg = config();
    cfg.notify.url = format!("{}/notify", notify_server.uri());
    let server = start_server(cfg).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 401, &[1]);
    server
        .store
        .upsert_item(
            &seed(
                &key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "No expected",
                "[]",
                ItemState::DoneUnknown,
            ),
            now,
        )
        .await
        .unwrap();
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let recheck = client
        .post(format!("{base}/api/items/{}/recheck", encode_segment(&key)))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(recheck.status().as_u16(), 200);
    let recheck: Value = recheck.json().await.unwrap();
    let notifications = recheck["notifications"].as_array().unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["event"], "unknown_final");
    let requests = notify_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "recheck must dispatch one webhook");
    let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(payload["event"], "unknown_final");

    // The engine notify_log dedup row still suppresses a repeated alert.
    let repeat = client
        .post(format!("{base}/api/items/{}/recheck", encode_segment(&key)))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(repeat.status().as_u16(), 200);
    let repeat: Value = repeat.json().await.unwrap();
    assert!(repeat["notifications"].as_array().unwrap().is_empty());
    assert_eq!(notify_server.received_requests().await.unwrap().len(), 1);

    // Force remediation also dispatches its trigger once.
    server.live.write().unwrap().mode = Some(EngineMode::Enforce);
    let force_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 402, &[2]);
    server
        .store
        .upsert_item(
            &seed(
                &force_key,
                "sonarr-main",
                InstanceKind::Sonarr,
                Some(42),
                "No expected force",
                "[]",
                ItemState::DoneUnknown,
            ),
            now,
        )
        .await
        .unwrap();
    let force = client
        .post(format!(
            "{base}/api/items/{}/force-remediate",
            encode_segment(&force_key)
        ))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(force.status().as_u16(), 200);
    let force: Value = force.json().await.unwrap();
    let notifications = force["notifications"].as_array().unwrap();
    assert_eq!(notifications.len(), 1);
    assert_eq!(notifications[0]["event"], "unknown_final");
    assert_eq!(notify_server.received_requests().await.unwrap().len(), 2);
}
