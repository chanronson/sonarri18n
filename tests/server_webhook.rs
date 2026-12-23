mod common;

use common::{ffprobe_json_body, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::ArrClient;
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::{format_episode_label, Engine};
use sonarri18n::health::HealthRegistry;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::server::{router, run_server, AppState};
use sonarri18n::store::Store;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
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
            engine,
            probe,
            health,
            notify,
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
        engine,
        probe,
        health,
        notify,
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
    fn find_free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    async fn boot(status_code: u16) -> (ChildGuard, tempfile::TempDir, String, MockServer) {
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
        let notify = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&notify)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let port = find_free_port();
        let config_path = dir.path().join("config.toml");
        let config = format!(
            "[server]\nhost = \"127.0.0.1\"\nport = {port}\n\n\
             [notify]\nurl = \"{}/notify\"\n\n\
             [[instances]]\nkind = \"sonarr\"\nname = \"sonarr-main\"\n\
             base_url = \"{}\"\napi_key_env = \"SONARR_API_KEY\"\n",
            notify.uri(),
            arr.uri()
        );
        std::fs::write(&config_path, config).unwrap();

        let child = std::process::Command::new(env!("CARGO_BIN_EXE_sonarri18n"))
            .env("SONARRI18N_CONFIG", &config_path)
            .env("SONARR_API_KEY", "secret-key")
            .env("SONARRI18N_PORT", port.to_string())
            .env("SONARRI18N_DB_PATH", dir.path().join("ledger.db"))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();

        let client = reqwest::Client::new();
        let mut ready = false;
        for _ in 0..80 {
            if let Ok(response) = client
                .get(format!("http://127.0.0.1:{port}/healthz"))
                .send()
                .await
            {
                if response.status().as_u16() == 200 {
                    ready = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(ready, "boot never reached serving (status {status_code})");
        (
            ChildGuard(child),
            dir,
            format!("http://127.0.0.1:{port}"),
            notify,
        )
    }

    // Boot with status success: healthy, count 0, no boot notify.
    let (_child, _dir, base, notify) = boot(200).await;
    let client = reqwest::Client::new();
    let body: serde_json::Value = client
        .get(format!("{base}/readyz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["status"], "ready");
    assert_eq!(body["checks"]["arr"]["sonarr-main"], "ok");
    assert_eq!(notify.received_requests().await.unwrap().len(), 0);

    // Boot with status failure: unhealthy_degraded, count 1, no notify, still serving.
    let (_child2, _dir2, base2, notify2) = boot(500).await;
    let body: serde_json::Value = client
        .get(format!("{base2}/readyz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["status"], "ready");
    assert_eq!(body["checks"]["arr"]["sonarr-main"], "unreachable");
    assert_eq!(notify2.received_requests().await.unwrap().len(), 0);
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
            engine,
            probe,
            health,
            notify,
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
