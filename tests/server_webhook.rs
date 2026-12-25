mod common;

use common::{ffprobe_json_body, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::ArrClient;
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::{format_episode_label, Engine};
use sonarri18n::health::{HealthRegistry, HealthyArrClient};
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::server::{router, run_server, AppState};
use sonarri18n::store::Store;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;

fn webhook_fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/webhook/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read fixture {path}: {e}"))
}

fn base_config(dir: &Path, token: &str) -> Config {
    let mut cfg = Config::default();
    cfg.server.host = "127.0.0.1".to_string();
    cfg.server.webhook_token = token.to_string();
    cfg.instances.push(InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    cfg.instances.push(InstanceConfig {
        kind: InstanceKind::Radarr,
        name: "radarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "RADARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    cfg.path_map.insert(
        "/tv".to_string(),
        dir.join("tv").to_string_lossy().into_owned(),
    );
    cfg.path_map.insert(
        "/movies".to_string(),
        dir.join("movies").to_string_lossy().into_owned(),
    );
    cfg
}

struct Harness {
    _dir: tempfile::TempDir,
    base_url: String,
    store: Arc<Store>,
    shutdown: CancellationToken,
}

impl Harness {
    async fn new(token: &str, tweak: impl FnOnce(&mut Config, &Path)) -> Harness {
        Harness::new_with_ffprobe(token, true, tweak).await
    }

    async fn new_with_ffprobe(
        token: &str,
        working_ffprobe: bool,
        tweak: impl FnOnce(&mut Config, &Path),
    ) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("tv")).unwrap();
        std::fs::create_dir_all(dir.path().join("movies")).unwrap();
        let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
        let ffprobe_path = if working_ffprobe {
            script
        } else {
            dir.path().join("missing-ffprobe")
        };
        let mut cfg = base_config(dir.path(), token);
        tweak(&mut cfg, dir.path());

        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(ffprobe_path))
                .unwrap(),
        );
        let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
        let config = Arc::new(cfg);
        let health = Arc::new(HealthRegistry::new(&config.instances));
        for instance in &config.instances {
            let tracker = health.register(&instance.name);
            tracker.record_boot(true, None);
        }
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        for instance in &config.instances {
            clients.insert(instance.name.clone(), Arc::new(FakeArrClient::new()));
        }
        let engine = Arc::new(
            Engine::new(store.clone(), config.clone(), probe.clone(), clients)
                .await
                .unwrap(),
        );
        let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
        let state = AppState {
            config,
            store: store.clone(),
            instances: engine.instance_manager(),
            engine,
            probe,
            health,
            notify,
            live: Arc::new(RwLock::new(LiveState::default())),
            poll_trigger: Arc::new(Notify::new()),
            gui: None,
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shutdown = CancellationToken::new();
        let token_clone = shutdown.clone();
        tokio::spawn(async move {
            axum::serve(listener, router(state))
                .with_graceful_shutdown(async move {
                    token_clone.cancelled().await;
                })
                .await
                .unwrap();
        });

        Harness {
            _dir: dir,
            base_url: format!("http://127.0.0.1:{port}"),
            store,
            shutdown,
        }
    }

    async fn post(&self, route: &str, body: &str) -> (u16, String) {
        let client = reqwest::Client::new();
        let response = client
            .post(format!("{}{}", self.base_url, route))
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, text)
    }

    async fn get(&self, route: &str) -> (u16, String) {
        let client = reqwest::Client::new();
        let response = client
            .get(format!("{}{}", self.base_url, route))
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, text)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

#[tokio::test]
async fn webhook_routes_by_exact_instance_name_and_token() {
    let harness = Harness::new("webhook-secret", |_, _| {}).await;
    let download = webhook_fixture("sonarr_download.json");
    let grab = webhook_fixture("grab.json");

    // Unknown instance name => 404 before token work.
    assert_eq!(harness.post("/webhook/unknown", &download).await.0, 404);
    assert_eq!(
        harness
            .post("/webhook/unknown/webhook-secret", &download)
            .await
            .0,
        404
    );
    // Payload instanceName is ignored; routing uses URL only.
    assert_eq!(
        harness
            .post("/webhook/sonarr-main/webhook-secret", &download)
            .await
            .0,
        200
    );
    // Token set: bare path 403, wrong token 403, correct token 200.
    assert_eq!(harness.post("/webhook/sonarr-main", &download).await.0, 403);
    assert_eq!(
        harness
            .post("/webhook/sonarr-main/wrong-token", &download)
            .await
            .0,
        403
    );
    assert_eq!(
        harness
            .post("/webhook/sonarr-main/webhook-secret", &download)
            .await
            .0,
        200
    );
    // Bad JSON => 400; Grab => 200 debug-only.
    assert_eq!(
        harness
            .post("/webhook/sonarr-main/webhook-secret", "{not json")
            .await
            .0,
        400
    );
    assert_eq!(
        harness
            .post("/webhook/sonarr-main/webhook-secret", &grab)
            .await
            .0,
        200
    );
    // healthz exact body; readyz exact JSON.
    let (status, body) = harness.get("/healthz").await;
    assert_eq!(status, 200);
    assert_eq!(body, r#"{"status":"ok"}"#);
    let (status, body) = harness.get("/readyz").await;
    assert_eq!(status, 200);
    let ready: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["checks"]["config"], "ok");
    assert_eq!(ready["checks"]["db"], "ok");
    assert_eq!(ready["checks"]["ffprobe"], "ok");
    assert_eq!(ready["checks"]["arr"]["sonarr-main"], "ok");
    assert_eq!(ready["checks"]["arr"]["radarr-main"], "ok");
    assert_eq!(
        ready.as_object().unwrap()["checks"]
            .as_object()
            .unwrap()
            .len(),
        4
    );

    // Token unset: extra segment => 404; bare path accepted.
    let no_token = Harness::new("", |_, _| {}).await;
    assert_eq!(
        no_token
            .post("/webhook/sonarr-main/anything", &download)
            .await
            .0,
        404
    );
    assert_eq!(
        no_token.post("/webhook/sonarr-main", &download).await.0,
        200
    );

    // ffprobe unavailable => 503 with exact not_ready body.
    let broken = Harness::new_with_ffprobe("", false, |_, _| {}).await;
    let (status, body) = broken.get("/readyz").await;
    assert_eq!(status, 503);
    let ready: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(ready["status"], "not_ready");
    assert_eq!(ready["checks"]["config"], "ok");
    assert_eq!(ready["checks"]["db"], "ok");
    assert_eq!(ready["checks"]["ffprobe"], "error");
}

#[tokio::test]
async fn webhook_sonarr_download_writes_ledger_item() {
    let harness = Harness::new("", |_, _| {}).await;
    let (status, _) = harness
        .post(
            "/webhook/sonarr-main",
            &webhook_fixture("sonarr_download.json"),
        )
        .await;
    assert_eq!(status, 200);

    let item = harness
        .store
        .get_item("sonarr-main|sonarr|7|1,3")
        .await
        .unwrap()
        .expect("ledger item written");
    assert_eq!(item.item_key, "sonarr-main|sonarr|7|1,3");
    assert_eq!(item.instance, "sonarr-main");
    assert_eq!(item.kind, InstanceKind::Sonarr);
    assert_eq!(item.verdict, Some(sonarri18n::evidence::Verdict::Pass));
    assert_eq!(item.state, sonarri18n::store::ItemState::DonePass);
    assert_eq!(item.episode_label.as_deref(), Some("S01E01,S01E03"));
    assert_eq!(item.title, "Test Show");
    assert_eq!(item.file_id, Some(42));
}

#[tokio::test]
async fn webhook_radarr_download_writes_ledger_item() {
    let harness = Harness::new("", |_, _| {}).await;
    let (status, _) = harness
        .post(
            "/webhook/radarr-main",
            &webhook_fixture("radarr_download.json"),
        )
        .await;
    assert_eq!(status, 200);

    let item = harness
        .store
        .get_item("radarr-main|radarr|9|")
        .await
        .unwrap()
        .expect("ledger item written");
    assert_eq!(item.item_key, "radarr-main|radarr|9|");
    assert_eq!(item.instance, "radarr-main");
    assert_eq!(item.kind, InstanceKind::Radarr);
    assert_eq!(item.verdict, Some(sonarri18n::evidence::Verdict::Pass));
    assert_eq!(item.state, sonarri18n::store::ItemState::DonePass);
    assert_eq!(item.episode_label, None);
    assert_eq!(item.title, "Test Movie");
}

#[tokio::test]
async fn webhook_through_engine_dispatches_exactly_one_notify_post_for_fail() {
    let notify_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let local_file = dir
        .path()
        .join("tv/test-show/Season 01/Test.Show.S01E01.S01E03.mkv");
    std::fs::create_dir_all(local_file.parent().unwrap()).unwrap();
    std::fs::write(&local_file, b"fake-mkv").unwrap();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
    let mut cfg = base_config(dir.path(), "");
    cfg.engine.mode = EngineMode::Enforce;
    // Fixture has English mediaInfo; expecting Japanese makes it a Fail.
    cfg.instances[0].default_languages = Some(vec!["ja".to_string()]);
    cfg.notify.url = format!("{}/notify", notify_server.uri());
    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let config = Arc::new(cfg);
    let health = Arc::new(HealthRegistry::new(&config.instances));
    for instance in &config.instances {
        health.register(&instance.name).record_boot(true, None);
    }
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    for instance in &config.instances {
        clients.insert(instance.name.clone(), Arc::new(FakeArrClient::new()));
    }
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe.clone(), clients)
            .await
            .unwrap(),
    );
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    let state = AppState {
        config,
        store: store.clone(),
        instances: engine.instance_manager(),
        engine,
        probe,
        health,
        notify,
        live: Arc::new(RwLock::new(LiveState::default())),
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

    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://127.0.0.1:{port}/webhook/sonarr-main"))
        .body(webhook_fixture("sonarr_download.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);

    let requests = notify_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "exactly one outbound notify POST");
    let payload: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(payload["event"], "fail");
    assert_eq!(payload["state"], "Fail");
    assert_eq!(payload["reason"], "mismatch");
    assert_eq!(payload["item"]["item_key"], "sonarr-main|sonarr|7|1,3");
    assert!(payload["health"].is_null());

    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        dir.path().join("ledger.db").display()
    ))
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notify_log WHERE item_key = ? AND state = ? AND reason = ?",
    )
    .bind("sonarr-main|sonarr|7|1,3")
    .bind("Fail")
    .bind("mismatch")
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1, "engine wrote notify_log, dispatch did not");
    shutdown.cancel();

    // Pass fixture with E=["en"] produces zero outbound POSTs.
    let pass_notify = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&pass_notify)
        .await;
    let pass_harness = Harness::new_with_ffprobe("", true, |cfg, _| {
        cfg.notify.url = format!("{}/notify", pass_notify.uri());
    })
    .await;
    assert_eq!(
        pass_harness
            .post(
                "/webhook/sonarr-main",
                &webhook_fixture("sonarr_download.json")
            )
            .await
            .0,
        200
    );
    assert_eq!(pass_notify.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn boot_with_garbage_api_version_still_reaches_serving() {
    // Full binary boot uses the fixed /data/sonarri18n.db path (no config DB
    // key and no env override), so this test reproduces startup steps 2-8
    // with Store::open on a temp path to keep the DB isolated.
    async fn boot(status_code: u16) {
        let arr = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-an-api-version-shape"))
            .mount(&arr)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v3/system/status"))
            .respond_with(ResponseTemplate::new(status_code).set_body_string("{}"))
            .mount(&arr)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status_code).set_body_string("[]"))
            .mount(&arr)
            .await;
        let notify_server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&notify_server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
        let mut cfg = base_config(dir.path(), "");
        cfg.server.port = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        cfg.notify.url = format!("{}/notify", notify_server.uri());
        cfg.instances[0].base_url = arr.uri();
        cfg.instances[1].base_url = arr.uri();
        let config = Arc::new(cfg);

        // Step 2-3: store and shared probe.
        let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
        let probe = Arc::new(
            ProbeService::new(
                &config.probe,
                &config.language,
                &config.path_map,
                Some(script),
            )
            .unwrap(),
        );

        // Step 4: raw api_version tolerates garbage; status outcome captured.
        let raw = Arc::new(sonarri18n::arr::HttpArrClient::new(
            &config.instances[0],
            "secret-key".into(),
            reqwest::Client::new(),
        ));
        assert!(
            raw.api_version().await.is_ok(),
            "garbage /api must not fail boot"
        );
        let boot_ok = raw.status().await.is_ok();

        // Step 5: registry seeded from boot status; no boot notify.
        let health = Arc::new(HealthRegistry::new(&config.instances));
        for instance in &config.instances {
            health.register(&instance.name).record_boot(
                instance.name == "sonarr-main" && boot_ok,
                (!boot_ok).then(|| "http_5xx".to_string()),
            );
        }
        assert!(health.drain_health_events().is_empty());

        // Step 6: wrap raw client; wrap radarr with a default Ok client so
        // readyz arr check covers both healthy and degraded states.
        let tracker = health.tracker("sonarr-main").unwrap();
        let mut arr_clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        arr_clients.insert(
            "sonarr-main".to_string(),
            Arc::new(HealthyArrClient {
                inner: raw,
                tracker,
            }),
        );
        arr_clients.insert("radarr-main".to_string(), Arc::new(FakeArrClient::new()));

        // Step 7: Engine::new derivation reads go through HealthyArrClient;
        // drain and DROP those boot-era events before re-seeding boot state.
        let engine = Arc::new(
            Engine::new(store.clone(), config.clone(), probe.clone(), arr_clients)
                .await
                .unwrap()
                .with_health_registry(health.clone()),
        );
        let engine_era_events = health.drain_health_events();
        if boot_ok {
            assert!(
                engine_era_events.is_empty(),
                "successful derivation reads must not queue events"
            );
        } else {
            assert!(
                !engine_era_events.is_empty(),
                "failed derivation reads must queue into registry, then be dropped at boot"
            );
        }
        for instance in &config.instances {
            health.record_boot(
                &instance.name,
                instance.name == "radarr-main" || boot_ok,
                (!boot_ok && instance.name == "sonarr-main").then(|| "http_5xx".to_string()),
            );
        }
        let boot_health_events = health.drain_health_events();
        assert!(boot_health_events.is_empty(), "no boot notify per §14");
        let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
        for event in boot_health_events {
            notify.dispatch_health(&event).await.unwrap();
        }
        assert_eq!(notify_server.received_requests().await.unwrap().len(), 0);

        let boot_snapshot = health.snapshot("sonarr-main").unwrap();
        assert_eq!(
            boot_snapshot.state,
            if boot_ok {
                sonarri18n::health::InstanceHealthState::Healthy
            } else {
                sonarri18n::health::InstanceHealthState::UnhealthyDegraded
            }
        );
        assert_eq!(
            boot_snapshot.consecutive_failures,
            if boot_ok { 0 } else { 1 }
        );

        // Step 8: serve until shutdown cancelled.
        let port = config.server.port;
        let state = AppState {
            config,
            store,
            instances: engine.instance_manager(),
            engine,
            probe,
            health,
            notify,
            live: Arc::new(RwLock::new(LiveState::default())),
            poll_trigger: Arc::new(Notify::new()),
            gui: None,
        };
        let shutdown = CancellationToken::new();
        let server_token = shutdown.clone();
        let handle = tokio::spawn(async move { run_server(state, server_token).await });
        let base = format!("http://127.0.0.1:{port}");
        let client = reqwest::Client::new();
        let mut served = false;
        for _ in 0..80 {
            if let Ok(response) = client.get(format!("{base}/healthz")).send().await {
                if response.status().as_u16() == 200 {
                    served = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert!(served, "boot never reached serving (status {status_code})");
        assert_eq!(
            client
                .get(format!("{base}/healthz"))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            r#"{"status":"ok"}"#
        );
        let ready: serde_json::Value = client
            .get(format!("{base}/readyz"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ready["status"], "ready");
        assert_eq!(ready["checks"]["arr"]["radarr-main"], "ok");
        assert_eq!(
            ready["checks"]["arr"]["sonarr-main"],
            if boot_ok { "ok" } else { "unreachable" }
        );
        assert_eq!(notify_server.received_requests().await.unwrap().len(), 0);
        shutdown.cancel();
        handle.await.unwrap().unwrap();
    }

    boot(200).await;
    boot(500).await;
}

#[test]
fn format_episode_label_deduplicates_sorts_and_formats() {
    assert_eq!(format_episode_label(&[]), None);
    assert_eq!(
        format_episode_label(&[(1, 3), (1, 1), (1, 3)]),
        Some("S01E01,S01E03".into())
    );
    assert_eq!(
        format_episode_label(&[(2, 10), (1, 2)]),
        Some("S01E02,S02E10".into())
    );
}

#[test]
fn run_server_stops_on_shutdown_token() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
        let mut cfg = base_config(dir.path(), "");
        cfg.server.port = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
        );
        let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
        let config = Arc::new(cfg);
        let health = Arc::new(HealthRegistry::new(&config.instances));
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        for instance in &config.instances {
            health.register(&instance.name);
            clients.insert(instance.name.clone(), Arc::new(FakeArrClient::new()));
        }
        let engine = Arc::new(
            Engine::new(store.clone(), config.clone(), probe.clone(), clients)
                .await
                .unwrap(),
        );
        let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
        let state = AppState {
            config,
            store,
            instances: engine.instance_manager(),
            engine,
            probe,
            health,
            notify,
            live: Arc::new(RwLock::new(LiveState::default())),
            poll_trigger: Arc::new(Notify::new()),
            gui: None,
        };
        let shutdown = CancellationToken::new();
        let server_token = shutdown.clone();
        let handle = tokio::spawn(async move { run_server(state, server_token).await });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        shutdown.cancel();
        let result = tokio::time::timeout(std::time::Duration::from_secs(3), handle)
            .await
            .expect("server shut down")
            .unwrap();
        assert!(result.is_ok(), "run_server returned error: {result:?}");
    });
}
