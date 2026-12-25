//! Global redaction coverage (§14, AG4): literal secrets in every position,
//! defense-in-depth query/header/path redaction, HTTP error paths before
//! truncation, access logs, and the panic hook.

mod common;

use common::{ffprobe_json_body, write_ffprobe_script};
use sonarri18n::arr::{ArrClient, HttpArrClient, ReleasePush};
use sonarri18n::config::{Config, GuiConfig, HydraConfig, InstanceConfig, InstanceKind};
use sonarri18n::hydra::{HydraClient, HydraEndpoint, HydraError, HydraQuery};
use sonarri18n::redact::{install_panic_hook, new_redact_set, redact, RedactSet};
use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::Notify;
use tracing_subscriber::fmt::MakeWriter;

const SONARR_KEY: &str = "sonarr-super-secret-111";
const RADARR_KEY: &str = "radarr-super-secret-222";
const HYDRA_KEY: &str = "hydra-super-secret-333";
const WEBHOOK_TOKEN: &str = "webhook-super-secret-444";

fn secret_env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("SONARR_API_KEY".to_string(), SONARR_KEY.to_string());
    env.insert("RADARR_API_KEY".to_string(), RADARR_KEY.to_string());
    env.insert("NZBHYDRA_API_KEY".to_string(), HYDRA_KEY.to_string());
    env
}

fn configured() -> (Config, HashMap<String, String>) {
    let mut config = Config::default();
    config.instances.push(InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    config.instances.push(InstanceConfig {
        kind: InstanceKind::Radarr,
        name: "radarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "RADARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    config.server.webhook_token = WEBHOOK_TOKEN.to_string();
    config.hydra = Some(HydraConfig {
        base_url: "http://127.0.0.1:9".to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030, 5040],
        movie_categories: vec![2000],
    });
    (config, secret_env())
}

/// MakeWriter backed by a shared buffer, so scoped tracing subscribers can be
/// inspected by tests without touching global state.
#[derive(Clone, Default)]
struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

struct SharedBufferWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBufferWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedBuffer {
    type Writer = SharedBufferWriter;
    fn make_writer(&'a self) -> Self::Writer {
        SharedBufferWriter(self.0.clone())
    }
}

#[test]
fn redacts_every_literal_secret_in_every_position() {
    let (config, env) = configured();
    let set = new_redact_set(&config, &env);
    assert_eq!(set.secrets().len(), 4);

    let input = format!(
        concat!(
            "query apikey={sonarr} and api_key={radarr} and token={token} and key={hydra}\n",
            "path http://hydra.local/{hydra}/api?t=search&o=json\n",
            "userinfo http://user:{radarr}@host/api/v3\n",
            "header X-Api-Key: {sonarr}\n",
            "body {{\"downloadUrl\":\"http://host/{hydra}/api?apikey={sonarr}&token={token}\"}}\n",
            "arbitrary secret values: {sonarr} {radarr} {hydra} {token}\n",
            "webhook /webhook/sonarr-main/{token}?api_key={radarr}\n"
        ),
        sonarr = SONARR_KEY,
        radarr = RADARR_KEY,
        hydra = HYDRA_KEY,
        token = WEBHOOK_TOKEN,
    );
    let out = redact(&input, &set);
    for secret in [SONARR_KEY, RADARR_KEY, HYDRA_KEY, WEBHOOK_TOKEN] {
        assert!(!out.contains(secret), "secret leaked in: {out}");
    }
    assert!(out.contains("apikey=REDACTED"));
    assert!(out.contains("api_key=REDACTED"));
    assert!(out.contains("token=REDACTED"));
    assert!(out.contains("key=REDACTED"));
    assert!(out.contains("http://hydra.local/REDACTED/api?t=search&o=json"));
    assert!(out.contains("http://user:REDACTED@host/api/v3"));
    assert!(out.contains("X-Api-Key: REDACTED"));
    assert!(out.contains("/webhook/sonarr-main/[TOKEN]?api_key=REDACTED"));
}

#[test]
fn new_redact_set_includes_gui_password() {
    const GUI_USERNAME: &str = "gui-operator-name";
    const GUI_PASSWORD: &str = "gui-password-secret";
    let config = Config {
        gui: GuiConfig {
            enabled: true,
            ..GuiConfig::default()
        },
        ..Config::default()
    };
    let mut env = HashMap::new();
    env.insert(
        "SONARRI18N_GUI_USERNAME".to_string(),
        GUI_USERNAME.to_string(),
    );
    env.insert(
        "SONARRI18N_GUI_PASSWORD".to_string(),
        GUI_PASSWORD.to_string(),
    );
    let set = new_redact_set(&config, &env);
    assert!(
        set.secrets().iter().any(|secret| secret == GUI_PASSWORD),
        "GUI password missing from redact set: {:?}",
        set.secrets()
    );
    assert!(
        !set.secrets().iter().any(|secret| secret == GUI_USERNAME),
        "GUI username must not be a secret: {:?}",
        set.secrets()
    );
    let out = redact(&format!("gui login {GUI_PASSWORD} as {GUI_USERNAME}"), &set);
    assert!(!out.contains(GUI_PASSWORD), "GUI password leaked: {out}");
    assert!(
        out.contains(GUI_USERNAME),
        "GUI username must stay visible: {out}"
    );
}

#[test]
fn query_header_and_webhook_defense_in_depth_redacts_unknown_values() {
    let set = RedactSet::empty();
    let out = redact(
        "GET /api?apikey=unknown-one&api_key=unknown-two&token=unknown-three&key=unknown-four X-Api-Key: unknown-header /webhook/sonarr-main/raw-token",
        &set,
    );
    assert!(out.contains("apikey=REDACTED"));
    assert!(out.contains("api_key=REDACTED"));
    assert!(out.contains("token=REDACTED"));
    assert!(out.contains("key=REDACTED"));
    assert!(out.contains("X-Api-Key: REDACTED"));
    assert!(out.contains("/webhook/sonarr-main/[TOKEN]"), "out: {out}");
    for value in [
        "unknown-one",
        "unknown-two",
        "unknown-three",
        "unknown-four",
        "unknown-header",
        "raw-token",
    ] {
        assert!(!out.contains(value), "leaked {value}: {out}");
    }
    // Unrelated text with the substring "key=" is untouched.
    assert_eq!(redact("monkey=banana", &set), "monkey=banana");
}

#[tokio::test]
async fn http_client_error_paths_redact_before_truncation() {
    let (config, env) = configured();
    let set = Arc::new(new_redact_set(&config, &env));
    let arr_instance = config.instance_by_name("sonarr-main").unwrap().clone();
    let body = format!("{} {} tail", "x".repeat(250), SONARR_KEY);

    let arr_server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/v3/system/status"))
        .respond_with(wiremock::ResponseTemplate::new(500).set_body_string(body.clone()))
        .mount(&arr_server)
        .await;
    let mut instance = arr_instance.clone();
    instance.base_url = arr_server.uri();
    let client = HttpArrClient::new(&instance, SONARR_KEY.to_string(), reqwest::Client::new())
        .with_redactor(set.clone());
    let err = client.status().await.unwrap_err();
    assert!(
        !err.message.contains(SONARR_KEY),
        "arr error leaked: {}",
        err.message
    );
    assert!(
        err.message.chars().count() <= 220,
        "arr error was not truncated: {}",
        err.message
    );

    // A secret inside the visible 200-char prefix is replaced with REDACTED.
    let visible = format!("prefix {SONARR_KEY} suffix");
    arr_server.reset().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/v3/system/status"))
        .respond_with(wiremock::ResponseTemplate::new(500).set_body_string(visible))
        .mount(&arr_server)
        .await;
    let err = client.status().await.unwrap_err();
    assert!(!err.message.contains(SONARR_KEY));
    assert!(
        err.message.contains("REDACTED"),
        "arr error missing redaction: {}",
        err.message
    );

    let hydra_server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api"))
        .and(wiremock::matchers::query_param("apikey", HYDRA_KEY))
        .respond_with(wiremock::ResponseTemplate::new(500).set_body_string(body.clone()))
        .mount(&hydra_server)
        .await;
    let mut hydra_cfg = config.hydra.clone().unwrap();
    hydra_cfg.base_url = hydra_server.uri();
    let hydra = HydraClient::new(
        &hydra_cfg,
        HYDRA_KEY.to_string(),
        config.language.chinese_family,
        std::time::Duration::from_secs(5),
    )
    .with_redactor(set.clone());
    let query = HydraQuery {
        kind: InstanceKind::Radarr,
        title: "Show".to_string(),
        year: Some(2025),
        tvdb_id: None,
        tmdb_id: None,
        imdb_id: None,
        season: None,
        episode: None,
        text: None,
        categories: vec![2000],
        endpoint: HydraEndpoint::UsenetOnly,
    };
    let herr = hydra.search(&query, None).await.unwrap_err();
    let text = herr.to_string();
    assert!(!text.contains(HYDRA_KEY), "hydra error leaked key: {text}");
    assert!(
        text.chars().count() <= 260,
        "hydra error was not truncated: {text}"
    );
    assert!(matches!(herr, HydraError::Http { status: 500, .. }));

    hydra_server.reset().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api"))
        .respond_with(
            wiremock::ResponseTemplate::new(500)
                .set_body_string(format!("prefix {HYDRA_KEY} suffix")),
        )
        .mount(&hydra_server)
        .await;
    let herr = hydra.search(&query, None).await.unwrap_err();
    let text = herr.to_string();
    assert!(!text.contains(HYDRA_KEY), "hydra error leaked key: {text}");
    assert!(
        text.contains("REDACTED"),
        "hydra error missing redaction: {text}"
    );

    // release/push echoes path-form + query-form downloadUrl past the 200-char
    // truncation boundary; the full URL must be replaced first.
    let url =
        format!("http://hydra.local/{HYDRA_KEY}/api?apikey={HYDRA_KEY}&token={WEBHOOK_TOKEN}");
    let echo = format!("{} {} tail", "x".repeat(250), url);
    let push_server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/api/v3/release/push"))
        .respond_with(wiremock::ResponseTemplate::new(500).set_body_string(echo))
        .mount(&push_server)
        .await;
    let mut instance = arr_instance;
    instance.base_url = push_server.uri();
    let client = HttpArrClient::new(&instance, SONARR_KEY.to_string(), reqwest::Client::new())
        .with_redactor(set);
    let push = ReleasePush::new(
        "Show S01E01".to_string(),
        url,
        "2025-01-01T00:00:00Z".to_string(),
        100,
        "Indexer".to_string(),
    );
    let err = client.release_push(&push).await.unwrap_err();
    for secret in [SONARR_KEY, HYDRA_KEY, WEBHOOK_TOKEN, "hydra.local"] {
        assert!(
            !err.message.contains(secret),
            "push error leaked {secret}: {}",
            err.message
        );
    }
}

#[tokio::test]
async fn access_log_and_redacting_make_writer_mask_webhook_token_and_secrets() {
    let (config, env) = configured();
    let set = Arc::new(new_redact_set(&config, &env));
    let mut instance = config.instance_by_name("sonarr-main").unwrap().clone();
    instance.base_url = "http://127.0.0.1:9".to_string();
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        sonarri18n::store::Store::open(&dir.path().join("ledger.db"))
            .await
            .unwrap(),
    );
    let instances = sonarri18n::instances::InstanceManager::new(
        Arc::new(sonarri18n::health::HealthRegistry::new(&config.instances)),
        Arc::new(RedactSet::empty()),
    );
    for configured_instance in &config.instances {
        instances.upsert_config(configured_instance.clone(), String::new());
    }
    let state = sonarri18n::server::AppState {
        config: Arc::new(config),
        store,
        engine: Arc::new(
            sonarri18n::engine::Engine::new(
                Arc::new(
                    sonarri18n::store::Store::open(&dir.path().join("ledger2.db"))
                        .await
                        .unwrap(),
                ),
                Arc::new(sonarri18n::config::Config::default()),
                Arc::new(
                    sonarri18n::probe::ProbeService::new(
                        &sonarri18n::config::ProbeConfig::default(),
                        &sonarri18n::config::LanguageConfig::default(),
                        &std::collections::BTreeMap::new(),
                        Some(write_ffprobe_script(
                            dir.path(),
                            &ffprobe_json_body(
                                r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#,
                            ),
                        )),
                    )
                    .unwrap(),
                ),
                HashMap::new(),
            )
            .await
            .unwrap(),
        ),
        probe: Arc::new(
            sonarri18n::probe::ProbeService::new(
                &sonarri18n::config::ProbeConfig::default(),
                &sonarri18n::config::LanguageConfig::default(),
                &std::collections::BTreeMap::new(),
                None,
            )
            .unwrap(),
        ),
        health: Arc::new(sonarri18n::health::HealthRegistry::new(&[instance])),
        instances,
        notify: Arc::new(sonarri18n::notify::NotifyService::new(
            Arc::new(sonarri18n::config::Config::default()),
            Arc::new(
                sonarri18n::store::Store::open(&dir.path().join("ledger3.db"))
                    .await
                    .unwrap(),
            ),
        )),
        live: Arc::new(RwLock::new(sonarri18n::live::LiveState::default())),
        poll_trigger: Arc::new(Notify::new()),
        gui: None,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_set = set.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            sonarri18n::server::router_with_redactor(state, server_set),
        )
        .await
        .unwrap();
    });

    let buffer = SharedBuffer::default();
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_writer(sonarri18n::redact::RedactingMakeWriter::new(
            buffer.clone(),
            set.clone(),
        ))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    {
        let client = reqwest::Client::new();
        let wrong = client
            .post(format!("http://{addr}/webhook/sonarr-main/wrong"))
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status().as_u16(), 403);
        let bad_json = client
            .post(format!("http://{addr}/webhook/sonarr-main/{WEBHOOK_TOKEN}"))
            .body("not json")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_json.status().as_u16(), 400);
        let secret_query = client
            .get(format!("http://{addr}/healthz?apikey={SONARR_KEY}"))
            .send()
            .await
            .unwrap();
        assert_eq!(secret_query.status().as_u16(), 200);
    }
    server.abort();

    let logs = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(
        !logs.contains(WEBHOOK_TOKEN),
        "access log leaked token: {logs}"
    );
    assert!(
        !logs.contains(SONARR_KEY),
        "access log leaked secret: {logs}"
    );
    assert!(
        logs.contains("/webhook/sonarr-main/[TOKEN]"),
        "access log missing masked path: {logs}"
    );
    assert!(
        logs.contains("apikey=REDACTED"),
        "access log missing redacted query: {logs}"
    );
}

#[test]
fn add_secret_redacts_across_clones() {
    let set = RedactSet::empty();
    let clone = set.clone();
    assert!(set.is_empty());
    set.add_secret(String::new());
    assert!(set.is_empty());
    set.add_secret("dynamic-secret-555".to_string());
    set.add_secret("dynamic-secret-555".to_string());
    assert_eq!(set.secrets(), vec!["dynamic-secret-555".to_string()]);
    assert_eq!(clone.secrets(), vec!["dynamic-secret-555".to_string()]);
    assert_eq!(
        redact("value dynamic-secret-555 here", &clone),
        "value REDACTED here"
    );
    assert!(!redact("dynamic-secret-555", &set).contains("dynamic-secret-555"));

    clone.add_secret("dynamic-from-clone-666".to_string());
    assert!(set
        .secrets()
        .iter()
        .any(|secret| secret == "dynamic-from-clone-666"));
    assert!(!redact("dynamic-from-clone-666", &set).contains("dynamic-from-clone-666"));

    let same = RedactSet::from_values([
        "dynamic-secret-555".to_string(),
        "dynamic-from-clone-666".to_string(),
    ]);
    assert_eq!(set, same);
    assert_eq!(clone, same);
    assert_ne!(set, RedactSet::empty());
    assert!(format!("{set:?}").contains("dynamic-secret-555"));
}

#[test]
fn install_panic_hook_redacts_secret_payload() {
    const CHILD: &str = "SONARRI18N_REDACTION_PANIC_CHILD";
    if std::env::var(CHILD).is_ok() {
        let set =
            RedactSet::from_values(["panic-secret-777".to_string(), WEBHOOK_TOKEN.to_string()]);
        install_panic_hook(Arc::new(set));
        panic!("panic-secret-777 at /webhook/sonarr-main/{WEBHOOK_TOKEN}");
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("install_panic_hook_redacts_secret_payload")
        .arg("--nocapture")
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let hook_lines: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("REDACTED") || line.contains("panic-secret"))
        .collect();
    assert!(
        hook_lines.iter().any(|line| line.contains("REDACTED")),
        "panic hook did not emit a redacted line: {stderr}"
    );
    assert!(
        hook_lines
            .iter()
            .all(|line| !line.contains("panic-secret-777") && !line.contains(WEBHOOK_TOKEN)),
        "panic hook leaked secret: {stderr}"
    );
}
