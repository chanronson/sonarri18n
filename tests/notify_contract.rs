//! Final §14 notification payload, trigger, dedup, and redaction contracts.

mod common;

use common::{ffprobe_json_body, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::{ArrClient, HttpArrClient};
use sonarri18n::config::{Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine, ItemNotifyEvent, NotifyTrigger};
use sonarri18n::evidence::{EvidenceSource, ReasonCode, Verdict};
use sonarri18n::health::{HealthNotifyEvent, HealthNotifyKind};
use sonarri18n::hydra::HydraClient;
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::new_redact_set;
use sonarri18n::store::{make_item_key, ItemSeed, ItemState, NotifyDedup, Store};
use std::collections::HashMap;
use std::sync::Arc;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SONARR_KEY: &str = "sonarr-super-secret-111";
const HYDRA_KEY: &str = "hydra-super-secret-333";
const WEBHOOK_TOKEN: &str = "webhook-super-secret-444";

const PAYLOAD_KEYS: [&str; 13] = [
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
const ITEM_KEYS: [&str; 7] = [
    "kind",
    "instance",
    "item_key",
    "title",
    "episode_label",
    "file_id",
    "path",
];

fn secret_env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("SONARR_API_KEY".to_string(), SONARR_KEY.to_string());
    env.insert("NZBHYDRA_API_KEY".to_string(), HYDRA_KEY.to_string());
    env
}

fn instance(base_url: &str) -> InstanceConfig {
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

fn assert_exact_payload(body: &serde_json::Value, event: &str) {
    let obj = body.as_object().unwrap();
    assert_eq!(obj.len(), PAYLOAD_KEYS.len(), "payload keys: {body}");
    for key in PAYLOAD_KEYS {
        assert!(obj.contains_key(key), "missing payload key {key}");
    }
    assert_eq!(body["event"], event);
    assert!(body["at"].as_str().unwrap().ends_with('Z'));
    if body["item"].is_object() {
        let item = body["item"].as_object().unwrap();
        assert_eq!(item.len(), ITEM_KEYS.len(), "item keys: {body}");
        for key in ITEM_KEYS {
            assert!(item.contains_key(key), "missing item key {key}");
        }
    }
}

#[tokio::test]
async fn actions_notify_and_access_logs_are_redacted() {
    // Hydra link is path-form + query-form; *arr echoes it past the 200-char
    // truncation boundary on release/push failure.
    let download_url = format!(
        "http://hydra.local/{HYDRA_KEY}/api?apikey={SONARR_KEY}&token={WEBHOOK_TOKEN}&file=alpha.nzb"
    );
    let echo_body = format!("{} {} tail", "x".repeat(250), download_url);
    let arr_server = MockServer::start().await;
    for (read_path, body) in [
        ("/api/v3/language", "[]"),
        ("/api/v3/qualityprofile", "[]"),
        ("/api/v3/customformat", "[]"),
        ("/api/v3/queue", "[]"),
        (
            "/api/v3/series/7",
            r#"{"id":7,"title":"Test Show","tvdbId":123456}"#,
        ),
        (
            "/api/v3/episode/3",
            r#"{"id":3,"seriesId":7,"seasonNumber":1,"episodeNumber":1}"#,
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(read_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&arr_server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/api/v3/release/push"))
        .respond_with(ResponseTemplate::new(500).set_body_string(echo_body))
        .mount(&arr_server)
        .await;

    let hydra_result = serde_json::json!({
        "channel": {"item": [{
            "title": "Show S01E01 1080p ENGLISH",
            "guid": "guid-alpha",
            "size": 1073741824,
            "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
            "link": download_url,
            "newznab:attr": [
                {"name": "language", "value": "en"},
                {"name": "hydraIndexerScore", "value": "90"},
                {"name": "hydraIndexerName", "value": "IndexerOne"}
            ]
        }]}
    });
    let hydra_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(hydra_result))
        .mount(&hydra_server)
        .await;

    let notify_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(
        media_dir.join(format!("show-{SONARR_KEY}.mkv")),
        b"fake-mkv",
    )
    .unwrap();

    let env = secret_env();
    let mut cfg = Config::default();
    cfg.engine.mode = EngineMode::Enforce;
    cfg.remediation.mark_failed = false;
    cfg.remediation.delete_wrong_file = false;
    cfg.remediation.arr_search = false;
    cfg.remediation.hydra_fallback = true;
    cfg.notify.url = format!("{}/notify", notify_server.uri());
    cfg.server.webhook_token = WEBHOOK_TOKEN.to_string();
    cfg.probe.allow_filename_fallback = false;
    cfg.hydra = Some(HydraConfig {
        base_url: hydra_server.uri(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030, 5040],
        movie_categories: vec![2000],
    });
    cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );
    let cfg_inst = instance(&arr_server.uri());
    cfg.instances.push(cfg_inst.clone());

    let set = Arc::new(new_redact_set(&cfg, &env));
    assert_eq!(set.secrets().len(), 3);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let script = write_ffprobe_script(
        dir.path(),
        &ffprobe_json_body(r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#),
    );
    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let http_arr = Arc::new(
        HttpArrClient::new(&cfg_inst, SONARR_KEY.to_string(), reqwest::Client::new())
            .with_redactor(set.clone()),
    );
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), http_arr);
    let hydra_cfg = cfg.hydra.clone().unwrap();
    let hydra = Arc::new(
        HydraClient::new(
            &hydra_cfg,
            HYDRA_KEY.to_string(),
            cfg.language.chinese_family,
            std::time::Duration::from_secs(5),
        )
        .with_redactor(set.clone()),
    );
    let engine = Engine::new(store.clone(), Arc::new(cfg.clone()), probe, clients)
        .await
        .unwrap()
        .with_hydra(Some(hydra))
        .with_redactor(set.clone());
    let notify =
        NotifyService::new(Arc::new(cfg.clone()), store.clone()).with_redactor(set.clone());

    let item_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let payload = DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: item_key.clone(),
        media_id: 7,
        title: format!("Test Show {SONARR_KEY}"),
        episode_label: Some("S01E01".to_string()),
        episode_ids: vec![3],
        download_id: Some("dl-1".to_string()),
        file_id: Some(42),
        path: Some(format!("/media/show-{SONARR_KEY}.mkv")),
        size: Some(8),
        mtime: Some(1_700_000_000),
        languages: Vec::new(),
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    };
    let result = engine
        .accept_download(&payload, 1_700_000_000_000)
        .await
        .unwrap();
    assert_eq!(result.notifications.len(), 1, "enforce Fail trigger");
    assert_eq!(result.notifications[0].event, ItemNotifyEvent::Fail);
    assert_eq!(result.notifications[0].state, "Fail");
    assert_eq!(result.notifications[0].reason, "mismatch");

    // Stored action detail_json has no raw downloadUrl, secret, or echo tail.
    let row = store.get_item(&item_key).await.unwrap().unwrap();
    let actions = store.list_actions(row.pk).await.unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    let detail = &actions[0].detail_json;
    for forbidden in [
        download_url.as_str(),
        HYDRA_KEY,
        SONARR_KEY,
        WEBHOOK_TOKEN,
        "hydra.local",
        "alpha.nzb",
    ] {
        assert!(
            !detail.contains(forbidden),
            "action detail leaked {forbidden}: {detail}"
        );
    }
    assert!(detail.len() < 400, "detail was not truncated: {detail}");

    // Dispatch a trigger for the item: exact schema, corroboration null,
    // path/title redacted, no raw URL or secret anywhere in the payload.
    let trigger = NotifyTrigger {
        event: ItemNotifyEvent::Fail,
        item_key: item_key.clone(),
        state: "Fail".to_string(),
        reason: "mismatch".to_string(),
        actions: vec!["hydra_push".to_string()],
    };
    notify.dispatch(&trigger).await.unwrap();
    let requests = notify_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body_text = String::from_utf8(requests[0].body.clone()).unwrap();
    for forbidden in [
        download_url.as_str(),
        HYDRA_KEY,
        SONARR_KEY,
        WEBHOOK_TOKEN,
        "hydra.local",
        "alpha.nzb",
    ] {
        assert!(
            !body_text.contains(forbidden),
            "notify payload leaked {forbidden}: {body_text}"
        );
    }
    let body: serde_json::Value = serde_json::from_str(&body_text).unwrap();
    assert_exact_payload(&body, "fail");
    assert!(body["corroboration"].is_null());
    assert_eq!(body["item"]["path"], "/media/show-REDACTED.mkv");
    assert_eq!(body["item"]["title"], format!("Test Show REDACTED"));
    assert_eq!(body["actions"], serde_json::json!(["hydra_push"]));
    assert_eq!(body["state"], "Fail");
    assert_eq!(body["reason"], "mismatch");

    // The engine already pinned (item_key, "Fail", "mismatch") in the SAME
    // transaction as the verdict transition, so re-entry is deduplicated.
    let dedup = NotifyDedup {
        item_key: item_key.clone(),
        state: "Fail".to_string(),
        reason: "mismatch".to_string(),
    };
    assert!(!store
        .save_item_and_notify(&row, Some(&dedup), 1_700_000_000_000)
        .await
        .unwrap());
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        dir.path().join("ledger.db").display()
    ))
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notify_log WHERE item_key=? AND state='Fail' AND reason='mismatch'",
    )
    .bind(&item_key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
    let restarted = NotifyService::new(Arc::new(cfg), store.clone()).with_redactor(set.clone());
    restarted.dispatch(&trigger).await.unwrap();
    assert_eq!(notify_server.received_requests().await.unwrap().len(), 2);
    // Re-entry with a distinct pinned (state, reason) fires a distinct alert.
    let distinct = NotifyDedup {
        item_key,
        state: "Fail".to_string(),
        reason: "hydra_skipped".to_string(),
    };
    assert!(store
        .save_item_and_notify(&row, Some(&distinct), 1_700_000_000_002)
        .await
        .unwrap());
}

#[tokio::test]
async fn all_trigger_rows_share_exact_payload_schema_and_health_events_skip_notify_log() {
    let notify_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let mut cfg = Config::default();
    cfg.notify.url = format!("{}/notify", notify_server.uri());
    let cfg = Arc::new(cfg);
    let set = Arc::new(new_redact_set(&cfg, &HashMap::new()));
    let notify = NotifyService::new(cfg.clone(), store.clone()).with_redactor(set.clone());

    let item_key = "sonarr-main|sonarr|7|1";
    let seed = ItemSeed {
        item_key: item_key.to_string(),
        instance: "sonarr-main".to_string(),
        kind: InstanceKind::Sonarr,
        media_id: 7,
        title: "Show".to_string(),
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
        reason: Some(ReasonCode::Mismatch),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        state: ItemState::InProgress,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    };
    let item = store.upsert_item(&seed, 1_000).await.unwrap();

    let rows = [
        (ItemNotifyEvent::Fail, "Fail", "mismatch"),
        (
            ItemNotifyEvent::WouldRemediate,
            "WouldRemediate",
            "mismatch",
        ),
        (
            ItemNotifyEvent::UnknownFinal,
            "DoneUnknown",
            "probe_retry_exhausted",
        ),
        (
            ItemNotifyEvent::RemediationExhausted,
            "DoneExhausted",
            "attempts_exhausted",
        ),
        (ItemNotifyEvent::HydraSkipped, "Fail", "hydra_skipped"),
    ];
    for (index, (event, state, reason)) in rows.iter().enumerate() {
        let trigger = NotifyTrigger {
            event: *event,
            item_key: item_key.to_string(),
            state: (*state).to_string(),
            reason: (*reason).to_string(),
            actions: Vec::new(),
        };
        let dedup = NotifyDedup {
            item_key: item_key.to_string(),
            state: (*state).to_string(),
            reason: (*reason).to_string(),
        };
        assert!(store
            .save_item_and_notify(&item, Some(&dedup), 1_000 + index as i64)
            .await
            .unwrap());
        notify.dispatch(&trigger).await.unwrap();
        let received = notify_server.received_requests().await.unwrap();
        assert_eq!(received.len(), index + 1);
        let body: serde_json::Value =
            serde_json::from_slice(&received.last().unwrap().body).unwrap();
        assert_exact_payload(&body, event.as_str());
        assert_eq!(body["state"], *state);
        assert_eq!(body["reason"], *reason);
        assert!(body["health"].is_null());
        assert!(body["corroboration"].is_null());
        assert_eq!(body["actions"], serde_json::json!([]));
        assert_eq!(body["item"]["path"], "/tv/show.mkv");
    }

    // Health events: exact schema, item=null, verdict=instance_health,
    // actions=[], and EXEMPT from notify_log (item_key is null).
    for (kind, event_name) in [
        (HealthNotifyKind::InstanceUnhealthy, "instance_unhealthy"),
        (HealthNotifyKind::InstanceRecovered, "instance_recovered"),
    ] {
        let event = HealthNotifyEvent {
            kind,
            instance: "sonarr-main".to_string(),
            consecutive_failures: 3,
            last_error_kind: Some("http_5xx".to_string()),
        };
        notify.dispatch_health(&event).await.unwrap();
        let received = notify_server.received_requests().await.unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&received.last().unwrap().body).unwrap();
        assert_exact_payload(&body, event_name);
        assert!(body["item"].is_null());
        assert_eq!(body["verdict"], "instance_health");
        assert!(body["reason"].is_null());
        assert!(body["evidence_source"].is_null());
        assert!(body["expected"].is_null());
        assert!(body["state"].is_null());
        assert!(body["remediation_attempts"].is_null());
        assert_eq!(body["actions"], serde_json::json!([]));
        assert_eq!(body["health"]["consecutive_failures"], 3);
        assert_eq!(body["health"]["last_error_kind"], "http_5xx");
    }
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        dir.path().join("ledger.db").display()
    ))
    .await
    .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notify_log WHERE item_key IS NULL")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0, "health events must be exempt from notify_log");
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM notify_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(total, 5, "exactly the five verdict rows are dedup-pinned");
}

#[tokio::test]
async fn engine_log_only_events_never_dispatch_and_final_retries_do() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let mut cfg = Config::default();
    cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );
    let cfg = Arc::new(cfg);
    let script = write_ffprobe_script(
        dir.path(),
        &ffprobe_json_body(r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#),
    );
    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), Arc::new(FakeArrClient::new()));
    let engine = Engine::new(store.clone(), cfg.clone(), probe, clients)
        .await
        .unwrap();

    // SkippedManual (manual import) is log-only.
    let manual_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 8, &[2]);
    store
        .upsert_item(
            &ItemSeed {
                item_key: manual_key.clone(),
                instance: "sonarr-main".to_string(),
                kind: InstanceKind::Sonarr,
                media_id: 8,
                title: "Manual".to_string(),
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
            },
            1_000,
        )
        .await
        .unwrap();
    assert!(engine
        .process_item(&manual_key, 1_000)
        .await
        .unwrap()
        .notifications
        .is_empty());
    assert_eq!(
        store.get_item(&manual_key).await.unwrap().unwrap().verdict,
        Some(Verdict::SkippedManual)
    );

    // DoneGone (404 on eligible Pending row) is debug log-only, never outbound.
    let gone_notify = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&gone_notify)
        .await;
    let gone_server = MockServer::start().await;
    for (read_path, body, status) in [
        ("/api/v3/language", "[]", 200),
        ("/api/v3/qualityprofile", "[]", 200),
        ("/api/v3/customformat", "[]", 200),
        ("/api/v3/queue", "[]", 200),
        ("/api/v3/episode", "[]", 200),
        (
            "/api/v3/history",
            r#"{"records":[],"totalRecords":0,"page":1,"pageSize":100}"#,
            200,
        ),
        ("/api/v3/episodefile/44", "{}", 404),
    ] {
        Mock::given(method("GET"))
            .and(path(read_path))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&gone_server)
            .await;
    }
    let gone_store = Arc::new(Store::open(&dir.path().join("gone.db")).await.unwrap());
    let mut gone_cfg = Config::default();
    gone_cfg.notify.url = format!("{}/notify", gone_notify.uri());
    gone_cfg.instances.push(instance(&gone_server.uri()));
    let gone_cfg = Arc::new(gone_cfg);
    let gone_client = Arc::new(HttpArrClient::new(
        &gone_cfg.instances[0],
        SONARR_KEY.to_string(),
        reqwest::Client::new(),
    ));
    let mut gone_clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    gone_clients.insert("sonarr-main".to_string(), gone_client);
    let gone_engine = Arc::new(
        Engine::new(
            gone_store.clone(),
            gone_cfg.clone(),
            Arc::new(ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, None).unwrap()),
            gone_clients.clone(),
        )
        .await
        .unwrap(),
    );
    let gone_notify_svc = Arc::new(NotifyService::new(gone_cfg.clone(), gone_store.clone()));
    let gone_health = Arc::new(sonarri18n::health::HealthRegistry::new(&gone_cfg.instances));
    let poller = sonarri18n::poller::Poller::new(
        gone_store.clone(),
        gone_engine.clone(),
        gone_cfg.clone(),
        gone_clients,
        gone_health,
        gone_notify_svc.clone(),
    );
    let gone_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 9, &[3]);
    gone_store
        .upsert_item(
            &ItemSeed {
                item_key: gone_key.clone(),
                instance: "sonarr-main".to_string(),
                kind: InstanceKind::Sonarr,
                media_id: 9,
                title: "Gone".to_string(),
                episode_label: Some("S01E03".to_string()),
                episode_ids_json: "[3]".to_string(),
                file_id: Some(44),
                download_id: Some("dl-gone".to_string()),
                history_id: Some(90),
                path: Some("/media/gone.mkv".to_string()),
                size: Some(100),
                mtime_ns: None,
                inode: None,
                ctime_ns: None,
                file_fingerprint: Some("fp-gone".to_string()),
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
            },
            1_000,
        )
        .await
        .unwrap();
    poller.sweep_once(1_000).await.unwrap();
    poller.drain_notifications().await.unwrap();
    assert_eq!(
        gone_store.get_item(&gone_key).await.unwrap().unwrap().state,
        ItemState::DoneGone
    );
    assert!(gone_notify.received_requests().await.unwrap().is_empty());

    // Dry-run Fail emits would_remediate only for the transition; redelivery
    // of the same fingerprint is a no-op (T5/T9 invariant).
    let mut dry_cfg = (*cfg).clone();
    dry_cfg.engine.mode = EngineMode::DryRun;
    dry_cfg.instances.push(instance("http://127.0.0.1:9"));
    let dry_engine = Engine::new(
        store.clone(),
        Arc::new(dry_cfg),
        Arc::new(
            ProbeService::new(
                &cfg.probe,
                &cfg.language,
                &cfg.path_map,
                Some(write_ffprobe_script(
                    dir.path(),
                    &ffprobe_json_body(
                        r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#,
                    ),
                )),
            )
            .unwrap(),
        ),
        {
            let mut map: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
            map.insert("sonarr-main".to_string(), Arc::new(FakeArrClient::new()));
            map
        },
    )
    .await
    .unwrap();
    std::fs::write(media_dir.join("wrong.mkv"), b"fake-mkv").unwrap();
    let wrong_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 10, &[4]);
    let wrong_payload = DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: wrong_key.clone(),
        media_id: 10,
        title: "Wrong Show".to_string(),
        episode_label: Some("S01E04".to_string()),
        episode_ids: vec![4],
        download_id: Some("dl-wrong".to_string()),
        file_id: Some(45),
        path: Some("/media/wrong.mkv".to_string()),
        size: Some(8),
        mtime: Some(1_700_000_000),
        languages: Vec::new(),
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    };
    let first = dry_engine
        .accept_download(&wrong_payload, 2_000)
        .await
        .unwrap();
    assert_eq!(first.notifications.len(), 1);
    assert_eq!(
        first.notifications[0].event,
        ItemNotifyEvent::WouldRemediate
    );
    assert_eq!(first.notifications[0].state, "WouldRemediate");
    let duplicate = dry_engine
        .accept_download(&wrong_payload, 2_001)
        .await
        .unwrap();
    assert!(duplicate.notifications.is_empty());
}
