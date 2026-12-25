mod common;

use common::{ffprobe_json_body, fixture_response, v3_stub, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::{ArrClient, HttpArrClient, LanguageRef, QueueItem};
use sonarri18n::config::{Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind};
use sonarri18n::engine::{
    queue_guard_hit, DownloadPayload, Engine, ItemNotifyEvent, NotifyTrigger, ProcessResult,
};
use sonarri18n::evidence::{ExpectedLanguages, ReasonCode, Verdict};
use sonarri18n::lang::{ChineseFamily, LanguageMap};
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{make_item_key, ActionOutcome, ItemRow, ItemState, RemediationStep, Store};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wiremock::{MockServer, ResponseTemplate};

const NOW: i64 = 1_700_000_000_000;
const API_KEY: &str = "secret";

const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;
const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;
const UND_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"und"}}]}"#;

fn base_config(mode: EngineMode) -> Config {
    let mut cfg = Config::default();
    cfg.engine.mode = mode;
    cfg.instances.push(InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    cfg
}

fn payload() -> DownloadPayload {
    DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[1]),
        media_id: 7,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids: vec![1],
        download_id: Some("dl-1".to_string()),
        file_id: Some(42),
        path: Some("/media/show.mkv".to_string()),
        size: Some(100),
        mtime: Some(1_700_000_000),
        languages: vec![],
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    }
}

struct Env {
    dir: tempfile::TempDir,
    media_dir: PathBuf,
    script_path: Option<PathBuf>,
    store: Arc<Store>,
    fake: Arc<FakeArrClient>,
    engine: Engine,
    db_path: PathBuf,
}

impl Env {
    async fn new(script_body: Option<&str>, tweak: impl FnOnce(&mut Config, &Path)) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        let mut cfg = base_config(EngineMode::DryRun);
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        tweak(&mut cfg, dir.path());

        let (ffprobe_path, script_path) = match script_body {
            Some(body) => {
                let path = write_ffprobe_script(dir.path(), body);
                (path.clone(), Some(path))
            }
            None => (dir.path().join("missing-ffprobe"), None),
        };
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(ffprobe_path))
                .unwrap(),
        );
        let db_path = dir.path().join("ledger.db");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let fake = Arc::new(FakeArrClient::new());
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert("sonarr-main".to_string(), fake.clone());
        let config = Arc::new(cfg);
        let engine = Engine::new(store.clone(), config.clone(), probe, clients)
            .await
            .unwrap();
        Env {
            dir,
            media_dir,
            script_path,
            store,
            fake,
            engine,
            db_path,
        }
    }

    fn set_ffprobe_body(&self, body: &str) {
        let path = self.script_path.as_ref().expect("script present");
        let _ = path;
        write_ffprobe_script(self.dir.path(), body);
    }

    async fn accept(&self, payload: &DownloadPayload, now_ms: i64) -> ProcessResult {
        self.engine.accept_download(payload, now_ms).await.unwrap()
    }

    async fn process(&self, item_key: &str, now_ms: i64) -> ProcessResult {
        self.engine.process_item(item_key, now_ms).await.unwrap()
    }

    async fn item(&self, item_key: &str) -> ItemRow {
        self.store.get_item(item_key).await.unwrap().unwrap()
    }
}

async fn test_pool(db_path: &Path) -> sqlx::SqlitePool {
    let url = format!("sqlite://{}", db_path.display());
    sqlx::SqlitePool::connect(&url).await.unwrap()
}

async fn notify_count(db_path: &Path, item_key: &str, state: &str, reason: &str) -> i64 {
    let pool = test_pool(db_path).await;
    sqlx::query_scalar("SELECT COUNT(*) FROM notify_log WHERE item_key=? AND state=? AND reason=?")
        .bind(item_key)
        .bind(state)
        .bind(reason)
        .fetch_one(&pool)
        .await
        .unwrap()
}

async fn notify_total(db_path: &Path) -> i64 {
    let pool = test_pool(db_path).await;
    sqlx::query_scalar("SELECT COUNT(*) FROM notify_log")
        .fetch_one(&pool)
        .await
        .unwrap()
}

async fn file_check_count(db_path: &Path, item_pk: i64) -> i64 {
    let pool = test_pool(db_path).await;
    sqlx::query_scalar("SELECT COUNT(*) FROM file_checks WHERE item_pk=?")
        .bind(item_pk)
        .fetch_one(&pool)
        .await
        .unwrap()
}

fn reason_text(reason: ReasonCode) -> String {
    serde_json::to_value(reason)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn dry_run_fail_zero_mutations_and_would_remediate() {
    let env = Env::new(Some(&ffprobe_json_body(JPN_AUDIO)), |_, _| {}).await;
    let p = payload();
    let result = env.accept(&p, NOW).await;

    assert_eq!(result.notifications.len(), 1);
    assert_eq!(
        result.notifications[0],
        NotifyTrigger {
            event: ItemNotifyEvent::WouldRemediate,
            item_key: p.item_key.clone(),
            state: "WouldRemediate".to_string(),
            reason: "mismatch".to_string(),
            actions: vec![],
        }
    );

    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.verdict, Some(Verdict::Fail));
    assert_eq!(row.reason, Some(ReasonCode::Mismatch));
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.lease_owner, None);
    assert_eq!(row.lease_expires_at, None);
    assert_eq!(row.next_action_at, None);
    assert_eq!(env.fake.mutating_call_count(), 0);
    assert_eq!(
        notify_count(&env.db_path, &p.item_key, "WouldRemediate", "mismatch").await,
        1
    );

    // A redelivered webhook for the same fingerprint is a no-op.
    let duplicate = env.accept(&p, NOW + 1_000).await;
    assert!(duplicate.notifications.is_empty());
    assert_eq!(
        notify_count(&env.db_path, &p.item_key, "WouldRemediate", "mismatch").await,
        1
    );
}

#[tokio::test]
async fn dry_run_fail_writes_intent_actions_and_makes_zero_mutating_calls() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();

    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/language", API_KEY)
        .respond_with(fixture_response("languages.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/qualityprofile", API_KEY)
        .respond_with(fixture_response("qualityprofile_map.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/customformat", API_KEY)
        .respond_with(fixture_response("customformats.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/queue", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;

    let mut cfg = base_config(EngineMode::DryRun);
    cfg.instances[0].base_url = server.uri();
    cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );
    cfg.remediation.mark_failed = true;
    cfg.remediation.delete_wrong_file = true;
    cfg.remediation.arr_search = true;
    cfg.remediation.hydra_fallback = true;
    cfg.hydra = Some(HydraConfig::default());

    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));
    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let http_client = HttpArrClient::new(
        &cfg.instances[0],
        API_KEY.to_string(),
        reqwest::Client::new(),
    );
    let client: Arc<dyn ArrClient> = Arc::new(http_client);
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), client);
    let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
        .await
        .unwrap();

    let p = payload();
    let result = engine.accept_download(&p, NOW).await.unwrap();
    assert_eq!(result.notifications.len(), 1);
    let trigger = &result.notifications[0];
    assert_eq!(trigger.event, ItemNotifyEvent::WouldRemediate);
    assert_eq!(trigger.state, "WouldRemediate");
    assert_eq!(trigger.reason, "mismatch");
    assert!(trigger.actions.is_empty());

    let row = store.get_item(&p.item_key).await.unwrap().unwrap();
    let actions = store.list_actions(row.pk).await.unwrap();
    let steps: Vec<&str> = actions.iter().map(|a| a.step.as_str()).collect();
    assert_eq!(
        steps,
        vec!["mark_failed", "delete_file", "arr_search", "hydra_push"]
    );
    for action in &actions {
        assert_eq!(action.outcome, ActionOutcome::Intent);
        assert!(!action.detail_json.is_empty());
    }
    assert!(actions[0].detail_json.contains("would_mark_failed"));
    assert!(actions[0].detail_json.contains("dl-1"));
    assert!(actions[1].detail_json.contains("42"));
    assert!(actions[2].detail_json.contains("1"));
    assert_eq!(
        actions[3].detail_json,
        r#"{"would_search_hydra":true,"dry_run":true}"#
    );

    let requests = server.received_requests().await.unwrap();
    assert!(!requests.is_empty(), "expected metadata GET reads");
    for request in &requests {
        assert_eq!(
            request.method.as_str(),
            "GET",
            "mutating request on {} {}",
            request.method,
            request.url.path()
        );
    }
}

#[tokio::test]
async fn unknown_terminal_und_only_makes_zero_mutating_calls_and_writes_no_actions() {
    let env = Env::new(Some(&ffprobe_json_body(UND_AUDIO)), |cfg, _| {
        cfg.engine.mode = EngineMode::Enforce
    })
    .await;
    let p = payload();
    let result = env.accept(&p, NOW).await;
    assert_eq!(result.notifications.len(), 1);
    assert_eq!(
        result.notifications[0],
        NotifyTrigger {
            event: ItemNotifyEvent::UnknownFinal,
            item_key: p.item_key.clone(),
            state: "DoneUnknown".to_string(),
            reason: "und_only".to_string(),
            actions: vec![],
        }
    );
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.reason, Some(ReasonCode::UndOnly));
    assert_eq!(row.probe_retries, 0);
    assert!(env.store.list_actions(row.pk).await.unwrap().is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);
    assert_eq!(
        notify_count(&env.db_path, &p.item_key, "DoneUnknown", "und_only").await,
        1
    );
}

#[tokio::test]
async fn unknown_intermediate_probe_timeout_makes_zero_mutating_calls_and_writes_no_actions() {
    let env = Env::new(Some("sleep 2\nexit 0"), |cfg, _| {
        cfg.engine.mode = EngineMode::Enforce;
        cfg.probe.timeout_secs = 1;
    })
    .await;
    let p = payload();
    let result = env.accept(&p, NOW).await;
    assert!(result.notifications.is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.probe_retries, 1);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.reason, Some(ReasonCode::ProbeTimeout));
    assert_eq!(row.lease_owner, None);
    assert_eq!(row.lease_expires_at, None);
    assert!(env.store.list_actions(row.pk).await.unwrap().is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);
    assert_eq!(notify_total(&env.db_path).await, 0);
}

async fn assert_increment_unknown(
    script: Option<&str>,
    tweak: impl FnOnce(&mut Config, &Path),
    mutate: impl FnOnce(&mut DownloadPayload),
    expected_reason: ReasonCode,
) {
    let env = Env::new(script, tweak).await;
    let mut p = payload();
    mutate(&mut p);
    let result = env.accept(&p, NOW).await;
    assert!(result.notifications.is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.probe_retries, 1);
    assert_eq!(row.reason, Some(expected_reason));
    assert!(env.store.list_actions(row.pk).await.unwrap().is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);
    assert_eq!(notify_total(&env.db_path).await, 0);
}

async fn assert_immediate_unknown(
    script: Option<&str>,
    tweak: impl FnOnce(&mut Config, &Path),
    mutate: impl FnOnce(&mut DownloadPayload),
    expected_reason: ReasonCode,
) {
    let env = Env::new(script, tweak).await;
    let mut p = payload();
    mutate(&mut p);
    let result = env.accept(&p, NOW).await;
    let expected = reason_text(expected_reason);
    assert_eq!(result.notifications.len(), 1, "reason {expected}");
    let trigger = &result.notifications[0];
    assert_eq!(trigger.event, ItemNotifyEvent::UnknownFinal);
    assert_eq!(trigger.state, "DoneUnknown");
    assert_eq!(trigger.reason, expected);
    assert!(trigger.actions.is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.reason, Some(expected_reason));
    assert_eq!(row.probe_retries, 0);
    assert!(env.store.list_actions(row.pk).await.unwrap().is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);
    assert_eq!(
        notify_count(&env.db_path, &p.item_key, "DoneUnknown", &expected).await,
        1
    );
}

#[tokio::test]
async fn unknown_reason_counters_and_immediate_exits() {
    let enforce = |cfg: &mut Config, _: &Path| cfg.engine.mode = EngineMode::Enforce;

    assert_increment_unknown(Some("exit 1"), enforce, |_| {}, ReasonCode::ProbeFailed).await;
    assert_increment_unknown(
        Some(&ffprobe_json_body(JPN_AUDIO)),
        enforce,
        |p| p.path = Some("/media/show.mkv.part".to_string()),
        ReasonCode::DownloadInProgress,
    )
    .await;
    assert_increment_unknown(
        Some(&ffprobe_json_body(JPN_AUDIO)),
        enforce,
        |p| p.path = Some("/unmapped/show.mkv".to_string()),
        ReasonCode::PathUnreachable,
    )
    .await;
    assert_increment_unknown(
        Some("sleep 2\nexit 0"),
        |cfg, _| {
            cfg.engine.mode = EngineMode::Enforce;
            cfg.probe.timeout_secs = 1;
        },
        |_| {},
        ReasonCode::ProbeTimeout,
    )
    .await;

    // probe_failed reaches unknown_retries=3: items.reason stays probe_failed,
    // notify reason is probe_retry_exhausted.
    let env = Env::new(Some("exit 1"), |cfg, _| {
        cfg.engine.mode = EngineMode::Enforce
    })
    .await;
    let p = payload();
    let first = env.accept(&p, NOW).await;
    assert!(first.notifications.is_empty());
    assert_eq!(env.item(&p.item_key).await.probe_retries, 1);
    let second = env.process(&p.item_key, NOW + 300_000).await;
    assert!(second.notifications.is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.probe_retries, 2);
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.next_action_at, Some(NOW + 600_000));
    let third = env.process(&p.item_key, NOW + 600_000).await;
    assert_eq!(third.notifications.len(), 1);
    assert_eq!(
        third.notifications[0],
        NotifyTrigger {
            event: ItemNotifyEvent::UnknownFinal,
            item_key: p.item_key.clone(),
            state: "DoneUnknown".to_string(),
            reason: "probe_retry_exhausted".to_string(),
            actions: vec![],
        }
    );
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.reason, Some(ReasonCode::ProbeFailed));
    assert_eq!(row.probe_retries, 3);
    assert_eq!(
        notify_count(
            &env.db_path,
            &p.item_key,
            "DoneUnknown",
            "probe_retry_exhausted"
        )
        .await,
        1
    );
    assert!(env.store.list_actions(row.pk).await.unwrap().is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);

    assert_immediate_unknown(
        Some(&ffprobe_json_body(JPN_AUDIO)),
        |cfg, _| {
            cfg.engine.mode = EngineMode::Enforce;
            cfg.probe.enabled = false;
        },
        |_| {},
        ReasonCode::ProbeDisabled,
    )
    .await;
    assert_immediate_unknown(
        Some(&ffprobe_json_body(JPN_AUDIO)),
        |cfg, _| {
            cfg.engine.mode = EngineMode::Enforce;
            cfg.probe.enabled = false;
            cfg.probe.allow_mediainfo_fallback = false;
        },
        |_| {},
        ReasonCode::MediainfoDisabled,
    )
    .await;
    assert_immediate_unknown(None, enforce, |_| {}, ReasonCode::ProbeUnavailable).await;
    assert_immediate_unknown(
        Some(&ffprobe_json_body(JPN_AUDIO)),
        enforce,
        |p| p.path = Some("/media/show.xyz".to_string()),
        ReasonCode::UnsupportedExtension,
    )
    .await;
    assert_immediate_unknown(
        Some(&ffprobe_json_body(UND_AUDIO)),
        enforce,
        |_| {},
        ReasonCode::UndOnly,
    )
    .await;
    assert_immediate_unknown(
        Some(&ffprobe_json_body(JPN_AUDIO)),
        |cfg, _| {
            cfg.engine.mode = EngineMode::Enforce;
            cfg.language.default_languages.clear();
        },
        |_| {},
        ReasonCode::NoExpectedLanguage,
    )
    .await;
}

#[tokio::test]
async fn duplicate_webhook_mid_remediation_is_noop() {
    let env = Env::new(Some("exit 1"), |cfg, _| {
        cfg.engine.mode = EngineMode::Enforce
    })
    .await;
    let p = payload();
    let first = env.accept(&p, NOW).await;
    assert!(first.notifications.is_empty());
    let waiting = env.item(&p.item_key).await;
    assert_eq!(waiting.state, ItemState::WaitingAction);
    assert_eq!(waiting.probe_retries, 1);
    assert_eq!(waiting.next_action_at, Some(NOW + 300_000));

    let duplicate = env.accept(&p, NOW + 1_000).await;
    assert!(duplicate.notifications.is_empty());
    let after_waiting = env.item(&p.item_key).await;
    assert_eq!(after_waiting.state, ItemState::WaitingAction);
    assert_eq!(after_waiting.probe_retries, 1);
    assert_eq!(after_waiting.next_action_at, waiting.next_action_at);
    assert_eq!(after_waiting.current_step, waiting.current_step);
    assert_eq!(after_waiting.remediation_attempts, 0);
    assert!(env
        .store
        .list_actions(after_waiting.pk)
        .await
        .unwrap()
        .is_empty());

    let mut in_progress = after_waiting.clone();
    in_progress.state = ItemState::InProgress;
    in_progress.lease_owner = Some("other-worker".to_string());
    in_progress.lease_expires_at = Some(NOW + 120_000);
    in_progress.current_step = Some(RemediationStep::ArrSearch);
    in_progress.next_action_at = Some(NOW + 9_999);
    env.store
        .save_item(&in_progress, NOW + 2_000)
        .await
        .unwrap();

    let duplicate = env.accept(&p, NOW + 2_500).await;
    assert!(duplicate.notifications.is_empty());
    let after_in_progress = env.item(&p.item_key).await;
    assert_eq!(after_in_progress.state, ItemState::InProgress);
    assert_eq!(
        after_in_progress.current_step,
        Some(RemediationStep::ArrSearch)
    );
    assert_eq!(after_in_progress.next_action_at, Some(NOW + 9_999));
    assert_eq!(after_in_progress.remediation_attempts, 0);
    assert_eq!(
        after_in_progress.lease_owner.as_deref(),
        Some("other-worker")
    );
    assert!(env
        .store
        .list_actions(after_in_progress.pk)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);
}

#[test]
fn queue_guard_uses_whole_title_tokens_and_languages() {
    let expected = |codes: &[&str]| ExpectedLanguages {
        codes: codes
            .iter()
            .map(|c| (*c).to_string())
            .collect::<BTreeSet<_>>(),
    };
    let map = sonarri18n::lang::language_map_from_entries(
        &[
            (1, "English".to_string()),
            (2, "French".to_string()),
            (5, "Mandarin".to_string()),
        ],
        ChineseFamily::Macrolanguage,
    );
    let item = |download_id: Option<&str>, title: &str, languages: Vec<LanguageRef>| QueueItem {
        id: 1,
        download_id: download_id.map(str::to_string),
        title: title.to_string(),
        status: None,
        languages,
        ..QueueItem::default()
    };

    // Exclude the failed item's own download id.
    let items = vec![item(
        Some("dl-1"),
        "Show.English.1080p",
        vec![LanguageRef::Name("English".into())],
    )];
    assert!(!queue_guard_hit(
        &items,
        Some("dl-1"),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        Some(&map)
    ));

    // Whole title scan with no anchor: token before the year still counts.
    let items = vec![item(
        Some("other"),
        "The.English.Patient.1998.1080p",
        vec![],
    )];
    assert!(queue_guard_hit(
        &items,
        Some("dl-1"),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        Some(&map)
    ));

    // Whole-segment only; WEB-DL yields no token.
    for title in [
        "Movie.2020.1080p.WEB-DL.x265",
        "ENGINE.2020.1080p",
        "Subs.Dubbed.2020",
    ] {
        let items = vec![item(Some("other"), title, vec![])];
        assert!(
            !queue_guard_hit(
                &items,
                Some("dl-1"),
                &expected(&["en"]),
                ChineseFamily::Macrolanguage,
                Some(&map)
            ),
            "unexpected token in {title}"
        );
    }

    // Queue languages: strings, {id,name}, bare ids, and Mandarin via map.
    assert!(queue_guard_hit(
        &[item(
            None,
            "Show.2020",
            vec![LanguageRef::Name("French".into())]
        )],
        None,
        &expected(&["fr"]),
        ChineseFamily::Macrolanguage,
        Some(&map)
    ));
    assert!(queue_guard_hit(
        &[item(
            None,
            "Show.2020",
            vec![LanguageRef::Object {
                id: Some(2),
                name: None
            }]
        )],
        None,
        &expected(&["fr"]),
        ChineseFamily::Macrolanguage,
        Some(&map)
    ));
    assert!(queue_guard_hit(
        &[item(None, "Show.2020", vec![LanguageRef::Id(5)])],
        None,
        &expected(&["zh"]),
        ChineseFamily::Macrolanguage,
        Some(&map)
    ));

    // No intersection => no hit.
    let items = vec![item(
        Some("other"),
        "Show.French.2020",
        vec![LanguageRef::Name("French".into())],
    )];
    assert!(!queue_guard_hit(
        &items,
        Some("dl-1"),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        Some(&map)
    ));
    let empty: Option<&LanguageMap> = None;
    assert!(queue_guard_hit(
        &[item(
            None,
            "Show.FRENCH.2020",
            vec![LanguageRef::Name("French".into())]
        )],
        None,
        &expected(&["fr"]),
        ChineseFamily::Macrolanguage,
        empty
    ));
}

#[tokio::test]
async fn would_remediate_revives_on_new_fingerprint() {
    let env = Env::new(Some(&ffprobe_json_body(JPN_AUDIO)), |_, _| {}).await;
    let p1 = payload();
    let first = env.accept(&p1, NOW).await;
    assert_eq!(first.notifications.len(), 1);
    let mut row = env.item(&p1.item_key).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    row.remediation_attempts = 2;
    row.probe_retries = 2;
    row.guard_stops = 1;
    env.store.save_item(&row, NOW + 10).await.unwrap();

    std::fs::write(env.media_dir.join("show2.mkv"), b"replacement-mkv").unwrap();
    env.set_ffprobe_body(&ffprobe_json_body(ENG_AUDIO));
    let mut p2 = payload();
    p2.file_id = Some(43);
    p2.download_id = Some("dl-2".to_string());
    p2.path = Some("/media/show2.mkv".to_string());
    p2.size = Some(200);
    p2.mtime = Some(1_700_000_100);

    let second = env.accept(&p2, NOW + 1_000).await;
    assert!(second.notifications.is_empty());
    let revived = env.item(&p2.item_key).await;
    assert_eq!(revived.state, ItemState::DonePass);
    assert_eq!(revived.verdict, Some(Verdict::Pass));
    assert_eq!(revived.remediation_attempts, 2);
    assert_eq!(revived.probe_retries, 0);
    assert_eq!(revived.guard_stops, 0);
    assert_eq!(revived.file_id, Some(43));
    assert_eq!(revived.path.as_deref(), Some("/media/show2.mkv"));
    assert_eq!(
        file_check_count(&env.db_path, revived.pk).await,
        2,
        "new file identity records a new file_checks row"
    );
    assert_eq!(env.fake.mutating_call_count(), 0);
}

#[tokio::test]
async fn manual_import_is_skipped_manual_log_only() {
    let env = Env::new(Some(&ffprobe_json_body(JPN_AUDIO)), |_, _| {}).await;
    let mut p = payload();
    p.download_id = None;
    let result = env.accept(&p, NOW).await;
    assert!(result.notifications.is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneManual);
    assert_eq!(row.verdict, Some(Verdict::SkippedManual));
    assert_eq!(row.reason, Some(ReasonCode::ManualImport));
    assert_eq!(row.probe_retries, 0);
    assert!(env.store.list_actions(row.pk).await.unwrap().is_empty());
    assert_eq!(env.fake.mutating_call_count(), 0);
    assert_eq!(notify_total(&env.db_path).await, 0);
    assert_eq!(file_check_count(&env.db_path, row.pk).await, 1);
}
