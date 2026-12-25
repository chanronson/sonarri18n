//! T4: GUI auth, sessions, CSRF, and disabled-GUI 404s.

mod common;

use common::FakeArrClient;
use serde_json::Value;
use sonarri18n::arr::ArrClient;
use sonarri18n::config::Config;
use sonarri18n::engine::Engine;
use sonarri18n::gui::runtime_from_config;
use sonarri18n::health::HealthRegistry;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::new_redact_set;
use sonarri18n::server::{router, AppState};
use sonarri18n::store::Store;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const USERNAME: &str = "admin";
const PASSWORD: &str = "s3cret-gui-pass";

fn gui_env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("SONARRI18N_GUI_USERNAME".to_string(), USERNAME.to_string());
    env.insert("SONARRI18N_GUI_PASSWORD".to_string(), PASSWORD.to_string());
    env
}

fn enabled_config(ttl_secs: u64) -> Config {
    let mut config = Config::default();
    config.gui.enabled = true;
    config.gui.session_ttl_secs = ttl_secs;
    config
}

struct TestServer {
    base_url: String,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server(config: Config, env: HashMap<String, String>) -> TestServer {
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
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe.clone(), clients)
            .await
            .unwrap(),
    );
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    let live = Arc::new(RwLock::new(LiveState::default()));
    let poll_trigger = Arc::new(Notify::new());
    let redactor = Arc::new(new_redact_set(&config, &env));
    let gui =
        runtime_from_config(&config, &env, live.clone(), poll_trigger.clone(), redactor).unwrap();
    let state = AppState {
        config,
        store,
        instances: engine.instance_manager(),
        engine,
        probe,
        health,
        notify,
        live,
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
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

fn cookie(token: &str) -> String {
    format!("sonarri18n_gui_session={token}")
}

async fn login(base: &str) -> (String, String) {
    let response = client()
        .post(format!("{base}/api/auth/login"))
        .json(&serde_json::json!({"username": USERNAME, "password": PASSWORD}))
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
    let csrf = body["csrf_token"].as_str().unwrap().to_string();
    (token, csrf)
}

async fn error_code(response: reqwest::Response) -> (u16, String) {
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap();
    assert!(body.get("message").is_some(), "missing message: {body}");
    (status, body["error"].as_str().unwrap_or("").to_string())
}

#[tokio::test]
async fn disabled_gui_routes_return_404() {
    let server = start_server(Config::default(), HashMap::new()).await;
    let base = &server.base_url;
    for path in [
        "/",
        "/assets/gui.css",
        "/assets/gui.js",
        "/assets/logo.webp",
        "/api/overview",
        "/api/items",
        "/api/items/missing",
        "/api/actions",
        "/api/overrides",
        "/api/auth/session",
    ] {
        let (status, code) =
            error_code(client().get(format!("{base}{path}")).send().await.unwrap()).await;
        assert_eq!(status, 404, "GET {path}");
        assert_eq!(code, "not_found", "GET {path}");
    }
    for path in ["/api/auth/login", "/api/auth/logout"] {
        let (status, code) = error_code(
            client()
                .post(format!("{base}{path}"))
                .json(&serde_json::json!({"username": "x", "password": "y"}))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, 404, "POST {path}");
        assert_eq!(code, "not_found", "POST {path}");
    }
}

#[tokio::test]
async fn logo_asset_served_as_webp() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let response = client()
        .get(format!("{}/assets/logo.webp", server.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("image/webp")
    );
    let bytes = response.bytes().await.unwrap();
    let expected = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gui/assets/logo.webp"),
    )
    .unwrap();
    assert_eq!(&bytes[..], &expected[..]);
}

#[tokio::test]
async fn login_sets_httponly_strict_cookie_and_session_json() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let base = &server.base_url;
    let response = client()
        .post(format!("{base}/api/auth/login"))
        .json(&serde_json::json!({"username": USERNAME, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let cookie_header = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(cookie_header.starts_with("sonarri18n_gui_session="));
    assert!(cookie_header.contains("HttpOnly"));
    assert!(cookie_header.contains("SameSite=Strict"));
    assert!(cookie_header.contains("Path=/"));
    assert!(!cookie_header.contains("Secure"));
    let token = cookie_header
        .strip_prefix("sonarri18n_gui_session=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|ch| ch.is_ascii_hexdigit()));

    let body: Value = response.json().await.unwrap();
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["username"], USERNAME);
    let csrf = body["csrf_token"].as_str().unwrap();
    assert_eq!(csrf.len(), 64);
    assert!(csrf.chars().all(|ch| ch.is_ascii_hexdigit()));
    assert_ne!(csrf, token);

    let session: Value = client()
        .get(format!("{base}/api/auth/session"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["authenticated"], true);
    assert_eq!(session["username"], USERNAME);
    assert_eq!(session["csrf_token"], csrf);

    let (status, code) = error_code(
        client()
            .get(format!("{base}/api/auth/session"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, 401);
    assert_eq!(code, "unauthorized");
}

#[tokio::test]
async fn bad_login_401_and_delay() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let started = Instant::now();
    let response = client()
        .post(format!("{}{}", server.base_url, "/api/auth/login"))
        .json(&serde_json::json!({"username": USERNAME, "password": "wrong"}))
        .send()
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_millis() >= 250,
        "failed login did not wait: {elapsed:?}"
    );
    assert!(response.headers().get("set-cookie").is_none());
    let (status, code) = error_code(response).await;
    assert_eq!(status, 401);
    assert_eq!(code, "unauthorized");
}

#[tokio::test]
async fn session_requires_cookie_and_csrf_on_mutations() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;

    let (status, code) = error_code(
        client()
            .get(format!("{base}/api/overview"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (401, "unauthorized"));

    let (status, code) = error_code(
        client()
            .post(format!("{base}/api/auth/logout"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (401, "unauthorized"));

    let (status, code) = error_code(
        client()
            .post(format!("{base}/api/auth/logout"))
            .header("cookie", cookie(&token))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (403, "forbidden"));
    assert_eq!(
        client()
            .get(format!("{base}/api/auth/session"))
            .header("cookie", cookie(&token))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );

    let response = client()
        .post(format!("{base}/api/auth/logout"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
}

#[tokio::test]
async fn logout_invalidates_session_and_expired_session_rejected() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    let response = client()
        .post(format!("{base}/api/auth/logout"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let clear = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(clear.starts_with("sonarri18n_gui_session=;"));
    assert!(clear.contains("Max-Age=0"));
    let (status, code) = error_code(
        client()
            .get(format!("{base}/api/auth/session"))
            .header("cookie", cookie(&token))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (401, "unauthorized"));
    let (status, code) = error_code(
        client()
            .post(format!("{base}/api/auth/logout"))
            .header("cookie", cookie(&token))
            .header("x-csrf-token", &csrf)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (401, "unauthorized"));

    let short = start_server(enabled_config(1), gui_env()).await;
    let short_base = &short.base_url;
    let (expiring_token, expiring_csrf) = login(short_base).await;
    assert_eq!(
        client()
            .get(format!("{short_base}/api/auth/session"))
            .header("cookie", cookie(&expiring_token))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    let (status, code) = error_code(
        client()
            .get(format!("{short_base}/api/auth/session"))
            .header("cookie", cookie(&expiring_token))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (401, "unauthorized"));
    let (status, code) = error_code(
        client()
            .post(format!("{short_base}/api/auth/logout"))
            .header("cookie", cookie(&expiring_token))
            .header("x-csrf-token", &expiring_csrf)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!((status, code.as_str()), (401, "unauthorized"));
}

#[tokio::test]
async fn csrf_missing_wrong_and_foreign_token_rejected_without_mutation() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let base = &server.base_url;
    let (token_a, csrf_a) = login(base).await;
    let (token_b, csrf_b) = login(base).await;
    assert_ne!(csrf_a, csrf_b);

    let mut bad_headers: Vec<Option<&str>> = vec![None, Some("wrong-token"), Some(csrf_b.as_str())];
    for header in bad_headers.drain(..) {
        let mut request = client()
            .post(format!("{base}/api/auth/logout"))
            .header("cookie", cookie(&token_a));
        if let Some(value) = header {
            request = request.header("x-csrf-token", value);
        }
        let (status, code) = error_code(request.send().await.unwrap()).await;
        assert_eq!(
            (status, code.as_str()),
            (403, "forbidden"),
            "header={header:?}"
        );
        assert_eq!(
            client()
                .get(format!("{base}/api/auth/session"))
                .header("cookie", cookie(&token_a))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200,
            "session mutated by rejected CSRF header={header:?}"
        );
    }

    let response = client()
        .post(format!("{base}/api/auth/logout"))
        .header("cookie", cookie(&token_a))
        .header("x-csrf-token", &csrf_a)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(
        client()
            .get(format!("{base}/api/auth/session"))
            .header("cookie", cookie(&token_a))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        401
    );
    assert_eq!(
        client()
            .get(format!("{base}/api/auth/session"))
            .header("cookie", cookie(&token_b))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16(),
        200
    );
}

#[tokio::test]
async fn auth_responses_no_store_and_gui_has_frame_headers() {
    let server = start_server(enabled_config(3600), gui_env()).await;
    let base = &server.base_url;
    let login_response = client()
        .post(format!("{base}/api/auth/login"))
        .json(&serde_json::json!({"username": USERNAME, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(login_response.status().as_u16(), 200);
    assert_eq!(
        login_response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let cookie_header = login_response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let token = cookie_header
        .strip_prefix("sonarri18n_gui_session=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let body: Value = login_response.json().await.unwrap();
    let csrf = body["csrf_token"].as_str().unwrap().to_string();

    let session = client()
        .get(format!("{base}/api/auth/session"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap();
    assert_eq!(session.status().as_u16(), 200);
    assert_eq!(
        session
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    let logout = client()
        .post(format!("{base}/api/auth/logout"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status().as_u16(), 200);
    assert_eq!(
        logout
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );

    for route in [
        "/",
        "/assets/gui.css",
        "/assets/gui.js",
        "/assets/logo.webp",
    ] {
        let response = client().get(format!("{base}{route}")).send().await.unwrap();
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response
                .headers()
                .get("x-frame-options")
                .and_then(|value| value.to_str().ok()),
            Some("DENY"),
            "route {route}"
        );
        assert_eq!(
            response
                .headers()
                .get("content-security-policy")
                .and_then(|value| value.to_str().ok()),
            Some("frame-ancestors 'none'"),
            "route {route}"
        );
    }
}
