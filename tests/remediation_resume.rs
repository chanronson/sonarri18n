//! T13: `final_recheck` durable resume state machine (§9.5.1, §10,
//! §10.2.1, §10.5).

mod common;

use async_trait::async_trait;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandState, CommandStatus,
    CustomFormat, DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine, ItemNotifyEvent, ProcessResult};
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{
    make_item_key, ActionOutcome, ItemRow, ItemState, RecheckNextStep, RemediationStep, Store,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_700_000_000_000;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;
const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;
const UND_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"und"}}]}"#;

#[derive(Default)]
struct ArrState {
    queue: Vec<QueueItem>,
    episodes: HashMap<i64, Vec<Episode>>,
    episode_files: HashMap<i64, EpisodeFile>,
    movies: HashMap<i64, Movie>,
    movie_files: HashMap<i64, MovieFile>,
    file_errors: HashMap<i64, ArrError>,
    episodes_error: Option<ArrError>,
    movie_error: Option<ArrError>,
    history: HistoryPage,
    command_state: CommandState,
    mutating_log: Vec<String>,
}

struct ScriptedArr {
    state: Mutex<ArrState>,
    mutating_counter: AtomicUsize,
}

impl ScriptedArr {
    fn new() -> Self {
        ScriptedArr {
            state: Mutex::new(ArrState {
                command_state: CommandState::Completed,
                ..ArrState::default()
            }),
            mutating_counter: AtomicUsize::new(0),
        }
    }

    fn mutate(&self, name: &str) {
        self.mutating_counter.fetch_add(1, Ordering::SeqCst);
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
        self.mutating_counter.store(0, Ordering::SeqCst);
        self.state.lock().unwrap().mutating_log.clear();
    }

    fn install_episode_file(
        &self,
        episode_id: i64,
        file_id: i64,
        path: &str,
        size: i64,
        mtime: i64,
    ) {
        let mut state = self.state.lock().unwrap();
        state
            .episodes
            .entry(episode_id)
            .or_default()
            .retain(|ep| ep.id != episode_id);
        state.episodes.get_mut(&episode_id).unwrap().push(Episode {
            id: episode_id,
            series_id: Some(7),
            episode_file_id: Some(file_id),
            has_file: true,
            ..Episode::default()
        });
        state.episode_files.insert(
            file_id,
            EpisodeFile {
                id: file_id,
                path: path.to_string(),
                size: Some(size),
                mtime: Some(mtime),
                ..EpisodeFile::default()
            },
        );
    }

    fn set_file_error(&self, file_id: i64, error: ArrError) {
        self.state
            .lock()
            .unwrap()
            .file_errors
            .insert(file_id, error);
    }

    fn set_queue(&self, queue: Vec<QueueItem>) {
        self.state.lock().unwrap().queue = queue;
    }

    fn install_movie_file(&self, movie_id: i64, file_id: i64, path: &str, size: i64, mtime: i64) {
        let mut state = self.state.lock().unwrap();
        state.movies.insert(
            movie_id,
            Movie {
                id: movie_id,
                movie_file_id: Some(file_id),
                ..Movie::default()
            },
        );
        state.movie_files.insert(
            file_id,
            MovieFile {
                id: file_id,
                path: path.to_string(),
                size: Some(size),
                mtime: Some(mtime),
                ..MovieFile::default()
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
    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.movie_error {
            return Err(error.clone());
        }
        Ok(state.movies.get(&id).cloned().unwrap_or_default())
    }
    async fn episode(&self, _id: i64) -> Result<Episode, ArrError> {
        Ok(Episode::default())
    }
    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.episodes_error {
            return Err(error.clone());
        }
        Ok(state.episodes.get(&series_id).cloned().unwrap_or_default())
    }
    async fn episode_file(&self, file_id: i64) -> Result<EpisodeFile, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.file_errors.get(&file_id) {
            return Err(error.clone());
        }
        state
            .episode_files
            .get(&file_id)
            .cloned()
            .ok_or_else(|| ArrError::new(ArrErrorKind::NotFound, Some(404), "episode file gone"))
    }
    async fn movie_file(&self, file_id: i64) -> Result<MovieFile, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.file_errors.get(&file_id) {
            return Err(error.clone());
        }
        state
            .movie_files
            .get(&file_id)
            .cloned()
            .ok_or_else(|| ArrError::new(ArrErrorKind::NotFound, Some(404), "movie file gone"))
    }
    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(self.state.lock().unwrap().history.clone())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(self.state.lock().unwrap().queue.clone())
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
            status: self.state.lock().unwrap().command_state,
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
    media_dir: PathBuf,
    db_path: PathBuf,
    store: Arc<Store>,
    arr: Arc<ScriptedArr>,
    engine: Engine,
    kind: InstanceKind,
    instance: String,
}

impl Rig {
    async fn new(tweak: impl FnOnce(&mut Config)) -> Rig {
        Self::new_for(InstanceKind::Sonarr, tweak).await
    }

    async fn new_radarr(tweak: impl FnOnce(&mut Config)) -> Rig {
        Self::new_for(InstanceKind::Radarr, tweak).await
    }

    async fn new_for(kind: InstanceKind, tweak: impl FnOnce(&mut Config)) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        std::fs::write(media_dir.join("probe.json"), JPN_AUDIO).unwrap();

        let mut cfg = Config::default();
        cfg.engine.mode = EngineMode::Enforce;
        cfg.engine.command_poll_interval_secs = 0;
        cfg.engine.command_poll_max_attempts = 2;
        cfg.probe.timeout_secs = 1;
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        let (name, api_key_env) = match kind {
            InstanceKind::Sonarr => ("sonarr-main", "SONARR_API_KEY"),
            InstanceKind::Radarr => ("radarr-main", "RADARR_API_KEY"),
        };
        cfg.instances.push(InstanceConfig {
            kind,
            name: name.to_string(),
            base_url: "http://127.0.0.1:9".to_string(),
            url_base: String::new(),
            api_key_env: api_key_env.to_string(),
            default_languages: None,
            check_mode: None,
        });
        tweak(&mut cfg);

        let script = write_control_ffprobe(dir.path(), &media_dir);
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
        );
        let db_path = dir.path().join("ledger.db");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let arr = Arc::new(ScriptedArr::new());
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert(name.to_string(), arr.clone());
        let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
            .await
            .unwrap();
        Rig {
            _dir: dir,
            media_dir,
            db_path,
            store,
            arr,
            engine,
            kind,
            instance: name.to_string(),
        }
    }

    async fn clear_probe_cache(&self) {
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", self.db_path.display()))
            .await
            .unwrap();
        sqlx::query("DELETE FROM probe_cache")
            .execute(&pool)
            .await
            .unwrap();
    }

    fn set_probe(&self, json: &str) {
        std::fs::write(self.media_dir.join("probe.json"), json).unwrap();
    }

    fn set_probe_timeout(&self, enabled: bool) {
        let flag = self.media_dir.join("timeout.flag");
        if enabled {
            std::fs::write(flag, b"1").unwrap();
        } else {
            let _ = std::fs::remove_file(flag);
        }
    }

    fn payload(&self) -> DownloadPayload {
        let (media_id, episode_ids, episode_label, file_id, item_key) = match self.kind {
            InstanceKind::Sonarr => (
                7,
                vec![7],
                Some("S01E01".to_string()),
                42,
                make_item_key(&self.instance, InstanceKind::Sonarr, 7, &[7]),
            ),
            InstanceKind::Radarr => (
                9,
                Vec::new(),
                None,
                88,
                make_item_key(&self.instance, InstanceKind::Radarr, 9, &[]),
            ),
        };
        DownloadPayload {
            kind: self.kind,
            instance: self.instance.clone(),
            item_key,
            media_id,
            title: "Test Show".to_string(),
            episode_label,
            episode_ids,
            download_id: Some("dl-1".to_string()),
            file_id: Some(file_id),
            path: Some("/media/show.mkv".to_string()),
            size: Some(8),
            mtime: Some(1_700_000_000),
            languages: vec![],
            media_info: None,
            quality_profile_id: None,
            original_language: None,
        }
    }

    async fn accept(&self) -> ProcessResult {
        self.engine
            .accept_download(&self.payload(), NOW)
            .await
            .unwrap()
    }

    async fn process(&self, key: &str, now_ms: i64) -> ProcessResult {
        self.engine.process_item(key, now_ms).await.unwrap()
    }

    async fn item(&self, key: &str) -> ItemRow {
        self.store.get_item(key).await.unwrap().unwrap()
    }

    async fn set_item(&self, row: &ItemRow) {
        self.store.save_item(row, NOW).await.unwrap();
    }

    async fn actions(&self, key: &str) -> Vec<sonarri18n::store::ActionRow> {
        let row = self.item(key).await;
        self.store.list_actions(row.pk).await.unwrap()
    }

    async fn due_now(&self, key: &str) {
        let mut row = self.item(key).await;
        row.next_action_at = Some(NOW);
        row.lease_owner = None;
        row.lease_expires_at = None;
        self.set_item(&row).await;
    }
}

fn write_control_ffprobe(dir: &Path, media_dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-ffprobe.sh");
    let media = media_dir.to_string_lossy();
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then\n  echo \"ffprobe version test\"\n  exit 0\nfi\nif [ -f '{media}/timeout.flag' ]; then\n  sleep 2\nfi\ncat '{media}/probe.json'\n"
    );
    std::fs::write(&path, script).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    path
}

async fn enforce_flags(m: bool, d: bool, s: bool, h: bool, tweak: impl FnOnce(&mut Config)) -> Rig {
    Rig::new(|cfg| {
        cfg.remediation.mark_failed = m;
        cfg.remediation.delete_wrong_file = d;
        cfg.remediation.arr_search = s;
        cfg.remediation.hydra_fallback = h;
        if h {
            cfg.hydra = Some(HydraConfig::default());
        }
        tweak(cfg);
    })
    .await
}

#[tokio::test]
async fn final_recheck_writes_next_step_memory_and_ordered_wake_action() {
    // mark_failed wait: recheck_next_step=arr_search | hydra_push | NULL, delay 60s.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
    assert_eq!(row.next_action_at, Some(NOW + 60_000));
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.lease_owner, None);
    assert_eq!(row.lease_expires_at, None);

    let rig = enforce_flags(true, false, false, true, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, Some(RecheckNextStep::HydraPush));
    assert_eq!(row.next_action_at, Some(NOW + 60_000));

    let rig = enforce_flags(true, false, false, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 60_000));

    // arr_search wait: recheck_next_step=hydra_push | NULL, delay 300s.
    let rig = enforce_flags(false, false, true, true, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, Some(RecheckNextStep::HydraPush));
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.arr_command_id, None);
    assert_eq!(row.arr_search_issued_at, None);

    let rig = enforce_flags(false, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));

    // Wake order: guard(c) -> file lookup -> same file -> current_step :=
    // recheck_next_step, same attempt_no, no re-issued mark_failed.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr
        .install_episode_file(7, 42, "/media/show.mkv", 8, 1_700_000_000);
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(rig.arr.mutating_calls(), vec!["search_episodes"]);
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].step, "mark_failed");
    assert_eq!(actions[0].attempt_no, 1);
    assert_eq!(actions[1].step, "arr_search");
    assert_eq!(actions[1].outcome, ActionOutcome::Success);
    assert_eq!(actions[1].attempt_no, 1);

    // Round end at recheck_next_step=NULL records final_recheck/no_grab.
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert_eq!(row.remediation_attempts, 1);
    assert!(rig.arr.mutating_calls().is_empty());
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 3);
    assert_eq!(actions[2].step, "final_recheck");
    assert_eq!(actions[2].outcome, ActionOutcome::NoGrab);
    assert_eq!(actions[2].attempt_no, 1);

    // Round end at max_attempts -> DoneExhausted + remediation_exhausted notify.
    let rig = enforce_flags(true, false, false, false, |cfg| {
        cfg.engine.max_attempts = 1;
    })
    .await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr
        .install_episode_file(7, 42, "/media/show.mkv", 8, 1_700_000_000);
    rig.due_now(&p.item_key).await;
    let result = rig.process(&p.item_key, NOW).await;
    assert!(result.notifications.iter().any(|trigger| {
        trigger.event == ItemNotifyEvent::RemediationExhausted
            && trigger.state == "DoneExhausted"
            && trigger.reason == "attempts_exhausted"
    }));
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneExhausted);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(
        rig.actions(&p.item_key)
            .await
            .last()
            .map(|action| (action.step.as_str(), action.outcome)),
        Some(("final_recheck", ActionOutcome::NoGrab))
    );

    // Crash into arr_search wait with id present, no grab: remaining delay
    // from arr_search_issued_at, no re-POST.
    let rig = enforce_flags(false, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let mut row = rig.item(&p.item_key).await;
    row.current_step = Some(RemediationStep::ArrSearch);
    row.recheck_next_step = None;
    row.arr_command_id = Some(901);
    row.arr_search_issued_at = Some(NOW - 10_000);
    row.next_action_at = Some(NOW);
    row.lease_owner = None;
    row.lease_expires_at = None;
    rig.set_item(&row).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    assert!(rig.arr.mutating_calls().is_empty());
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 290_000));
    assert_eq!(rig.actions(&p.item_key).await.len(), 1);
}

#[tokio::test]
async fn file_replaced_during_final_recheck_resets_and_reprobes() {
    // Pass on new file -> DonePass, counters reset, step fields cleared.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let mut row = rig.item(&p.item_key).await;
    row.probe_retries = 2;
    row.guard_stops = 2;
    row.arr_command_id = Some(901);
    row.arr_search_issued_at = Some(NOW);
    rig.set_item(&row).await;
    std::fs::write(rig.media_dir.join("show_new.mkv"), b"new-mkv").unwrap();
    rig.arr
        .install_episode_file(7, 43, "/media/show_new.mkv", 7, 1_700_000_100);
    rig.set_probe(ENG_AUDIO);
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DonePass);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.guard_stops, 0);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.arr_command_id, None);
    assert_eq!(row.arr_search_issued_at, None);
    assert_eq!(row.file_id, Some(43));
    assert!(rig.arr.mutating_calls().is_empty());
    assert_eq!(rig.actions(&p.item_key).await.len(), 1);

    // New wrong file -> all_replacements_wrong action + cooldown, no DoneGone.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let mut row = rig.item(&p.item_key).await;
    row.probe_retries = 2;
    row.guard_stops = 2;
    rig.set_item(&row).await;
    std::fs::write(rig.media_dir.join("show_new.mkv"), b"new-mkv").unwrap();
    rig.arr
        .install_episode_file(7, 43, "/media/show_new.mkv", 7, 1_700_000_100);
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.guard_stops, 0);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.arr_command_id, None);
    assert_eq!(row.arr_search_issued_at, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert!(rig.arr.mutating_calls().is_empty());
    let recheck_actions: Vec<_> = rig
        .actions(&p.item_key)
        .await
        .into_iter()
        .filter(|action| action.step == "final_recheck")
        .collect();
    assert_eq!(recheck_actions.len(), 1);
    assert_eq!(
        recheck_actions[0].outcome,
        ActionOutcome::AllReplacementsWrong
    );
    assert_eq!(recheck_actions[0].attempt_no, 1);

    // 401 on stored-file lookup is not 404: no DoneGone, no reset.
    let rig = enforce_flags(true, false, false, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    rig.arr
        .install_episode_file(7, 42, "/media/show.mkv", 8, 1_700_000_000);
    rig.arr.set_file_error(
        42,
        ArrError::new(ArrErrorKind::Unauthorized, Some(401), "no"),
    );
    let before_actions = rig.actions(&p.item_key).await.len();
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.guard_stops, 0);
    assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
    assert!(rig.arr.mutating_calls().is_empty());
}

#[tokio::test]
async fn final_recheck_lookup_failure_holds_step_without_actions() {
    // Non-404 lookup errors at every lookup site: hold the wait, preserve
    // current_step and recheck_next_step verbatim, record no actions and make
    // zero mutating calls. Retry after one attempt cooldown (1_800_000 ms).
    let error_cases = [
        ArrError::new(ArrErrorKind::Unauthorized, Some(401), "unauthorized"),
        ArrError::new(ArrErrorKind::Http5xx, Some(500), "server error"),
    ];
    for error in error_cases {
        // Sonarr stored-file lookup (episode_file).
        let rig = enforce_flags(true, false, true, false, |_| {}).await;
        let p = rig.payload();
        rig.accept().await;
        rig.arr
            .install_episode_file(7, 42, "/media/show.mkv", 8, 1_700_000_000);
        rig.arr.set_file_error(42, error.clone());
        let before_actions = rig.actions(&p.item_key).await.len();
        rig.due_now(&p.item_key).await;
        rig.arr.clear_mutating();
        let result = rig.process(&p.item_key, NOW).await;
        assert!(result.notifications.is_empty());
        let row = rig.item(&p.item_key).await;
        assert_eq!(row.state, ItemState::WaitingAction);
        assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
        assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
        assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
        assert_eq!(row.remediation_attempts, 1);
        assert_eq!(row.lease_owner, None);
        assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
        assert!(rig.arr.mutating_calls().is_empty());

        // Sonarr current-file lookup (episodes_for_series).
        let rig = enforce_flags(true, false, true, false, |_| {}).await;
        let p = rig.payload();
        rig.accept().await;
        rig.arr.state.lock().unwrap().episodes_error = Some(error.clone());
        let before_actions = rig.actions(&p.item_key).await.len();
        rig.due_now(&p.item_key).await;
        rig.arr.clear_mutating();
        let result = rig.process(&p.item_key, NOW).await;
        assert!(result.notifications.is_empty());
        let row = rig.item(&p.item_key).await;
        assert_eq!(row.state, ItemState::WaitingAction);
        assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
        assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
        assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
        assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
        assert!(rig.arr.mutating_calls().is_empty());

        // Radarr current-file lookup (movie).
        let rig = Rig::new_radarr(|cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
            cfg.remediation.hydra_fallback = false;
        })
        .await;
        let p = rig.payload();
        rig.accept().await;
        rig.arr.state.lock().unwrap().movie_error = Some(error.clone());
        let before_actions = rig.actions(&p.item_key).await.len();
        rig.due_now(&p.item_key).await;
        rig.arr.clear_mutating();
        let result = rig.process(&p.item_key, NOW).await;
        assert!(result.notifications.is_empty());
        let row = rig.item(&p.item_key).await;
        assert_eq!(row.state, ItemState::WaitingAction);
        assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
        assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
        assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
        assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
        assert!(rig.arr.mutating_calls().is_empty());

        // Radarr stored-file lookup (movie_file).
        let rig = Rig::new_radarr(|cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
            cfg.remediation.hydra_fallback = false;
        })
        .await;
        let p = rig.payload();
        rig.accept().await;
        rig.arr
            .install_movie_file(9, 88, "/media/show.mkv", 8, 1_700_000_000);
        rig.arr.set_file_error(88, error.clone());
        let before_actions = rig.actions(&p.item_key).await.len();
        rig.due_now(&p.item_key).await;
        rig.arr.clear_mutating();
        let result = rig.process(&p.item_key, NOW).await;
        assert!(result.notifications.is_empty());
        let row = rig.item(&p.item_key).await;
        assert_eq!(row.state, ItemState::WaitingAction);
        assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
        assert_eq!(row.recheck_next_step, Some(RecheckNextStep::ArrSearch));
        assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
        assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
        assert!(rig.arr.mutating_calls().is_empty());
    }
}

#[tokio::test]
async fn final_recheck_unknown_new_file_makes_zero_mutating_calls() {
    // New file -> Unknown(und_only): zero mutating calls, no remediation rows.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let before_actions = rig.actions(&p.item_key).await.len();
    std::fs::write(rig.media_dir.join("show_new.mkv"), b"new-mkv").unwrap();
    rig.arr
        .install_episode_file(7, 43, "/media/show_new.mkv", 7, 1_700_000_100);
    rig.set_probe(UND_AUDIO);
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    let result = rig.process(&p.item_key, NOW).await;
    assert_eq!(rig.arr.mutating_counter.load(Ordering::SeqCst), 0);
    assert!(rig.arr.mutating_calls().is_empty());
    assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
    assert_eq!(
        rig.actions(&p.item_key)
            .await
            .iter()
            .filter(|a| matches!(
                a.step.as_str(),
                "mark_failed" | "delete_file" | "arr_search" | "hydra_push"
            ))
            .count(),
        1 // only the mark_failed row from the first round
    );
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.verdict, Some(sonarri18n::evidence::Verdict::Unknown));
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.file_id, Some(43));
    assert!(result
        .notifications
        .iter()
        .any(|n| n.event == ItemNotifyEvent::UnknownFinal));

    // New file -> Unknown(probe_timeout): retry wait, zero mutating calls.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.accept().await;
    let before_actions = rig.actions(&p.item_key).await.len();
    std::fs::write(rig.media_dir.join("show_new.mkv"), b"new-mkv").unwrap();
    rig.arr
        .install_episode_file(7, 43, "/media/show_new.mkv", 7, 1_700_000_100);
    rig.set_probe_timeout(true);
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    rig.process(&p.item_key, NOW).await;
    assert_eq!(rig.arr.mutating_counter.load(Ordering::SeqCst), 0);
    assert_eq!(rig.actions(&p.item_key).await.len(), before_actions);
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.probe_retries, 1);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
}

#[tokio::test]
async fn probe_retry_wake_after_guard_a_pass_does_not_rerun_guard() {
    fn guard_hit() -> QueueItem {
        QueueItem {
            id: 99,
            download_id: Some("other".to_string()),
            title: "English.HDTV.x264".to_string(),
            ..QueueItem::default()
        }
    }

    // Checkpoint (a) stop records the checkpoint and probe_retries in the
    // durable guard-stop action.
    let rig = enforce_flags(true, false, true, false, |_| {}).await;
    let p = rig.payload();
    rig.arr.set_queue(vec![guard_hit()]);
    rig.accept().await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.current_step, None);
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "queue_guard_stop");
    assert!(actions[0].detail_json.contains("\"checkpoint\":\"a\""));
    assert!(actions[0].detail_json.contains("\"probe_retries\":0"));

    // Passing guard (a) wake -> probe Unknown(probe_timeout) -> probe retry
    // wait. Clear the cached verdict so ffprobe runs and times out on the
    // same stored file. No round starts; probe_retries increments and
    // invalidates the marker.
    rig.clear_probe_cache().await;
    rig.arr.set_queue(Vec::new());
    rig.set_probe_timeout(true);
    rig.due_now(&p.item_key).await;
    rig.arr.clear_mutating();
    let result = rig.process(&p.item_key, NOW).await;
    let row = rig.item(&p.item_key).await;
    assert!(result.notifications.is_empty());
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 0);
    assert_eq!(row.probe_retries, 1);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(rig.actions(&p.item_key).await.len(), 1);
    assert!(rig.arr.mutating_calls().is_empty());

    // Probe-retry wake with queue guard HIT: stale checkpoint (a) marker must
    // not rerun guard (a); probe retry proceeds normally.
    rig.arr.set_queue(vec![guard_hit()]);
    let retry_at = NOW + 300_000;
    let mut row = rig.item(&p.item_key).await;
    row.next_action_at = Some(retry_at);
    row.lease_owner = None;
    row.lease_expires_at = None;
    rig.set_item(&row).await;
    rig.arr.clear_mutating();
    let result = rig.process(&p.item_key, retry_at).await;
    assert!(result.notifications.is_empty());
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.probe_retries, 2);
    assert_eq!(row.next_action_at, Some(retry_at + 300_000));
    assert_eq!(rig.actions(&p.item_key).await.len(), 1);
    assert!(rig.arr.mutating_calls().is_empty());

    // Another guard-hit probe-retry wake reaches Unknown cap as
    // DoneUnknown(probe_retry_exhausted), never
    // DoneExhausted(queue_guard_persistent).
    let cap_at = retry_at + 300_000;
    let mut row = rig.item(&p.item_key).await;
    row.next_action_at = Some(cap_at);
    row.lease_owner = None;
    row.lease_expires_at = None;
    rig.set_item(&row).await;
    let result = rig.process(&p.item_key, cap_at).await;
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.probe_retries, 3);
    assert_eq!(
        row.reason,
        Some(sonarri18n::evidence::ReasonCode::ProbeTimeout)
    );
    assert_eq!(rig.actions(&p.item_key).await.len(), 1);
    assert!(result
        .notifications
        .iter()
        .all(|n| n.event != ItemNotifyEvent::RemediationExhausted));
}
