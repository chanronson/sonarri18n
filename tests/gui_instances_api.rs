//! GUI live instance API, test connection endpoint, and runtime wiring
//! coverage (GUI-managed instances design §6).

mod common;

use common::{ffprobe_json_body, write_ffprobe_script};
use serde_json::{json, Value};
use sonarri18n::config::{Config, InstanceKind};
use sonarri18n::engine::Engine;
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::gui::runtime_from_config;
use sonarri18n::health::{HealthRegistry, InstanceHealthState};
use sonarri18n::instances::InstanceManager;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::{new_redact_set, RedactSet};
use sonarri18n::server::{router, AppState};
use sonarri18n::store::{ActionOutcome, ItemSeed, ItemState, NewAction, Store};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const USERNAME: &str = "admin";
const PASSWORD: &str = "gui-super-secret-pw";
const UNREACHABLE_URL: &str = "http://127.0.0.1:9";
const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;
const OLD_KEY: &str = "old-instance-key-111";
const NEW_KEY: &str = "new-instance-key-222";
const STORED_KEY: &str = "stored-instance-key-333";
const TEMP_KEY: &str = "temporary-test-key-444";
const FAIL_KEY: &str = "failing-test-key-555";

fn env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("SONARRI18N_GUI_USERNAME".to_string(), USERNAME.to_string());
    env.insert("SONARRI18N_GUI_PASSWORD".to_string(), PASSWORD.to_string());
    env
}

fn config() -> Config {
    let mut config = Config::default();
    config.gui.enabled = true;
    config.gui.session_ttl_secs = 3600;
    config
}

struct TestServer {
    base_url: String,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
    config: Arc<Config>,
    store: Arc<Store>,
    health: Arc<HealthRegistry>,
    manager: Arc<InstanceManager>,
    engine: Arc<Engine>,
    redactor: Arc<RedactSet>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server() -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let mut config = config();
    config.language.default_languages.clear();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
    let mut probe = None;
    for _ in 0..10 {
        let candidate = ProbeService::new(
            &config.probe,
            &config.language,
            &config.path_map,
            Some(script.clone()),
        )
        .unwrap();
        if candidate.ffprobe_version().is_some() {
            probe = Some(Arc::new(candidate));
            break;
        }
    }
    let probe = probe.expect("fake ffprobe version must be detectable");
    let config = Arc::new(config);
    let health = Arc::new(HealthRegistry::new(&[]));
    let env = env();
    let redactor = Arc::new(new_redact_set(&config, &env));
    let manager = InstanceManager::new(health.clone(), redactor.clone());
    let live = Arc::new(RwLock::new(LiveState::default()));
    let engine = Arc::new(
        Engine::new(
            store.clone(),
            config.clone(),
            probe.clone(),
            manager.clients_snapshot(),
        )
        .await
        .unwrap()
        .with_instance_manager(manager.clone())
        .with_health_registry(health.clone())
        .with_redactor(redactor.clone())
        .with_live_state(live.clone()),
    );
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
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
        config: config.clone(),
        store: store.clone(),
        engine: engine.clone(),
        probe,
        health: health.clone(),
        notify,
        live,
        poll_trigger,
        gui,
        instances: manager.clone(),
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
        config,
        store,
        health,
        manager,
        engine,
        redactor,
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

async fn error_code(response: reqwest::Response) -> (u16, String) {
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap();
    assert!(body.get("message").is_some(), "missing message: {body}");
    (status, body["error"].as_str().unwrap_or("").to_string())
}

async fn mount_arr_success(server: &MockServer, api_key: &str) {
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"current": "4.0.0"})))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "appName": "Sonarr",
            "version": "4.0.0.1234"
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 1, "name": "English"}
        ])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/qualityprofile"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/customformat"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(server)
        .await;
}

fn instance_body(name: &str, base_url: &str, api_key: Option<&str>) -> Value {
    let mut body = json!({
        "name": name,
        "kind": "sonarr",
        "base_url": base_url,
        "url_base": "",
    });
    if let Some(key) = api_key {
        body["api_key"] = json!(key);
    }
    body
}

async fn create_instance(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    csrf: &str,
    body: Value,
) -> reqwest::Response {
    client
        .post(format!("{base}/api/instances"))
        .header("cookie", cookie(token))
        .header("x-csrf-token", csrf)
        .json(&body)
        .send()
        .await
        .unwrap()
}

fn seed_item(item_key: &str, instance: &str) -> ItemSeed {
    ItemSeed {
        item_key: item_key.to_string(),
        instance: instance.to_string(),
        kind: InstanceKind::Sonarr,
        media_id: 101,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids_json: "[1]".to_string(),
        file_id: Some(42),
        download_id: Some("dl-1".to_string()),
        history_id: Some(7),
        path: Some("/media/file.mkv".to_string()),
        size: Some(100),
        mtime_ns: Some(111),
        inode: Some(222),
        ctime_ns: Some(333),
        file_fingerprint: Some(format!("L|{item_key}")),
        expected_json: "[\"en\"]".to_string(),
        check_mode: CheckMode::Any,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        state: ItemState::DonePass,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    }
}

#[tokio::test]
async fn instances_crud_requires_auth_and_csrf() {
    let server = start_server().await;
    let base = &server.base_url;
    let client = reqwest::Client::new();

    for (method, path) in [
        ("GET", "/api/instances"),
        ("POST", "/api/instances"),
        ("POST", "/api/instances/test"),
        ("PUT", "/api/instances/sonarr-main"),
        ("DELETE", "/api/instances/sonarr-main"),
    ] {
        let request = match method {
            "GET" => client.get(format!("{base}{path}")),
            "POST" => client
                .post(format!("{base}{path}"))
                .json(&json!({"name": "sonarr-main", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k"})),
            "PUT" => client
                .put(format!("{base}{path}"))
                .json(&json!({"kind": "sonarr", "base_url": UNREACHABLE_URL})),
            "DELETE" => client.delete(format!("{base}{path}")),
            _ => unreachable!(),
        };
        let (status, code) = error_code(request.send().await.unwrap()).await;
        assert_eq!(status, 401, "{method} {path}");
        assert_eq!(code, "unauthorized", "{method} {path}");
    }

    let (token, csrf) = login(base).await;
    let response = client
        .get(format!("{base}/api/instances"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body, json!({"instances": []}));

    // Mutations require the CSRF header after a valid session.
    for (method, path, body) in [
        (
            "POST",
            "/api/instances",
            Some(
                json!({"name": "sonarr-main", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k"}),
            ),
        ),
        (
            "POST",
            "/api/instances/test",
            Some(json!({"kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k"})),
        ),
        (
            "PUT",
            "/api/instances/sonarr-main",
            Some(json!({"kind": "sonarr", "base_url": UNREACHABLE_URL})),
        ),
        ("DELETE", "/api/instances/sonarr-main", None),
    ] {
        let mut request = match method {
            "POST" => client.post(format!("{base}{path}")),
            "PUT" => client.put(format!("{base}{path}")),
            "DELETE" => client.delete(format!("{base}{path}")),
            _ => unreachable!(),
        };
        request = request.header("cookie", cookie(&token));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let (status, code) = error_code(request.send().await.unwrap()).await;
        assert_eq!(status, 403, "{method} {path}");
        assert_eq!(code, "forbidden", "{method} {path}");
    }

    // With both session and CSRF, create and list succeed.
    let created = reqwest::Client::new()
        .post(format!("{base}/api/instances"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "sonarr-main",
            "kind": "sonarr",
            "base_url": UNREACHABLE_URL,
            "api_key": "secret-create-key"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(created.status().as_u16(), 200);
    let listed: Value = client
        .get(format!("{base}/api/instances"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed["instances"].as_array().unwrap().len(), 1);
    assert_eq!(listed["instances"][0]["name"], "sonarr-main");
    assert_eq!(listed["instances"][0]["api_key_set"], true);
}

#[tokio::test]
async fn instance_validation_duplicate_and_name_mismatch() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        json!({
            "name": "sonarr-main",
            "kind": "sonarr",
            "base_url": UNREACHABLE_URL,
            "url_base": "/sonarr/",
            "api_key": "first-key",
            "default_languages": ["en", "en"],
            "check_mode": "any"
        }),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);
    let created_body: Value = created.json().await.unwrap();
    let view = &created_body["instance"];
    assert_eq!(view["name"], "sonarr-main");
    assert_eq!(view["url_base"], "/sonarr");
    assert_eq!(view["default_languages"], json!(["en"]));
    assert_eq!(view["check_mode"], "any");
    assert_eq!(view["api_key_set"], true);
    let original_config = server.manager.config("sonarr-main").unwrap();
    let original_row = server
        .store
        .get_gui_instance("sonarr-main")
        .await
        .unwrap()
        .unwrap();

    // Duplicate create must be 409 and leave DB/runtime unchanged.
    let duplicate = create_instance(
        &client,
        base,
        &token,
        &csrf,
        json!({
            "name": "sonarr-main",
            "kind": "radarr",
            "base_url": "http://127.0.0.1:1",
            "api_key": "other-key"
        }),
    )
    .await;
    let (status, code) = error_code(duplicate).await;
    assert_eq!(status, 409);
    assert_eq!(code, "conflict");
    assert_eq!(
        server.manager.config("sonarr-main").unwrap(),
        original_config
    );
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap(),
        original_row
    );
    assert_eq!(server.store.list_gui_instances().await.unwrap().len(), 1);

    // Invalid fields are 400 with no DB/runtime changes.
    for body in [
        json!({"name": "Bad Name", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k"}),
        json!({"name": "test", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k"}),
        json!({"name": "valid-name", "kind": "lidarr", "base_url": UNREACHABLE_URL, "api_key": "k"}),
        json!({"name": "valid-name", "kind": "sonarr", "base_url": "ftp://example.com", "api_key": "k"}),
        json!({"name": "valid-name", "kind": "sonarr", "base_url": UNREACHABLE_URL, "url_base": "sub", "api_key": "k"}),
        json!({"name": "valid-name", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": ""}),
        json!({"name": "valid-name", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k", "default_languages": []}),
        json!({"name": "valid-name", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k", "default_languages": ["xx"]}),
        json!({"name": "valid-name", "kind": "sonarr", "base_url": UNREACHABLE_URL, "api_key": "k", "check_mode": "bogus"}),
    ] {
        let response = create_instance(&client, base, &token, &csrf, body).await;
        let (status, code) = error_code(response).await;
        assert_eq!(status, 400, "unexpected status for invalid body");
        assert_eq!(code, "bad_request");
    }
    assert_eq!(server.store.list_gui_instances().await.unwrap().len(), 1);
    assert_eq!(server.manager.configs().len(), 1);

    // Update body name must match the path; mismatch is 400 with no change.
    let mismatch = client
        .put(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "other-name",
            "kind": "radarr",
            "base_url": "http://127.0.0.1:1"
        }))
        .send()
        .await
        .unwrap();
    let (status, code) = error_code(mismatch).await;
    assert_eq!(status, 400);
    assert_eq!(code, "bad_request");
    assert_eq!(
        server.manager.config("sonarr-main").unwrap(),
        original_config
    );
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap(),
        original_row
    );
    assert!(server.manager.config("other-name").is_none());

    // Updating an unknown valid name returns 404.
    let unknown = client
        .put(format!("{base}/api/instances/no-such-instance"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({"kind": "sonarr", "base_url": UNREACHABLE_URL}))
        .send()
        .await
        .unwrap();
    let (status, code) = error_code(unknown).await;
    assert_eq!(status, 404);
    assert_eq!(code, "not_found");

    // Concurrent duplicate creates: exactly one succeeds, one conflicts.
    let race_body = json!({
        "name": "race-instance",
        "kind": "sonarr",
        "base_url": UNREACHABLE_URL,
        "api_key": "race-key"
    });
    let (first, second) = tokio::join!(
        create_instance(&client, base, &token, &csrf, race_body.clone()),
        create_instance(&client, base, &token, &csrf, race_body)
    );
    let mut statuses = [first.status().as_u16(), second.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409]);
    assert_eq!(server.store.list_gui_instances().await.unwrap().len(), 2);
    assert_eq!(server.manager.configs().len(), 2);
}

#[tokio::test]
async fn instance_key_write_only_and_update_semantics() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    mount_arr_success(&arr, OLD_KEY).await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let response = create_instance(
        &client,
        base,
        &token,
        &csrf,
        json!({
            "name": "sonarr-main",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": "",
            "api_key": OLD_KEY,
            "default_languages": ["en"],
            "check_mode": "any"
        }),
    )
    .await;
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(
        !text.contains(OLD_KEY),
        "create response leaked key: {text}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["instance"]["api_key_set"], true);
    assert!(body["instance"].get("api_key").is_none());
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap()
            .api_key,
        OLD_KEY
    );
    assert_eq!(server.manager.get("sonarr-main").unwrap().api_key, OLD_KEY);
    assert!(server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == OLD_KEY));

    // Update with an empty key keeps the stored key.
    let kept = client
        .put(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "sonarr-main",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": "",
            "api_key": "",
            "default_languages": ["de"],
            "check_mode": "subtitles"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(kept.status().as_u16(), 200);
    let kept_text = kept.text().await.unwrap();
    assert!(
        !kept_text.contains(OLD_KEY),
        "update response leaked key: {kept_text}"
    );
    let kept_body: Value = serde_json::from_str(&kept_text).unwrap();
    assert_eq!(kept_body["instance"]["api_key_set"], true);
    assert_eq!(kept_body["instance"]["default_languages"], json!(["de"]));
    assert_eq!(kept_body["instance"]["check_mode"], "subtitles");
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap()
            .api_key,
        OLD_KEY
    );
    assert_eq!(server.manager.get("sonarr-main").unwrap().api_key, OLD_KEY);

    // Update with an omitted key also keeps the stored key.
    let omitted = client
        .put(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": ""
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(omitted.status().as_u16(), 200);
    let omitted_text = omitted.text().await.unwrap();
    assert!(!omitted_text.contains(OLD_KEY));
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap()
            .api_key,
        OLD_KEY
    );

    // Explicit null key also keeps the stored key.
    let null_key = client
        .put(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "sonarr-main",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": "",
            "api_key": null
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(null_key.status().as_u16(), 200);
    let null_text = null_key.text().await.unwrap();
    assert!(!null_text.contains(OLD_KEY));
    let null_body: Value = serde_json::from_str(&null_text).unwrap();
    assert_eq!(null_body["instance"]["api_key_set"], true);
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap()
            .api_key,
        OLD_KEY
    );
    assert_eq!(server.manager.get("sonarr-main").unwrap().api_key, OLD_KEY);

    // Non-empty key replaces the stored key immediately and enters redaction.
    mount_arr_success(&arr, NEW_KEY).await;
    let replaced = client
        .put(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "sonarr-main",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": "",
            "api_key": NEW_KEY
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(replaced.status().as_u16(), 200);
    let replaced_text = replaced.text().await.unwrap();
    assert!(
        !replaced_text.contains(NEW_KEY),
        "update response leaked new key: {replaced_text}"
    );
    assert!(
        !replaced_text.contains(OLD_KEY),
        "update response leaked old key: {replaced_text}"
    );
    let replaced_body: Value = serde_json::from_str(&replaced_text).unwrap();
    assert_eq!(replaced_body["instance"]["api_key_set"], true);
    assert_eq!(
        server
            .store
            .get_gui_instance("sonarr-main")
            .await
            .unwrap()
            .unwrap()
            .api_key,
        NEW_KEY
    );
    assert_eq!(server.manager.get("sonarr-main").unwrap().api_key, NEW_KEY);
    assert!(server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == NEW_KEY));
    assert!(server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == OLD_KEY));

    // The new runtime client must authenticate with the new key (and not old).
    arr.reset().await;
    mount_arr_success(&arr, NEW_KEY).await;
    let status = server
        .manager
        .client("sonarr-main")
        .unwrap()
        .status()
        .await
        .expect("new key must authenticate runtime client");
    assert_eq!(status.version, "4.0.0.1234");
    let requests = arr.received_requests().await.unwrap();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(
            request
                .headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok()),
            Some(NEW_KEY)
        );
    }

    // List responses never expose any key.
    let listed = client
        .get(format!("{base}/api/instances"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!listed.contains(OLD_KEY));
    assert!(!listed.contains(NEW_KEY));
}

#[tokio::test]
async fn delete_instance_runtime_and_api() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    mount_arr_success(&arr, STORED_KEY).await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        instance_body("sonarr-main", &arr.uri(), Some(STORED_KEY)),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);
    assert!(server.engine.cache_complete("sonarr-main"));
    let now = 1_700_000_000_000;
    let item_row = server
        .store
        .upsert_item(&seed_item("sonarr-main|sonarr|101|1", "sonarr-main"), now)
        .await
        .unwrap();
    server
        .store
        .insert_action(&NewAction {
            item_pk: item_row.pk,
            attempt_no: 0,
            step: "arr_search".to_string(),
            outcome: ActionOutcome::Success,
            detail_json: "{}".to_string(),
            at: now + 1,
        })
        .await
        .unwrap();
    assert!(server.health.tracker("sonarr-main").is_some());

    let deleted = client
        .delete(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status().as_u16(), 200);
    assert_eq!(
        deleted.json::<Value>().await.unwrap(),
        json!({"deleted": true})
    );

    assert!(server
        .store
        .get_gui_instance("sonarr-main")
        .await
        .unwrap()
        .is_none());
    assert!(server.manager.get("sonarr-main").is_none());
    assert!(server.health.tracker("sonarr-main").is_none());
    assert!(!server.engine.cache_complete("sonarr-main"));
    assert!(server
        .store
        .get_item("sonarr-main|sonarr|101|1")
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        server.store.list_actions(item_row.pk).await.unwrap().len(),
        1
    );

    let listed: Value = client
        .get(format!("{base}/api/instances"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(listed, json!({"instances": []}));

    let second = client
        .delete(format!("{base}/api/instances/sonarr-main"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    let (status, code) = error_code(second).await;
    assert_eq!(status, 404);
    assert_eq!(code, "not_found");
}

#[tokio::test]
async fn test_connection_success_failure_and_stored_key() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    mount_arr_success(&arr, STORED_KEY).await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        instance_body("stored-instance", &arr.uri(), Some(STORED_KEY)),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);
    let health_before = server.health.snapshot("stored-instance").unwrap();
    let row_before = server
        .store
        .get_gui_instance("stored-instance")
        .await
        .unwrap()
        .unwrap();

    // Empty key falls back to the stored key for the matching instance name.
    let stored_test = client
        .post(format!("{base}/api/instances/test"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "stored-instance",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": "",
            "api_key": ""
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stored_test.status().as_u16(), 200);
    let stored_text = stored_test.text().await.unwrap();
    assert!(
        !stored_text.contains(STORED_KEY),
        "test response leaked key: {stored_text}"
    );
    let stored_body: Value = serde_json::from_str(&stored_text).unwrap();
    assert_eq!(stored_body["ok"], true);
    assert_eq!(stored_body["version"], "4.0.0.1234");
    assert_eq!(stored_body["app_name"], "Sonarr");
    assert_eq!(
        server.health.snapshot("stored-instance").unwrap(),
        health_before
    );
    assert_eq!(
        server
            .store
            .get_gui_instance("stored-instance")
            .await
            .unwrap()
            .unwrap(),
        row_before
    );

    // A one-off key is accepted, never stored, and not added to redaction.
    mount_arr_success(&arr, TEMP_KEY).await;
    let one_off = client
        .post(format!("{base}/api/instances/test"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "temporary-instance",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "api_key": TEMP_KEY
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(one_off.status().as_u16(), 200);
    let one_off_text = one_off.text().await.unwrap();
    assert!(!one_off_text.contains(TEMP_KEY));
    let one_off_body: Value = serde_json::from_str(&one_off_text).unwrap();
    assert_eq!(one_off_body["ok"], true);
    assert_eq!(one_off_body["version"], "4.0.0.1234");
    assert!(server.manager.get("temporary-instance").is_none());
    assert!(server.health.tracker("temporary-instance").is_none());
    assert!(!server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == TEMP_KEY));

    // Connection failure is still HTTP 200 and redacts both stored and new keys.
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", FAIL_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"current": "4.0.0"})))
        .mount(&arr)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", FAIL_KEY))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_string(format!("failed with {FAIL_KEY} and {STORED_KEY}")),
        )
        .mount(&arr)
        .await;
    let failed = client
        .post(format!("{base}/api/instances/test"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "stored-instance",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "api_key": FAIL_KEY
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(failed.status().as_u16(), 200);
    let failed_text = failed.text().await.unwrap();
    assert!(
        !failed_text.contains(FAIL_KEY),
        "failure response leaked key: {failed_text}"
    );
    assert!(
        !failed_text.contains(STORED_KEY),
        "failure response leaked stored key: {failed_text}"
    );
    let failed_body: Value = serde_json::from_str(&failed_text).unwrap();
    assert_eq!(failed_body["ok"], false);
    let error = failed_body["error"].as_str().unwrap();
    assert!(error.contains("REDACTED"), "error not redacted: {error}");
    assert_eq!(
        server.health.snapshot("stored-instance").unwrap(),
        health_before
    );
    assert_eq!(
        server
            .store
            .get_gui_instance("stored-instance")
            .await
            .unwrap()
            .unwrap(),
        row_before
    );
    assert!(server.manager.get("temporary-instance").is_none());

    // Validation failures are 400; missing key with no stored match is invalid.
    for body in [
        json!({"name": "unknown-instance", "kind": "sonarr", "base_url": arr.uri()}),
        json!({"name": "stored-instance", "kind": "sonarr", "base_url": "ftp://bad"}),
        json!({"name": "stored-instance", "kind": "sonarr", "base_url": arr.uri(), "default_languages": []}),
        json!({"name": "stored-instance", "kind": "sonarr", "base_url": arr.uri(), "check_mode": "nope"}),
        json!({"name": "Bad Name", "kind": "sonarr", "base_url": arr.uri(), "api_key": "x"}),
    ] {
        let response = client
            .post(format!("{base}/api/instances/test"))
            .header("cookie", cookie(&token))
            .header("x-csrf-token", &csrf)
            .json(&body)
            .send()
            .await
            .unwrap();
        let (status, code) = error_code(response).await;
        assert_eq!(status, 400);
        assert_eq!(code, "bad_request");
    }

    // A stored row with an empty key must not pass an empty key to *arr.
    let db_path = server._dir.path().join("ledger.db");
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    sqlx::query("UPDATE gui_instances SET api_key='' WHERE name='stored-instance'")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
    let empty_stored = client
        .post(format!("{base}/api/instances/test"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "stored-instance",
            "kind": "sonarr",
            "base_url": arr.uri()
        }))
        .send()
        .await
        .unwrap();
    let (status, code) = error_code(empty_stored).await;
    assert_eq!(status, 400);
    assert_eq!(code, "bad_request");
}

#[tokio::test]
async fn create_and_update_health_status_failure_survives_metadata_success() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    let key = "status-failure-key";
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"current": "4.0.0"})))
        .mount(&arr)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", key))
        .respond_with(ResponseTemplate::new(500).set_body_string("status unavailable"))
        .mount(&arr)
        .await;
    for metadata_path in [
        "/api/v3/language",
        "/api/v3/qualityprofile",
        "/api/v3/customformat",
    ] {
        let body = if metadata_path == "/api/v3/language" {
            json!([{"id": 1, "name": "English"}])
        } else {
            json!([])
        };
        Mock::given(method("GET"))
            .and(path(metadata_path))
            .and(header("X-Api-Key", key))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&arr)
            .await;
    }
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        instance_body("probe-status-fail", &arr.uri(), Some(key)),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);
    let created_body: Value = created.json().await.unwrap();
    let view = &created_body["instance"];
    assert_eq!(view["health"], "unreachable");
    assert_eq!(view["consecutive_failures"], 1);
    assert!(view["next_poll_at_ms"].is_null());
    let snapshot = server.health.snapshot("probe-status-fail").unwrap();
    assert_eq!(snapshot.state, InstanceHealthState::UnhealthyDegraded);
    assert_eq!(snapshot.consecutive_failures, 1);
    assert_eq!(snapshot.last_error_kind.as_deref(), Some("http_5xx"));
    assert_eq!(snapshot.next_poll_at_ms, 0);
    assert!(
        server.health.drain_health_events().is_empty(),
        "create must not queue a health notify event"
    );

    let updated = client
        .put(format!("{base}/api/instances/probe-status-fail"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": ""
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(updated.status().as_u16(), 200);
    let updated_body: Value = updated.json().await.unwrap();
    let view = &updated_body["instance"];
    assert_eq!(view["health"], "unreachable");
    assert_eq!(view["consecutive_failures"], 1);
    assert!(view["next_poll_at_ms"].is_null());
    let snapshot = server.health.snapshot("probe-status-fail").unwrap();
    assert_eq!(snapshot.state, InstanceHealthState::UnhealthyDegraded);
    assert_eq!(snapshot.consecutive_failures, 1);
    assert_eq!(snapshot.next_poll_at_ms, 0);
    assert!(
        server.health.drain_health_events().is_empty(),
        "update must not queue a health notify event"
    );
}

#[tokio::test]
async fn create_and_update_health_status_success_survives_metadata_failure() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    let key = "metadata-failure-key";
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"current": "4.0.0"})))
        .mount(&arr)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", key))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "appName": "Sonarr",
            "version": "4.0.0.1234"
        })))
        .mount(&arr)
        .await;
    for metadata_path in [
        "/api/v3/language",
        "/api/v3/qualityprofile",
        "/api/v3/customformat",
    ] {
        Mock::given(method("GET"))
            .and(path(metadata_path))
            .and(header("X-Api-Key", key))
            .respond_with(ResponseTemplate::new(500).set_body_string("metadata failed"))
            .mount(&arr)
            .await;
    }
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        instance_body("probe-meta-fail", &arr.uri(), Some(key)),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);
    let created_body: Value = created.json().await.unwrap();
    let view = &created_body["instance"];
    assert_eq!(view["health"], "ok");
    assert_eq!(view["consecutive_failures"], 0);
    assert!(view["next_poll_at_ms"].is_null());
    let snapshot = server.health.snapshot("probe-meta-fail").unwrap();
    assert_eq!(snapshot.state, InstanceHealthState::Healthy);
    assert_eq!(snapshot.consecutive_failures, 0);
    assert!(snapshot.last_error_kind.is_none());
    assert_eq!(snapshot.next_poll_at_ms, 0);
    assert!(
        server.health.drain_health_events().is_empty(),
        "metadata failures during create reload must not queue an unhealthy event"
    );

    let updated = client
        .put(format!("{base}/api/instances/probe-meta-fail"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": ""
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(updated.status().as_u16(), 200);
    let updated_body: Value = updated.json().await.unwrap();
    let view = &updated_body["instance"];
    assert_eq!(view["health"], "ok");
    assert_eq!(view["consecutive_failures"], 0);
    let snapshot = server.health.snapshot("probe-meta-fail").unwrap();
    assert_eq!(snapshot.state, InstanceHealthState::Healthy);
    assert_eq!(snapshot.consecutive_failures, 0);
    assert!(
        server.health.drain_health_events().is_empty(),
        "metadata failures during update reload must not queue an unhealthy event"
    );
}

#[tokio::test]
async fn test_connection_success_redacts_one_off_key_in_status_fields() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", TEMP_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "current": format!("4.0.0-{TEMP_KEY}")
        })))
        .mount(&arr)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", TEMP_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "appName": format!("Sonarr {TEMP_KEY}"),
            "version": format!("4.0.0.{TEMP_KEY}")
        })))
        .mount(&arr)
        .await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{base}/api/instances/test"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "name": "temporary-instance",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "api_key": TEMP_KEY
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(
        !text.contains(TEMP_KEY),
        "test connection response leaked key: {text}"
    );
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["ok"], true);
    let version = body["version"].as_str().unwrap();
    let app_name = body["app_name"].as_str().unwrap();
    assert!(
        version.contains("REDACTED"),
        "version not redacted: {version}"
    );
    assert!(
        app_name.contains("REDACTED"),
        "app_name not redacted: {app_name}"
    );
    assert!(!server
        .redactor
        .secrets()
        .iter()
        .any(|secret| secret == TEMP_KEY));
    assert!(server.manager.get("temporary-instance").is_none());
}

#[tokio::test]
async fn instances_list_ordered_by_name() {
    let server = start_server().await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    for name in ["zeta-instance", "alpha-instance", "middle-instance"] {
        let response = create_instance(
            &client,
            base,
            &token,
            &csrf,
            instance_body(name, UNREACHABLE_URL, Some("ordered-key")),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
    }
    let body: Value = client
        .get(format!("{base}/api/instances"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = body["instances"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["alpha-instance", "middle-instance", "zeta-instance"]
    );
}

#[tokio::test]
async fn gui_only_instance_webhook_and_readyz_work() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    mount_arr_success(&arr, STORED_KEY).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/series/7"))
        .and(header("X-Api-Key", STORED_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 7,
            "title": "Test Show",
            "qualityProfileId": 1,
            "originalLanguage": {"id": 1, "name": "English"}
        })))
        .mount(&arr)
        .await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    assert!(server.config.instances.is_empty());
    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        json!({
            "name": "gui-sonarr",
            "kind": "sonarr",
            "base_url": arr.uri(),
            "url_base": "",
            "api_key": STORED_KEY,
            "default_languages": ["en"],
            "check_mode": "any"
        }),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);

    let fixture = std::fs::read_to_string(format!(
        "{}/tests/fixtures/webhook/sonarr_download.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let webhook = client
        .post(format!("{base}/webhook/gui-sonarr"))
        .header("content-type", "application/json")
        .body(fixture)
        .send()
        .await
        .unwrap();
    assert_eq!(webhook.status().as_u16(), 200);
    let item = server
        .store
        .get_item("gui-sonarr|sonarr|7|1,3")
        .await
        .unwrap()
        .expect("webhook for GUI-only instance writes ledger item");
    assert_eq!(item.instance, "gui-sonarr");

    let ready = client.get(format!("{base}/readyz")).send().await.unwrap();
    let ready_status = ready.status().as_u16();
    let ready_body: Value = ready.json().await.unwrap();
    assert_eq!(ready_status, 200, "readyz body: {ready_body}");
    assert_eq!(ready_body["status"], "ready");
    assert_eq!(ready_body["checks"]["config"], "ok");
    assert_eq!(ready_body["checks"]["arr"]["gui-sonarr"], "ok");
}

#[tokio::test]
async fn overview_and_overrides_use_runtime_manager() {
    let server = start_server().await;
    let base = &server.base_url;
    let arr = MockServer::start().await;
    mount_arr_success(&arr, STORED_KEY).await;
    let (token, csrf) = login(base).await;
    let client = reqwest::Client::new();

    assert!(server.store.list_gui_instances().await.unwrap().is_empty());
    assert!(server.manager.configs().is_empty());

    let created = create_instance(
        &client,
        base,
        &token,
        &csrf,
        instance_body("runtime-sonarr", &arr.uri(), Some(STORED_KEY)),
    )
    .await;
    assert_eq!(created.status().as_u16(), 200);

    // Config has no instances; overview must read the runtime manager.
    let overview: Value = client
        .get(format!("{base}/api/overview"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let instances = overview["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!(instances[0]["name"], "runtime-sonarr");
    assert_eq!(instances[0]["kind"], "sonarr");
    assert_eq!(instances[0]["health"], "ok");
    assert_eq!(instances[0]["consecutive_failures"], 0);
    assert!(instances[0]["next_poll_at_ms"].is_null());

    for _ in 0..3 {
        server
            .health
            .record_failure("runtime-sonarr", "connection".to_string(), 5_000);
    }
    let degraded: Value = client
        .get(format!("{base}/api/overview"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let instance = &degraded["instances"][0];
    assert_eq!(instance["health"], "unreachable");
    assert_eq!(instance["consecutive_failures"], 3);
    assert!(instance["next_poll_at_ms"].as_i64().unwrap() > 0);

    // Instance override validation resolves kind from the runtime manager.
    let accepted = client
        .post(format!("{base}/api/overrides"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "scope": "instance",
            "instance": "runtime-sonarr",
            "kind": "sonarr",
            "match_type": "id",
            "match_value": "1",
            "languages": ["en"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(accepted.status().as_u16(), 200);
    let accepted_body: Value = accepted.json().await.unwrap();
    assert_eq!(accepted_body["override"]["instance"], "runtime-sonarr");
    assert_eq!(accepted_body["override"]["kind"], "sonarr");

    let mismatch = client
        .post(format!("{base}/api/overrides"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "scope": "instance",
            "instance": "runtime-sonarr",
            "kind": "radarr",
            "match_type": "id",
            "match_value": "2",
            "languages": ["en"]
        }))
        .send()
        .await
        .unwrap();
    let (status, code) = error_code(mismatch).await;
    assert_eq!(status, 400);
    assert_eq!(code, "bad_request");

    let unknown = client
        .post(format!("{base}/api/overrides"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "scope": "instance",
            "instance": "missing-instance",
            "kind": "sonarr",
            "match_type": "id",
            "match_value": "3",
            "languages": ["en"]
        }))
        .send()
        .await
        .unwrap();
    let (status, code) = error_code(unknown).await;
    assert_eq!(status, 400);
    assert_eq!(code, "bad_request");

    // Updating the instance kind is immediately visible to override validation.
    let updated = client
        .put(format!("{base}/api/instances/runtime-sonarr"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "kind": "radarr",
            "base_url": arr.uri(),
            "url_base": ""
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(updated.status().as_u16(), 200);
    let radarr_override = client
        .post(format!("{base}/api/overrides"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "scope": "instance",
            "instance": "runtime-sonarr",
            "kind": "radarr",
            "match_type": "id",
            "match_value": "4",
            "languages": ["en"]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(radarr_override.status().as_u16(), 200);
}
