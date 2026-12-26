//! GUI runtime settings API: auth/CSRF, round-trip, write-only secrets, and
//! validation without mutation (GUI-managed runtime settings design §6).

mod common;

use common::FakeArrClient;
use serde_json::{json, Value};
use sonarri18n::arr::ArrClient;
use sonarri18n::config::{
    Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind, RuntimeSettings,
};
use sonarri18n::engine::Engine;
use sonarri18n::gui::runtime_from_config;
use sonarri18n::health::HealthRegistry;
use sonarri18n::hydra::HydraClient;
use sonarri18n::lang::ChineseFamily;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::{new_redact_set, RedactSet};
use sonarri18n::server::{router, AppState};
use sonarri18n::store::Store;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const USERNAME: &str = "admin";
const PASSWORD: &str = "gui-super-secret-pw";
const SONARR_KEY: &str = "arr-super-secret-111";
const RADARR_KEY: &str = "arr-super-secret-222";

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
    let mut cfg = Config::default();
    cfg.gui.enabled = true;
    cfg.gui.session_ttl_secs = 3600;
    cfg.instances.push(instance(
        InstanceKind::Sonarr,
        "sonarr-main",
        "SONARR_API_KEY",
    ));
    cfg.instances.push(instance(
        InstanceKind::Radarr,
        "radarr-main",
        "RADARR_API_KEY",
    ));
    cfg
}

struct TestServer {
    base_url: String,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    live: Arc<RwLock<LiveState>>,
    redactor: Arc<RedactSet>,
    engine: Arc<Engine>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server_with(
    config: Config,
    env: HashMap<String, String>,
    static_hydra_key: Option<&str>,
) -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let probe = Arc::new(
        ProbeService::new(&config.probe, &config.language, &config.path_map, None).unwrap(),
    );
    let config = Arc::new(config);
    let health = Arc::new(HealthRegistry::new(&config.instances));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    for instance in &config.instances {
        health.register(&instance.name);
        clients.insert(instance.name.clone(), Arc::new(FakeArrClient::new()));
    }
    let redactor = Arc::new(new_redact_set(&config, &env));
    let live = Arc::new(RwLock::new(LiveState::default()));
    let engine = Engine::new(store.clone(), config.clone(), probe.clone(), clients)
        .await
        .unwrap()
        .with_redactor(redactor.clone())
        .with_live_state(live.clone());
    let engine = match static_hydra_key {
        Some(key) => {
            let hydra_cfg = config.hydra.clone().unwrap_or_default();
            let client = HydraClient::new(
                &hydra_cfg,
                key.to_string(),
                config.language.chinese_family,
                Duration::from_secs(5),
            )
            .with_redactor(redactor.clone());
            engine.with_hydra(Some(Arc::new(client)))
        }
        None => engine,
    };
    let engine = Arc::new(engine);
    let notify = Arc::new(
        NotifyService::new(config.clone(), store.clone())
            .with_redactor(redactor.clone())
            .with_live_state(live.clone()),
    );
    let poll_trigger = Arc::new(Notify::new());
    let gui = runtime_from_config(
        &config,
        &env,
        live.clone(),
        poll_trigger.clone(),
        redactor.clone(),
    )
    .unwrap();
    let state = AppState {
        config,
        store: store.clone(),
        instances: engine.instance_manager(),
        engine: engine.clone(),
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
        redactor,
        engine,
    }
}

async fn start_server() -> TestServer {
    start_server_with(config(), env(), None).await
}

fn cookie(token: &str) -> String {
    format!("sonarri18n_gui_session={token}")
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

fn keys(value: &Value) -> HashSet<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

fn key_set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

fn base_body() -> Value {
    json!({
        "webhook_token": null,
        "clear_webhook_token": false,
        "path_map": {},
        "language": {},
        "engine": {},
        "probe": {},
        "remediation": {},
        "polling": {},
        "notify": {},
        "force_import": {},
        "hydra": {
            "enabled": false,
            "base_url": "",
            "api_key": null,
            "tv_categories": [5030, 5040],
            "movie_categories": [2000]
        }
    })
}

async fn get_settings(base: &str, token: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{base}/api/settings"))
        .header("cookie", cookie(token))
        .send()
        .await
        .unwrap()
}

async fn get_overview(base: &str, token: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!("{base}/api/overview"))
        .header("cookie", cookie(token))
        .send()
        .await
        .unwrap()
}

async fn put_settings(base: &str, token: &str, csrf: &str, body: Value) -> reqwest::Response {
    reqwest::Client::new()
        .put(format!("{base}/api/settings"))
        .header("cookie", cookie(token))
        .header("x-csrf-token", csrf)
        .json(&body)
        .send()
        .await
        .unwrap()
}

async fn post_webhook(base: &str, path: &str) -> u16 {
    reqwest::Client::new()
        .post(format!("{base}{path}"))
        .json(&json!({"eventType": "Test"}))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

fn hydra_input(enabled: bool, base_url: &str, api_key: Value) -> Value {
    json!({
        "enabled": enabled,
        "base_url": base_url,
        "api_key": api_key,
        "tv_categories": [5030],
        "movie_categories": [2000]
    })
}

#[tokio::test]
async fn settings_get_requires_auth_and_has_no_secret_values() {
    let mut cfg = config();
    cfg.server.webhook_token = "config-webhook-secret-999".to_string();
    cfg.hydra = Some(HydraConfig {
        base_url: "http://hydra.local:5076".to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![100],
        movie_categories: vec![200],
    });
    let mut test_env = env();
    test_env.insert(
        "NZBHYDRA_API_KEY".to_string(),
        "config-hydra-secret-888".to_string(),
    );
    let server = start_server_with(cfg, test_env, Some("config-hydra-secret-888")).await;
    let base = &server.base_url;

    let unauth = reqwest::Client::new()
        .get(format!("{base}/api/settings"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);
    let unauth_body: Value = unauth.json().await.unwrap();
    assert_eq!(unauth_body["error"], "unauthorized");

    let (token, _csrf) = login(base).await;
    let response = get_settings(base, &token).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(
        !text.contains("config-webhook-secret-999"),
        "leaked token: {text}"
    );
    assert!(
        !text.contains("config-hydra-secret-888"),
        "leaked key: {text}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        keys(&body),
        key_set(&[
            "server",
            "path_map",
            "language",
            "engine",
            "probe",
            "remediation",
            "polling",
            "notify",
            "force_import",
            "hydra"
        ])
    );
    assert_eq!(
        keys(&body["server"]),
        key_set(&[
            "webhook_token_set",
            "webhook_path_template",
            "webhook_paths"
        ])
    );
    assert_eq!(body["server"]["webhook_token_set"], true);
    assert_eq!(
        body["server"]["webhook_path_template"],
        "/webhook/{instance_name}/<token>"
    );
    let paths = body["server"]["webhook_paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0]["instance"], "radarr-main");
    assert_eq!(paths[0]["path"], "/webhook/radarr-main/<token>");
    assert_eq!(paths[1]["instance"], "sonarr-main");
    assert_eq!(paths[1]["path"], "/webhook/sonarr-main/<token>");
    assert!(body.get("webhook_token").is_none());
    assert_eq!(
        keys(&body["hydra"]),
        key_set(&[
            "enabled",
            "base_url",
            "tv_categories",
            "movie_categories",
            "api_key_set"
        ])
    );
    assert_eq!(body["hydra"]["enabled"], true);
    assert_eq!(body["hydra"]["base_url"], "http://hydra.local:5076");
    assert_eq!(body["hydra"]["tv_categories"], json!([100]));
    assert_eq!(body["hydra"]["movie_categories"], json!([200]));
    assert_eq!(body["hydra"]["api_key_set"], true);
    assert!(body["hydra"].get("api_key").is_none());
}

#[tokio::test]
async fn settings_put_requires_csrf_and_validates() {
    let server = start_server().await;
    let base = &server.base_url;
    let body = base_body();
    let client = reqwest::Client::new();

    let unauth = client
        .put(format!("{base}/api/settings"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status().as_u16(), 401);

    let (token, csrf) = login(base).await;
    for header in [None, Some("wrong-csrf")] {
        let mut request = client
            .put(format!("{base}/api/settings"))
            .header("cookie", cookie(&token))
            .json(&body);
        if let Some(value) = header {
            request = request.header("x-csrf-token", value);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status().as_u16(), 403);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["error"], "forbidden");
    }
    assert_eq!(
        server
            .store
            .get_gui_setting("runtime_settings")
            .await
            .unwrap(),
        None
    );

    let mut invalid = base_body();
    invalid["engine"] = json!({"lease_secs": 5});
    let response = put_settings(base, &token, &csrf, invalid).await;
    assert_eq!(response.status().as_u16(), 400);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["error"], "bad_request");
    assert_eq!(keys(&error), key_set(&["error", "message"]));
    assert_eq!(
        server
            .store
            .get_gui_setting("runtime_settings")
            .await
            .unwrap(),
        None
    );

    let response = put_settings(base, &token, &csrf, base_body()).await;
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    let fetched: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(body, fetched);
    assert!(server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn settings_put_persists_and_get_roundtrips_all_sections() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let mut body = base_body();
    body["webhook_token"] = json!("roundtrip-token-secret");
    body["path_map"] = json!({"/tv": "/media/tv", "/movies": "/media/movies"});
    body["language"] = json!({
        "derivation_strategy": "profile_or_config",
        "default_languages": ["eng", "jpn"],
        "use_original_language_fallback": true,
        "accept_forced_subtitles": true,
        "accept_hearing_impaired": false,
        "require_default_stream_match": true,
        "chinese_family": "strict"
    });
    body["engine"] = json!({
        "mode": "enforce",
        "check_mode": "subtitles",
        "unknown_retries": 5,
        "probe_retry_delay_secs": 11,
        "max_attempts": 4,
        "attempt_cooldown_secs": 22,
        "post_failure_search_delay_secs": 33,
        "search_grab_delay_secs": 44,
        "command_poll_interval_secs": 3,
        "command_poll_max_attempts": 9,
        "lease_secs": 300
    });
    body["probe"] = json!({
        "enabled": false,
        "timeout_secs": 21,
        "concurrency": 4,
        "extensions": ["mkv", "mp4"],
        "allow_mediainfo_fallback": false,
        "allow_filename_fallback": false
    });
    body["remediation"] = json!({
        "mark_failed": false,
        "delete_wrong_file": false,
        "arr_search": true,
        "hydra_fallback": false
    });
    body["polling"] = json!({
        "enabled": false,
        "interval_secs": 45,
        "initial_lookback_hours": 6
    });
    body["notify"] = json!({
        "url": "https://hooks.example.test/notify",
        "timeout_secs": 7
    });
    body["force_import"] = json!({"enabled": false, "enforce": true});
    body["hydra"] = hydra_input(false, "http://ignored.example", Value::Null);

    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("roundtrip-token-secret"));
    let body: Value = serde_json::from_str(&text).unwrap();
    let fetched: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(body, fetched);

    let stored = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .expect("runtime_settings row persisted");
    let stored_settings: RuntimeSettings = serde_json::from_str(&stored).unwrap();
    let live_settings = server
        .live
        .read()
        .unwrap()
        .settings
        .clone()
        .expect("live settings loaded");
    assert_eq!(stored_settings, live_settings);
    assert_eq!(stored_settings.webhook_token, "roundtrip-token-secret");
    assert_eq!(
        stored_settings.path_map.get("/movies").map(String::as_str),
        Some("/media/movies")
    );
    assert_eq!(
        stored_settings.language.default_languages,
        vec!["en".to_string(), "ja".to_string()]
    );
    assert_eq!(
        stored_settings.language.chinese_family,
        ChineseFamily::Strict
    );
    assert!(stored_settings.language.use_original_language_fallback);
    assert!(stored_settings.language.accept_forced_subtitles);
    assert!(!stored_settings.language.accept_hearing_impaired);
    assert!(stored_settings.language.require_default_stream_match);
    assert_eq!(stored_settings.engine.lease_secs, 300);
    assert_eq!(stored_settings.engine.unknown_retries, 5);
    assert_eq!(stored_settings.engine.max_attempts, 4);
    assert_eq!(stored_settings.engine.command_poll_max_attempts, 9);
    assert!(!stored_settings.probe.enabled);
    assert_eq!(stored_settings.probe.timeout_secs, 21);
    assert_eq!(stored_settings.probe.concurrency, 4);
    assert_eq!(
        stored_settings.probe.extensions,
        vec!["mkv".to_string(), "mp4".to_string()]
    );
    assert!(!stored_settings.probe.allow_mediainfo_fallback);
    assert!(!stored_settings.probe.allow_filename_fallback);
    assert!(!stored_settings.remediation.mark_failed);
    assert!(!stored_settings.remediation.delete_wrong_file);
    assert!(stored_settings.remediation.arr_search);
    assert!(!stored_settings.remediation.hydra_fallback);
    assert!(!stored_settings.polling.enabled);
    assert_eq!(stored_settings.polling.interval_secs, 45);
    assert_eq!(stored_settings.polling.initial_lookback_hours, 6);
    assert_eq!(
        stored_settings.notify.url,
        "https://hooks.example.test/notify"
    );
    assert_eq!(stored_settings.notify.timeout_secs, 7);
    assert!(!stored_settings.force_import.enabled);
    assert!(stored_settings.force_import.enforce);
    assert!(stored_settings.hydra.is_none());

    assert_eq!(body["path_map"]["/tv"], "/media/tv");
    assert_eq!(body["path_map"]["/movies"], "/media/movies");
    assert_eq!(body["language"]["default_languages"], json!(["en", "ja"]));
    assert_eq!(body["language"]["chinese_family"], "strict");
    assert_eq!(body["language"]["use_original_language_fallback"], true);
    assert_eq!(body["engine"]["mode"], "enforce");
    assert_eq!(body["engine"]["check_mode"], "subtitles");
    assert_eq!(body["engine"]["lease_secs"], 300);
    assert_eq!(body["engine"]["unknown_retries"], 5);
    assert_eq!(body["probe"]["enabled"], false);
    assert_eq!(body["probe"]["timeout_secs"], 21);
    assert_eq!(body["probe"]["concurrency"], 4);
    assert_eq!(body["probe"]["extensions"], json!(["mkv", "mp4"]));
    assert_eq!(body["remediation"]["mark_failed"], false);
    assert_eq!(body["remediation"]["arr_search"], true);
    assert_eq!(body["polling"]["enabled"], false);
    assert_eq!(body["polling"]["interval_secs"], 45);
    assert_eq!(body["notify"]["url"], "https://hooks.example.test/notify");
    assert_eq!(body["notify"]["timeout_secs"], 7);
    assert_eq!(body["force_import"]["enabled"], false);
    assert_eq!(body["force_import"]["enforce"], true);
    assert_eq!(body["server"]["webhook_token_set"], true);
    assert_eq!(
        body["server"]["webhook_path_template"],
        "/webhook/{instance_name}/<token>"
    );
    assert_eq!(body["hydra"]["enabled"], false);
    assert_eq!(body["hydra"]["base_url"], "");
    assert_eq!(body["hydra"]["tv_categories"], json!([5030, 5040]));
    assert_eq!(body["hydra"]["movie_categories"], json!([2000]));
    assert_eq!(body["hydra"]["api_key_set"], false);
}

#[tokio::test]
async fn webhook_token_is_write_only_live_and_clearable() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let initial: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(initial["server"]["webhook_token_set"], false);
    assert_eq!(
        initial["server"]["webhook_path_template"],
        "/webhook/{instance_name}"
    );
    assert_eq!(
        initial["server"]["webhook_paths"][0]["path"],
        "/webhook/radarr-main"
    );
    assert_eq!(
        initial["server"]["webhook_paths"][1]["path"],
        "/webhook/sonarr-main"
    );

    let mut body = base_body();
    body["webhook_token"] = json!("live-token-one");
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("live-token-one"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["server"]["webhook_token_set"], true);
    assert_eq!(
        body["server"]["webhook_path_template"],
        "/webhook/{instance_name}/<token>"
    );
    assert_eq!(
        body["server"]["webhook_paths"][1]["path"],
        "/webhook/sonarr-main/<token>"
    );
    assert!(server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == "live-token-one"));

    assert_eq!(
        post_webhook(base, "/webhook/sonarr-main/live-token-one").await,
        200
    );
    assert_eq!(
        post_webhook(base, "/webhook/sonarr-main/wrong-token").await,
        403
    );
    assert_eq!(post_webhook(base, "/webhook/sonarr-main").await, 403);

    // Omitted/null token keeps the current effective token.
    let response = put_settings(base, &token, &csrf, base_body()).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("live-token-one"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["server"]["webhook_token_set"], true);
    assert_eq!(
        post_webhook(base, "/webhook/sonarr-main/live-token-one").await,
        200
    );

    // A replacement token takes effect immediately.
    let mut body = base_body();
    body["webhook_token"] = json!("live-token-two");
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("live-token-one"));
    assert!(!text.contains("live-token-two"));
    assert_eq!(
        post_webhook(base, "/webhook/sonarr-main/live-token-two").await,
        200
    );
    assert_eq!(
        post_webhook(base, "/webhook/sonarr-main/live-token-one").await,
        403
    );
    assert_eq!(post_webhook(base, "/webhook/sonarr-main").await, 403);

    // clear_webhook_token clears the token; bare webhook paths work again.
    let mut body = base_body();
    body["clear_webhook_token"] = json!(true);
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("live-token-one"));
    assert!(!text.contains("live-token-two"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["server"]["webhook_token_set"], false);
    assert_eq!(
        body["server"]["webhook_path_template"],
        "/webhook/{instance_name}"
    );
    assert_eq!(
        body["server"]["webhook_paths"][1]["path"],
        "/webhook/sonarr-main"
    );
    assert_eq!(post_webhook(base, "/webhook/sonarr-main").await, 200);
    assert_eq!(
        post_webhook(base, "/webhook/sonarr-main/live-token-two").await,
        404
    );
    let fetched: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(fetched["server"]["webhook_token_set"], false);
    let stored = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .unwrap();
    let stored: RuntimeSettings = serde_json::from_str(&stored).unwrap();
    assert!(stored.webhook_token.is_empty());
}

#[tokio::test]
async fn hydra_key_is_write_only_preserved_and_requires_value_when_enabling() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let initial: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(initial["hydra"]["enabled"], false);
    assert_eq!(initial["hydra"]["api_key_set"], false);
    assert_eq!(initial["hydra"]["base_url"], "");
    assert_eq!(initial["hydra"]["tv_categories"], json!([5030, 5040]));
    assert_eq!(initial["hydra"]["movie_categories"], json!([2000]));

    // Enabling without a key returns 400 and makes no store write.
    let mut body = base_body();
    body["hydra"] = hydra_input(true, "http://hydra.test:5076", Value::Null);
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 400);
    let error: Value = response.json().await.unwrap();
    assert_eq!(error["error"], "bad_request");
    assert_eq!(
        server
            .store
            .get_gui_setting("runtime_settings")
            .await
            .unwrap(),
        None
    );
    assert!(server.live.read().unwrap().settings.is_none());

    // Non-empty api_key enables Hydra and is write-only.
    let mut body = base_body();
    body["hydra"] = hydra_input(true, "http://hydra.test:5076", json!("hydra-secret-one"));
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("hydra-secret-one"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["hydra"]["enabled"], true);
    assert_eq!(body["hydra"]["base_url"], "http://hydra.test:5076");
    assert_eq!(body["hydra"]["api_key_set"], true);
    assert!(server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == "hydra-secret-one"));
    let stored = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .unwrap();
    let stored: RuntimeSettings = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        stored.hydra.as_ref().map(|hydra| hydra.api_key.as_str()),
        Some("hydra-secret-one")
    );

    // Null or empty api_key preserves the existing key.
    for api_key in [Value::Null, json!("")] {
        let mut body = base_body();
        body["hydra"] = hydra_input(true, "http://hydra-two.test:5076", api_key);
        let response = put_settings(base, &token, &csrf, body).await;
        assert_eq!(response.status().as_u16(), 200);
        let text = response.text().await.unwrap();
        assert!(!text.contains("hydra-secret-one"));
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["hydra"]["enabled"], true);
        assert_eq!(body["hydra"]["base_url"], "http://hydra-two.test:5076");
        assert_eq!(body["hydra"]["api_key_set"], true);
        let stored = server
            .store
            .get_gui_setting("runtime_settings")
            .await
            .unwrap()
            .unwrap();
        let stored: RuntimeSettings = serde_json::from_str(&stored).unwrap();
        assert_eq!(
            stored.hydra.as_ref().map(|hydra| hydra.api_key.as_str()),
            Some("hydra-secret-one")
        );
    }

    // Disabling stores hydra: null.
    let mut body = base_body();
    body["hydra"] = hydra_input(false, "http://ignored.test", Value::Null);
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["hydra"]["enabled"], false);
    assert_eq!(body["hydra"]["api_key_set"], false);
    let stored = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .unwrap();
    let stored_value: Value = serde_json::from_str(&stored).unwrap();
    assert!(stored_value["hydra"].is_null());
    assert!(server
        .live
        .read()
        .unwrap()
        .settings
        .as_ref()
        .unwrap()
        .hydra
        .is_none());

    // Re-enabling after disabling still requires a key when none exists.
    let mut body = base_body();
    body["hydra"] = hydra_input(true, "http://hydra.test:5076", Value::Null);
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 400);

    // Static config/env Hydra key is preserved when the UI omits the key.
    let mut cfg = config();
    cfg.hydra = Some(HydraConfig {
        base_url: "http://static-hydra.test:5076".to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![111],
        movie_categories: vec![222],
    });
    let mut static_env = env();
    static_env.insert(
        "NZBHYDRA_API_KEY".to_string(),
        "static-hydra-secret-777".to_string(),
    );
    let static_server = start_server_with(cfg, static_env, Some("static-hydra-secret-777")).await;
    let static_base = &static_server.base_url;
    let (static_token, static_csrf) = login(static_base).await;
    let initial: Value = get_settings(static_base, &static_token)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(initial["hydra"]["enabled"], true);
    assert_eq!(initial["hydra"]["api_key_set"], true);
    assert_eq!(
        initial["hydra"]["base_url"],
        "http://static-hydra.test:5076"
    );
    assert_eq!(initial["hydra"]["tv_categories"], json!([111]));
    assert_eq!(initial["hydra"]["movie_categories"], json!([222]));
    let text = initial.to_string();
    assert!(!text.contains("static-hydra-secret-777"));

    let mut body = base_body();
    body["hydra"] = json!({
        "enabled": true,
        "base_url": "http://new-hydra.test:5076",
        "api_key": null,
        "tv_categories": [333],
        "movie_categories": [444]
    });
    let response = put_settings(static_base, &static_token, &static_csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("static-hydra-secret-777"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["hydra"]["enabled"], true);
    assert_eq!(body["hydra"]["base_url"], "http://new-hydra.test:5076");
    assert_eq!(body["hydra"]["api_key_set"], true);
    assert_eq!(body["hydra"]["tv_categories"], json!([333]));
    assert_eq!(body["hydra"]["movie_categories"], json!([444]));
    let stored = static_server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .unwrap();
    let stored: RuntimeSettings = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        stored.hydra.as_ref().map(|hydra| hydra.api_key.as_str()),
        Some("static-hydra-secret-777")
    );
    assert!(static_server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == "static-hydra-secret-777"));
}

#[tokio::test]
async fn settings_put_rejects_invalid_values_without_mutation() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let mut valid = base_body();
    valid["webhook_token"] = json!("existing-secret-token-abc");
    valid["path_map"] = json!({"/tv": "/media/tv"});
    let response = put_settings(base, &token, &csrf, valid).await;
    assert_eq!(response.status().as_u16(), 200);

    let stored_before = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap();
    let live_before = server.live.read().unwrap().settings.clone();
    let get_before: Value = get_settings(base, &token).await.json().await.unwrap();
    assert!(stored_before.is_some());

    let mut cases: Vec<(&str, Value)> = Vec::new();
    let mut case = base_body();
    case["path_map"] = json!({"tv": "/media/tv"});
    cases.push(("path_map key", case));
    let mut case = base_body();
    case["path_map"] = json!({"/tv": "media/tv"});
    cases.push(("path_map value", case));
    let mut case = base_body();
    case["path_map"] = json!({"/tv": "existing-secret-token-abc"});
    cases.push(("path_map secret leak attempt", case));
    let mut case = base_body();
    case["webhook_token"] = json!("candidate-token-never-saved");
    case["path_map"] = json!({"/tv": "candidate-token-never-saved"});
    cases.push(("candidate token leak attempt", case));
    let mut case = base_body();
    case["engine"] = json!({"lease_secs": 5});
    cases.push(("lease too low", case));
    let mut case = base_body();
    case["engine"] = json!({"command_poll_interval_secs": 0});
    cases.push(("command poll interval", case));
    let mut case = base_body();
    case["engine"] = json!({"command_poll_max_attempts": 0});
    cases.push(("command poll max", case));
    let mut case = base_body();
    case["probe"] = json!({"extensions": []});
    cases.push(("empty extensions", case));
    let mut case = base_body();
    case["probe"] = json!({"extensions": ["MKV"]});
    cases.push(("uppercase extension", case));
    let mut case = base_body();
    case["language"] = json!({"default_languages": ["not-a-language"]});
    cases.push(("invalid language", case));
    let mut case = base_body();
    case["polling"] = json!({"interval_secs": 0});
    cases.push(("polling interval", case));
    let mut case = base_body();
    case["notify"] = json!({"url": "not a url"});
    cases.push(("notify URL", case));
    let mut case = base_body();
    case["notify"] = json!({"timeout_secs": 0});
    cases.push(("notify timeout", case));
    let mut case = base_body();
    case["hydra"] = hydra_input(true, "http://hydra.test:5076", Value::Null);
    cases.push(("hydra enabled without key", case));
    let mut case = base_body();
    case["hydra"] = hydra_input(true, "not-a-url", json!("hydra-key"));
    cases.push(("hydra base URL", case));
    let mut case = base_body();
    case["hydra"] = json!({
        "enabled": true,
        "base_url": "http://hydra.test:5076",
        "api_key": "hydra-key",
        "tv_categories": [],
        "movie_categories": [2000]
    });
    cases.push(("hydra empty categories", case));
    let mut case = base_body();
    case["unexpected"] = json!(true);
    cases.push(("unknown top-level key", case));
    let mut case = base_body();
    case["language"] = json!({"bogus": true});
    cases.push(("unknown language key", case));
    let mut case = base_body();
    case["hydra"]["bogus"] = json!(true);
    cases.push(("unknown hydra key", case));

    for (label, body) in cases {
        let response = put_settings(base, &token, &csrf, body).await;
        assert_eq!(response.status().as_u16(), 400, "{label}");
        let text = response.text().await.unwrap();
        assert!(
            !text.contains("existing-secret-token-abc"),
            "{label}: {text}"
        );
        assert!(
            !text.contains("candidate-token-never-saved"),
            "{label}: {text}"
        );
        let error: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(error["error"], "bad_request", "{label}");
        assert_eq!(keys(&error), key_set(&["error", "message"]), "{label}");
        if label == "path_map secret leak attempt" || label == "candidate token leak attempt" {
            assert!(text.contains("REDACTED"), "{label}: {text}");
        }
        assert_eq!(
            server
                .store
                .get_gui_setting("runtime_settings")
                .await
                .unwrap(),
            stored_before,
            "{label} mutated store"
        );
        assert_eq!(
            server.live.read().unwrap().settings.clone(),
            live_before,
            "{label} mutated live state"
        );
        let get_after: Value = get_settings(base, &token).await.json().await.unwrap();
        assert_eq!(get_after, get_before, "{label} mutated GET response");
    }
}

#[tokio::test]
async fn settings_get_lists_webhook_paths_for_instances() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let initial: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(initial["server"]["webhook_token_set"], false);
    assert_eq!(
        initial["server"]["webhook_paths"],
        json!([
            {"instance": "radarr-main", "path": "/webhook/radarr-main"},
            {"instance": "sonarr-main", "path": "/webhook/sonarr-main"}
        ])
    );

    server.engine.instance_manager().upsert_config(
        instance(InstanceKind::Sonarr, "runtime-one", ""),
        "runtime-key".to_string(),
    );

    let response = put_settings(base, &token, &csrf, base_body()).await;
    assert_eq!(response.status().as_u16(), 200);
    let mut body = base_body();
    body["webhook_token"] = json!("paths-token-secret");
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains("paths-token-secret"));
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["server"]["webhook_token_set"], true);
    assert_eq!(
        body["server"]["webhook_path_template"],
        "/webhook/{instance_name}/<token>"
    );
    assert_eq!(
        body["server"]["webhook_paths"],
        json!([
            {"instance": "radarr-main", "path": "/webhook/radarr-main/<token>"},
            {"instance": "runtime-one", "path": "/webhook/runtime-one/<token>"},
            {"instance": "sonarr-main", "path": "/webhook/sonarr-main/<token>"}
        ])
    );

    let fetched: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(
        fetched["server"]["webhook_paths"],
        body["server"]["webhook_paths"]
    );
}

#[tokio::test]
async fn overview_reports_settings_mode_and_live_override() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let initial: Value = get_overview(base, &token).await.json().await.unwrap();
    assert_eq!(initial["mode"], "dry_run");
    assert_eq!(initial["mode_source"], "config");
    assert_eq!(initial["config_mode"], "dry_run");

    let mut body = base_body();
    body["engine"] = json!({"mode": "enforce"});
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let from_settings: Value = get_overview(base, &token).await.json().await.unwrap();
    assert_eq!(from_settings["mode"], "enforce");
    assert_eq!(from_settings["mode_source"], "settings");
    assert_eq!(from_settings["config_mode"], "enforce");

    server.live.write().unwrap().mode = Some(EngineMode::DryRun);
    let overridden: Value = get_overview(base, &token).await.json().await.unwrap();
    assert_eq!(overridden["mode"], "dry_run");
    assert_eq!(overridden["mode_source"], "live");
    assert_eq!(overridden["config_mode"], "enforce");

    // A live override must not leak into the stored baseline settings form.
    let settings: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(settings["engine"]["mode"], "enforce");
}

#[tokio::test]
async fn hydra_static_key_does_not_revive_after_disable() {
    let mut cfg = config();
    cfg.hydra = Some(HydraConfig {
        base_url: "http://static-hydra.test:5076".to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![111],
        movie_categories: vec![222],
    });
    let mut static_env = env();
    static_env.insert(
        "NZBHYDRA_API_KEY".to_string(),
        "static-hydra-secret-777".to_string(),
    );
    let server = start_server_with(cfg, static_env, Some("static-hydra-secret-777")).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let mut body = base_body();
    body["hydra"] = hydra_input(false, "http://ignored.test", Value::Null);
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let stored_disabled = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap();
    assert!(stored_disabled.is_some());
    let get_disabled: Value = get_settings(base, &token).await.json().await.unwrap();
    assert_eq!(get_disabled["hydra"]["enabled"], false);
    assert_eq!(get_disabled["hydra"]["api_key_set"], false);

    for api_key in [Value::Null, json!("")] {
        let mut body = base_body();
        body["hydra"] = hydra_input(true, "http://hydra.test:5076", api_key);
        let response = put_settings(base, &token, &csrf, body).await;
        assert_eq!(response.status().as_u16(), 400);
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["error"], "bad_request");
        assert_eq!(
            server
                .store
                .get_gui_setting("runtime_settings")
                .await
                .unwrap(),
            stored_disabled
        );
        assert!(server
            .live
            .read()
            .unwrap()
            .settings
            .as_ref()
            .unwrap()
            .hydra
            .is_none());
    }
}

#[tokio::test]
async fn settings_response_redacts_secret_values_in_returned_fields() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let mut body = base_body();
    body["webhook_token"] = json!("leak-token-abc123");
    body["path_map"] = json!({
        "/leak-token-abc123": "/media/leak-token-abc123"
    });
    body["notify"] = json!({
        "url": "https://hooks.example.test/leak-token-abc123",
        "timeout_secs": 5
    });
    body["hydra"] = hydra_input(
        true,
        "http://hydra.test/leak-hydra-key-999",
        json!("leak-hydra-key-999"),
    );
    let response = put_settings(base, &token, &csrf, body).await;
    assert_eq!(response.status().as_u16(), 200);
    let put_text = response.text().await.unwrap();
    assert!(!put_text.contains("leak-token-abc123"), "{put_text}");
    assert!(!put_text.contains("leak-hydra-key-999"), "{put_text}");
    assert!(put_text.contains("REDACTED"), "{put_text}");
    let put_body: Value = serde_json::from_str(&put_text).unwrap();
    assert_eq!(
        put_body["notify"]["url"],
        "https://hooks.example.test/REDACTED"
    );
    assert_eq!(put_body["hydra"]["base_url"], "http://hydra.test/REDACTED");
    assert_eq!(put_body["path_map"]["/REDACTED"], "/media/REDACTED");

    let get_text = get_settings(base, &token).await.text().await.unwrap();
    assert!(!get_text.contains("leak-token-abc123"), "{get_text}");
    assert!(!get_text.contains("leak-hydra-key-999"), "{get_text}");
    assert!(get_text.contains("REDACTED"), "{get_text}");
    let get_body: Value = serde_json::from_str(&get_text).unwrap();
    assert_eq!(get_body, put_body);

    let stored = server
        .store
        .get_gui_setting("runtime_settings")
        .await
        .unwrap()
        .unwrap();
    assert!(stored.contains("leak-token-abc123"));
    assert!(stored.contains("leak-hydra-key-999"));
}
