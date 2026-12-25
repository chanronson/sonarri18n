mod common;

use common::{ffprobe_json_body, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::{ArrClient, HttpArrClient};
use sonarri18n::config::{
    Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind, RuntimeHydraConfig,
    RuntimeSettings,
};
use sonarri18n::engine::{DownloadPayload, Engine};
use sonarri18n::evidence::{CheckMode, ExpectedLanguages, ReasonCode, Verdict};
use sonarri18n::health::{HealthNotifyEvent, HealthNotifyKind, HealthRegistry};
use sonarri18n::hydra::hydra_client_from_config;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::poller::Poller;
use sonarri18n::probe::ProbeService;
use sonarri18n::server::{router, AppState};
use sonarri18n::store::{make_item_key, ActionOutcome, ItemState, Store};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, RwLock};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NOW: i64 = 1_700_000_000_000;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;

fn sonarr_instance(base_url: &str) -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: base_url.to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn runtime_settings(cfg: &Config, hydra_key: Option<&str>) -> RuntimeSettings {
    let mut settings = RuntimeSettings::from_config(cfg, hydra_key);
    settings.validate().expect("runtime settings validate");
    settings
}

fn live_with(settings: RuntimeSettings) -> Arc<RwLock<LiveState>> {
    Arc::new(RwLock::new(LiveState {
        settings: Some(settings),
        ..Default::default()
    }))
}

fn update_settings(live: &Arc<RwLock<LiveState>>, mut settings: RuntimeSettings) {
    settings.validate().expect("updated settings validate");
    let mut guard = live.write().unwrap();
    guard.settings = Some(settings);
}

fn payload(media_id: i64, episode_id: i64, download_id: &str, file_id: i64) -> DownloadPayload {
    DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, media_id, &[episode_id]),
        media_id,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids: vec![episode_id],
        download_id: Some(download_id.to_string()),
        file_id: Some(file_id),
        path: Some("/media/show.mkv".to_string()),
        size: Some(8),
        mtime: Some(1_700_000_000),
        languages: Vec::new(),
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    }
}

async fn mount_get(server: &MockServer, route: &str, body: &str) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_string(body.to_string()))
        .mount(server)
        .await;
}

#[tokio::test]
async fn live_probe_uses_updated_path_map_and_language_options() {
    let dir = tempfile::tempdir().unwrap();
    let old_dir = dir.path().join("old");
    let new_dir = dir.path().join("new");
    std::fs::create_dir_all(&old_dir).unwrap();
    std::fs::create_dir_all(&new_dir).unwrap();
    std::fs::write(new_dir.join("show.mkv"), b"fake-mkv").unwrap();

    let body = ffprobe_json_body(
        r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}},{"codec_type":"subtitle","tags":{"language":"eng"},"disposition":{"forced":1}}]}"#,
    );
    let script = write_ffprobe_script(dir.path(), &body);

    let mut cfg = Config::default();
    cfg.path_map
        .insert("/media".to_string(), old_dir.to_string_lossy().into_owned());
    cfg.language.accept_forced_subtitles = false;

    let mut settings = runtime_settings(&cfg, None);
    settings.path_map =
        BTreeMap::from([("/media".to_string(), new_dir.to_string_lossy().into_owned())]);
    settings.language.accept_forced_subtitles = true;
    settings.probe.extensions = vec!["mkv".to_string()];
    let live = live_with(settings.clone());

    let probe = ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script))
        .unwrap()
        .with_live_state(live.clone());
    let expected = ExpectedLanguages {
        codes: BTreeSet::from(["en".to_string()]),
    };
    let outcome = probe
        .inspect(
            None,
            "/media/show.mkv",
            None,
            &expected,
            CheckMode::Subtitles,
            None,
        )
        .await;
    assert_eq!(outcome.verdict, Verdict::Pass);
    assert_eq!(outcome.audio, vec!["ja".to_string()]);
    assert_eq!(outcome.subtitles, vec!["en".to_string()]);

    let mut updated = settings;
    updated.probe.extensions = vec!["mp4".to_string()];
    update_settings(&live, updated);
    let outcome = probe
        .inspect(
            None,
            "/media/show.mkv",
            None,
            &expected,
            CheckMode::Subtitles,
            None,
        )
        .await;
    assert_eq!(outcome.reason, ReasonCode::UnsupportedExtension);
}

#[tokio::test]
async fn live_notify_uses_updated_url() {
    let old_server = MockServer::start().await;
    let new_server = MockServer::start().await;
    for server in [&old_server, &new_server] {
        Mock::given(method("POST"))
            .and(path("/hook"))
            .respond_with(ResponseTemplate::new(200))
            .mount(server)
            .await;
    }

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let mut cfg = Config::default();
    cfg.notify.url = format!("{}/hook", old_server.uri());
    cfg.notify.timeout_secs = 10;

    let mut settings = runtime_settings(&cfg, None);
    settings.notify.url = format!("{}/hook", new_server.uri());
    settings.notify.timeout_secs = 1;
    let live = live_with(settings.clone());

    let notify = NotifyService::new(Arc::new(cfg), store).with_live_state(live.clone());
    let event = HealthNotifyEvent {
        kind: HealthNotifyKind::InstanceUnhealthy,
        instance: "sonarr-main".to_string(),
        consecutive_failures: 3,
        last_error_kind: Some("http_5xx".to_string()),
    };
    notify.dispatch_health(&event).await.unwrap();
    assert_eq!(new_server.received_requests().await.unwrap().len(), 1);
    assert!(old_server.received_requests().await.unwrap().is_empty());

    let mut updated = settings;
    updated.notify.url = format!("{}/hook", old_server.uri());
    update_settings(&live, updated);
    notify.dispatch_health(&event).await.unwrap();
    assert_eq!(old_server.received_requests().await.unwrap().len(), 1);
    assert_eq!(new_server.received_requests().await.unwrap().len(), 1);
}

struct LiveServer {
    _dir: tempfile::TempDir,
    base_url: String,
    shutdown: CancellationToken,
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn spawn_live_server(live: Arc<RwLock<LiveState>>) -> LiveServer {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.server.host = "127.0.0.1".to_string();
    cfg.server.webhook_token = "old-token".to_string();
    cfg.instances.push(sonarr_instance("http://127.0.0.1:9"));
    let config = Arc::new(cfg);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let probe = Arc::new(
        ProbeService::new(
            &config.probe,
            &config.language,
            &config.path_map,
            Some(dir.path().join("missing-ffprobe")),
        )
        .unwrap()
        .with_live_state(live.clone()),
    );
    let health = Arc::new(HealthRegistry::new(&config.instances));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), Arc::new(FakeArrClient::new()));
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe.clone(), clients)
            .await
            .unwrap()
            .with_live_state(live.clone()),
    );
    let notify =
        Arc::new(NotifyService::new(config.clone(), store.clone()).with_live_state(live.clone()));
    let state = AppState {
        config,
        store,
        instances: engine.instance_manager(),
        engine,
        probe,
        health,
        notify,
        live,
        poll_trigger: Arc::new(Notify::new()),
        gui: None,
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
    LiveServer {
        _dir: dir,
        base_url: format!("http://127.0.0.1:{port}"),
        shutdown,
    }
}

#[tokio::test]
async fn live_server_webhook_token_accepts_new_and_rejects_old() {
    let mut cfg = Config::default();
    cfg.server.webhook_token = "old-token".to_string();
    let settings = runtime_settings(&cfg, None);
    let live = live_with(settings.clone());
    let server = spawn_live_server(live.clone()).await;
    let client = reqwest::Client::new();
    let body = r#"{"eventType":"Grab"}"#;

    let post = |route: &str| {
        let client = client.clone();
        let url = format!("{}{}", server.base_url, route);
        async move {
            client
                .post(url)
                .body(body.to_string())
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };

    assert_eq!(post("/webhook/sonarr-main/old-token").await, 200);

    let mut updated = settings;
    updated.webhook_token = "new-token".to_string();
    update_settings(&live, updated);

    assert_eq!(post("/webhook/sonarr-main/old-token").await, 403);
    assert_eq!(post("/webhook/sonarr-main/new-token").await, 200);
    assert_eq!(post("/webhook/sonarr-main").await, 403);
}

#[tokio::test]
async fn live_engine_remediation_and_mode_override_apply() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));

    let mut cfg = Config::default();
    cfg.engine.mode = EngineMode::DryRun;
    cfg.instances.push(sonarr_instance("http://127.0.0.1:9"));
    cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );

    let mut settings = runtime_settings(&cfg, None);
    settings.engine.mode = EngineMode::Enforce;
    settings.remediation.mark_failed = true;
    settings.remediation.delete_wrong_file = false;
    settings.remediation.arr_search = false;
    settings.remediation.hydra_fallback = false;
    let live = live_with(settings.clone());

    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), Arc::new(FakeArrClient::new()));
    let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
        .await
        .unwrap()
        .with_live_state(live.clone());

    assert_eq!(engine.effective_config().engine.mode, EngineMode::Enforce);
    assert_eq!(engine.effective_mode(), EngineMode::Enforce);
    live.write().unwrap().mode = Some(EngineMode::DryRun);
    assert_eq!(engine.effective_mode(), EngineMode::DryRun);

    let first = payload(7, 3, "dl-1", 42);
    let result = engine.accept_download(&first, NOW).await.unwrap();
    assert_eq!(result.notifications.len(), 1);
    let row = store.get_item(&first.item_key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::WouldRemediate);
    let actions = store.list_actions(row.pk).await.unwrap();
    let steps: Vec<&str> = actions.iter().map(|action| action.step.as_str()).collect();
    assert_eq!(steps, vec!["mark_failed"]);
    assert_eq!(actions[0].outcome, ActionOutcome::Intent);

    let mut updated = settings;
    updated.remediation.mark_failed = false;
    updated.remediation.delete_wrong_file = true;
    update_settings(&live, updated);
    let second = payload(8, 4, "dl-2", 43);
    engine.accept_download(&second, NOW).await.unwrap();
    let row = store.get_item(&second.item_key).await.unwrap().unwrap();
    let actions = store.list_actions(row.pk).await.unwrap();
    let steps: Vec<&str> = actions.iter().map(|action| action.step.as_str()).collect();
    assert_eq!(steps, vec!["delete_file"]);
    assert_eq!(actions[0].outcome, ActionOutcome::Intent);
}

#[tokio::test]
async fn live_poller_force_import_and_polling_settings_apply() {
    let arr = MockServer::start().await;
    mount_get(&arr, "/api/v3/language", "[]").await;
    mount_get(&arr, "/api/v3/qualityprofile", "[]").await;
    mount_get(&arr, "/api/v3/customformat", "[]").await;
    mount_get(&arr, "/api/v3/queue", "[]").await;
    mount_get(
        &arr,
        "/api/v3/history",
        r#"{"page":1,"pageSize":100,"totalRecords":0,"records":[]}"#,
    )
    .await;

    let dir = tempfile::tempdir().unwrap();
    let instance = sonarr_instance(&arr.uri());
    let mut cfg = Config::default();
    cfg.force_import.enabled = false;
    cfg.polling.enabled = false;
    cfg.instances.push(instance.clone());
    let config = Arc::new(cfg);

    let mut settings = runtime_settings(&config, None);
    settings.force_import.enabled = false;
    settings.polling.enabled = true;
    settings.polling.interval_secs = 77;
    settings.polling.initial_lookback_hours = 5;
    let live = live_with(settings.clone());

    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let probe = Arc::new(
        ProbeService::new(
            &config.probe,
            &config.language,
            &config.path_map,
            Some(dir.path().join("missing-ffprobe")),
        )
        .unwrap(),
    );
    let client: Arc<dyn ArrClient> = Arc::new(HttpArrClient::new(
        &instance,
        "arr-secret".to_string(),
        reqwest::Client::new(),
    ));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), client);
    let health = Arc::new(HealthRegistry::new(&config.instances));
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe, clients.clone())
            .await
            .unwrap()
            .with_live_state(live.clone()),
    );
    let notify =
        Arc::new(NotifyService::new(config.clone(), store.clone()).with_live_state(live.clone()));
    let poller = Poller::new(store.clone(), engine, config, clients, health, notify);

    let effective = poller.effective_config();
    assert!(!effective.force_import.enabled);
    assert!(effective.polling.enabled);
    assert_eq!(effective.polling.interval_secs, 77);
    assert_eq!(effective.polling.initial_lookback_hours, 5);

    poller.sweep_once(NOW).await.unwrap();
    let queue_calls = |requests: &[wiremock::Request]| {
        requests
            .iter()
            .filter(|request| request.url.path() == "/api/v3/queue")
            .count()
    };
    let requests = arr.received_requests().await.unwrap();
    assert_eq!(queue_calls(&requests), 0);

    let mut updated = settings;
    updated.force_import.enabled = true;
    updated.polling.enabled = false;
    updated.polling.interval_secs = 11;
    updated.polling.initial_lookback_hours = 2;
    update_settings(&live, updated);

    let effective = poller.effective_config();
    assert!(effective.force_import.enabled);
    assert!(!effective.polling.enabled);
    assert_eq!(effective.polling.interval_secs, 11);
    assert_eq!(effective.polling.initial_lookback_hours, 2);

    poller.sweep_once(NOW + 1).await.unwrap();
    let requests = arr.received_requests().await.unwrap();
    assert_eq!(queue_calls(&requests), 1);
}

#[tokio::test]
async fn live_hydra_settings_disable_config_hydra_and_enable_gui_hydra() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));

    let arr = MockServer::start().await;
    mount_get(&arr, "/api/v3/language", "[]").await;
    mount_get(&arr, "/api/v3/qualityprofile", "[]").await;
    mount_get(&arr, "/api/v3/customformat", "[]").await;
    mount_get(&arr, "/api/v3/queue", "[]").await;
    mount_get(
        &arr,
        "/api/v3/series/7",
        r#"{"id":7,"title":"Test Show","tvdbId":123456}"#,
    )
    .await;
    mount_get(
        &arr,
        "/api/v3/episode/3",
        r#"{"id":3,"seriesId":7,"seasonNumber":1,"episodeNumber":1}"#,
    )
    .await;
    mount_get(
        &arr,
        "/api/v3/episode/4",
        r#"{"id":4,"seriesId":7,"seasonNumber":1,"episodeNumber":2}"#,
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/api/v3/release/push"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&arr)
        .await;

    let static_hydra = MockServer::start().await;
    mount_get(&static_hydra, "/api", r#"{"channel":{"item":[]}}"#).await;
    let gui_hydra = MockServer::start().await;
    let gui_result = serde_json::json!({
        "channel": {"item": [{
            "title": "Show S01E02 1080p ENGLISH",
            "guid": "guid-gui",
            "size": 1_073_741_824u64,
            "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
            "link": "https://hydra.example/get/gui.nzb?apikey=gui-key",
            "newznab:attr": [
                {"name": "language", "value": "en"},
                {"name": "hydraIndexerScore", "value": "90"},
                {"name": "hydraIndexerName", "value": "IndexerOne"}
            ]
        }]}
    });
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(gui_result))
        .mount(&gui_hydra)
        .await;

    let instance = sonarr_instance(&arr.uri());
    let mut cfg = Config::default();
    cfg.engine.mode = EngineMode::Enforce;
    cfg.remediation.mark_failed = false;
    cfg.remediation.delete_wrong_file = false;
    cfg.remediation.arr_search = false;
    cfg.remediation.hydra_fallback = true;
    cfg.hydra = Some(HydraConfig {
        base_url: static_hydra.uri(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030, 5040],
        movie_categories: vec![2000],
    });
    cfg.instances.push(instance.clone());
    cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );
    let config = Arc::new(cfg);

    let mut settings = runtime_settings(&config, Some("static-key"));
    settings.hydra = None;
    let live = live_with(settings.clone());
    let probe = Arc::new(
        ProbeService::new(
            &config.probe,
            &config.language,
            &config.path_map,
            Some(script),
        )
        .unwrap(),
    );
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let client: Arc<dyn ArrClient> = Arc::new(HttpArrClient::new(
        &instance,
        "arr-secret".to_string(),
        reqwest::Client::new(),
    ));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), client);
    let mut env = HashMap::new();
    env.insert("NZBHYDRA_API_KEY".to_string(), "static-key".to_string());
    let static_client = hydra_client_from_config(&config, &env).unwrap().unwrap();
    assert_eq!(static_client.api_key(), "static-key");
    let engine = Engine::new(store.clone(), config, probe, clients)
        .await
        .unwrap()
        .with_hydra(Some(static_client))
        .with_live_state(live.clone());
    assert_eq!(
        engine.static_hydra_api_key(),
        Some("static-key".to_string())
    );

    let first = payload(7, 3, "dl-1", 42);
    engine.accept_download(&first, NOW).await.unwrap();
    let row = store.get_item(&first.item_key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::DoneExhausted);
    assert!(static_hydra.received_requests().await.unwrap().is_empty());

    let mut enabled = settings;
    enabled.hydra = Some(RuntimeHydraConfig {
        base_url: gui_hydra.uri(),
        api_key: "gui-key".to_string(),
        tv_categories: vec![999],
        movie_categories: vec![888],
    });
    update_settings(&live, enabled);

    let second = payload(7, 4, "dl-2", 42);
    engine.accept_download(&second, NOW).await.unwrap();
    let requests = gui_hydra.received_requests().await.unwrap();
    assert!(!requests.is_empty());
    let query: HashMap<String, String> = requests[0]
        .url
        .query_pairs()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    assert_eq!(query.get("apikey").map(String::as_str), Some("gui-key"));
    assert_eq!(query.get("cat").map(String::as_str), Some("999"));
    assert_eq!(query.get("tvdbid").map(String::as_str), Some("123456"));
    assert_eq!(query.get("season").map(String::as_str), Some("1"));
    assert_eq!(query.get("ep").map(String::as_str), Some("2"));
    assert!(static_hydra.received_requests().await.unwrap().is_empty());
    let row = store.get_item(&second.item_key).await.unwrap().unwrap();
    let actions = store.list_actions(row.pk).await.unwrap();
    assert!(actions
        .iter()
        .any(|action| action.step == "hydra_push" && action.outcome == ActionOutcome::Success));
}
