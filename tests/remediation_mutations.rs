mod common;

use async_trait::async_trait;
use common::{
    arr_fixture, assert_v3_request, ffprobe_json_body, fixture_response, v3_stub,
    write_ffprobe_script,
};
use serde_json::Value;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandState, CommandStatus,
    CustomFormat, DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, HistoryRecord,
    LanguageRef, Movie, MovieFile, QualityProfile, QueueItem, ReleasePush, SearchCommand, Series,
    SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine, ItemNotifyEvent};
use sonarri18n::evidence::{ReasonCode, Verdict};
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{make_item_key, ActionOutcome, ItemState, RemediationStep, Store};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wiremock::{MockServer, ResponseTemplate};

const NOW: i64 = 1_700_000_000_000;
const API_KEY: &str = "secret";
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;

fn base_config(mode: EngineMode, kind: InstanceKind) -> Config {
    let mut cfg = Config::default();
    cfg.engine.mode = mode;
    cfg.engine.command_poll_interval_secs = 0;
    cfg.engine.command_poll_max_attempts = 2;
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
    cfg.remediation.hydra_fallback = false;
    cfg
}

fn sonarr_payload() -> DownloadPayload {
    DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[7, 8]),
        media_id: 7,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01E02".to_string()),
        episode_ids: vec![7, 8],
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

fn radarr_payload() -> DownloadPayload {
    DownloadPayload {
        kind: InstanceKind::Radarr,
        instance: "radarr-main".to_string(),
        item_key: make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]),
        media_id: 9,
        title: "Test Movie".to_string(),
        episode_label: None,
        episode_ids: vec![],
        download_id: Some("dl-r1".to_string()),
        file_id: Some(88),
        path: Some("/media/show.mkv".to_string()),
        size: Some(100),
        mtime: Some(1_700_000_000),
        languages: vec![],
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    }
}

fn history_failed_page() -> HistoryPage {
    serde_json::from_str(&arr_fixture("history_failed.json")).unwrap()
}

#[derive(Clone)]
struct Observer {
    store: Arc<Store>,
    item_key: String,
}

struct StubState {
    languages_result: Option<Result<Vec<ArrLanguage>, ArrError>>,
    profiles_result: Option<Result<Vec<QualityProfile>, ArrError>>,
    movie_profile_id: Option<i64>,
    queue: Vec<QueueItem>,
    history_exact: Option<Result<HistoryPage, ArrError>>,
    history_pages: HashMap<u32, HistoryPage>,
    history_page_error: Option<ArrError>,
    history_calls: Vec<HistoryQuery>,
    mark_failed_result: Result<(), ArrError>,
    mark_failed_calls: Vec<i64>,
    delete_result: Result<DeleteOutcome, ArrError>,
    delete_calls: Vec<(InstanceKind, i64)>,
    search_episodes_result: Result<SearchCommand, ArrError>,
    search_episodes_calls: Vec<Vec<i64>>,
    search_movies_result: Result<SearchCommand, ArrError>,
    search_movies_calls: Vec<Vec<i64>>,
    command_status_results: Vec<Result<CommandStatus, ArrError>>,
    command_status_calls: Vec<i64>,
    release_push_calls: usize,
}

impl Default for StubState {
    fn default() -> Self {
        StubState {
            languages_result: None,
            profiles_result: None,
            movie_profile_id: None,
            queue: Vec::new(),
            history_exact: None,
            history_pages: HashMap::new(),
            history_page_error: None,
            history_calls: Vec::new(),
            mark_failed_result: Ok(()),
            mark_failed_calls: Vec::new(),
            delete_result: Ok(DeleteOutcome::AlreadyGone),
            delete_calls: Vec::new(),
            search_episodes_result: Ok(SearchCommand {
                id: 901,
                name: "EpisodeSearch".to_string(),
                status: None,
            }),
            search_episodes_calls: Vec::new(),
            search_movies_result: Ok(SearchCommand {
                id: 902,
                name: "MoviesSearch".to_string(),
                status: None,
            }),
            search_movies_calls: Vec::new(),
            command_status_results: Vec::new(),
            command_status_calls: Vec::new(),
            release_push_calls: 0,
        }
    }
}

struct StubArrClient {
    state: Mutex<StubState>,
    observer: Mutex<Option<Observer>>,
    observed: Mutex<Vec<String>>,
}

impl StubArrClient {
    fn new(state: StubState) -> Self {
        StubArrClient {
            state: Mutex::new(state),
            observer: Mutex::new(None),
            observed: Mutex::new(Vec::new()),
        }
    }

    async fn observe_item(&self, label: &str) {
        let observer = self.observer.lock().unwrap().clone();
        if let Some(observer) = observer {
            if let Ok(Some(row)) = observer.store.get_item(&observer.item_key).await {
                self.observed.lock().unwrap().push(format!(
                    "{label}|step={:?}|cmd={:?}|issued={:?}",
                    row.current_step, row.arr_command_id, row.arr_search_issued_at
                ));
            }
        }
    }

    fn snapshot_observed(&self) -> Vec<String> {
        self.observed.lock().unwrap().clone()
    }

    fn set_languages_result(&self, result: Option<Result<Vec<ArrLanguage>, ArrError>>) {
        self.state.lock().unwrap().languages_result = result;
    }

    fn set_profiles_result(&self, result: Option<Result<Vec<QualityProfile>, ArrError>>) {
        self.state.lock().unwrap().profiles_result = result;
    }

    fn reset_calls(&self) {
        let mut state = self.state.lock().unwrap();
        state.history_calls.clear();
        state.mark_failed_calls.clear();
        state.delete_calls.clear();
        state.search_episodes_calls.clear();
        state.search_movies_calls.clear();
        state.command_status_calls.clear();
        state.release_push_calls = 0;
        self.observed.lock().unwrap().clear();
    }

    fn history_calls(&self) -> Vec<HistoryQuery> {
        self.state.lock().unwrap().history_calls.clone()
    }

    fn mark_failed_calls(&self) -> Vec<i64> {
        self.state.lock().unwrap().mark_failed_calls.clone()
    }

    fn delete_calls(&self) -> Vec<(InstanceKind, i64)> {
        self.state.lock().unwrap().delete_calls.clone()
    }

    fn search_episodes_calls(&self) -> Vec<Vec<i64>> {
        self.state.lock().unwrap().search_episodes_calls.clone()
    }

    fn search_movies_calls(&self) -> Vec<Vec<i64>> {
        self.state.lock().unwrap().search_movies_calls.clone()
    }

    fn command_status_calls(&self) -> Vec<i64> {
        self.state.lock().unwrap().command_status_calls.clone()
    }

    fn release_push_calls(&self) -> usize {
        self.state.lock().unwrap().release_push_calls
    }
}

#[async_trait]
impl ArrClient for StubArrClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }

    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }

    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        match &self.state.lock().unwrap().languages_result {
            Some(result) => result.clone(),
            None => Ok(Vec::new()),
        }
    }

    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        match &self.state.lock().unwrap().profiles_result {
            Some(result) => result.clone(),
            None => Ok(Vec::new()),
        }
    }

    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }

    async fn series(&self, _id: i64) -> Result<Series, ArrError> {
        Ok(Series::default())
    }

    async fn movie(&self, _id: i64) -> Result<Movie, ArrError> {
        Ok(Movie {
            quality_profile_id: self.state.lock().unwrap().movie_profile_id,
            ..Movie::default()
        })
    }

    async fn episode(&self, _id: i64) -> Result<Episode, ArrError> {
        Ok(Episode::default())
    }

    async fn episodes_for_series(&self, _series_id: i64) -> Result<Vec<Episode>, ArrError> {
        Ok(Vec::new())
    }

    async fn episode_file(&self, _id: i64) -> Result<EpisodeFile, ArrError> {
        Ok(EpisodeFile::default())
    }

    async fn movie_file(&self, _id: i64) -> Result<MovieFile, ArrError> {
        Ok(MovieFile::default())
    }

    async fn history(&self, query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.history_calls.push(query.clone());
        if query.download_id.is_some() {
            if let Some(result) = &state.history_exact {
                return result.clone();
            }
            return Ok(HistoryPage::default());
        }
        if let Some(err) = &state.history_page_error {
            return Err(err.clone());
        }
        Ok(state
            .history_pages
            .get(&query.page)
            .cloned()
            .unwrap_or_default())
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(self.state.lock().unwrap().queue.clone())
    }

    async fn mark_failed(&self, history_id: i64) -> Result<(), ArrError> {
        let result = {
            let mut state = self.state.lock().unwrap();
            state.mark_failed_calls.push(history_id);
            state.mark_failed_result.clone()
        };
        result
    }

    async fn delete_file(
        &self,
        kind: InstanceKind,
        file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        let result = {
            let mut state = self.state.lock().unwrap();
            state.delete_calls.push((kind, file_id));
            state.delete_result.clone()
        };
        result
    }

    async fn search_episodes(&self, episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.state
            .lock()
            .unwrap()
            .search_episodes_calls
            .push(episode_ids.to_vec());
        self.observe_item("search_episodes").await;
        let result = self.state.lock().unwrap().search_episodes_result.clone();
        result
    }

    async fn search_movies(&self, movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.state
            .lock()
            .unwrap()
            .search_movies_calls
            .push(movie_ids.to_vec());
        self.observe_item("search_movies").await;
        let result = self.state.lock().unwrap().search_movies_result.clone();
        result
    }

    async fn command_status(&self, command_id: i64) -> Result<CommandStatus, ArrError> {
        self.state
            .lock()
            .unwrap()
            .command_status_calls
            .push(command_id);
        self.observe_item("command_status").await;
        let mut state = self.state.lock().unwrap();
        if state.command_status_results.is_empty() {
            Ok(CommandStatus {
                id: command_id,
                name: String::new(),
                status: CommandState::Completed,
                result: None,
            })
        } else if state.command_status_results.len() > 1 {
            state.command_status_results.remove(0)
        } else {
            state.command_status_results[0].clone()
        }
    }

    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        self.state.lock().unwrap().release_push_calls += 1;
        Err(ArrError::unsupported("release_push"))
    }
}

struct TestEnv {
    _dir: tempfile::TempDir,
    _script_path: PathBuf,
    store: Arc<Store>,
    stub: Arc<StubArrClient>,
    engine: Engine,
    db_path: PathBuf,
}

impl TestEnv {
    async fn new(
        mode: EngineMode,
        kind: InstanceKind,
        tweak_cfg: impl FnOnce(&mut Config),
        tweak_stub: impl FnOnce(&mut StubState),
    ) -> TestEnv {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        let mut cfg = base_config(mode, kind);
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        tweak_cfg(&mut cfg);
        let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));
        let probe = Arc::new(
            ProbeService::new(
                &cfg.probe,
                &cfg.language,
                &cfg.path_map,
                Some(script.clone()),
            )
            .unwrap(),
        );
        let db_path = dir.path().join("ledger.db");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let mut state = StubState::default();
        tweak_stub(&mut state);
        let stub = Arc::new(StubArrClient::new(state));
        let instance_name = cfg.instances[0].name.clone();
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert(instance_name, stub.clone());
        let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
            .await
            .unwrap();
        TestEnv {
            _dir: dir,
            _script_path: script,
            store,
            stub,
            engine,
            db_path,
        }
    }

    fn observe(&self, item_key: &str) {
        *self.stub.observer.lock().unwrap() = Some(Observer {
            store: self.store.clone(),
            item_key: item_key.to_string(),
        });
    }

    async fn accept(
        &self,
        payload: &DownloadPayload,
        now_ms: i64,
    ) -> sonarri18n::engine::ProcessResult {
        self.engine.accept_download(payload, now_ms).await.unwrap()
    }

    async fn process(&self, item_key: &str, now_ms: i64) -> sonarri18n::engine::ProcessResult {
        self.engine.process_item(item_key, now_ms).await.unwrap()
    }

    async fn item(&self, item_key: &str) -> sonarri18n::store::ItemRow {
        self.store.get_item(item_key).await.unwrap().unwrap()
    }

    async fn actions(&self, item_key: &str) -> Vec<sonarri18n::store::ActionRow> {
        let row = self.item(item_key).await;
        self.store.list_actions(row.pk).await.unwrap()
    }

    async fn delete_actions(&self, item_key: &str) {
        let row = self.item(item_key).await;
        let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", self.db_path.display()))
            .await
            .unwrap();
        sqlx::query("DELETE FROM actions WHERE item_pk=?")
            .bind(row.pk)
            .execute(&pool)
            .await
            .unwrap();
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

fn http_client(server: &MockServer, kind: InstanceKind) -> sonarri18n::arr::HttpArrClient {
    let (name, api_key_env) = match kind {
        InstanceKind::Sonarr => ("sonarr-main", "SONARR_API_KEY"),
        InstanceKind::Radarr => ("radarr-main", "RADARR_API_KEY"),
    };
    let instance = InstanceConfig {
        kind,
        name: name.to_string(),
        base_url: server.uri(),
        url_base: String::new(),
        api_key_env: api_key_env.to_string(),
        default_languages: None,
        check_mode: None,
    };
    sonarri18n::arr::HttpArrClient::new(&instance, API_KEY.to_string(), reqwest::Client::new())
}

async fn delete_response(
    kind: InstanceKind,
    status: u16,
    body: &str,
) -> Result<DeleteOutcome, ArrError> {
    let server = MockServer::start().await;
    let (path, file_id) = match kind {
        InstanceKind::Sonarr => ("/api/v3/episodefile/42", 42),
        InstanceKind::Radarr => ("/api/v3/moviefile/88", 88),
    };
    v3_stub("DELETE", path, API_KEY)
        .respond_with(ResponseTemplate::new(status).set_body_string(body))
        .mount(&server)
        .await;
    let client = http_client(&server, kind);
    let result = client.delete_file(kind, file_id).await;
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests.len(),
        1,
        "delete mutating call must not be retried"
    );
    assert_eq!(requests[0].method.as_str(), "DELETE");
    assert_eq!(requests[0].url.path(), path);
    result
}

#[tokio::test]
async fn mark_failed_selects_latest_download_and_mutates_in_enforce_only() {
    // Accepted 2xx: selects latest eventType=download (case-insensitive) by date and waits.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.history_exact = Some(Ok(history_failed_page()));
            stub.mark_failed_result = Ok(());
        },
    )
    .await;
    let p = sonarr_payload();
    let result = env.accept(&p, NOW).await;
    assert_eq!(result.notifications.len(), 1);
    assert_eq!(result.notifications[0].event, ItemNotifyEvent::Fail);
    assert_eq!(result.notifications[0].state, "Fail");
    assert_eq!(result.notifications[0].reason, "mismatch");
    assert!(result.notifications[0].actions.is_empty());

    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 60_000));
    assert_eq!(row.round_started_at, Some(NOW));
    assert_eq!(row.lease_owner, None);
    assert_eq!(row.lease_expires_at, None);
    assert_eq!(env.stub.mark_failed_calls(), vec![302]);
    assert!(env.stub.delete_calls().is_empty());
    assert!(env.stub.search_episodes_calls().is_empty());
    assert!(env.stub.search_movies_calls().is_empty());
    assert!(env.stub.command_status_calls().is_empty());
    assert_eq!(env.stub.release_push_calls(), 0);
    let history_calls = env.stub.history_calls();
    assert_eq!(history_calls.len(), 1);
    assert_eq!(history_calls[0].download_id.as_deref(), Some("dl-1"));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "mark_failed");
    assert_eq!(actions[0].outcome, ActionOutcome::Success);
    assert_eq!(actions[0].attempt_no, 1);
    assert!(actions[0].detail_json.contains("302"));
    assert!(actions[0].detail_json.contains("dl-1"));

    // Rejected 4xx proceeds to the same wait path.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.history_exact = Some(Ok(history_failed_page()));
            stub.mark_failed_result = Err(ArrError::new(ArrErrorKind::Rejected, Some(400), "bad"));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 60_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Rejected);

    // No history record records no-op and proceeds to the same wait path.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.history_exact = Some(Ok(HistoryPage::default()));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.next_action_at, Some(NOW + 60_000));
    assert!(env.stub.mark_failed_calls().is_empty());
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert!(actions[0].detail_json.contains("no_history_record"));

    // 5xx ends the round (at cap below max: cooldown wait).
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.history_exact = Some(Ok(history_failed_page()));
            stub.mark_failed_result = Err(ArrError::new(ArrErrorKind::Http5xx, Some(500), "boom"));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Error);

    // History lookup 5xx also ends the round.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.history_exact = Some(Err(ArrError::new(
                ArrErrorKind::Http5xx,
                Some(500),
                "history down",
            )));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Error);

    // dry_run never calls history/failed, delete, command, or release/push.
    let env = TestEnv::new(
        EngineMode::DryRun,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = true;
            cfg.remediation.arr_search = true;
            cfg.remediation.hydra_fallback = true;
            cfg.hydra = Some(HydraConfig::default());
        },
        |_| {},
    )
    .await;
    let p = sonarr_payload();
    let result = env.accept(&p, NOW).await;
    assert_eq!(result.notifications.len(), 1);
    assert_eq!(
        result.notifications[0].event,
        ItemNotifyEvent::WouldRemediate
    );
    assert!(result.notifications[0].actions.is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    let actions = env.actions(&p.item_key).await;
    let steps: Vec<&str> = actions.iter().map(|a| a.step.as_str()).collect();
    assert_eq!(
        steps,
        vec!["mark_failed", "delete_file", "arr_search", "hydra_push"]
    );
    assert!(actions
        .iter()
        .all(|action| action.outcome == ActionOutcome::Intent));
    assert!(env.stub.history_calls().is_empty());
    assert!(env.stub.mark_failed_calls().is_empty());
    assert!(env.stub.delete_calls().is_empty());
    assert!(env.stub.search_episodes_calls().is_empty());
    assert!(env.stub.search_movies_calls().is_empty());
    assert!(env.stub.command_status_calls().is_empty());
    assert_eq!(env.stub.release_push_calls(), 0);
}

#[tokio::test]
async fn delete_is_independent_of_arr_search_and_maps_404() {
    // HTTP client status mapping and exact requests.
    assert_eq!(
        delete_response(InstanceKind::Sonarr, 204, "").await,
        Ok(DeleteOutcome::Deleted)
    );
    assert_eq!(
        delete_response(InstanceKind::Radarr, 200, "").await,
        Ok(DeleteOutcome::Deleted)
    );
    assert_eq!(
        delete_response(InstanceKind::Sonarr, 404, "not found").await,
        Ok(DeleteOutcome::AlreadyGone)
    );
    match delete_response(InstanceKind::Radarr, 422, "bad file").await {
        Ok(DeleteOutcome::Rejected { status, message }) => {
            assert_eq!(status, 422);
            assert!(message.contains("HTTP 422"));
            assert!(message.contains("bad file"));
        }
        other => panic!("expected rejected outcome, got {other:?}"),
    }
    let unauthorized = delete_response(InstanceKind::Sonarr, 401, "no").await;
    assert!(matches!(
        unauthorized,
        Err(ArrError {
            kind: ArrErrorKind::Unauthorized,
            status: Some(401),
            ..
        })
    ));
    let forbidden = delete_response(InstanceKind::Sonarr, 403, "no").await;
    assert!(matches!(
        forbidden,
        Err(ArrError {
            kind: ArrErrorKind::Unauthorized,
            status: Some(403),
            ..
        })
    ));
    let server_error = delete_response(InstanceKind::Sonarr, 500, "boom").await;
    assert!(matches!(
        server_error,
        Err(ArrError {
            kind: ArrErrorKind::Http5xx,
            status: Some(500),
            ..
        })
    ));

    // Mark failed request: POST with no body.
    let server = MockServer::start().await;
    v3_stub("POST", "/api/v3/history/failed/302", API_KEY)
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let client = http_client(&server, InstanceKind::Sonarr);
    client.mark_failed(302).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method.as_str(), "POST");
    assert_eq!(requests[0].url.path(), "/api/v3/history/failed/302");
    assert!(requests[0].body.is_empty());

    // EpisodeSearch includes all episode ids.
    let server = MockServer::start().await;
    v3_stub("POST", "/api/v3/command", API_KEY)
        .respond_with(fixture_response("command.json"))
        .mount(&server)
        .await;
    let client = http_client(&server, InstanceKind::Sonarr);
    let command = client.search_episodes(&[7, 8]).await.unwrap();
    assert_eq!(command.id, 901);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_v3_request(&server, "POST", "/api/v3/command", API_KEY).await;
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["name"], "EpisodeSearch");
    assert_eq!(body["episodeIds"], serde_json::json!([7, 8]));

    // MoviesSearch includes movieIds.
    let server = MockServer::start().await;
    v3_stub("POST", "/api/v3/command", API_KEY)
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"id":902,"name":"MoviesSearch"}"#),
        )
        .mount(&server)
        .await;
    let client = http_client(&server, InstanceKind::Radarr);
    let command = client.search_movies(&[9]).await.unwrap();
    assert_eq!(command.id, 902);
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["name"], "MoviesSearch");
    assert_eq!(body["movieIds"], serde_json::json!([9]));

    // Command status reads the exact command id path.
    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/command/901", API_KEY)
        .respond_with(fixture_response("command.json"))
        .mount(&server)
        .await;
    let client = http_client(&server, InstanceKind::Sonarr);
    let status = client.command_status(901).await.unwrap();
    assert_eq!(status.id, 901);
    assert_eq!(status.status, CommandState::Completed);

    // delete_wrong_file=true in enforce deletes even when arr_search=false;
    // delete_wrong_file=false skips deletion.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = true;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.delete_result = Ok(DeleteOutcome::Deleted);
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    assert_eq!(env.stub.delete_calls(), vec![(InstanceKind::Sonarr, 42)]);
    assert!(env.stub.search_episodes_calls().is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "delete_file");
    assert_eq!(actions[0].outcome, ActionOutcome::Success);

    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = true;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = false;
        },
        |stub| {
            stub.history_exact = Some(Ok(history_failed_page()));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    assert!(env.stub.delete_calls().is_empty());
    let actions = env.actions(&p.item_key).await;
    let steps: Vec<&str> = actions.iter().map(|a| a.step.as_str()).collect();
    assert_eq!(steps, vec!["mark_failed"]);

    // Engine outcome mapping for delete.
    let cases = [
        (Ok(DeleteOutcome::AlreadyGone), ActionOutcome::Success),
        (
            Ok(DeleteOutcome::Rejected {
                status: 422,
                message: "bad file".to_string(),
            }),
            ActionOutcome::Rejected,
        ),
        (
            Err(ArrError::new(ArrErrorKind::Unauthorized, Some(401), "no")),
            ActionOutcome::Error,
        ),
        (
            Err(ArrError::new(ArrErrorKind::Http5xx, Some(500), "boom")),
            ActionOutcome::Error,
        ),
    ];
    for (result, expected_outcome) in cases {
        let env = TestEnv::new(
            EngineMode::Enforce,
            InstanceKind::Sonarr,
            |cfg| {
                cfg.remediation.mark_failed = false;
                cfg.remediation.delete_wrong_file = true;
                cfg.remediation.arr_search = false;
            },
            |stub| {
                stub.delete_result = result;
            },
        )
        .await;
        let p = sonarr_payload();
        env.accept(&p, NOW).await;
        let actions = env.actions(&p.item_key).await;
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].step, "delete_file");
        assert_eq!(actions[0].outcome, expected_outcome);
        let row = env.item(&p.item_key).await;
        assert_eq!(row.state, ItemState::WaitingAction);
        assert_eq!(row.current_step, None);
        assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
        assert_eq!(env.stub.delete_calls().len(), 1);
    }
}

#[tokio::test]
async fn arr_search_persists_command_id_before_poll_and_resumes_without_repost() {
    // Sonarr EpisodeSearch writes intent before POST and persists id before polling.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |_| {},
    )
    .await;
    let p = sonarr_payload();
    env.observe(&p.item_key);
    let result = env.accept(&p, NOW).await;
    assert_eq!(result.notifications.len(), 1);
    assert_eq!(result.notifications[0].event, ItemNotifyEvent::Fail);
    assert_eq!(env.stub.search_episodes_calls(), vec![vec![7, 8]]);
    assert_eq!(env.stub.command_status_calls(), vec![901]);
    let observed = env.stub.snapshot_observed();
    assert_eq!(observed.len(), 2);
    assert_eq!(
        observed[0],
        "search_episodes|step=Some(ArrSearch)|cmd=None|issued=None"
    );
    assert_eq!(
        observed[1],
        "command_status|step=Some(ArrSearch)|cmd=Some(901)|issued=Some(1700000000000)"
    );
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.arr_command_id, None);
    assert_eq!(row.arr_search_issued_at, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "arr_search");
    assert_eq!(actions[0].outcome, ActionOutcome::Success);
    assert!(actions[0].detail_json.contains("901"));
    assert!(actions[0].detail_json.contains("7"));

    // Radarr MoviesSearch includes movieIds.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Radarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |_| {},
    )
    .await;
    let p = radarr_payload();
    env.accept(&p, NOW).await;
    assert_eq!(env.stub.search_movies_calls(), vec![vec![9]]);
    assert_eq!(env.stub.command_status_calls(), vec![902]);
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "arr_search");
    assert_eq!(actions[0].outcome, ActionOutcome::Success);
    assert!(actions[0].detail_json.contains("902"));
    assert!(actions[0].detail_json.contains("9"));

    // Resume with persisted command id polls GET /command/{id}, never re-POSTs,
    // and measures remaining wait delay from arr_search_issued_at.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |_| {},
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let mut row = env.item(&p.item_key).await;
    row.state = ItemState::WaitingAction;
    row.current_step = Some(RemediationStep::ArrSearch);
    row.recheck_next_step = None;
    row.arr_command_id = Some(901);
    row.arr_search_issued_at = Some(NOW - 10_000);
    row.next_action_at = Some(NOW);
    row.round_started_at = Some(NOW - 20_000);
    row.lease_owner = None;
    row.lease_expires_at = None;
    env.store.save_item(&row, NOW).await.unwrap();
    env.stub.reset_calls();
    env.process(&p.item_key, NOW).await;
    assert!(env.stub.search_episodes_calls().is_empty());
    assert_eq!(env.stub.command_status_calls(), vec![901]);
    let row = env.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.arr_command_id, None);
    assert_eq!(row.arr_search_issued_at, None);
    assert_eq!(row.next_action_at, Some(NOW + 290_000));
    assert_eq!(env.actions(&p.item_key).await.len(), 1);

    // Command 404/expired => no-grab advance, no reissue in same attempt.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |stub| {
            stub.command_status_results = vec![Err(ArrError::new(
                ArrErrorKind::NotFound,
                Some(404),
                "command not found",
            ))];
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    assert_eq!(env.stub.search_episodes_calls().len(), 1);
    assert_eq!(env.stub.command_status_calls(), vec![901]);
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.arr_command_id, None);
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Success);

    // Crash with id NULL, current_step=arr_search, no success action:
    // a grab in history after round_started_at marks the step done without re-POST.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |_| {},
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    env.delete_actions(&p.item_key).await;
    let mut row = env.item(&p.item_key).await;
    row.state = ItemState::WaitingAction;
    row.current_step = Some(RemediationStep::ArrSearch);
    row.recheck_next_step = None;
    row.arr_command_id = None;
    row.arr_search_issued_at = None;
    row.round_started_at = Some(NOW - 5_000);
    row.next_action_at = Some(NOW);
    row.lease_owner = None;
    row.lease_expires_at = None;
    env.store.save_item(&row, NOW).await.unwrap();
    env.stub.reset_calls();
    env.stub.state.lock().unwrap().history_pages.insert(
        1,
        HistoryPage {
            page: 1,
            page_size: 100,
            total_records: 1,
            records: vec![HistoryRecord {
                id: 500,
                download_id: Some("new-grab".to_string()),
                date: "2023-11-14T22:13:18Z".to_string(),
                event_type: "Grab".to_string(),
                source_title: "Replacement".to_string(),
                ..HistoryRecord::default()
            }],
        },
    );
    env.process(&p.item_key, NOW).await;
    assert!(env.stub.search_episodes_calls().is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "arr_search");
    assert_eq!(actions[0].outcome, ActionOutcome::Success);
    assert!(actions[0].detail_json.contains("grab_detected"));

    // Same crash with no grab re-POSTs exactly once.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |_| {},
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    env.delete_actions(&p.item_key).await;
    let mut row = env.item(&p.item_key).await;
    row.state = ItemState::WaitingAction;
    row.current_step = Some(RemediationStep::ArrSearch);
    row.recheck_next_step = None;
    row.arr_command_id = None;
    row.arr_search_issued_at = None;
    row.round_started_at = Some(NOW - 5_000);
    row.next_action_at = Some(NOW);
    row.lease_owner = None;
    row.lease_expires_at = None;
    env.store.save_item(&row, NOW).await.unwrap();
    env.stub.reset_calls();
    env.process(&p.item_key, NOW).await;
    assert_eq!(env.stub.search_episodes_calls(), vec![vec![7, 8]]);
    assert_eq!(env.stub.command_status_calls(), vec![901]);
    let row = env.item(&p.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Success);

    // arr_search rejected 4xx advances to round end/Hydra; 5xx ends the round;
    // round end at max_attempts becomes DoneExhausted/remediation_exhausted.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |stub| {
            stub.search_episodes_result =
                Err(ArrError::new(ArrErrorKind::Rejected, Some(400), "bad"));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    assert!(env.stub.command_status_calls().is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Rejected);

    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |stub| {
            stub.search_episodes_result =
                Err(ArrError::new(ArrErrorKind::Http5xx, Some(500), "boom"));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    assert!(env.stub.command_status_calls().is_empty());
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let actions = env.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].outcome, ActionOutcome::Error);

    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |cfg| {
            cfg.engine.max_attempts = 1;
            cfg.remediation.mark_failed = false;
            cfg.remediation.delete_wrong_file = false;
            cfg.remediation.arr_search = true;
        },
        |stub| {
            stub.search_episodes_result =
                Err(ArrError::new(ArrErrorKind::Rejected, Some(400), "bad"));
        },
    )
    .await;
    let p = sonarr_payload();
    let result = env.accept(&p, NOW).await;
    assert!(result.notifications.iter().any(|trigger| {
        trigger.event == ItemNotifyEvent::RemediationExhausted
            && trigger.state == "DoneExhausted"
            && trigger.reason == "attempts_exhausted"
            && trigger.actions == vec!["arr_search".to_string()]
    }));
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneExhausted);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, None);
    assert_eq!(row.lease_owner, None);
    assert_eq!(
        env.notify_count(&p.item_key, "DoneExhausted", "attempts_exhausted")
            .await,
        1
    );
}

#[tokio::test]
async fn incomplete_boot_cache_yields_unknown_and_refresh_restores_derivation() {
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |_| {},
        |state| {
            state.languages_result = Some(Err(ArrError::new(
                ArrErrorKind::Http5xx,
                Some(500),
                "HTTP 500",
            )));
        },
    )
    .await;
    assert!(!env.engine.cache_complete("sonarr-main"));
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.reason, Some(ReasonCode::NoExpectedLanguage));
    assert_eq!(row.expected_json, "[]");
    assert!(env.stub.mark_failed_calls().is_empty());
    assert!(env.stub.delete_calls().is_empty());
    assert!(env.stub.search_episodes_calls().is_empty());

    // Endpoint fixed + refresh: derivation works again (config default en).
    env.stub.set_languages_result(Some(Ok(Vec::new())));
    assert!(env.engine.refresh_instance_cache("sonarr-main").await);
    assert!(env.engine.cache_complete("sonarr-main"));
    let mut p2 = sonarr_payload();
    p2.file_id = Some(43);
    p2.download_id = Some("dl-2".to_string());
    env.accept(&p2, NOW).await;
    let row = env.item(&p2.item_key).await;
    assert_eq!(row.expected_json, "[\"en\"]");
    assert_ne!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(env.stub.delete_calls().len(), 1);
}

#[tokio::test]
async fn refresh_revives_cache_incomplete_unknown_and_rederives() {
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |_| {},
        |state| {
            state.languages_result = Some(Err(ArrError::new(
                ArrErrorKind::Http5xx,
                Some(500),
                "HTTP 500",
            )));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert!(row.cache_incomplete);
    assert_eq!(row.annotation, None);
    // Both markers at once: the lookup annotation must neither suppress
    // nor be consumed by revival (flag and annotation are independent).
    let mut row = env.item(&p.item_key).await;
    row.annotation = Some("episodefile_lookup_failed".to_string());
    env.store.save_item(&row, NOW).await.unwrap();

    env.stub.set_languages_result(Some(Ok(Vec::new())));
    assert!(
        env.engine
            .refresh_instance_cache_at("sonarr-main", NOW)
            .await
    );
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::Pending);
    assert!(!row.cache_incomplete);
    assert_eq!(
        row.annotation.as_deref(),
        Some("episodefile_lookup_failed"),
        "annotation preserved across revival"
    );
    assert_eq!(row.expected_json, "[\"en\"]");
    assert_eq!(row.probe_retries, 0);

    // Revived item now processes normally (JPN audio fails en in enforce).
    env.process(&p.item_key, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_ne!(row.state, ItemState::DoneUnknown);
    assert_eq!(env.stub.delete_calls().len(), 1);
}

#[tokio::test]
async fn boot_load_revives_cache_incomplete_unknown_from_previous_run() {
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Sonarr,
        |_| {},
        |state| {
            state.languages_result = Some(Err(ArrError::new(
                ArrErrorKind::Http5xx,
                Some(500),
                "HTTP 500",
            )));
        },
    )
    .await;
    let p = sonarr_payload();
    env.accept(&p, NOW).await;
    assert!(env.item(&p.item_key).await.cache_incomplete);

    // "Restart" over the same DB with the languages endpoint healthy:
    // Engine::new loads the cache and revives the terminal item at boot.
    env.stub.set_languages_result(Some(Ok(Vec::new())));
    let mut cfg = base_config(EngineMode::Enforce, InstanceKind::Sonarr);
    cfg.path_map.insert(
        "/media".to_string(),
        env._dir.path().join("media").to_string_lossy().into_owned(),
    );
    let probe = Arc::new(
        ProbeService::new(
            &cfg.probe,
            &cfg.language,
            &cfg.path_map,
            Some(env._script_path.clone()),
        )
        .unwrap(),
    );
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), env.stub.clone());
    let engine2 = Engine::new(env.store.clone(), Arc::new(cfg), probe, clients)
        .await
        .unwrap();
    assert!(engine2.cache_complete("sonarr-main"));
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::Pending);
    assert!(!row.cache_incomplete);
    assert_eq!(row.expected_json, "[\"en\"]");
}

fn ja_profile() -> QualityProfile {
    QualityProfile {
        id: 1,
        name: "Japanese".to_string(),
        language: Some(LanguageRef::Name("Japanese".to_string())),
        format_items: Vec::new(),
    }
}

fn languages_500(state: &mut StubState) {
    state.languages_result = Some(Err(ArrError::new(
        ArrErrorKind::Http5xx,
        Some(500),
        "HTTP 500",
    )));
    state.movie_profile_id = Some(1);
}

#[tokio::test]
async fn revival_rederives_real_radarr_profile_language_not_english_default() {
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Radarr,
        |_| {},
        languages_500,
    )
    .await;
    let mut p = radarr_payload();
    p.quality_profile_id = Some(1);
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert!(row.cache_incomplete);
    assert_eq!(row.expected_json, "[]");
    assert!(env.stub.delete_calls().is_empty());
    assert!(env.stub.search_movies_calls().is_empty());

    // Cache completes with the real ja profile; revival must re-derive
    // ja from the fetched movie's profile, never the English default.
    env.stub.set_languages_result(Some(Ok(Vec::new())));
    env.stub.set_profiles_result(Some(Ok(vec![ja_profile()])));
    assert!(
        env.engine
            .refresh_instance_cache_at("radarr-main", NOW)
            .await
    );
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::Pending);
    assert!(!row.cache_incomplete);
    assert_eq!(row.expected_json, "[\"ja\"]");

    env.process(&p.item_key, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DonePass, "ja file passes ja profile");
    assert_eq!(env.stub.delete_calls().len(), 0);
    assert_eq!(env.stub.search_movies_calls().len(), 0);
    assert!(env.stub.mark_failed_calls().is_empty());
}

#[tokio::test]
async fn revival_with_unresolved_profile_stays_unknown_with_zero_mutations() {
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Radarr,
        |_| {},
        languages_500,
    )
    .await;
    let mut p = radarr_payload();
    p.quality_profile_id = Some(1);
    env.accept(&p, NOW).await;
    assert_eq!(env.item(&p.item_key).await.state, ItemState::DoneUnknown);

    // Cache loads "complete" but profile 1 is absent: revival must not
    // fall through to the English default.
    env.stub.set_languages_result(Some(Ok(Vec::new())));
    env.stub.set_profiles_result(Some(Ok(Vec::new())));
    assert!(
        env.engine
            .refresh_instance_cache_at("radarr-main", NOW)
            .await
    );
    let row = env.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert!(row.cache_incomplete);
    assert_eq!(row.expected_json, "[]");
    env.process(&p.item_key, NOW).await;
    assert_eq!(env.item(&p.item_key).await.state, ItemState::DoneUnknown);
    assert_eq!(env.stub.delete_calls().len(), 0);
    assert_eq!(env.stub.search_movies_calls().len(), 0);
    assert!(env.stub.mark_failed_calls().is_empty());
}

#[tokio::test]
async fn webhook_entry_refresh_derives_real_profile_without_polling() {
    // Polling disabled (webhook-only deployment): accept_download itself
    // must refresh an incomplete cache before deriving.
    let env = TestEnv::new(
        EngineMode::Enforce,
        InstanceKind::Radarr,
        |cfg| cfg.polling.enabled = false,
        languages_500,
    )
    .await;
    assert!(!env.engine.cache_complete("radarr-main"));
    env.stub.set_languages_result(Some(Ok(Vec::new())));
    env.stub.set_profiles_result(Some(Ok(vec![ja_profile()])));
    let mut p = radarr_payload();
    p.quality_profile_id = Some(1);
    env.accept(&p, NOW).await;
    let row = env.item(&p.item_key).await;
    assert_eq!(
        row.expected_json, "[\"ja\"]",
        "real profile, no English fallback"
    );
    assert_eq!(row.state, ItemState::DonePass);
    assert!(!row.cache_incomplete);
    assert_eq!(env.stub.delete_calls().len(), 0);
    assert_eq!(env.stub.search_movies_calls().len(), 0);
}
