//! T13: disabled-step combination matrix (§10.2.1), round caps, and
//! queue-guard checkpoints (a)/(b)/(c) (§9.4, §9.5.1).

mod common;

use async_trait::async_trait;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandState, CommandStatus,
    CustomFormat, DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine, ItemNotifyEvent};
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{
    make_item_key, ActionOutcome, ItemRow, ItemState, RecheckNextStep, RemediationStep, Store,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_700_000_000_000;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;

#[derive(Default)]
struct ArrState {
    queue: Vec<QueueItem>,
    queue_error: Option<ArrError>,
    episodes: HashMap<i64, Vec<Episode>>,
    episode_files: HashMap<i64, EpisodeFile>,
    history: HistoryPage,
    mutating_log: Vec<String>,
}

struct ScriptedArr {
    state: Mutex<ArrState>,
}

impl ScriptedArr {
    fn new() -> Self {
        ScriptedArr {
            state: Mutex::new(ArrState {
                history: serde_json::from_str(
                    r#"{"page":1,"pageSize":100,"totalRecords":1,"records":[{"id":302,"downloadId":"dl-1","date":"2026-12-22T03:00:00Z","eventType":"download","sourceTitle":"Test.Show.S01E01.New.1080p"}]}"#,
                )
                .unwrap(),
                ..ArrState::default()
            }),
        }
    }

    fn mutate(&self, name: &str) {
        self.state
            .lock()
            .unwrap()
            .mutating_log
            .push(name.to_string());
    }

    fn mutating_calls(&self) -> Vec<String> {
        self.state.lock().unwrap().mutating_log.clone()
    }

    fn clear_mutating(&self) {
        self.state.lock().unwrap().mutating_log.clear();
    }

    fn install_stored_file(&self) {
        let mut state = self.state.lock().unwrap();
        state.episodes.insert(
            7,
            vec![Episode {
                id: 7,
                series_id: Some(7),
                episode_file_id: Some(42),
                has_file: true,
                ..Episode::default()
            }],
        );
        state.episode_files.insert(
            42,
            EpisodeFile {
                id: 42,
                path: "/media/show.mkv".to_string(),
                size: Some(8),
                mtime: Some(1_700_000_000),
                ..EpisodeFile::default()
            },
        );
    }
}

#[async_trait]
impl ArrClient for ScriptedArr {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }
    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }
    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        Ok(Vec::new())
    }
    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(Vec::new())
    }
    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }
    async fn series(&self, _id: i64) -> Result<Series, ArrError> {
        Ok(Series::default())
    }
    async fn movie(&self, _id: i64) -> Result<Movie, ArrError> {
        Ok(Movie::default())
    }
    async fn episode(&self, _id: i64) -> Result<Episode, ArrError> {
        Ok(Episode::default())
    }
    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .episodes
            .get(&series_id)
            .cloned()
            .unwrap_or_default())
    }
    async fn episode_file(&self, file_id: i64) -> Result<EpisodeFile, ArrError> {
        self.state
            .lock()
            .unwrap()
            .episode_files
            .get(&file_id)
            .cloned()
            .ok_or_else(|| ArrError::new(ArrErrorKind::NotFound, Some(404), "episode file gone"))
    }
    async fn movie_file(&self, _file_id: i64) -> Result<MovieFile, ArrError> {
        Err(ArrError::new(ArrErrorKind::NotFound, Some(404), "no movie"))
    }
    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(self.state.lock().unwrap().history.clone())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.queue_error {
            return Err(error.clone());
        }
        Ok(state.queue.clone())
    }
    async fn mark_failed(&self, _history_id: i64) -> Result<(), ArrError> {
        self.mutate("mark_failed");
        Ok(())
    }
    async fn delete_file(
        &self,
        _kind: InstanceKind,
        _file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        self.mutate("delete_file");
        Ok(DeleteOutcome::Deleted)
    }
    async fn search_episodes(&self, _episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.mutate("search_episodes");
        Ok(SearchCommand {
            id: 901,
            name: "EpisodeSearch".to_string(),
            status: None,
        })
    }
    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.mutate("search_movies");
        Ok(SearchCommand {
            id: 902,
            name: "MoviesSearch".to_string(),
            status: None,
        })
    }
    async fn command_status(&self, command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus {
            id: command_id,
            name: "search".to_string(),
            status: CommandState::Completed,
            result: None,
        })
    }
    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        self.mutate("release_push");
        Ok(())
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    arr: Arc<ScriptedArr>,
    engine: Engine,
    db_path: PathBuf,
}

impl Rig {
    async fn new(tweak: impl FnOnce(&mut Config)) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        let mut cfg = Config::default();
        cfg.engine.mode = EngineMode::Enforce;
        cfg.engine.command_poll_interval_secs = 0;
        cfg.engine.command_poll_max_attempts = 2;
        cfg.remediation.hydra_fallback = false;
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        cfg.instances.push(InstanceConfig {
            kind: InstanceKind::Sonarr,
            name: "sonarr-main".to_string(),
            base_url: "http://127.0.0.1:9".to_string(),
            url_base: String::new(),
            api_key_env: "SONARR_API_KEY".to_string(),
            default_languages: None,
            check_mode: None,
        });
        tweak(&mut cfg);
        let script =
            common::write_ffprobe_script(dir.path(), &common::ffprobe_json_body(JPN_AUDIO));
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
        );
        let db_path = dir.path().join("ledger.db");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let arr = Arc::new(ScriptedArr::new());
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert("sonarr-main".to_string(), arr.clone());
        let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
            .await
            .unwrap();
        Rig {
            _dir: dir,
            store,
            arr,
            engine,
            db_path,
        }
    }

    fn payload(&self) -> DownloadPayload {
        DownloadPayload {
            kind: InstanceKind::Sonarr,
            instance: "sonarr-main".to_string(),
            item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[7]),
            media_id: 7,
            title: "Test Show".to_string(),
            episode_label: Some("S01E01".to_string()),
            episode_ids: vec![7],
            download_id: Some("dl-1".to_string()),
            file_id: Some(42),
            path: Some("/media/show.mkv".to_string()),
            size: Some(8),
            mtime: Some(1_700_000_000),
            languages: vec![],
            media_info: None,
            quality_profile_id: None,
            original_language: None,
        }
    }

    async fn accept(&self) -> sonarri18n::engine::ProcessResult {
        self.engine
            .accept_download(&self.payload(), NOW)
            .await
            .unwrap()
    }

    async fn process(&self, key: &str, now_ms: i64) -> sonarri18n::engine::ProcessResult {
        self.engine.process_item(key, now_ms).await.unwrap()
    }

    async fn item(&self, key: &str) -> ItemRow {
        self.store.get_item(key).await.unwrap().unwrap()
    }

    async fn set_item(&self, row: &ItemRow) {
        self.store.save_item(row, NOW).await.unwrap();
    }

    async fn due_now(&self, key: &str) {
        let mut row = self.item(key).await;
        row.next_action_at = Some(NOW);
        row.lease_owner = None;
        row.lease_expires_at = None;
        self.set_item(&row).await;
    }

    async fn actions(&self, key: &str) -> Vec<sonarri18n::store::ActionRow> {
        let row = self.item(key).await;
        self.store.list_actions(row.pk).await.unwrap()
    }

    async fn check_count(&self, key: &str) -> i64 {
        let row = self.item(key).await;
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", self.db_path.display()))
            .await
            .unwrap();
        sqlx::query_scalar("SELECT COUNT(*) FROM file_checks WHERE item_pk=?")
            .bind(row.pk)
            .fetch_one(&pool)
            .await
            .unwrap()
    }

    async fn notify_count(&self, item_key: &str, state: &str, reason: &str) -> i64 {
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", self.db_path.display()))
            .await
            .unwrap();
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM notify_log WHERE item_key=? AND state=? AND reason=?",
        )
        .bind(item_key)
        .bind(state)
        .bind(reason)
        .fetch_one(&pool)
        .await
        .unwrap()
    }
}

fn english_queue_item(download_id: &str) -> QueueItem {
    QueueItem {
        id: 99,
        download_id: Some(download_id.to_string()),
        title: "English.HDTV.x264".to_string(),
        languages: vec![],
        status: None,
        ..QueueItem::default()
    }
}

async fn matrix_rig(m: bool, d: bool, s: bool, tweak: impl FnOnce(&mut Config)) -> Rig {
    Rig::new(|cfg| {
        cfg.remediation.mark_failed = m;
        cfg.remediation.delete_wrong_file = d;
        cfg.remediation.arr_search = s;
        tweak(cfg);
    })
    .await
}

#[tokio::test]
async fn disabled_matrix_mark_delete_search_and_round_caps() {
    // All 8 M/D/S combinations with H off (§10.2.1 rows 2,4,6,8,10,12,14,16).
    type MatrixCase = (
        bool,
        bool,
        bool,
        &'static [&'static str],
        Option<RecheckNextStep>,
        i64,
    );
    let cases: [MatrixCase; 8] = [
        (
            true,
            true,
            true,
            &["mark_failed", "delete_file"],
            Some(RecheckNextStep::ArrSearch),
            60_000,
        ),
        (
            true,
            true,
            false,
            &["mark_failed", "delete_file"],
            None,
            60_000,
        ),
        (
            true,
            false,
            true,
            &["mark_failed"],
            Some(RecheckNextStep::ArrSearch),
            60_000,
        ),
        (true, false, false, &["mark_failed"], None, 60_000),
        (
            false,
            true,
            true,
            &["delete_file", "arr_search"],
            None,
            300_000,
        ),
        (false, true, false, &["delete_file"], None, 1_800_000),
        (false, false, true, &["arr_search"], None, 300_000),
        (false, false, false, &["no_mutating_steps"], None, 0),
    ];
    for (m, d, s, expected_steps, expected_next, expected_delay) in cases {
        let rig = matrix_rig(m, d, s, |_| {}).await;
        let p = rig.payload();
        rig.accept().await;
        let actions = rig.actions(&p.item_key).await;
        let steps: Vec<&str> = actions.iter().map(|a| a.step.as_str()).collect();
        assert_eq!(steps, expected_steps, "M={m} D={d} S={s}");
        let row = rig.item(&p.item_key).await;
        assert_eq!(row.remediation_attempts, u32::from(m || d || s));
        if m || d || s {
            assert_eq!(row.state, ItemState::WaitingAction);
            assert_eq!(row.next_action_at, Some(NOW + expected_delay));
            if expected_delay == 1_800_000 {
                // D with no following wait: no final_recheck step at all.
                assert_eq!(row.current_step, None);
            } else {
                assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
            }
            assert_eq!(row.recheck_next_step, expected_next);
            assert_eq!(row.lease_owner, None);
        } else {
            // All off + enforce: boot warning (main.rs), no_mutating_steps action,
            // DoneExhausted + notify reason "no_mutating_steps".
            assert_eq!(row.state, ItemState::DoneExhausted);
            assert_eq!(row.current_step, None);
            assert_eq!(row.recheck_next_step, None);
            assert_eq!(row.next_action_at, None);
            assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
            assert!(actions[0].detail_json.contains("no_mutating_steps"));
            assert_eq!(
                rig.notify_count(&p.item_key, "DoneExhausted", "no_mutating_steps")
                    .await,
                1
            );
            assert!(rig.arr.mutating_calls().is_empty());
        }
    }

    // All off + dry_run: Fail becomes WouldRemediate, no mutating calls.
    let rig = Rig::new(|cfg| {
        cfg.engine.mode = EngineMode::DryRun;
        cfg.remediation.mark_failed = false;
        cfg.remediation.delete_wrong_file = false;
        cfg.remediation.arr_search = false;
    })
    .await;
    let p = rig.payload();
    let result = rig.accept().await;
    assert!(result.notifications.iter().any(|trigger| {
        trigger.event == ItemNotifyEvent::WouldRemediate && trigger.state == "WouldRemediate"
    }));
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.remediation_attempts, 0);
    assert!(rig.actions(&p.item_key).await.is_empty());
    assert_eq!(
        rig.notify_count(&p.item_key, "DoneExhausted", "no_mutating_steps")
            .await,
        0
    );

    // Round end: attempts < max -> WaitingAction cooldown 1_800_000;
    // attempts >= max -> DoneExhausted + remediation_exhausted.
    let rig = matrix_rig(true, false, false, |cfg| cfg.engine.max_attempts = 1).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr.install_stored_file();
    rig.due_now(&p.item_key).await;
    let result = rig.process(&p.item_key, NOW).await;
    assert!(result.notifications.iter().any(|trigger| {
        trigger.event == ItemNotifyEvent::RemediationExhausted
            && trigger.state == "DoneExhausted"
            && trigger.reason == "attempts_exhausted"
    }));
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneExhausted);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.current_step, None);
    assert_eq!(
        rig.notify_count(&p.item_key, "DoneExhausted", "attempts_exhausted")
            .await,
        1
    );
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.last().unwrap().step, "final_recheck");
    assert_eq!(actions.last().unwrap().outcome, ActionOutcome::NoGrab);
}

#[tokio::test]
async fn queue_guard_checkpoints_stop_without_attempt_increment() {
    // Checkpoint (a): stop before increment, guard_stops += 1, no attempt increment.
    let rig = matrix_rig(true, false, false, |_| {}).await;
    rig.arr.state.lock().unwrap().queue = vec![english_queue_item("other")];
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert_eq!(rig.arr.mutating_calls(), Vec::<String>::new());
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "queue_guard_stop");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(actions[0].attempt_no, 0);

    // First guard (a) wake with guard still true: reruns ONLY guard (a),
    // records no file_check, preserves WaitingAction and guard_stops++.
    let checks_after_accept = rig.check_count(&p.item_key).await;
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.guard_stops, 2);
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert_eq!(rig.check_count(&p.item_key).await, checks_after_accept);
    assert_eq!(rig.actions(&p.item_key).await.len(), 2);
    assert!(rig.arr.mutating_calls().is_empty());

    // Third stop (QUEUE_GUARD_MAX_STOPS=3) -> DoneExhausted(queue_guard_persistent).
    rig.due_now(&p.item_key).await;
    let result = rig.process(&p.item_key, NOW).await;
    assert!(result.notifications.iter().any(|trigger| {
        trigger.event == ItemNotifyEvent::RemediationExhausted
            && trigger.state == "DoneExhausted"
            && trigger.reason == "queue_guard_persistent"
    }));
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneExhausted);
    assert_eq!(row.guard_stops, 3);
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(
        rig.notify_count(&p.item_key, "DoneExhausted", "queue_guard_persistent")
            .await,
        1
    );

    // Wake after guard stop reruns only guard (a); passing guard then probes
    // in that same wake and starts one round.
    let rig = matrix_rig(true, false, false, |_| {}).await;
    rig.arr.state.lock().unwrap().queue = vec![english_queue_item("other")];
    let p = rig.payload();
    rig.accept().await;
    let checks_after_accept = rig.check_count(&p.item_key).await;
    // Guard still true: no probe, no file_check row, no mutating call.
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    assert_eq!(rig.check_count(&p.item_key).await, checks_after_accept);
    assert_eq!(rig.actions(&p.item_key).await.len(), 2);
    assert_eq!(rig.item(&p.item_key).await.guard_stops, 2);
    assert!(rig.arr.mutating_calls().is_empty());
    // Guard cleared: probe happens on this wake and starts one round.
    rig.arr.state.lock().unwrap().queue.clear();
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    assert_eq!(rig.check_count(&p.item_key).await, checks_after_accept);
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.guard_stops, 2);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 60_000));
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);
    let steps: Vec<String> = rig
        .actions(&p.item_key)
        .await
        .into_iter()
        .map(|a| a.step)
        .collect();
    assert_eq!(
        steps,
        vec!["queue_guard_stop", "queue_guard_stop", "mark_failed"]
    );

    // Checkpoint (c): preserves final_recheck and recheck_next_step.
    let rig = matrix_rig(true, false, true, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr.install_stored_file();
    rig.arr.state.lock().unwrap().queue = vec![english_queue_item("other")];
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert!(rig.arr.mutating_calls().is_empty());
    assert_eq!(
        rig.actions(&p.item_key).await.last().unwrap().step,
        "queue_guard_stop"
    );

    // Wake after guard (c) stop with passing guard: continues at same attempt_no.
    rig.arr.state.lock().unwrap().queue.clear();
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(rig.arr.mutating_calls(), vec!["search_episodes"]);
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 3);
    assert_eq!(actions[0].step, "mark_failed");
    assert_eq!(actions[1].step, "queue_guard_stop");
    assert_eq!(actions[2].step, "arr_search");
    assert_eq!(actions[2].attempt_no, 1);

    // Repeated checkpoint (c) stops terminate at 3, preserving step fields
    // until termination and clearing them on DoneExhausted.
    let rig = matrix_rig(true, false, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr.install_stored_file();
    rig.arr.state.lock().unwrap().queue = vec![english_queue_item("other")];
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 1);
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.guard_stops, 2);
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneExhausted);
    assert_eq!(row.guard_stops, 3);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(
        rig.notify_count(&p.item_key, "DoneExhausted", "queue_guard_persistent")
            .await,
        1
    );

    // Checkpoint (b) placement: guard stop preserves current_step=hydra_push
    // and does not increment remediation_attempts.
    let rig = matrix_rig(true, false, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr.state.lock().unwrap().queue = vec![english_queue_item("other")];
    let mut row = rig.item(&p.item_key).await;
    row.current_step = Some(RemediationStep::HydraPush);
    row.recheck_next_step = None;
    row.lease_owner = None;
    row.lease_expires_at = None;
    rig.set_item(&row).await;
    rig.due_now(&p.item_key).await;
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::HydraPush));
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert_eq!(
        rig.actions(&p.item_key).await.last().unwrap().step,
        "queue_guard_stop"
    );
    assert_eq!(
        rig.actions(&p.item_key).await.last().unwrap().outcome,
        ActionOutcome::NoOp
    );
}

#[tokio::test]
async fn queue_read_error_fails_closed_at_checkpoints_a_and_c() {
    fn queue_500() -> ArrError {
        ArrError::new(ArrErrorKind::Http5xx, Some(500), "HTTP 500")
    }
    // Checkpoint (a): read error stops like a guard hit, no attempt increment.
    let rig = matrix_rig(true, false, false, |_| {}).await;
    rig.arr.state.lock().unwrap().queue_error = Some(queue_500());
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert!(rig.arr.mutating_calls().is_empty());
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.last().unwrap().step, "queue_guard_stop");
    assert!(actions
        .last()
        .unwrap()
        .detail_json
        .contains("queue_read_error"));

    // Checkpoint (c): preserves final_recheck / recheck_next_step.
    let rig = matrix_rig(true, false, true, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr.install_stored_file();
    rig.arr.state.lock().unwrap().queue_error = Some(queue_500());
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert!(rig.arr.mutating_calls().is_empty());
    assert_eq!(
        rig.actions(&p.item_key).await.last().unwrap().step,
        "queue_guard_stop"
    );
}

#[test]
fn queue_guard_matches_scripted_expected_against_plain_tokens_by_family() {
    use sonarri18n::engine::queue_guard_hit;
    use sonarri18n::evidence::ExpectedLanguages;
    use sonarri18n::lang::ChineseFamily;
    use std::collections::BTreeSet;
    let expected = ExpectedLanguages {
        codes: BTreeSet::from(["zh-hans".to_string()]),
    };
    let queue = vec![QueueItem {
        id: 1,
        download_id: Some("dl-other".to_string()),
        title: "Show.ZH.HDTV.x264".to_string(),
        languages: vec![],
        status: None,
        ..QueueItem::default()
    }];
    assert!(queue_guard_hit(
        &queue,
        Some("dl-1"),
        &expected,
        ChineseFamily::Macrolanguage,
        None,
    ));
    assert!(!queue_guard_hit(
        &queue,
        Some("dl-1"),
        &expected,
        ChineseFamily::Strict,
        None,
    ));
}
