//! Engine and poller runtime instance manager integration coverage
//! (GUI-managed instances design §5).

mod common;

use common::{ffprobe_json_body, write_ffprobe_script};
use sonarri18n::arr::ArrClient;
use sonarri18n::config::{Config, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine, EngineError};
use sonarri18n::health::HealthRegistry;
use sonarri18n::instances::InstanceManager;
use sonarri18n::notify::NotifyService;
use sonarri18n::poller::Poller;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::RedactSet;
use sonarri18n::store::{make_item_key, Store};
use std::collections::HashMap;
use std::sync::Arc;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NOW: i64 = 1_700_000_000_000;
const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;

fn instance(name: &str, base_url: &str, kind: InstanceKind) -> InstanceConfig {
    InstanceConfig {
        kind,
        name: name.to_string(),
        base_url: base_url.to_string(),
        url_base: String::new(),
        api_key_env: "ARR_API_KEY".to_string(),
        default_languages: Some(vec!["ja".to_string()]),
        check_mode: None,
    }
}

fn probe_for(dir: &tempfile::TempDir, cfg: &Config) -> Arc<ProbeService> {
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
    Arc::new(ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap())
}

fn payload(
    instance_name: &str,
    media_id: i64,
    episode_ids: &[i64],
    download_id: &str,
) -> DownloadPayload {
    DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: instance_name.to_string(),
        item_key: make_item_key(instance_name, InstanceKind::Sonarr, media_id, episode_ids),
        media_id,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids: episode_ids.to_vec(),
        download_id: Some(download_id.to_string()),
        file_id: Some(42),
        path: None,
        size: None,
        mtime: None,
        languages: Vec::new(),
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    }
}

async fn mount_metadata(server: &MockServer, api_key: &str) {
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id": 1, "name": "English"}
        ])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/qualityprofile"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/customformat"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(server)
        .await;
}

async fn engine_with_manager(
    dir: &tempfile::TempDir,
    server: &MockServer,
    name: &str,
    api_key: &str,
) -> (Engine, Arc<InstanceManager>) {
    let config = Arc::new(Config::default());
    let probe = probe_for(dir, &config);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health, Arc::new(RedactSet::empty()));
    manager.upsert_config(
        instance(name, &server.uri(), InstanceKind::Sonarr),
        api_key.to_string(),
    );
    let engine = Engine::new(store, config, probe, HashMap::new())
        .await
        .unwrap()
        .with_instance_manager(manager.clone());
    (engine, manager)
}

#[tokio::test]
async fn engine_uses_runtime_manager_instances_and_clients() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.instances.push(instance(
        "default-instance",
        "http://127.0.0.1:9",
        InstanceKind::Sonarr,
    ));
    let probe = probe_for(&dir, &cfg);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert(
        "default-instance".to_string(),
        Arc::new(common::FakeArrClient::new()),
    );
    let engine = Engine::new(store, Arc::new(cfg), probe, clients)
        .await
        .unwrap();
    assert!(
        engine.cache_complete("default-instance"),
        "default manager must preserve supplied client instead of rebuilding HttpArrClient"
    );
    assert_eq!(
        engine
            .instance_manager()
            .config("default-instance")
            .expect("default manager entry")
            .name,
        "default-instance"
    );
    assert!(engine
        .instance_manager()
        .client("default-instance")
        .is_some());

    let server = MockServer::start().await;
    let api_key = "runtime-key";
    mount_metadata(&server, api_key).await;
    let empty_cfg = Arc::new(Config::default());
    let probe2 = probe_for(&dir, &empty_cfg);
    let store2 = Arc::new(Store::open(&dir.path().join("ledger2.db")).await.unwrap());
    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health, Arc::new(RedactSet::empty()));
    manager.upsert_config(
        instance("runtime-instance", &server.uri(), InstanceKind::Sonarr),
        api_key.to_string(),
    );
    let engine2 = Engine::new(store2.clone(), empty_cfg, probe2, HashMap::new())
        .await
        .unwrap()
        .with_instance_manager(manager.clone());
    assert!(Arc::ptr_eq(&engine2.instance_manager(), &manager));

    let runtime_payload = payload("runtime-instance", 7, &[3], "dl-runtime");
    engine2
        .accept_download(&runtime_payload, NOW)
        .await
        .unwrap();
    let row = store2
        .get_item(&runtime_payload.item_key)
        .await
        .unwrap()
        .expect("item ingested through manager instance");
    assert_eq!(row.instance, "runtime-instance");
    assert_eq!(row.expected_json, "[\"ja\"]");
    assert!(engine2.cache_complete("runtime-instance"));

    // The replacement manager is authoritative over config.instances.
    let old_payload = payload("default-instance", 8, &[4], "dl-old");
    let error = engine2
        .accept_download(&old_payload, NOW)
        .await
        .unwrap_err();
    assert!(
        matches!(error, EngineError::UnknownInstance(ref name) if name == "default-instance"),
        "unexpected error: {error:?}"
    );
}

#[tokio::test]
async fn reload_instance_cache_populates_new_instance() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let api_key = "reload-key";
    mount_metadata(&server, api_key).await;
    let (engine, _manager) = engine_with_manager(&dir, &server, "reload-instance", api_key).await;

    assert!(!engine.cache_complete("reload-instance"));
    engine.reload_instance_cache("reload-instance", NOW).await;
    assert!(engine.cache_complete("reload-instance"));

    // All three metadata reads must succeed; a formats failure leaves the
    // instance incomplete after dropping the previous cache.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/qualityprofile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/customformat"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    engine.reload_instance_cache("reload-instance", NOW).await;
    assert!(!engine.cache_complete("reload-instance"));
}

#[tokio::test]
async fn forget_instance_cache_removes() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let api_key = "forget-key";
    mount_metadata(&server, api_key).await;
    let (engine, manager) = engine_with_manager(&dir, &server, "forget-instance", api_key).await;

    engine.reload_instance_cache("forget-instance", NOW).await;
    assert!(engine.cache_complete("forget-instance"));

    engine.forget_instance_cache("forget-instance");
    assert!(!engine.cache_complete("forget-instance"));
    assert!(
        manager.get("forget-instance").is_some(),
        "forget only clears caches, not the runtime entry"
    );

    engine.reload_instance_cache("forget-instance", NOW).await;
    assert!(engine.cache_complete("forget-instance"));
}

#[tokio::test]
async fn poller_sweeps_newly_added_instance() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let api_key = "poller-key";
    mount_metadata(&server, api_key).await;
    Mock::given(method("GET"))
        .and(path("/api/v3/history"))
        .and(header("X-Api-Key", api_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "page": 1,
            "pageSize": 100,
            "totalRecords": 1,
            "records": [{
                "id": 101,
                "downloadId": "dl-new-instance",
                "date": "2023-11-14T01:00:00Z",
                "eventType": "download",
                "sourceTitle": "New.Movie.2024",
                "movieId": 42
            }]
        })))
        .mount(&server)
        .await;

    let config = Arc::new(Config::default());
    let probe = probe_for(&dir, &config);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health.clone(), Arc::new(RedactSet::empty()));
    manager.upsert_config(
        instance("radarr-new", &server.uri(), InstanceKind::Radarr),
        api_key.to_string(),
    );
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe, HashMap::new())
            .await
            .unwrap()
            .with_instance_manager(manager),
    );
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    let poller = Poller::new(
        store.clone(),
        engine,
        config,
        HashMap::new(),
        health,
        notify,
    );

    let report = poller.sweep_once(NOW).await.unwrap();
    assert_eq!(report.ingested, 1, "errors: {:?}", report.errors);
    assert!(report.failed_instances.is_empty());
    let key = make_item_key("radarr-new", InstanceKind::Radarr, 42, &[]);
    let row = store
        .get_item(&key)
        .await
        .unwrap()
        .expect("item ingested from newly added manager instance");
    assert_eq!(row.instance, "radarr-new");
    let cursor: serde_json::Value = serde_json::from_str(
        &store
            .get_meta("last_poll_cursor.radarr-new")
            .await
            .unwrap()
            .expect("cursor advanced"),
    )
    .unwrap();
    assert_eq!(cursor["date"], "2023-11-14T01:00:00Z");
    assert_eq!(cursor["id"], 101);
}

#[tokio::test]
async fn delete_instance_keeps_ledger_and_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server = MockServer::start().await;
    let api_key = "delete-key";
    mount_metadata(&server, api_key).await;

    // Config still names the instance; only the runtime manager owns it.
    let mut cfg = Config::default();
    cfg.instances.push(instance(
        "delete-instance",
        &server.uri(),
        InstanceKind::Sonarr,
    ));
    let config = Arc::new(cfg);
    let probe = probe_for(&dir, &config);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health.clone(), Arc::new(RedactSet::empty()));
    manager.upsert_config(
        instance("delete-instance", &server.uri(), InstanceKind::Sonarr),
        api_key.to_string(),
    );
    assert!(health.tracker("delete-instance").is_some());
    let engine = Engine::new(store.clone(), config, probe, HashMap::new())
        .await
        .unwrap()
        .with_instance_manager(manager.clone());

    let initial = payload("delete-instance", 7, &[3], "dl-delete");
    engine.accept_download(&initial, NOW).await.unwrap();
    let key = initial.item_key.clone();
    assert!(store.get_item(&key).await.unwrap().is_some());

    manager.remove("delete-instance");
    engine.forget_instance_cache("delete-instance");

    assert!(manager.get("delete-instance").is_none());
    assert!(manager.client("delete-instance").is_none());
    assert!(health.tracker("delete-instance").is_none());
    assert!(!engine.cache_complete("delete-instance"));
    assert!(
        store.get_item(&key).await.unwrap().is_some(),
        "ledger rows must survive instance deletion"
    );

    let error = engine.accept_download(&initial, NOW).await.unwrap_err();
    assert!(
        matches!(error, EngineError::UnknownInstance(ref name) if name == "delete-instance"),
        "unexpected error: {error:?}"
    );
    let delete_error = engine.gui_delete_file(&key, NOW).await.unwrap_err();
    assert!(
        matches!(delete_error, EngineError::MissingArrClient(ref name) if name == "delete-instance"),
        "unexpected error: {delete_error:?}"
    );
    assert!(
        store.get_item(&key).await.unwrap().is_some(),
        "failed-closed operations must not remove ledger rows"
    );
}
