mod common;

use common::{ffprobe_json_body, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::{ArrClient, ArrErrorKind, HttpArrClient};
use sonarri18n::config::{Config, InstanceConfig, InstanceKind};
use sonarri18n::engine::{ItemNotifyEvent, NotifyTrigger};
use sonarri18n::evidence::{EvidenceSource, ReasonCode, Verdict};
use sonarri18n::health::{
    HealthNotifyEvent, HealthNotifyKind, HealthRegistry, HealthSnapshot, HealthyArrClient,
    InstanceHealthState,
};
use sonarri18n::notify::NotifyService;
use sonarri18n::store::{ItemSeed, ItemState, NotifyDedup, Store};
use std::collections::HashMap;
use std::sync::Arc;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn instance() -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

#[test]
fn health_transitions_backoff_and_payload_schema() {
    let instances = vec![instance()];
    let registry = HealthRegistry::new(&instances);
    let tracker = registry.register("sonarr-main");

    // Boot failure => count 1, degraded, no notify.
    assert!(registry
        .record_boot("sonarr-main", false, Some("connection".into()))
        .is_none());
    assert_eq!(
        tracker.snapshot(),
        HealthSnapshot {
            state: InstanceHealthState::UnhealthyDegraded,
            consecutive_failures: 1,
            last_error_kind: Some("connection".to_string()),
            next_poll_at_ms: 0,
        }
    );
    assert!(registry.drain_health_events().is_empty());

    // Failures 2,3 => unhealthy at 3, instance_unhealthy once, backoff 60s.
    assert!(registry
        .record_failure("sonarr-main", "timeout".into(), 1_000)
        .is_none());
    let unhealthy = registry
        .record_failure("sonarr-main", "http_5xx".into(), 2_000)
        .expect("unhealthy event at 3 failures");
    assert_eq!(unhealthy.kind, HealthNotifyKind::InstanceUnhealthy);
    assert_eq!(unhealthy.instance, "sonarr-main");
    assert_eq!(unhealthy.consecutive_failures, 3);
    assert_eq!(unhealthy.last_error_kind.as_deref(), Some("http_5xx"));
    assert_eq!(tracker.snapshot().next_poll_at_ms, 2_000 + 60_000);
    assert_eq!(registry.drain_health_events(), vec![unhealthy]);
    assert!(registry.drain_health_events().is_empty());

    // Success while unhealthy => instance_recovered iff notified.
    let recovered = registry
        .record_success("sonarr-main")
        .expect("recovered event");
    assert_eq!(recovered.kind, HealthNotifyKind::InstanceRecovered);
    assert_eq!(registry.drain_health_events(), vec![recovered.clone()]);
    assert_eq!(
        tracker.snapshot(),
        HealthSnapshot {
            state: InstanceHealthState::Healthy,
            consecutive_failures: 0,
            last_error_kind: None,
            next_poll_at_ms: 0,
        }
    );
    assert!(registry.record_success("sonarr-main").is_none());
}

#[test]
fn health_backoff_due_and_not_due_boundary() {
    let instances = vec![instance()];
    let registry = HealthRegistry::new(&instances);
    let tracker = registry.register("sonarr-main");

    assert_eq!(
        tracker.snapshot(),
        HealthSnapshot {
            state: InstanceHealthState::Healthy,
            consecutive_failures: 0,
            last_error_kind: None,
            next_poll_at_ms: 0,
        }
    );
    assert!(tracker.is_backoff_due(0));
    assert!(tracker.is_backoff_due(1_700_000_000_000));
    assert!(registry.is_backoff_due("sonarr-main", 0));
    assert!(registry.is_backoff_due("unregistered", 0));
    assert!(registry.snapshot("unregistered").is_none());
    assert!(registry.tracker("unregistered").is_none());

    // Failure reaching 3 at t=10_000 => backoff 60s.
    registry.record_failure("sonarr-main", "timeout".into(), 10_000);
    registry.record_failure("sonarr-main", "timeout".into(), 10_000);
    let first = registry
        .record_failure("sonarr-main", "timeout".into(), 10_000)
        .unwrap();
    assert_eq!(first.kind, HealthNotifyKind::InstanceUnhealthy);
    let due = tracker.snapshot().next_poll_at_ms;
    assert_eq!(due, 10_000 + 60_000);
    assert!(!tracker.is_backoff_due(due - 1));
    assert!(tracker.is_backoff_due(due));
    assert!(tracker.is_backoff_due(due + 1));
    assert_eq!(registry.drain_health_events().len(), 1);

    // Later unhealthy transitions advance backoff 60s -> 120s -> 300s -> 300s.
    registry.record_failure("sonarr-main", "http_5xx".into(), due);
    assert_eq!(tracker.snapshot().next_poll_at_ms, due + 120_000);
    assert!(registry.drain_health_events().is_empty());
    let next = tracker.snapshot().next_poll_at_ms;
    registry.record_failure("sonarr-main", "http_5xx".into(), next);
    assert_eq!(tracker.snapshot().next_poll_at_ms, next + 300_000);
    let next = tracker.snapshot().next_poll_at_ms;
    registry.record_failure("sonarr-main", "http_5xx".into(), next);
    assert_eq!(tracker.snapshot().next_poll_at_ms, next + 300_000);
    assert!(registry.drain_health_events().is_empty());
}

#[test]
fn success_before_three_is_silent() {
    let instances = vec![instance()];
    let registry = HealthRegistry::new(&instances);
    registry.register("sonarr-main");

    assert!(registry.record_boot("sonarr-main", true, None).is_none());
    assert_eq!(
        registry.snapshot("sonarr-main").unwrap().state,
        InstanceHealthState::Healthy
    );
    assert_eq!(
        registry
            .snapshot("sonarr-main")
            .unwrap()
            .consecutive_failures,
        0
    );

    registry.record_failure("sonarr-main", "connection".into(), 100);
    assert!(registry.record_success("sonarr-main").is_none());
    assert_eq!(
        registry.snapshot("sonarr-main").unwrap().state,
        InstanceHealthState::Healthy
    );

    registry.record_failure("sonarr-main", "connection".into(), 200);
    registry.record_failure("sonarr-main", "timeout".into(), 300);
    assert!(registry.record_success("sonarr-main").is_none());
    assert!(registry.drain_health_events().is_empty());
}

#[tokio::test]
async fn healthy_arr_client_records_call_results() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", "secret"))
        .respond_with(ResponseTemplate::new(500).set_body_string("{}"))
        .mount(&server)
        .await;

    let mut cfg = instance();
    cfg.base_url = server.uri();
    let registry = HealthRegistry::new(std::slice::from_ref(&cfg));
    let tracker = registry.register("sonarr-main");
    let raw = Arc::new(HttpArrClient::new(
        &cfg,
        "secret".into(),
        reqwest::Client::new(),
    ));
    let wrapped = HealthyArrClient {
        inner: raw,
        tracker: tracker.clone(),
    };

    let err = wrapped.status().await.unwrap_err();
    assert_eq!(err.kind(), ArrErrorKind::Http5xx);
    assert_eq!(
        tracker.snapshot(),
        HealthSnapshot {
            state: InstanceHealthState::UnhealthyDegraded,
            consecutive_failures: 1,
            last_error_kind: Some("http_5xx".to_string()),
            next_poll_at_ms: 0,
        }
    );

    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", "secret"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;
    assert!(wrapped.status().await.is_ok());
    assert_eq!(tracker.snapshot().state, InstanceHealthState::Healthy);
    assert_eq!(tracker.snapshot().consecutive_failures, 0);
    // Recovery after a non-notified degraded state emits no event.
    assert!(registry.drain_health_events().is_empty());
}

#[tokio::test]
async fn wrapped_client_three_failures_and_recovery_drain_registry_events_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", "secret"))
        .respond_with(ResponseTemplate::new(500).set_body_string("{}"))
        .mount(&server)
        .await;

    let mut cfg = instance();
    cfg.base_url = server.uri();
    let registry = HealthRegistry::new(std::slice::from_ref(&cfg));
    let tracker = registry.register("sonarr-main");
    let raw = Arc::new(HttpArrClient::new(
        &cfg,
        "secret".into(),
        reqwest::Client::new(),
    ));
    let wrapped = HealthyArrClient {
        inner: raw,
        tracker,
    };

    // Three failures through HealthyArrClient must reach the registry queue.
    for _ in 0..3 {
        assert_eq!(
            wrapped.status().await.unwrap_err().kind(),
            ArrErrorKind::Http5xx
        );
    }
    assert_eq!(
        registry.drain_health_events(),
        vec![HealthNotifyEvent {
            kind: HealthNotifyKind::InstanceUnhealthy,
            instance: "sonarr-main".to_string(),
            consecutive_failures: 3,
            last_error_kind: Some("http_5xx".to_string()),
        }]
    );
    assert!(registry.drain_health_events().is_empty());

    // Further failure while already unhealthy emits no duplicate event.
    let before = chrono::Utc::now().timestamp_millis();
    wrapped.status().await.unwrap_err();
    let after = chrono::Utc::now().timestamp_millis();
    assert!(registry.drain_health_events().is_empty());
    let snapshot = registry.snapshot("sonarr-main").unwrap();
    assert_eq!(snapshot.state, InstanceHealthState::Unhealthy);
    assert!(snapshot.next_poll_at_ms >= before + 120_000);
    assert!(snapshot.next_poll_at_ms <= after + 120_000);

    // Success while unhealthy emits instance_recovered once (iff notified).
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", "secret"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;
    assert!(wrapped.status().await.is_ok());
    assert_eq!(
        registry.drain_health_events(),
        vec![HealthNotifyEvent {
            kind: HealthNotifyKind::InstanceRecovered,
            instance: "sonarr-main".to_string(),
            consecutive_failures: 0,
            last_error_kind: None,
        }]
    );
    assert!(wrapped.status().await.is_ok());
    assert!(registry.drain_health_events().is_empty());
}

#[tokio::test]
async fn notify_payload_schema_and_dispatch_ownership() {
    let notify_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ledger.db");
    let store = Arc::new(Store::open(&db_path).await.unwrap());
    let mut config = Config::default();
    config.notify.url = format!("{}/notify", notify_server.uri());
    let config = Arc::new(config);
    let notify = NotifyService::new(config.clone(), store.clone());

    let item_key = "sonarr-main|sonarr|7|1";
    let seed = ItemSeed {
        item_key: item_key.to_string(),
        instance: "sonarr-main".to_string(),
        kind: InstanceKind::Sonarr,
        media_id: 7,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids_json: "[1]".to_string(),
        file_id: Some(42),
        download_id: Some("dl-1".to_string()),
        history_id: None,
        path: Some("/tv/show.mkv".to_string()),
        size: Some(100),
        mtime_ns: None,
        inode: None,
        ctime_ns: None,
        file_fingerprint: Some("fp-1".to_string()),
        expected_json: r#"["en"]"#.to_string(),
        check_mode: sonarri18n::evidence::CheckMode::Any,
        verdict: Some(Verdict::Fail),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        state: ItemState::InProgress,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    };
    let mut item = store.upsert_item(&seed, 1_000).await.unwrap();
    item.remediation_attempts = 2;
    store.save_item(&item, 1_000).await.unwrap();

    // Pinned trigger fields are consumed verbatim even when items.* differs.
    let trigger = NotifyTrigger {
        event: ItemNotifyEvent::Fail,
        item_key: item_key.to_string(),
        state: "Fail".to_string(),
        reason: "mismatch".to_string(),
        actions: vec!["mark_failed".to_string()],
    };
    notify.dispatch(&trigger).await.unwrap();

    let requests = notify_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    let expected_keys = [
        "event",
        "item",
        "instance",
        "verdict",
        "reason",
        "evidence_source",
        "corroboration",
        "expected",
        "state",
        "remediation_attempts",
        "health",
        "actions",
        "at",
    ];
    let obj = body.as_object().unwrap();
    for key in expected_keys {
        assert!(obj.contains_key(key), "missing payload key {key}");
    }
    assert_eq!(obj.len(), expected_keys.len());
    assert_eq!(body["event"], "fail");
    assert_eq!(body["instance"], "sonarr-main");
    assert_eq!(body["verdict"], "Fail");
    assert_eq!(body["reason"], "mismatch");
    assert_eq!(body["evidence_source"], "probe");
    assert!(body["corroboration"].is_null());
    assert_eq!(body["expected"], serde_json::json!(["en"]));
    assert_eq!(body["state"], "Fail");
    assert_eq!(body["remediation_attempts"], 2);
    assert!(body["health"].is_null());
    assert_eq!(body["actions"], serde_json::json!(["mark_failed"]));
    assert!(body["at"].as_str().unwrap().ends_with('Z'));
    let item_obj = body["item"].as_object().unwrap();
    let item_keys = [
        "kind",
        "instance",
        "item_key",
        "title",
        "episode_label",
        "file_id",
        "path",
    ];
    assert_eq!(item_obj.len(), item_keys.len());
    for key in item_keys {
        assert!(item_obj.contains_key(key), "missing item key {key}");
    }
    assert_eq!(body["item"]["kind"], "sonarr");
    assert_eq!(body["item"]["title"], "Test Show");

    // dispatch() inserts NO notify_log row.
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", db_path.display()))
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notify_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "dispatch must never insert notify_log rows");

    // Engine-owned dedup row survives service restart (new NotifyService instance).
    let dedup = NotifyDedup {
        item_key: item_key.to_string(),
        state: "Fail".to_string(),
        reason: "mismatch".to_string(),
    };
    assert!(store
        .save_item_and_notify(&item, Some(&dedup), 1_000)
        .await
        .unwrap());
    let restarted = NotifyService::new(config.clone(), store.clone());
    restarted.dispatch(&trigger).await.unwrap();
    assert!(!store
        .save_item_and_notify(&item, Some(&dedup), 2_000)
        .await
        .unwrap());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notify_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);

    // Health event payload has all keys; item/verdict/reason/... null; health object; actions [].
    notify_server.reset().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;
    let event = sonarri18n::health::HealthNotifyEvent {
        kind: HealthNotifyKind::InstanceUnhealthy,
        instance: "sonarr-main".to_string(),
        consecutive_failures: 3,
        last_error_kind: Some("http_5xx".to_string()),
    };
    restarted.dispatch_health(&event).await.unwrap();
    let requests = notify_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body.as_object().unwrap().len(), expected_keys.len());
    assert_eq!(body["event"], "instance_unhealthy");
    assert_eq!(body["instance"], "sonarr-main");
    assert!(body["item"].is_null());
    assert_eq!(body["verdict"], "instance_health");
    assert!(body["reason"].is_null());
    assert!(body["evidence_source"].is_null());
    assert!(body["corroboration"].is_null());
    assert!(body["expected"].is_null());
    assert!(body["state"].is_null());
    assert!(body["remediation_attempts"].is_null());
    assert_eq!(
        body["health"],
        serde_json::json!({"consecutive_failures": 3, "last_error_kind": "http_5xx"})
    );
    assert_eq!(body["actions"], serde_json::json!([]));
    assert!(body["at"].as_str().unwrap().ends_with('Z'));

    // SkippedManual is log-only: engine emits no trigger and no POST is sent.
    notify_server.reset().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("manual.mkv"), b"fake-mkv").unwrap();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
    let mut engine_cfg = (*config).clone();
    engine_cfg.path_map.clear();
    engine_cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );
    let engine_cfg = Arc::new(engine_cfg);
    let probe = Arc::new(
        sonarri18n::probe::ProbeService::new(
            &engine_cfg.probe,
            &engine_cfg.language,
            &engine_cfg.path_map,
            Some(script),
        )
        .unwrap(),
    );
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), Arc::new(FakeArrClient::new()));
    let engine = sonarri18n::engine::Engine::new(store.clone(), engine_cfg, probe, clients)
        .await
        .unwrap();
    let manual_key = "sonarr-main|sonarr|8|2";
    let manual_seed = ItemSeed {
        item_key: manual_key.to_string(),
        instance: "sonarr-main".to_string(),
        kind: InstanceKind::Sonarr,
        media_id: 8,
        title: "Manual Show".to_string(),
        episode_label: Some("S01E02".to_string()),
        episode_ids_json: "[2]".to_string(),
        file_id: Some(43),
        download_id: None,
        history_id: None,
        path: Some("/media/manual.mkv".to_string()),
        size: Some(100),
        mtime_ns: None,
        inode: None,
        ctime_ns: None,
        file_fingerprint: Some("fp-manual".to_string()),
        expected_json: r#"["en"]"#.to_string(),
        check_mode: sonarri18n::evidence::CheckMode::Any,
        verdict: None,
        reason: None,
        evidence_source: None,
        corroboration_json: None,
        state: ItemState::Pending,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    };
    store.upsert_item(&manual_seed, 1_000).await.unwrap();
    let result = engine.process_item(manual_key, 1_000).await.unwrap();
    assert!(result.notifications.is_empty());
    assert_eq!(notify_server.received_requests().await.unwrap().len(), 0);
    let manual_row = store.get_item(manual_key).await.unwrap().unwrap();
    assert_eq!(manual_row.state, ItemState::DoneManual);
    assert_eq!(manual_row.verdict, Some(Verdict::SkippedManual));
}

const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;
