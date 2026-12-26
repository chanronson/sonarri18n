mod common;

use common::{ffprobe_json_body, write_ffprobe_script, FakeArrClient};
use sonarri18n::arr::{ArrClient, LanguageRef};
use sonarri18n::config::{Config, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine};
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::library::LibraryQueueOutcome;
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{
    arr_fingerprint, make_item_key, ItemSeed, ItemState, RemediationStep, Store,
};
use std::collections::HashMap;
use std::sync::Arc;

const NOW: i64 = 1_700_000_000_000;
const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;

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

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    engine: Engine,
    fake: Arc<FakeArrClient>,
}

impl Env {
    async fn new(script_body: Option<&str>) -> Env {
        Self::new_with(script_body, |_| {}).await
    }

    async fn new_with(script_body: Option<&str>, tweak: impl FnOnce(&mut Config)) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        let mut cfg = Config::default();
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        cfg.instances.push(instance());
        tweak(&mut cfg);
        let ffprobe = match script_body {
            Some(body) => write_ffprobe_script(dir.path(), &ffprobe_json_body(body)),
            None => dir.path().join("missing-ffprobe"),
        };
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(ffprobe)).unwrap(),
        );
        let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
        let fake = Arc::new(FakeArrClient::new());
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert("sonarr-main".to_string(), fake.clone());
        let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
            .await
            .unwrap();
        Env {
            _dir: dir,
            store,
            engine,
            fake,
        }
    }
}

fn payload_for(
    media_id: i64,
    episode_ids: &[i64],
    file_id: i64,
    path: &str,
    size: i64,
    mtime: i64,
) -> DownloadPayload {
    DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, media_id, episode_ids),
        media_id,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01E02".to_string()),
        episode_ids: episode_ids.to_vec(),
        download_id: None,
        file_id: Some(file_id),
        path: Some(path.to_string()),
        size: Some(size),
        mtime: Some(mtime),
        languages: vec![],
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    }
}

fn payload(path: &str) -> DownloadPayload {
    payload_for(7, &[3, 4], 42, path, 100, 1_700_000_000)
}

fn fingerprint(path: &str, size: i64, mtime: i64) -> String {
    arr_fingerprint(
        "sonarr-main",
        InstanceKind::Sonarr,
        42,
        path,
        Some(size),
        Some(mtime),
    )
}

fn seed(
    media_id: i64,
    episode_ids: &[i64],
    path: &str,
    fingerprint: &str,
    state: ItemState,
) -> ItemSeed {
    ItemSeed {
        item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, media_id, episode_ids),
        instance: "sonarr-main".to_string(),
        kind: InstanceKind::Sonarr,
        media_id,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01E02".to_string()),
        episode_ids_json: serde_json::to_string(episode_ids).unwrap(),
        file_id: Some(42),
        download_id: Some("dl-old".to_string()),
        history_id: Some(7),
        path: Some(path.to_string()),
        size: Some(100),
        mtime_ns: Some(1_700_000_000),
        inode: None,
        ctime_ns: None,
        file_fingerprint: Some(fingerprint.to_string()),
        expected_json: r#"["en"]"#.to_string(),
        check_mode: CheckMode::Any,
        verdict: Some(Verdict::SkippedManual),
        reason: Some(ReasonCode::ManualImport),
        evidence_source: Some(EvidenceSource::None),
        corroboration_json: None,
        state,
        next_action_at: Some(NOW + 5_000),
        annotation: None,
        cache_incomplete: false,
    }
}

#[tokio::test]
async fn queue_creates_pending_library_row_with_annotation_and_expected_languages() {
    let env = Env::new(None).await;
    let payload = payload("/library/show.mkv");
    let outcome = env.engine.queue_library_file(&payload, NOW).await.unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Created);

    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.annotation.as_deref(), Some("library_scan"));
    assert_eq!(row.expected_json, r#"["en"]"#);
    assert_eq!(row.file_id, Some(42));
    assert_eq!(row.path.as_deref(), Some("/library/show.mkv"));
    assert_eq!(row.size, Some(100));
    assert_eq!(row.download_id, None);
    assert_eq!(row.history_id, None);
    assert_eq!(row.episode_ids_json, "[3,4]");
    assert_eq!(row.title, "Test Show");
    assert_eq!(row.episode_label.as_deref(), Some("S01E01E02"));
}

#[tokio::test]
async fn queued_library_row_probes_without_download_id() {
    let env = Env::new(Some(ENG_AUDIO)).await;
    let payload = payload("/media/show.mkv");
    let outcome = env.engine.queue_library_file(&payload, NOW).await.unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Created);

    env.engine
        .process_item(&payload.item_key, NOW)
        .await
        .unwrap();
    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::DonePass);
    assert_eq!(row.verdict, Some(Verdict::Pass));
    assert_ne!(row.state, ItemState::DoneManual);
    assert_eq!(env.fake.mutating_call_count(), 0);
}

#[tokio::test]
async fn queue_preserves_links_and_attempts_when_reviving_done_manual() {
    let env = Env::new(None).await;
    let path = "/library/show.mkv";
    let fp = fingerprint(path, 100, 1_700_000_000);
    let seed = seed(7, &[3, 4], path, &fp, ItemState::DoneManual);
    let mut row = env.store.upsert_item(&seed, NOW).await.unwrap();
    row.remediation_attempts = 2;
    row.probe_retries = 3;
    row.guard_stops = 1;
    row.current_step = Some(RemediationStep::MarkFailed);
    env.store.save_item(&row, NOW).await.unwrap();

    let payload = payload(path);
    let outcome = env.engine.queue_library_file(&payload, NOW).await.unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Revived);

    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.download_id.as_deref(), Some("dl-old"));
    assert_eq!(row.history_id, Some(7));
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.verdict, None);
    assert_eq!(row.reason, None);
    assert_eq!(row.evidence_source, None);
    assert_eq!(row.corroboration_json, None);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, None);
    assert_eq!(row.annotation, None);
}

#[tokio::test]
async fn queue_keeps_done_pass_same_fingerprint_and_pending_rows() {
    let env = Env::new(None).await;
    let path = "/library/show.mkv";
    let fp = fingerprint(path, 100, 1_700_000_000);
    env.store
        .upsert_item(&seed(7, &[3, 4], path, &fp, ItemState::DonePass), NOW)
        .await
        .unwrap();

    let outcome = env
        .engine
        .queue_library_file(&payload(path), NOW)
        .await
        .unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Unchanged);
    let row = env
        .store
        .get_item(&payload(path).item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::DonePass);

    let other_path = "/library/other.mkv";
    let other_fp = arr_fingerprint(
        "sonarr-main",
        InstanceKind::Sonarr,
        43,
        other_path,
        Some(100),
        Some(1_700_000_000),
    );
    let mut other_seed = seed(8, &[5], other_path, &other_fp, ItemState::Pending);
    other_seed.item_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 8, &[5]);
    other_seed.media_id = 8;
    other_seed.file_id = Some(43);
    other_seed.episode_ids_json = "[5]".to_string();
    env.store.upsert_item(&other_seed, NOW).await.unwrap();

    let mut other_payload = payload_for(8, &[5], 43, other_path, 100, 1_700_000_000);
    other_payload.item_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 8, &[5]);
    let outcome = env
        .engine
        .queue_library_file(&other_payload, NOW)
        .await
        .unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Unchanged);
    let row = env
        .store
        .get_item(&other_payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::Pending);
}

#[tokio::test]
async fn queue_revives_changed_fingerprint_and_resets_guard_stops() {
    let env = Env::new(None).await;
    let path = "/library/show.mkv";
    let old_fp = fingerprint(path, 999, 1_699_999_999);
    let seed = seed(7, &[3, 4], path, &old_fp, ItemState::DonePass);
    let mut row = env.store.upsert_item(&seed, NOW).await.unwrap();
    row.remediation_attempts = 2;
    row.guard_stops = 2;
    row.annotation = Some("note".to_string());
    env.store.save_item(&row, NOW).await.unwrap();

    let payload = payload(path);
    let outcome = env.engine.queue_library_file(&payload, NOW).await.unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Revived);

    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.guard_stops, 0);
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.download_id.as_deref(), Some("dl-old"));
    assert_eq!(row.history_id, Some(7));
    assert_eq!(row.annotation.as_deref(), Some("note"));
    assert_eq!(
        row.file_fingerprint.as_deref(),
        Some(fingerprint(path, 100, 1_700_000_000).as_str())
    );
}

#[tokio::test]
async fn queue_leaves_busy_in_progress_and_waiting_rows() {
    let env = Env::new(None).await;
    let cases = [
        (
            "/library/busy.mkv",
            ItemState::InProgress,
            Some(NOW + 60_000),
        ),
        (
            "/library/expired.mkv",
            ItemState::InProgress,
            Some(NOW - 1_000),
        ),
        ("/library/waiting.mkv", ItemState::WaitingAction, None),
    ];
    for (index, (path, state, lease_expires_at)) in cases.iter().enumerate() {
        let media_id = 100 + index as i64;
        let file_id = 200 + index as i64;
        let fp = arr_fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            file_id,
            path,
            Some(100),
            Some(1_700_000_000),
        );
        let mut seed = seed(media_id, &[7], path, &fp, *state);
        seed.media_id = media_id;
        seed.file_id = Some(file_id);
        seed.episode_ids_json = "[7]".to_string();
        let mut row = env.store.upsert_item(&seed, NOW).await.unwrap();
        row.lease_owner = Some("other-worker".to_string());
        row.lease_expires_at = *lease_expires_at;
        env.store.save_item(&row, NOW).await.unwrap();

        let payload = payload_for(media_id, &[7], file_id, path, 100, 1_700_000_000);
        let outcome = env.engine.queue_library_file(&payload, NOW).await.unwrap();
        assert_eq!(outcome, LibraryQueueOutcome::Unchanged, "{path}");
        let row = env
            .store
            .get_item(&payload.item_key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, *state, "{path}");
        assert_eq!(row.lease_owner.as_deref(), Some("other-worker"), "{path}");
        assert_eq!(row.lease_expires_at, *lease_expires_at, "{path}");
    }
}

#[tokio::test]
async fn queue_rechecks_busy_state_at_write_time() {
    let env = Env::new(None).await;
    let path = "/library/show.mkv";
    let fp = fingerprint(path, 100, 1_700_000_000);
    let seed = seed(7, &[3, 4], path, &fp, ItemState::DoneManual);
    let original = env.store.upsert_item(&seed, NOW).await.unwrap();
    assert!(env
        .store
        .claim_item(&original.item_key, "other-worker", NOW + 1, 120)
        .await
        .unwrap());

    let mut candidate = original.clone();
    candidate.state = ItemState::Pending;
    candidate.annotation = Some("library_scan".to_string());
    let applied = env
        .store
        .update_item_if_not_busy(&candidate, original.updated_at, NOW + 2)
        .await
        .unwrap();
    assert!(!applied);

    let row = env
        .store
        .get_item(&original.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::InProgress);
    assert_eq!(row.lease_owner.as_deref(), Some("other-worker"));
    assert_eq!(row.annotation, None);
}

#[tokio::test]
async fn queue_with_download_id_keeps_existing_annotation() {
    let env = Env::new(None).await;
    let path = "/library/show.mkv";
    let fp = fingerprint(path, 100, 1_700_000_000);
    let seed = seed(7, &[3, 4], path, &fp, ItemState::DoneManual);
    let mut row = env.store.upsert_item(&seed, NOW).await.unwrap();
    row.annotation = Some("keep-me".to_string());
    env.store.save_item(&row, NOW).await.unwrap();

    let outcome = env
        .engine
        .queue_library_file(&payload(path), NOW)
        .await
        .unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Revived);
    let row = env
        .store
        .get_item(&payload(path).item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.download_id.as_deref(), Some("dl-old"));
    assert_eq!(row.annotation.as_deref(), Some("keep-me"));
}

#[tokio::test]
async fn queue_new_item_with_download_id_keeps_annotation() {
    let env = Env::new(None).await;
    let mut payload = payload("/library/show.mkv");
    payload.download_id = Some("dl-new".to_string());
    let outcome = env.engine.queue_library_file(&payload, NOW).await.unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Created);
    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.download_id.as_deref(), Some("dl-new"));
    assert_eq!(row.annotation, None);
}

#[tokio::test]
async fn queue_refreshes_pending_library_scan_expected_languages() {
    let env = Env::new_with(None, |cfg| {
        cfg.language.use_original_language_fallback = true;
    })
    .await;
    let path = "/library/show.mkv";
    let fp = fingerprint(path, 100, 1_700_000_000);
    let mut seed = seed(7, &[3, 4], path, &fp, ItemState::Pending);
    seed.annotation = Some("library_scan".to_string());
    seed.download_id = None;
    seed.history_id = None;
    seed.verdict = None;
    seed.reason = None;
    seed.evidence_source = None;
    seed.next_action_at = None;
    let mut row = env.store.upsert_item(&seed, NOW).await.unwrap();
    row.probe_retries = 2;
    row.next_action_at = Some(NOW + 5_000);
    env.store.save_item(&row, NOW).await.unwrap();

    let mut payload = payload(path);
    payload.original_language = Some(LanguageRef::Name("Japanese".to_string()));
    let outcome = env
        .engine
        .queue_library_file(&payload, NOW + 1)
        .await
        .unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Unchanged);

    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.expected_json, r#"["ja"]"#);
    assert_eq!(row.check_mode, CheckMode::Any);
    assert_eq!(row.probe_retries, 2);
    assert_eq!(row.next_action_at, Some(NOW + 5_000));
    assert_eq!(row.annotation.as_deref(), Some("library_scan"));
    assert_eq!(row.updated_at, NOW + 1);
}

#[tokio::test]
async fn queue_does_not_refresh_pending_non_library_rows() {
    let env = Env::new_with(None, |cfg| {
        cfg.language.use_original_language_fallback = true;
    })
    .await;
    let path = "/library/show.mkv";
    let fp = fingerprint(path, 100, 1_700_000_000);
    let mut seed = seed(7, &[3, 4], path, &fp, ItemState::Pending);
    seed.annotation = None;
    seed.verdict = None;
    seed.reason = None;
    seed.evidence_source = None;
    seed.next_action_at = None;
    env.store.upsert_item(&seed, NOW).await.unwrap();

    let mut payload = payload(path);
    payload.original_language = Some(LanguageRef::Name("Japanese".to_string()));
    let outcome = env
        .engine
        .queue_library_file(&payload, NOW + 1)
        .await
        .unwrap();
    assert_eq!(outcome, LibraryQueueOutcome::Unchanged);
    let row = env
        .store
        .get_item(&payload.item_key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.expected_json, r#"["en"]"#);
    assert_eq!(row.updated_at, NOW);
}
