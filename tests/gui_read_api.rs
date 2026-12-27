//! T4: GUI read API shapes, filtering, pagination, and redaction.

mod common;

use common::FakeArrClient;
use serde_json::Value;
use sonarri18n::arr::ArrClient;
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::Engine;
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::gui::runtime_from_config;
use sonarri18n::health::HealthRegistry;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::new_redact_set;
use sonarri18n::server::{router, AppState};
use sonarri18n::store::{
    make_item_key, ActionOutcome, FileCheckRow, GuiOverrideWrite, ItemSeed, ItemState, NewAction,
    Store,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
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

fn config() -> Config {
    let mut config = Config::default();
    config.gui.enabled = true;
    config.gui.session_ttl_secs = 3600;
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
    config
}

struct TestServer {
    base_url: String,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
    health: Arc<HealthRegistry>,
    live: Arc<RwLock<LiveState>>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server(
    live: Arc<RwLock<LiveState>>,
    config: Config,
    env: HashMap<String, String>,
) -> (TestServer, Arc<Store>) {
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
    let poll_trigger = Arc::new(Notify::new());
    let redactor = Arc::new(new_redact_set(&config, &env));
    let gui =
        runtime_from_config(&config, &env, live.clone(), poll_trigger.clone(), redactor).unwrap();
    let state = AppState {
        config,
        store: store.clone(),
        instances: engine.instance_manager(),
        engine,
        probe,
        health: health.clone(),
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
    (
        TestServer {
            base_url: format!("http://127.0.0.1:{port}"),
            shutdown,
            _dir: dir,
            health,
            live,
        },
        store,
    )
}

#[allow(clippy::too_many_arguments)]
fn seed(
    key: &str,
    instance: &str,
    kind: InstanceKind,
    media_id: i64,
    title: &str,
    state: ItemState,
    verdict: Option<Verdict>,
    expected_json: &str,
) -> ItemSeed {
    ItemSeed {
        item_key: key.to_string(),
        instance: instance.to_string(),
        kind,
        media_id,
        title: title.to_string(),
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
        file_fingerprint: Some(format!("L|{key}")),
        expected_json: expected_json.to_string(),
        check_mode: CheckMode::Any,
        verdict,
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        state,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    }
}

async fn login(base: &str) -> (String, String) {
    let response = reqwest::Client::new()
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
    (token, body["csrf_token"].as_str().unwrap().to_string())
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

fn keys(value: &Value) -> HashSet<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

fn key_set(names: &[&str]) -> HashSet<String> {
    names.iter().map(|name| (*name).to_string()).collect()
}

#[tokio::test]
async fn overview_shape_and_no_secrets() {
    let live = Arc::new(RwLock::new(LiveState::default()));
    let cfg = config();
    let (server, store) = start_server(live, cfg, env()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let row_a = store
        .upsert_item(
            &seed(
                "sonarr-main|sonarr|101|1",
                "sonarr-main",
                InstanceKind::Sonarr,
                101,
                &format!("Title with {PASSWORD}"),
                ItemState::DonePass,
                Some(Verdict::Pass),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_item(
            &seed(
                "sonarr-main|sonarr|102|2",
                "sonarr-main",
                InstanceKind::Sonarr,
                102,
                "Second",
                ItemState::DonePass,
                Some(Verdict::Pass),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_item(
            &seed(
                "radarr-main|radarr|201|3",
                "radarr-main",
                InstanceKind::Radarr,
                201,
                "Would",
                ItemState::WouldRemediate,
                Some(Verdict::Fail),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_item(
            &seed(
                "radarr-main|radarr|202|4",
                "radarr-main",
                InstanceKind::Radarr,
                202,
                "Unknown",
                ItemState::DoneUnknown,
                Some(Verdict::Unknown),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .insert_action(&NewAction {
            item_pk: row_a.pk,
            attempt_no: 0,
            step: "arr_search".to_string(),
            outcome: ActionOutcome::Error,
            detail_json: format!("{{\"message\":\"failed {SONARR_KEY} {PASSWORD}\"}}"),
            at: now + 5,
        })
        .await
        .unwrap();
    for _ in 0..3 {
        server
            .health
            .record_failure("radarr-main", "connection".to_string(), 5_000);
    }
    let (token, _csrf) = login(base).await;
    let cookie = format!("sonarri18n_gui_session={token}");
    let response = reqwest::Client::new()
        .get(format!("{base}/api/overview"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let text = response.text().await.unwrap();
    assert!(!text.contains(PASSWORD), "password leaked: {text}");
    assert!(!text.contains(SONARR_KEY), "api key leaked: {text}");
    assert!(!text.contains(RADARR_KEY), "api key leaked: {text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        keys(&body),
        key_set(&[
            "mode",
            "mode_source",
            "config_mode",
            "gui",
            "instances",
            "counts",
            "recent_actions"
        ])
    );
    assert_eq!(body["mode"], "dry_run");
    assert_eq!(body["mode_source"], "config");
    assert_eq!(body["config_mode"], "dry_run");
    assert_eq!(body["gui"]["enabled"], true);
    assert_eq!(body["gui"]["session_ttl_secs"], 3600);
    let instances = body["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 2);
    let sonarr = instances
        .iter()
        .find(|item| item["name"] == "sonarr-main")
        .unwrap();
    assert_eq!(sonarr["kind"], "sonarr");
    assert_eq!(sonarr["health"], "ok");
    assert_eq!(sonarr["consecutive_failures"], 0);
    assert!(sonarr["next_poll_at_ms"].is_null());
    let radarr = instances
        .iter()
        .find(|item| item["name"] == "radarr-main")
        .unwrap();
    assert_eq!(radarr["kind"], "radarr");
    assert_eq!(radarr["health"], "unreachable");
    assert_eq!(radarr["consecutive_failures"], 3);
    assert_eq!(radarr["next_poll_at_ms"], 65_000);
    assert_eq!(body["counts"]["DonePass"], 2);
    assert_eq!(body["counts"]["WouldRemediate"], 1);
    assert_eq!(body["counts"]["DoneUnknown"], 1);
    let recent = body["recent_actions"].as_array().unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(
        keys(&recent[0]),
        key_set(&["id", "attempt_no", "step", "outcome", "detail_json", "at"])
    );
    assert_eq!(recent[0]["outcome"], "error");
    let detail = recent[0]["detail_json"].as_str().unwrap();
    assert!(detail.contains("REDACTED"));
    assert!(!detail.contains(SONARR_KEY));

    server.live.write().unwrap().mode = Some(EngineMode::Enforce);
    let enforced: Value = reqwest::Client::new()
        .get(format!("{base}/api/overview"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(enforced["mode"], "enforce");
    assert_eq!(enforced["mode_source"], "live");
    assert_eq!(enforced["config_mode"], "dry_run");
}

#[tokio::test]
async fn items_filter_pagination_and_detail() {
    let live = Arc::new(RwLock::new(LiveState::default()));
    let cfg = config();
    let (server, store) = start_server(live, cfg, env()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let key_a = make_item_key("sonarr-main", InstanceKind::Sonarr, 101, &[1]);
    let mut seed_a = seed(
        &key_a,
        "sonarr-main",
        InstanceKind::Sonarr,
        101,
        "Alpha",
        ItemState::DonePass,
        Some(Verdict::Pass),
        "[\"en\",\"ja\"]",
    );
    seed_a.annotation = Some("note".to_string());
    let row_a = store.upsert_item(&seed_a, now).await.unwrap();
    store
        .upsert_item(
            &seed(
                &make_item_key("sonarr-main", InstanceKind::Sonarr, 102, &[2]),
                "sonarr-main",
                InstanceKind::Sonarr,
                102,
                "Beta",
                ItemState::WouldRemediate,
                Some(Verdict::Fail),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_item(
            &seed(
                &make_item_key("radarr-main", InstanceKind::Radarr, 201, &[]),
                "radarr-main",
                InstanceKind::Radarr,
                201,
                "Gamma",
                ItemState::DonePass,
                Some(Verdict::Pass),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .upsert_item(
            &seed(
                &make_item_key("radarr-main", InstanceKind::Radarr, 202, &[]),
                "radarr-main",
                InstanceKind::Radarr,
                202,
                "Delta",
                ItemState::DoneUnknown,
                Some(Verdict::Unknown),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .record_file_check(&FileCheckRow {
            file_fingerprint: "L|fp-a".to_string(),
            item_pk: row_a.pk,
            verdict: Some(Verdict::Fail),
            reason: Some(ReasonCode::Mismatch),
            evidence_source: Some(EvidenceSource::Probe),
            corroboration_json: Some("{\"filename_tokens\":[\"en\"]}".to_string()),
            audio_json: "[\"ja\"]".to_string(),
            subtitles_json: "[\"en\"]".to_string(),
            at: now + 1,
        })
        .await
        .unwrap();
    store
        .insert_action(&NewAction {
            item_pk: row_a.pk,
            attempt_no: 0,
            step: "arr_search".to_string(),
            outcome: ActionOutcome::Success,
            detail_json: format!("{{\"message\":\"search {SONARR_KEY}\"}}"),
            at: now + 2,
        })
        .await
        .unwrap();
    let (token, _csrf) = login(base).await;
    let cookie = format!("sonarri18n_gui_session={token}");
    let client = reqwest::Client::new();

    let page: Value = client
        .get(format!("{base}/api/items?limit=2&offset=0"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(keys(&page), key_set(&["items", "total"]));
    assert_eq!(page["total"], 4);
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let alpha = &items[0];
    assert_eq!(
        keys(alpha),
        key_set(&[
            "item_key",
            "instance",
            "kind",
            "media_id",
            "title",
            "episode_label",
            "path",
            "state",
            "verdict",
            "reason",
            "evidence_source",
            "expected",
            "audio",
            "subtitles",
            "check_mode",
            "probe_retries",
            "remediation_attempts",
            "guard_stops",
            "next_action_at",
            "cache_incomplete",
            "annotation",
            "updated_at"
        ])
    );
    assert_eq!(alpha["item_key"], key_a);
    assert_eq!(alpha["instance"], "sonarr-main");
    assert_eq!(alpha["kind"], "sonarr");
    assert_eq!(alpha["media_id"], 101);
    assert_eq!(alpha["title"], "Alpha");
    assert_eq!(alpha["episode_label"], "S01E01");
    assert_eq!(alpha["path"], "/media/file.mkv");
    assert_eq!(alpha["state"], "DonePass");
    assert_eq!(alpha["verdict"], "Pass");
    assert_eq!(alpha["reason"], "ok");
    assert_eq!(alpha["evidence_source"], "probe");
    assert_eq!(alpha["expected"], serde_json::json!(["en", "ja"]));
    assert_eq!(alpha["audio"], serde_json::json!([]));
    assert_eq!(alpha["subtitles"], serde_json::json!([]));
    assert_eq!(alpha["check_mode"], "any");
    assert_eq!(alpha["probe_retries"], 0);
    assert_eq!(alpha["remediation_attempts"], 0);
    assert_eq!(alpha["guard_stops"], 0);
    assert!(alpha["next_action_at"].is_null());
    assert_eq!(alpha["cache_incomplete"], false);
    assert_eq!(alpha["annotation"], "note");
    assert_eq!(alpha["updated_at"], now);

    let filtered: Value = client
        .get(format!(
            "{base}/api/items?instance=sonarr-main&state=DonePass&verdict=Pass&limit=10&offset=0"
        ))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["items"][0]["title"], "Alpha");

    let second_page: Value = client
        .get(format!("{base}/api/items?limit=2&offset=2"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second_page["total"], 4);
    let titles: Vec<&str> = second_page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["Gamma", "Delta"]);

    let mut updated_a = row_a;
    updated_a.audio_json = "[\"ja\"]".to_string();
    updated_a.subtitles_json = "[\"en\"]".to_string();
    store.save_item(&updated_a, now + 3).await.unwrap();

    let detail: Value = client
        .get(format!("{base}/api/items/{}", encode_segment(&key_a)))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(keys(&detail), key_set(&["item", "files", "actions"]));
    assert_eq!(detail["item"]["title"], "Alpha");
    assert_eq!(detail["item"]["expected"], serde_json::json!(["en", "ja"]));
    assert_eq!(detail["item"]["audio"], serde_json::json!(["ja"]));
    assert_eq!(detail["item"]["subtitles"], serde_json::json!(["en"]));
    let files = detail["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        keys(&files[0]),
        key_set(&[
            "file_fingerprint",
            "verdict",
            "reason",
            "evidence_source",
            "corroboration_json",
            "audio",
            "subtitles",
            "at"
        ])
    );
    assert_eq!(files[0]["file_fingerprint"], "L|fp-a");
    assert_eq!(files[0]["verdict"], "Fail");
    assert_eq!(files[0]["reason"], "mismatch");
    assert_eq!(files[0]["evidence_source"], "probe");
    assert_eq!(
        files[0]["corroboration_json"],
        "{\"filename_tokens\":[\"en\"]}"
    );
    assert_eq!(files[0]["audio"], serde_json::json!(["ja"]));
    assert_eq!(files[0]["subtitles"], serde_json::json!(["en"]));
    assert_eq!(files[0]["at"], now + 1);
    let actions = detail["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(
        keys(&actions[0]),
        key_set(&["id", "attempt_no", "step", "outcome", "detail_json", "at"])
    );
    let detail_json = actions[0]["detail_json"].as_str().unwrap();
    assert!(!detail_json.contains(SONARR_KEY));
    assert!(detail_json.contains("REDACTED"));

    let missing = client
        .get(format!("{base}/api/items/no-such-key"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status().as_u16(), 404);
    let missing_body: Value = missing.json().await.unwrap();
    assert_eq!(missing_body["error"], "not_found");
}

#[tokio::test]
async fn language_evidence_canonicalizes_legacy_codes() {
    let live = Arc::new(RwLock::new(LiveState::default()));
    let (server, store) = start_server(live, config(), env()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 104, &[4]);
    let seed = seed(
        &key,
        "sonarr-main",
        InstanceKind::Sonarr,
        104,
        "Legacy Languages",
        ItemState::DonePass,
        Some(Verdict::Pass),
        r#"["no"]"#,
    );
    let mut row = store.upsert_item(&seed, now).await.unwrap();
    row.audio_json = r#"["nob"]"#.to_string();
    row.subtitles_json = r#"["cze","nob"]"#.to_string();
    store.save_item(&row, now + 1).await.unwrap();
    store
        .record_file_check(&FileCheckRow {
            file_fingerprint: "L|legacy-langs".to_string(),
            item_pk: row.pk,
            verdict: Some(Verdict::Pass),
            reason: Some(ReasonCode::Ok),
            evidence_source: Some(EvidenceSource::Probe),
            corroboration_json: None,
            audio_json: r#"["nob"]"#.to_string(),
            subtitles_json: r#"["cze","nob"]"#.to_string(),
            at: now + 2,
        })
        .await
        .unwrap();

    let (token, _csrf) = login(base).await;
    let cookie = format!("sonarri18n_gui_session={token}");
    let client = reqwest::Client::new();
    let page: Value = client
        .get(format!("{base}/api/items?limit=10&offset=0"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let view = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["item_key"] == key)
        .unwrap();
    assert_eq!(view["expected"], serde_json::json!(["no"]));
    assert_eq!(view["audio"], serde_json::json!(["no"]));
    assert_eq!(view["subtitles"], serde_json::json!(["cs", "no"]));

    let detail: Value = client
        .get(format!("{base}/api/items/{}", encode_segment(&key)))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["item"]["expected"], serde_json::json!(["no"]));
    assert_eq!(detail["item"]["audio"], serde_json::json!(["no"]));
    assert_eq!(detail["item"]["subtitles"], serde_json::json!(["cs", "no"]));
    let file = &detail["files"][0];
    assert_eq!(file["audio"], serde_json::json!(["no"]));
    assert_eq!(file["subtitles"], serde_json::json!(["cs", "no"]));
}

#[tokio::test]
async fn language_evidence_redacts_configured_secrets() {
    let live = Arc::new(RwLock::new(LiveState::default()));
    let (server, store) = start_server(live, config(), env()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 103, &[3]);
    let seed = seed(
        &key,
        "sonarr-main",
        InstanceKind::Sonarr,
        103,
        "Secret Languages",
        ItemState::DonePass,
        Some(Verdict::Pass),
        &format!(r#"["en","{SONARR_KEY}"]"#),
    );
    let mut row = store.upsert_item(&seed, now).await.unwrap();
    row.audio_json = format!(r#"["{SONARR_KEY}","ja"]"#);
    row.subtitles_json = format!(r#"["en","{PASSWORD}"]"#);
    store.save_item(&row, now + 1).await.unwrap();
    store
        .record_file_check(&FileCheckRow {
            file_fingerprint: "L|redacted-langs".to_string(),
            item_pk: row.pk,
            verdict: Some(Verdict::Fail),
            reason: Some(ReasonCode::Mismatch),
            evidence_source: Some(EvidenceSource::Probe),
            corroboration_json: None,
            audio_json: format!(r#"["{RADARR_KEY}"]"#),
            subtitles_json: format!(r#"["{SONARR_KEY}"]"#),
            at: now + 2,
        })
        .await
        .unwrap();

    let (token, _csrf) = login(base).await;
    let cookie = format!("sonarri18n_gui_session={token}");
    let client = reqwest::Client::new();
    let page: Value = client
        .get(format!("{base}/api/items?limit=10&offset=0"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let view = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["item_key"] == key)
        .unwrap();
    assert_eq!(view["expected"], serde_json::json!(["en", "REDACTED"]));
    assert_eq!(view["audio"], serde_json::json!(["REDACTED", "ja"]));
    assert_eq!(view["subtitles"], serde_json::json!(["en", "REDACTED"]));
    let page_body = serde_json::to_string(view).unwrap();
    assert!(!page_body.contains(SONARR_KEY));
    assert!(!page_body.contains(PASSWORD));

    let detail: Value = client
        .get(format!("{base}/api/items/{}", encode_segment(&key)))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        detail["item"]["expected"],
        serde_json::json!(["en", "REDACTED"])
    );
    assert_eq!(
        detail["item"]["audio"],
        serde_json::json!(["REDACTED", "ja"])
    );
    assert_eq!(
        detail["item"]["subtitles"],
        serde_json::json!(["en", "REDACTED"])
    );
    let file = &detail["files"][0];
    assert_eq!(file["audio"], serde_json::json!(["REDACTED"]));
    assert_eq!(file["subtitles"], serde_json::json!(["REDACTED"]));
    let detail_body = serde_json::to_string(&detail).unwrap();
    assert!(!detail_body.contains(SONARR_KEY));
    assert!(!detail_body.contains(RADARR_KEY));
    assert!(!detail_body.contains(PASSWORD));
}

#[tokio::test]
async fn actions_and_overrides_shapes() {
    let live = Arc::new(RwLock::new(LiveState {
        mode: Some(EngineMode::Enforce),
        ..Default::default()
    }));
    let cfg = config();
    let (server, store) = start_server(live, cfg, env()).await;
    let base = &server.base_url;
    let now = 1_700_000_000_000;
    let row_a = store
        .upsert_item(
            &seed(
                "sonarr-main|sonarr|101|1",
                "sonarr-main",
                InstanceKind::Sonarr,
                101,
                "Alpha",
                ItemState::DonePass,
                Some(Verdict::Pass),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    let row_b = store
        .upsert_item(
            &seed(
                "radarr-main|radarr|201|1",
                "radarr-main",
                InstanceKind::Radarr,
                201,
                "Beta Movie",
                ItemState::DonePass,
                Some(Verdict::Pass),
                "[\"en\"]",
            ),
            now,
        )
        .await
        .unwrap();
    store
        .insert_action(&NewAction {
            item_pk: row_a.pk,
            attempt_no: 1,
            step: "arr_search".to_string(),
            outcome: ActionOutcome::Success,
            detail_json: "{\"message\":\"ok\"}".to_string(),
            at: now + 100,
        })
        .await
        .unwrap();
    store
        .insert_action(&NewAction {
            item_pk: row_b.pk,
            attempt_no: 0,
            step: "mark_failed".to_string(),
            outcome: ActionOutcome::Error,
            detail_json: format!("{{\"message\":\"bad {RADARR_KEY}\"}}"),
            at: now + 200,
        })
        .await
        .unwrap();
    store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "sonarr".to_string(),
                match_type: "id".to_string(),
                match_value: "123".to_string(),
                languages_json: Some("[\"en\",\"ja\"]".to_string()),
                check_mode: Some("audio".to_string()),
            },
            now,
        )
        .await
        .unwrap();
    store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "instance".to_string(),
                instance: "radarr-main".to_string(),
                kind: "radarr".to_string(),
                match_type: "title".to_string(),
                match_value: "Some Movie".to_string(),
                languages_json: None,
                check_mode: Some("subtitles".to_string()),
            },
            now,
        )
        .await
        .unwrap();
    store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "radarr".to_string(),
                match_type: "id".to_string(),
                match_value: "9".to_string(),
                languages_json: Some("[\"de\"]".to_string()),
                check_mode: None,
            },
            now,
        )
        .await
        .unwrap();
    let (token, csrf) = login(base).await;
    assert_eq!(csrf.len(), 64);
    let cookie = format!("sonarri18n_gui_session={token}");
    let client = reqwest::Client::new();

    let overrides: Value = client
        .get(format!("{base}/api/overrides"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(keys(&overrides), key_set(&["mode_override", "overrides"]));
    assert_eq!(overrides["mode_override"], "enforce");
    let rows = overrides["overrides"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    let view_keys = key_set(&[
        "id",
        "scope",
        "instance",
        "kind",
        "match_type",
        "match_value",
        "languages",
        "check_mode",
        "updated_at",
    ]);
    assert_eq!(keys(&rows[0]), view_keys);
    assert_eq!(rows[0]["scope"], "global");
    assert_eq!(rows[0]["instance"], "");
    assert_eq!(rows[0]["kind"], "sonarr");
    assert_eq!(rows[0]["match_type"], "id");
    assert_eq!(rows[0]["match_value"], "123");
    assert_eq!(rows[0]["languages"], serde_json::json!(["en", "ja"]));
    assert_eq!(rows[0]["check_mode"], "audio");
    assert_eq!(rows[0]["updated_at"], now);
    assert_eq!(rows[1]["scope"], "instance");
    assert_eq!(rows[1]["instance"], "radarr-main");
    assert_eq!(rows[1]["kind"], "radarr");
    assert_eq!(rows[1]["match_type"], "title");
    assert!(rows[1]["languages"].is_null());
    assert_eq!(rows[1]["check_mode"], "subtitles");
    assert_eq!(rows[2]["kind"], "radarr");
    assert_eq!(rows[2]["languages"], serde_json::json!(["de"]));
    assert!(rows[2]["check_mode"].is_null());

    let actions: Value = client
        .get(format!("{base}/api/actions?limit=10"))
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(keys(&actions), key_set(&["actions"]));
    let entries = actions["actions"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        keys(&entries[0]),
        key_set(&[
            "id",
            "attempt_no",
            "step",
            "outcome",
            "detail_json",
            "at",
            "item_key",
            "title",
            "kind",
            "instance"
        ])
    );
    assert_eq!(entries[0]["step"], "mark_failed");
    assert_eq!(entries[0]["outcome"], "error");
    assert_eq!(entries[0]["item_key"], "radarr-main|radarr|201|1");
    assert_eq!(entries[0]["title"], "Beta Movie");
    assert_eq!(entries[0]["kind"], "radarr");
    assert_eq!(entries[0]["instance"], "radarr-main");
    assert_eq!(entries[0]["attempt_no"], 0);
    assert_eq!(entries[0]["at"], now + 200);
    let detail = entries[0]["detail_json"].as_str().unwrap();
    assert!(!detail.contains(RADARR_KEY));
    assert!(detail.contains("REDACTED"));
    assert_eq!(entries[1]["item_key"], "sonarr-main|sonarr|101|1");
    assert_eq!(entries[1]["step"], "arr_search");
}
