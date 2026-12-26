mod common;

use async_trait::async_trait;
use common::{arr_fixture, ffprobe_json_body, v3_stub, write_ffprobe_script};
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, EpisodeRef, HistoryPage, HistoryQuery, HistoryRecord,
    HttpArrClient, LanguageRef, ManualImportCandidate, ManualImportFile, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::{format_episode_label, DownloadPayload, Engine};
use sonarri18n::evidence::CheckMode;
use sonarri18n::health::{HealthRegistry, HealthyArrClient};
use sonarri18n::notify::NotifyService;
use sonarri18n::poller::Poller;
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{make_item_key, FileIdentity, ItemSeed, ItemState, RemediationStep, Store};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const NOW: i64 = 1_700_000_000_000; // 2023-11-14T22:13:20Z
const API_KEY: &str = "secret";
const ENG_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"eng"}}]}"#;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;

fn sonarr_instance() -> InstanceConfig {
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

fn radarr_instance() -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Radarr,
        name: "radarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "RADARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn err(kind: ArrErrorKind, status: u16) -> ArrError {
    ArrError::new(kind, Some(status), format!("HTTP {status}"))
}

#[derive(Debug, Clone, PartialEq)]
enum ForceCall {
    Queue,
    DeleteQueue {
        queue_id: i64,
        remove_from_client: bool,
        blocklist: bool,
    },
    Scan {
        kind: InstanceKind,
        path: String,
        download_client_id: Option<String>,
        import_mode: String,
    },
    Candidates {
        folder: String,
    },
    ManualImport {
        files: Vec<ManualImportFile>,
    },
}

#[derive(Default)]
struct ClientState {
    languages_fail: bool,
    always_full_page: Option<HistoryPage>,
    full_page_budget: Option<usize>,
    history_pages: HashMap<u32, HistoryPage>,
    history_calls: Vec<HistoryQuery>,
    episode_files: HashMap<i64, Result<EpisodeFile, ArrError>>,
    movie_files: HashMap<i64, Result<MovieFile, ArrError>>,
    episodes_by_series: HashMap<i64, Vec<Episode>>,
    episodes: HashMap<i64, Episode>,
    series: HashMap<i64, Series>,
    movies: HashMap<i64, Movie>,
    force_queue: Vec<QueueItem>,
    manual_import_candidates: HashMap<String, Result<Vec<ManualImportCandidate>, ArrError>>,
    scan_error: Option<ArrError>,
    force_calls: Vec<ForceCall>,
}

#[derive(Default)]
struct TestClient {
    state: Mutex<ClientState>,
}

impl TestClient {
    fn set_languages_fail(&self, fail: bool) {
        self.state.lock().unwrap().languages_fail = fail;
    }

    fn set_always_full_page(&self, page: HistoryPage) {
        self.state.lock().unwrap().always_full_page = Some(page);
    }

    fn set_full_page_budget(&self, page: HistoryPage, budget: usize) {
        let mut state = self.state.lock().unwrap();
        state.always_full_page = Some(page);
        state.full_page_budget = Some(budget);
    }

    fn set_history_page(&self, page: HistoryPage) {
        let mut state = self.state.lock().unwrap();
        let page_no = page.page;
        state.history_pages.insert(page_no, page);
    }

    fn set_episode_file(&self, file: EpisodeFile) {
        self.state
            .lock()
            .unwrap()
            .episode_files
            .insert(file.id, Ok(file));
    }

    fn set_episode_file_error(&self, id: i64, error: ArrError) {
        self.state
            .lock()
            .unwrap()
            .episode_files
            .insert(id, Err(error));
    }

    fn set_movie_file(&self, file: MovieFile) {
        self.state
            .lock()
            .unwrap()
            .movie_files
            .insert(file.id, Ok(file));
    }

    fn set_movie_file_error(&self, id: i64, error: ArrError) {
        self.state
            .lock()
            .unwrap()
            .movie_files
            .insert(id, Err(error));
    }

    fn set_movie(&self, movie: Movie) {
        self.state.lock().unwrap().movies.insert(movie.id, movie);
    }

    fn set_episodes_for_series(&self, series_id: i64, episodes: Vec<Episode>) {
        self.state
            .lock()
            .unwrap()
            .episodes_by_series
            .insert(series_id, episodes);
    }

    fn set_episode(&self, episode: Episode) {
        self.state
            .lock()
            .unwrap()
            .episodes
            .insert(episode.id, episode);
    }

    fn history_calls(&self) -> Vec<HistoryQuery> {
        self.state.lock().unwrap().history_calls.clone()
    }

    fn set_force_queue(&self, queue: Vec<QueueItem>) {
        self.state.lock().unwrap().force_queue = queue;
    }

    fn set_manual_import_candidates(&self, folder: &str, candidates: Vec<ManualImportCandidate>) {
        self.state
            .lock()
            .unwrap()
            .manual_import_candidates
            .insert(folder.to_string(), Ok(candidates));
    }

    fn set_scan_error(&self, error: ArrError) {
        self.state.lock().unwrap().scan_error = Some(error);
    }

    fn force_calls(&self) -> Vec<ForceCall> {
        self.state.lock().unwrap().force_calls.clone()
    }
}

#[async_trait]
impl ArrClient for TestClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }
    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }
    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        if self.state.lock().unwrap().languages_fail {
            Err(err(ArrErrorKind::Http5xx, 500))
        } else {
            Ok(Vec::new())
        }
    }
    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(Vec::new())
    }
    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }
    async fn series(&self, id: i64) -> Result<Series, ArrError> {
        let state = self.state.lock().unwrap();
        Ok(state.series.get(&id).cloned().unwrap_or_default())
    }
    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        let state = self.state.lock().unwrap();
        Ok(state.movies.get(&id).cloned().unwrap_or_default())
    }
    async fn episode(&self, id: i64) -> Result<Episode, ArrError> {
        let state = self.state.lock().unwrap();
        Ok(state.episodes.get(&id).cloned().unwrap_or_default())
    }
    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .episodes_by_series
            .get(&series_id)
            .cloned()
            .unwrap_or_default())
    }
    async fn episode_file(&self, id: i64) -> Result<EpisodeFile, ArrError> {
        let state = self.state.lock().unwrap();
        match state.episode_files.get(&id) {
            Some(result) => result.clone(),
            None => Err(err(ArrErrorKind::NotFound, 404)),
        }
    }
    async fn movie_file(&self, id: i64) -> Result<MovieFile, ArrError> {
        let state = self.state.lock().unwrap();
        match state.movie_files.get(&id) {
            Some(result) => result.clone(),
            None => Err(err(ArrErrorKind::NotFound, 404)),
        }
    }
    async fn history(&self, query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.history_calls.push(query.clone());
        if state.full_page_budget != Some(0) {
            if let Some(stored) = state.always_full_page.clone() {
                if let Some(budget) = &mut state.full_page_budget {
                    *budget -= 1;
                }
                let mut page = stored;
                page.page = query.page;
                return Ok(page);
            }
        }
        Ok(state
            .history_pages
            .get(&query.page)
            .cloned()
            .unwrap_or_default())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.force_calls.push(ForceCall::Queue);
        Ok(state.force_queue.clone())
    }
    async fn mark_failed(&self, _id: i64) -> Result<(), ArrError> {
        Err(ArrError::unsupported("mark_failed"))
    }
    async fn delete_file(&self, _k: InstanceKind, _id: i64) -> Result<DeleteOutcome, ArrError> {
        Err(ArrError::unsupported("delete_file"))
    }
    async fn search_episodes(&self, _ids: &[i64]) -> Result<SearchCommand, ArrError> {
        Err(ArrError::unsupported("search_episodes"))
    }
    async fn search_movies(&self, _ids: &[i64]) -> Result<SearchCommand, ArrError> {
        Err(ArrError::unsupported("search_movies"))
    }
    async fn command_status(&self, _id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus::default())
    }
    async fn release_push(&self, _p: &ReleasePush) -> Result<(), ArrError> {
        Err(ArrError::unsupported("release_push"))
    }
    async fn delete_queue_item(
        &self,
        queue_id: i64,
        remove_from_client: bool,
        blocklist: bool,
    ) -> Result<(), ArrError> {
        self.state
            .lock()
            .unwrap()
            .force_calls
            .push(ForceCall::DeleteQueue {
                queue_id,
                remove_from_client,
                blocklist,
            });
        Ok(())
    }
    async fn scan_downloaded(
        &self,
        kind: InstanceKind,
        path: &str,
        download_client_id: Option<&str>,
        import_mode: &str,
    ) -> Result<(), ArrError> {
        let mut state = self.state.lock().unwrap();
        state.force_calls.push(ForceCall::Scan {
            kind,
            path: path.to_string(),
            download_client_id: download_client_id.map(str::to_string),
            import_mode: import_mode.to_string(),
        });
        match &state.scan_error {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
    async fn manual_import_candidates(
        &self,
        folder: &str,
    ) -> Result<Vec<ManualImportCandidate>, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.force_calls.push(ForceCall::Candidates {
            folder: folder.to_string(),
        });
        match state.manual_import_candidates.get(folder).cloned() {
            Some(result) => result,
            None => Ok(Vec::new()),
        }
    }
    async fn manual_import(&self, files: &[ManualImportFile]) -> Result<(), ArrError> {
        self.state
            .lock()
            .unwrap()
            .force_calls
            .push(ForceCall::ManualImport {
                files: files.to_vec(),
            });
        Ok(())
    }
}

fn sonarr_file(
    id: i64,
    path: &str,
    size: i64,
    mtime: i64,
    episodes: &[(i64, i64, i64)],
) -> EpisodeFile {
    EpisodeFile {
        id,
        path: path.to_string(),
        size: Some(size),
        mtime: Some(mtime),
        languages: vec![LanguageRef::Name("English".to_string())],
        media_info: None,
        episodes: episodes
            .iter()
            .map(|(ep_id, season, number)| EpisodeRef {
                id: *ep_id,
                season_number: Some(*season as i32),
                episode_number: Some(*number as i32),
            })
            .collect(),
        ..EpisodeFile::default()
    }
}

fn episode_row(id: i64, file_id: Option<i64>) -> Episode {
    Episode {
        id,
        series_id: Some(7),
        season_number: Some(1),
        episode_number: Some(1),
        episode_file_id: file_id,
        has_file: file_id.is_some(),
    }
}

fn history_page(page: u32, total: u32, records: Vec<HistoryRecord>) -> HistoryPage {
    HistoryPage {
        page,
        page_size: 100,
        total_records: total,
        records,
    }
}

fn sonarr_record(id: i64, date: &str, download_id: &str) -> HistoryRecord {
    HistoryRecord {
        id,
        download_id: Some(download_id.to_string()),
        date: date.to_string(),
        event_type: "download".to_string(),
        source_title: "Test.Show.S01E01E02.1080p".to_string(),
        series_id: Some(7),
        episode_id: Some(3),
        episode_file_id: Some(42),
        movie_id: None,
        movie_file_id: None,
    }
}

fn radarr_record(id: i64, date: &str, download_id: &str) -> HistoryRecord {
    HistoryRecord {
        id,
        download_id: Some(download_id.to_string()),
        date: date.to_string(),
        event_type: "Download".to_string(),
        source_title: "Test.Movie.2021.1080p".to_string(),
        series_id: None,
        episode_id: None,
        episode_file_id: None,
        movie_id: Some(9),
        movie_file_id: Some(88),
    }
}

struct SeedSpec {
    item_key: String,
    instance: String,
    kind: InstanceKind,
    media_id: i64,
    title: String,
    episode_label: Option<String>,
    episode_ids: Vec<i64>,
    file_id: Option<i64>,
    download_id: Option<String>,
    path: Option<String>,
    size: Option<i64>,
    fingerprint: Option<String>,
    state: ItemState,
    probe_retries: u32,
    remediation_attempts: u32,
    guard_stops: u32,
    next_action_at: Option<i64>,
    current_step: Option<RemediationStep>,
    lease_owner: Option<String>,
    lease_expires_at: Option<i64>,
    annotation: Option<String>,
    cache_incomplete: bool,
}

fn seed_spec(item_key: String, kind: InstanceKind) -> SeedSpec {
    SeedSpec {
        item_key,
        instance: if kind == InstanceKind::Sonarr {
            "sonarr-main".to_string()
        } else {
            "radarr-main".to_string()
        },
        kind,
        media_id: if kind == InstanceKind::Sonarr { 7 } else { 9 },
        title: "Seeded".to_string(),
        episode_label: None,
        episode_ids: Vec::new(),
        file_id: None,
        download_id: Some("dl-seed".to_string()),
        path: None,
        size: None,
        fingerprint: None,
        state: ItemState::Pending,
        probe_retries: 0,
        remediation_attempts: 0,
        guard_stops: 0,
        next_action_at: None,
        current_step: None,
        lease_owner: None,
        lease_expires_at: None,
        annotation: None,
        cache_incomplete: false,
    }
}

async fn seed_item(store: &Store, spec: SeedSpec, now_ms: i64) -> sonarri18n::store::ItemRow {
    let seed = ItemSeed {
        item_key: spec.item_key.clone(),
        instance: spec.instance.clone(),
        kind: spec.kind,
        media_id: spec.media_id,
        title: spec.title.clone(),
        episode_label: spec.episode_label.clone(),
        episode_ids_json: serde_json::to_string(&spec.episode_ids).unwrap(),
        file_id: spec.file_id,
        download_id: spec.download_id.clone(),
        history_id: None,
        path: spec.path.clone(),
        size: spec.size,
        mtime_ns: None,
        inode: None,
        ctime_ns: None,
        file_fingerprint: spec.fingerprint.clone(),
        expected_json: "[\"en\"]".to_string(),
        check_mode: CheckMode::Any,
        verdict: None,
        reason: None,
        evidence_source: None,
        corroboration_json: None,
        state: spec.state,
        next_action_at: spec.next_action_at,
        annotation: spec.annotation.clone(),
        cache_incomplete: spec.cache_incomplete,
    };
    let row = store.upsert_item(&seed, now_ms).await.unwrap();
    let mut row = row;
    row.state = spec.state;
    row.probe_retries = spec.probe_retries;
    row.remediation_attempts = spec.remediation_attempts;
    row.guard_stops = spec.guard_stops;
    row.next_action_at = spec.next_action_at;
    row.current_step = spec.current_step;
    row.lease_owner = spec.lease_owner.clone();
    row.lease_expires_at = spec.lease_expires_at;
    row.annotation = spec.annotation.clone();
    store.save_item(&row, now_ms).await.unwrap();
    store.get_item(&spec.item_key).await.unwrap().unwrap()
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    engine: Arc<Engine>,
    poller: Poller,
    health: Arc<HealthRegistry>,
    client: Arc<TestClient>,
    notify_server: MockServer,
}

impl Env {
    async fn new(body: &str, wrap_health: bool, instances: Vec<InstanceConfig>) -> Env {
        Env::new_with(body, wrap_health, instances, |_| {}).await
    }

    async fn new_with(
        body: &str,
        wrap_health: bool,
        instances: Vec<InstanceConfig>,
        tweak: impl FnOnce(&mut Config),
    ) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        std::fs::write(media_dir.join("show2.mkv"), b"replacement-mkv").unwrap();
        std::fs::write(media_dir.join("movie.mkv"), b"fake-movie").unwrap();

        let notify_server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&notify_server)
            .await;

        let mut cfg = Config {
            instances: instances.clone(),
            ..Config::default()
        };
        cfg.notify.url = notify_server.uri();
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        tweak(&mut cfg);
        let config = Arc::new(cfg);

        let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(body));
        let probe = Arc::new(
            ProbeService::new(
                &config.probe,
                &config.language,
                &config.path_map,
                Some(script),
            )
            .unwrap(),
        );
        let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
        let health = Arc::new(HealthRegistry::new(&config.instances));
        let client = Arc::new(TestClient::default());

        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        for instance in &config.instances {
            if wrap_health {
                let tracker = health.tracker(&instance.name).unwrap();
                let wrapped: Arc<dyn ArrClient> = Arc::new(HealthyArrClient {
                    inner: client.clone(),
                    tracker,
                });
                clients.insert(instance.name.clone(), wrapped);
            } else {
                let plain: Arc<dyn ArrClient> = client.clone();
                clients.insert(instance.name.clone(), plain);
            }
        }
        let engine = Arc::new(
            Engine::new(store.clone(), config.clone(), probe, clients.clone())
                .await
                .unwrap(),
        );
        let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
        let poller = Poller::new(
            store.clone(),
            engine.clone(),
            config.clone(),
            clients,
            health.clone(),
            notify,
        );
        Env {
            _dir: dir,
            store,
            engine,
            poller,
            health,
            client,
            notify_server,
        }
    }

    async fn fingerprint(
        &self,
        instance: &str,
        kind: InstanceKind,
        file_id: i64,
        path: &str,
        size: i64,
        mtime: i64,
    ) -> String {
        let identity: FileIdentity = self
            .engine
            .file_identity_from_arr(
                instance,
                kind,
                Some(file_id),
                Some(path),
                Some(size),
                Some(mtime),
                Some("dl-seed".to_string()),
                None,
            )
            .await;
        identity.file_fingerprint.unwrap()
    }

    async fn notify_bodies(&self) -> Vec<serde_json::Value> {
        let requests = self.notify_server.received_requests().await.unwrap();
        requests
            .iter()
            .map(|r| serde_json::from_slice(&r.body).unwrap())
            .collect()
    }

    async fn item(&self, key: &str) -> sonarri18n::store::ItemRow {
        self.store.get_item(key).await.unwrap().unwrap()
    }
}

#[test]
fn episode_label_formats_sxxexx() {
    assert_eq!(format_episode_label(&[(1, 2)]), Some("S01E02".to_string()));
    assert_eq!(
        format_episode_label(&[(1, 3), (1, 2), (1, 2)]),
        Some("S01E02,S01E03".to_string())
    );
    assert_eq!(format_episode_label(&[]), None);
    assert_eq!(
        format_episode_label(&[(12, 123)]),
        Some("S12E123".to_string())
    );
}

#[tokio::test]
async fn sweep_paginates_oldest_first_and_advances_cursor_after_ingest() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance(), radarr_instance()]).await;
    env.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1), (4, 1, 2)],
    ));
    env.client.set_movie_file(MovieFile {
        id: 88,
        path: "/media/movie.mkv".to_string(),
        size: Some(100),
        mtime: Some(1_700_000_000),
        languages: vec![],
        media_info: None,
        ..MovieFile::default()
    });
    let mut grab = sonarr_record(12, "2023-11-14T02:00:00Z", "dl-grab");
    grab.event_type = "grab".to_string();
    // Page 1 intentionally out of order and full (100 records: the two
    // real records plus skipped padding grabs); page 2 carries the newest.
    let mut page1 = vec![
        grab,
        sonarr_record(11, "2023-11-14T01:00:00Z", "dl-sonarr-1"),
    ];
    for id in 100..198 {
        let mut pad = sonarr_record(id, "2023-11-14T01:30:00Z", "dl-pad");
        pad.event_type = "grab".to_string();
        page1.push(pad);
    }
    env.client.set_history_page(history_page(1, 101, page1));
    env.client.set_history_page(history_page(
        2,
        101,
        vec![radarr_record(13, "2023-11-14T03:00:00Z", "dl-radarr-1")],
    ));

    assert_eq!(
        env.store
            .get_meta("last_poll_cursor.sonarr-main")
            .await
            .unwrap(),
        None
    );
    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(report.ingested, 2, "grab record must be skipped");
    assert!(report.processed >= 2);

    // First sweep uses the 24h lookback since value.
    let calls = env.client.history_calls();
    assert!(
        calls
            .iter()
            .any(|q| q.since.as_deref() == Some("2023-11-13T22:13:20Z")
                && q.page == 1
                && q.page_size == 100),
        "expected lookback since on page 1: {calls:?}"
    );
    assert!(calls.iter().any(|q| q.page == 2));

    let sonarr_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3, 4]);
    let sonarr_row = env.item(&sonarr_key).await;
    assert_eq!(sonarr_row.episode_label.as_deref(), Some("S01E01,S01E02"));
    assert_eq!(sonarr_row.state, ItemState::DonePass);

    let radarr_key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    let radarr_row = env.item(&radarr_key).await;
    assert_eq!(radarr_row.episode_label, None);
    assert_eq!(radarr_row.state, ItemState::DonePass);

    let cursor: serde_json::Value = serde_json::from_str(
        &env.store
            .get_meta("last_poll_cursor.sonarr-main")
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(cursor["date"], "2023-11-14T03:00:00Z");
    assert_eq!(cursor["id"], 13);
    assert!(env
        .store
        .get_meta("first_run_done")
        .await
        .unwrap()
        .is_some());

    // Restart with the same cursor ingests zero new records.
    let second = env.poller.sweep_once(NOW + 1_000).await.unwrap();
    assert_eq!(second.ingested, 0);
}

#[tokio::test]
async fn sweep_paginates_history_page_fixture_over_http() {
    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/language", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/qualityprofile", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/customformat", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
        .mount(&server)
        .await;
    // Page 1 is full (100 records: one download plus padding grabs) so
    // pagination continues to page 2 under short-page break semantics.
    let mut page1_records = vec![serde_json::json!({
        "id": 11, "downloadId": "dl-sonarr-1", "date": "2023-11-14T01:00:00Z",
        "eventType": "download", "sourceTitle": "Test.Show.S01E01E02.1080p",
        "seriesId": 7, "episodeId": 3, "episodeFileId": 42
    })];
    for id in 100..199 {
        page1_records.push(serde_json::json!({
            "id": id, "downloadId": "dl-pad", "date": "2023-11-14T02:30:00Z",
            "eventType": "grab", "sourceTitle": "Other"
        }));
    }
    let page1_body = serde_json::json!({
        "page": 1, "pageSize": 100, "totalRecords": 101, "records": page1_records
    })
    .to_string();
    v3_stub(
        "GET",
        "/api/v3/history?since=2023-11-13T22:13:20Z&page=1&pageSize=100",
        API_KEY,
    )
    .respond_with(ResponseTemplate::new(200).set_body_string(page1_body))
    .mount(&server)
    .await;
    v3_stub(
        "GET",
        "/api/v3/history?since=2023-11-13T22:13:20Z&page=2&pageSize=100",
        API_KEY,
    )
    .respond_with(ResponseTemplate::new(200).set_body_string(
        r#"{"page":2,"pageSize":100,"totalRecords":101,"records":[{"id":14,"downloadId":"dl-grab-2","date":"2023-11-14T04:00:00Z","eventType":"grab","sourceTitle":"Other"}]}"#,
    ))
    .mount(&server)
    .await;
    v3_stub("GET", "/api/v3/episodefile/42", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_string(arr_fixture("episodefile.json")))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("tv/Test Show/Season 1");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("Test.Show.S01E01E02.1080p.mkv"), b"fake-mkv").unwrap();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(ENG_AUDIO));
    let probe = Arc::new(
        ProbeService::new(
            &Config::default().probe,
            &Config::default().language,
            &std::collections::BTreeMap::from([(
                "/tv".to_string(),
                dir.path().join("tv").to_string_lossy().into_owned(),
            )]),
            Some(script),
        )
        .unwrap(),
    );

    let mut instance = sonarr_instance();
    instance.base_url = server.uri();
    let mut cfg = Config {
        instances: vec![instance],
        ..Config::default()
    };
    cfg.path_map.insert(
        "/tv".to_string(),
        dir.path().join("tv").to_string_lossy().into_owned(),
    );
    let config = Arc::new(cfg);
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let http: Arc<dyn ArrClient> = Arc::new(HttpArrClient::new(
        &config.instances[0],
        API_KEY.to_string(),
        reqwest::Client::new(),
    ));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), http);
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe, clients.clone())
            .await
            .unwrap(),
    );
    let health = Arc::new(HealthRegistry::new(&config.instances));
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    let poller = Poller::new(store.clone(), engine, config, clients, health, notify);

    let report = poller.sweep_once(NOW).await.unwrap();
    assert_eq!(report.ingested, 1);
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3, 4]);
    let row = store.get_item(&key).await.unwrap().unwrap();
    assert_eq!(row.episode_label.as_deref(), Some("S01E01,S01E02"));
    let cursor: serde_json::Value = serde_json::from_str(
        &store
            .get_meta("last_poll_cursor.sonarr-main")
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(cursor["date"], "2023-11-14T04:00:00Z");
    assert_eq!(cursor["id"], 14);
}

#[tokio::test]
async fn episodefile_lookup_failure_falls_back_and_later_success_clears_annotation() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    env.client
        .set_episode_file_error(42, err(ArrErrorKind::NotFound, 404));
    env.client.set_episode(episode_row(3, Some(42)));
    env.client.set_history_page(history_page(
        1,
        1,
        vec![sonarr_record(11, "2023-11-14T01:00:00Z", "dl-sonarr-1")],
    ));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(report.ingested, 1);
    let fallback_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let row = env.item(&fallback_key).await;
    assert_eq!(row.annotation.as_deref(), Some("episodefile_lookup_failed"));
    assert_eq!(row.episode_label.as_deref(), Some("S01E01"));

    // Later successful lookup for the same single-episode key clears it.
    let mut single = episode_row(3, Some(42));
    single.season_number = Some(1);
    single.episode_number = Some(1);
    env.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1)],
    ));
    env.client.set_episodes_for_series(7, vec![single]);
    env.store
        .set_meta(
            "last_poll_cursor.sonarr-main",
            r#"{"date":"2023-11-13T00:00:00Z","id":0}"#,
            NOW,
        )
        .await
        .unwrap();
    let second = env.poller.sweep_once(NOW + 1_000).await.unwrap();
    assert_eq!(second.ingested, 1);
    let row = env.item(&fallback_key).await;
    assert_eq!(row.annotation, None);
    assert_eq!(row.state, ItemState::DonePass);
}

#[tokio::test]
async fn reconciliation_revives_terminal_items_and_skips_leased() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let old_fp = env
        .fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/show.mkv",
            100,
            1_700_000_000,
        )
        .await;
    let mut spec = seed_spec(key.clone(), InstanceKind::Sonarr);
    spec.episode_ids = vec![3];
    spec.episode_label = Some("S01E01".to_string());
    spec.file_id = Some(42);
    spec.path = Some("/media/show.mkv".to_string());
    spec.size = Some(100);
    spec.fingerprint = Some(old_fp);
    spec.state = ItemState::DonePass;
    spec.probe_retries = 2;
    spec.guard_stops = 1;
    spec.remediation_attempts = 2;
    seed_item(&env.store, spec, NOW).await;

    // Leased terminal row: reconciliation must not touch it.
    let leased_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[9]);
    let mut leased = seed_spec(leased_key.clone(), InstanceKind::Sonarr);
    leased.episode_ids = vec![9];
    leased.file_id = Some(50);
    leased.path = Some("/media/show.mkv".to_string());
    leased.fingerprint = Some("leased-fp".to_string());
    leased.state = ItemState::DonePass;
    leased.probe_retries = 2;
    leased.remediation_attempts = 1;
    leased.lease_owner = Some("other-worker".to_string());
    leased.lease_expires_at = Some(NOW + 120_000);
    seed_item(&env.store, leased, NOW).await;

    // DoneManual row: reconciliation skips it entirely.
    let manual_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[12]);
    let mut manual = seed_spec(manual_key.clone(), InstanceKind::Sonarr);
    manual.episode_ids = vec![12];
    manual.file_id = Some(60);
    manual.fingerprint = Some("manual-fp".to_string());
    manual.state = ItemState::DoneManual;
    manual.download_id = Some("dl-manual-old".to_string());
    seed_item(&env.store, manual, NOW).await;

    // Stored file 42 is gone; current file for episode 3 is now 43.
    env.client
        .set_episode_file_error(42, err(ArrErrorKind::NotFound, 404));
    env.client.set_episodes_for_series(
        7,
        vec![
            episode_row(3, Some(43)),
            episode_row(9, Some(77)),
            episode_row(12, Some(78)),
        ],
    );
    env.client.set_episode_file(sonarr_file(
        43,
        "/media/show2.mkv",
        200,
        1_700_000_100,
        &[(3, 1, 1)],
    ));
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW + 5_000).await.unwrap();
    assert_eq!(report.reconciled, 1);

    let row = env.item(&key).await;
    assert_eq!(row.file_id, Some(43));
    assert_eq!(row.path.as_deref(), Some("/media/show2.mkv"));
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.guard_stops, 0);
    assert_eq!(
        row.state,
        ItemState::DonePass,
        "revived item re-probes to Pass"
    );

    let leased_row = env.item(&leased_key).await;
    assert_eq!(leased_row.state, ItemState::DonePass);
    assert_eq!(leased_row.file_id, Some(50));
    assert_eq!(leased_row.file_fingerprint.as_deref(), Some("leased-fp"));
    assert_eq!(leased_row.probe_retries, 2);

    let manual_row = env.item(&manual_key).await;
    assert_eq!(manual_row.state, ItemState::DoneManual);
    assert_eq!(manual_row.file_id, Some(60));
}

#[tokio::test]
async fn done_manual_revives_only_on_new_download_id() {
    // New downloadId in history revives DoneManual.
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let fp = env
        .fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/show.mkv",
            100,
            1_700_000_000,
        )
        .await;
    let mut spec = seed_spec(key.clone(), InstanceKind::Sonarr);
    spec.episode_ids = vec![3];
    spec.file_id = Some(42);
    spec.path = Some("/media/show.mkv".to_string());
    spec.size = Some(100);
    spec.fingerprint = Some(fp);
    spec.state = ItemState::DoneManual;
    spec.download_id = Some("old-dl".to_string());
    spec.remediation_attempts = 1;
    seed_item(&env.store, spec, NOW).await;
    env.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1)],
    ));
    env.client.set_history_page(history_page(
        1,
        1,
        vec![sonarr_record(11, "2023-11-14T01:00:00Z", "new-dl")],
    ));
    env.poller.sweep_once(NOW + 1_000).await.unwrap();
    let row = env.item(&key).await;
    assert_eq!(row.state, ItemState::DonePass);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.download_id.as_deref(), Some("new-dl"));

    // Same downloadId does not revive.
    let env2 = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let mut spec2 = seed_spec(key.clone(), InstanceKind::Sonarr);
    let fp2 = env2
        .fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/show.mkv",
            100,
            1_700_000_000,
        )
        .await;
    spec2.episode_ids = vec![3];
    spec2.file_id = Some(42);
    spec2.path = Some("/media/show.mkv".to_string());
    spec2.size = Some(100);
    spec2.fingerprint = Some(fp2);
    spec2.state = ItemState::DoneManual;
    spec2.download_id = Some("same-dl".to_string());
    seed_item(&env2.store, spec2, NOW).await;
    env2.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1)],
    ));
    env2.client.set_history_page(history_page(
        1,
        1,
        vec![sonarr_record(11, "2023-11-14T01:00:00Z", "same-dl")],
    ));
    env2.poller.sweep_once(NOW + 1_000).await.unwrap();
    assert_eq!(env2.item(&key).await.state, ItemState::DoneManual);
}

#[tokio::test]
async fn auth_401_is_not_404_and_never_done_gone() {
    // 404 on Pending (eligible) => DoneGone, debug only, no notify.
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let mut spec = seed_spec(key.clone(), InstanceKind::Sonarr);
    spec.episode_ids = vec![3];
    spec.file_id = Some(42);
    spec.path = Some("/media/show.mkv".to_string());
    spec.fingerprint = Some("fp-pending".to_string());
    seed_item(&env.store, spec, NOW).await;
    env.client
        .set_episode_file_error(42, err(ArrErrorKind::NotFound, 404));
    env.client.set_episodes_for_series(7, vec![]);
    env.client.set_history_page(history_page(1, 0, vec![]));
    env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(env.item(&key).await.state, ItemState::DoneGone);
    assert_eq!(env.notify_bodies().await.len(), 0);

    // 404 on WaitingAction => expected absence, no DoneGone, no reset.
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[5]);
    let mut spec = seed_spec(key.clone(), InstanceKind::Sonarr);
    spec.episode_ids = vec![5];
    spec.file_id = Some(43);
    spec.path = Some("/media/show.mkv".to_string());
    spec.fingerprint = Some("fp-waiting".to_string());
    spec.state = ItemState::WaitingAction;
    spec.next_action_at = Some(NOW + 999_000);
    spec.probe_retries = 1;
    seed_item(&env.store, spec, NOW).await;
    env.client
        .set_episode_file_error(43, err(ArrErrorKind::NotFound, 404));
    env.client
        .set_episodes_for_series(7, vec![episode_row(5, None)]);
    env.client.set_history_page(history_page(1, 0, vec![]));
    env.poller.sweep_once(NOW).await.unwrap();
    let row = env.item(&key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.next_action_at, Some(NOW + 999_000));
    assert_eq!(row.probe_retries, 1);
    assert_eq!(row.file_fingerprint.as_deref(), Some("fp-waiting"));

    // 401 => error, never DoneGone, no reset, health failure recorded.
    for (kind, status, health_kind) in [
        (ArrErrorKind::Unauthorized, 401u16, "http_401"),
        (ArrErrorKind::Http5xx, 500u16, "http_5xx"),
    ] {
        let env = Env::new(ENG_AUDIO, true, vec![sonarr_instance()]).await;
        let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
        let fp = env
            .fingerprint(
                "sonarr-main",
                InstanceKind::Sonarr,
                44,
                "/media/show.mkv",
                100,
                1_700_000_000,
            )
            .await;
        let mut spec = seed_spec(key.clone(), InstanceKind::Sonarr);
        spec.episode_ids = vec![3];
        spec.file_id = Some(44);
        spec.path = Some("/media/show.mkv".to_string());
        spec.size = Some(100);
        spec.fingerprint = Some(fp.clone());
        spec.probe_retries = 2;
        spec.remediation_attempts = 1;
        seed_item(&env.store, spec, NOW).await;
        env.client.set_episode_file_error(44, err(kind, status));
        env.client.set_history_page(history_page(1, 0, vec![]));
        env.poller.sweep_once(NOW).await.unwrap();
        let row = env.item(&key).await;
        assert_ne!(row.state, ItemState::DoneGone, "status {status}");
        assert_eq!(row.file_id, Some(44));
        assert_eq!(
            row.file_fingerprint.as_deref(),
            Some(fp.as_str()),
            "no reset on status {status}"
        );
        assert_eq!(row.remediation_attempts, 1);
        let snapshot = env.health.snapshot("sonarr-main").unwrap();
        assert_eq!(snapshot.last_error_kind.as_deref(), Some(health_kind));
        assert!(snapshot.consecutive_failures >= 1);
    }
}

#[tokio::test]
async fn poller_dispatches_engine_results_and_health_events() {
    // Due Fail item: result queued by sweep, drain sends exactly one POST.
    let env = Env::new(JPN_AUDIO, false, vec![sonarr_instance()]).await;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let fp = env
        .fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/show.mkv",
            100,
            1_700_000_000,
        )
        .await;
    let mut spec = seed_spec(key.clone(), InstanceKind::Sonarr);
    spec.episode_ids = vec![3];
    spec.episode_label = Some("S01E01".to_string());
    spec.file_id = Some(42);
    spec.path = Some("/media/show.mkv".to_string());
    spec.size = Some(100);
    spec.fingerprint = Some(fp);
    seed_item(&env.store, spec, NOW).await;
    env.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1)],
    ));
    env.client
        .set_episodes_for_series(7, vec![episode_row(3, Some(42))]);
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.processed >= 1);
    assert_eq!(env.item(&key).await.state, ItemState::WouldRemediate);
    {
        let queue = env.poller.process_result_queue();
        let queued = queue.lock().await;
        assert_eq!(queued.len(), 1, "sweep must enqueue the ProcessResult");
        assert_eq!(queued[0].notifications.len(), 1);
    }
    assert_eq!(env.notify_bodies().await.len(), 0);
    env.poller.drain_notifications().await.unwrap();
    let bodies = env.notify_bodies().await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["event"], "would_remediate");

    // Backoff: not due => skipped; due => sweep runs and health events flush once.
    let env = Env::new(ENG_AUDIO, true, vec![sonarr_instance()]).await;
    env.client.set_history_page(history_page(1, 0, vec![]));
    for _ in 0..3 {
        env.health
            .record_failure("sonarr-main", "http_5xx".to_string(), NOW);
    }
    let snapshot = env.health.snapshot("sonarr-main").unwrap();
    assert_eq!(snapshot.next_poll_at_ms, NOW + 60_000);

    env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(
        env.client.history_calls().len(),
        0,
        "backoff not due must skip"
    );
    assert_eq!(env.notify_bodies().await.len(), 0);

    env.poller.sweep_once(NOW + 60_000).await.unwrap();
    assert_eq!(
        env.client.history_calls().len(),
        1,
        "backoff due must sweep"
    );
    let bodies = env.notify_bodies().await;
    let events: Vec<&str> = bodies
        .iter()
        .map(|b| b["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, vec!["instance_unhealthy", "instance_recovered"]);
}

#[test]
fn movie_fixture_exposes_movie_file_id() {
    let movie: Movie = serde_json::from_str(&arr_fixture("movie.json")).unwrap();
    assert_eq!(movie.movie_file_id, Some(88));
    let absent: Movie = serde_json::from_str(r#"{"id":9,"title":"No File"}"#).unwrap();
    assert_eq!(absent.movie_file_id, None);
    let by_id: Movie = serde_json::from_str(r#"{"id":9,"movieFileId":77}"#).unwrap();
    assert_eq!(by_id.movie_file_id, Some(77));
}

#[tokio::test]
async fn radarr_replacement_via_movie_lookup_revives_not_done_gone() {
    let env = Env::new(ENG_AUDIO, false, vec![radarr_instance()]).await;
    let key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    let fp = env
        .fingerprint(
            "radarr-main",
            InstanceKind::Radarr,
            88,
            "/media/movie.mkv",
            100,
            1_700_000_000,
        )
        .await;
    let mut spec = seed_spec(key.clone(), InstanceKind::Radarr);
    spec.episode_ids = vec![];
    spec.file_id = Some(88);
    spec.path = Some("/media/movie.mkv".to_string());
    spec.size = Some(100);
    spec.fingerprint = Some(fp);
    spec.state = ItemState::DonePass;
    spec.probe_retries = 2;
    spec.guard_stops = 1;
    spec.remediation_attempts = 2;
    seed_item(&env.store, spec, NOW).await;

    // Old file deleted; GET /movie/9 now reports a different movieFile id.
    env.client
        .set_movie_file_error(88, err(ArrErrorKind::NotFound, 404));
    env.client.set_movie(Movie {
        id: 9,
        title: "Test Movie".to_string(),
        movie_file_id: Some(99),
        ..Movie::default()
    });
    env.client.set_movie_file(MovieFile {
        id: 99,
        path: "/media/show2.mkv".to_string(),
        size: Some(200),
        mtime: Some(1_700_000_100),
        languages: vec![],
        media_info: None,
        ..MovieFile::default()
    });
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW + 5_000).await.unwrap();
    assert_eq!(report.reconciled, 1);

    let row = env.item(&key).await;
    assert_ne!(row.state, ItemState::DoneGone);
    assert_eq!(row.file_id, Some(99));
    assert_eq!(row.path.as_deref(), Some("/media/show2.mkv"));
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.guard_stops, 0);
    assert_eq!(
        row.state,
        ItemState::DonePass,
        "revived item re-probes to Pass"
    );
}

#[tokio::test]
async fn radarr_moviefile_absent_eligible_row_becomes_done_gone() {
    let env = Env::new(ENG_AUDIO, false, vec![radarr_instance()]).await;
    let key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    let mut spec = seed_spec(key.clone(), InstanceKind::Radarr);
    spec.file_id = Some(88);
    spec.path = Some("/media/movie.mkv".to_string());
    spec.fingerprint = Some("fp-radarr-gone".to_string());
    seed_item(&env.store, spec, NOW).await;

    // Stored file 404 and the movie payload carries no current movieFile.
    env.client
        .set_movie_file_error(88, err(ArrErrorKind::NotFound, 404));
    env.client.set_history_page(history_page(1, 0, vec![]));

    env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(env.item(&key).await.state, ItemState::DoneGone);
    assert_eq!(env.notify_bodies().await.len(), 0);
}

fn grab_record(id: i64) -> HistoryRecord {
    let mut record = sonarr_record(id, "2023-11-14T22:13:20Z", "dl-x");
    record.event_type = "grab".to_string();
    record
}

#[tokio::test]
async fn poller_page_ignoring_server_hits_cap_without_advancing_cursor() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let records: Vec<HistoryRecord> = (1..=100).map(grab_record).collect();
    env.client
        .set_always_full_page(history_page(1, 999_999, records));
    // Isolated failure: Ok report listing the failed instance, no ingest.
    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(report.failed_instances, vec!["sonarr-main".to_string()]);
    assert_eq!(report.errors.len(), 1);
    assert!(
        report.errors[0].contains("exceeded 1000 pages"),
        "{}",
        report.errors[0]
    );
    assert_eq!(report.ingested, 0);
    assert_eq!(env.client.history_calls().len(), 1000);
    assert!(
        env.store
            .get_meta("last_poll_cursor.sonarr-main")
            .await
            .unwrap()
            .is_none(),
        "cursor must not advance on pagination cap"
    );
}

#[tokio::test]
async fn poller_missing_total_ingests_full_pages_until_short_page() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    for page in 1..=2u32 {
        let base = ((page - 1) * 100) as i64;
        let records: Vec<HistoryRecord> = (1..=100).map(|i| grab_record(base + i)).collect();
        env.client
            .set_history_page(history_page(page, u32::MAX, records));
    }
    env.client.set_history_page(history_page(
        3,
        u32::MAX,
        vec![grab_record(201), grab_record(202)],
    ));
    env.poller.sweep_once(NOW).await.unwrap();
    let pages: Vec<u32> = env.client.history_calls().iter().map(|q| q.page).collect();
    assert_eq!(pages, vec![1, 2, 3]);
    let cursor = env
        .store
        .get_meta("last_poll_cursor.sonarr-main")
        .await
        .unwrap()
        .unwrap();
    assert!(cursor.contains("\"id\":202"), "cursor: {cursor}");
}

#[tokio::test]
async fn poller_recovery_event_refreshes_engine_cache() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    env.client.set_history_page(history_page(1, 0, vec![]));
    env.client.set_languages_fail(true);
    assert!(!env.engine.refresh_instance_cache("sonarr-main").await);
    assert!(!env.engine.cache_complete("sonarr-main"));
    env.client.set_languages_fail(false);
    for _ in 0..3 {
        env.health
            .record_failure("sonarr-main", "http_5xx".to_string(), NOW);
    }
    env.health.record_success("sonarr-main");
    env.poller.sweep_once(NOW + 60_000).await.unwrap();
    assert!(
        env.engine.cache_complete("sonarr-main"),
        "instance_recovered flush must refresh the cache"
    );
}

#[tokio::test]
async fn poller_silent_degraded_recovery_refreshes_at_sweep_start_and_revives_unknown() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    env.client.set_languages_fail(true);
    assert!(
        !env.engine
            .refresh_instance_cache_at("sonarr-main", NOW)
            .await
    );
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let payload = DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: key.clone(),
        media_id: 7,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids: vec![3],
        download_id: Some("dl-1".to_string()),
        file_id: Some(42),
        path: Some("/media/show.mkv".to_string()),
        size: Some(100),
        mtime: Some(1_700_000_000),
        languages: vec![],
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    };
    env.engine.accept_download(&payload, NOW).await.unwrap();
    let row = env.item(&key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert!(row.cache_incomplete);

    // Endpoint recovers below the notify threshold: health was never
    // notified (no events queued) and the snapshot is Healthy.
    env.client.set_languages_fail(false);
    assert!(env.health.drain_health_events().is_empty());
    assert_eq!(
        env.health.snapshot("sonarr-main").unwrap().state,
        sonarri18n::health::InstanceHealthState::Healthy
    );
    env.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1)],
    ));
    env.client
        .set_episodes_for_series(7, vec![episode_row(3, Some(42))]);
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{report:?}");
    assert!(env.engine.cache_complete("sonarr-main"));
    let row = env.item(&key).await;
    assert_eq!(
        row.state,
        ItemState::DonePass,
        "revived item re-derives en and passes ENG audio"
    );
    assert_eq!(row.annotation, None);
    assert_eq!(row.expected_json, "[\"en\"]");
    assert!(
        env.notify_bodies().await.is_empty(),
        "no recovery notification fired"
    );
}

#[tokio::test]
async fn poller_pagination_cap_failure_is_isolated_per_instance() {
    // Manager configs are sorted by instance name: this Sonarr name orders
    // before radarr-main, matching the sweep phase order below.
    let mut sonarr = sonarr_instance();
    sonarr.name = "a-sonarr-main".to_string();
    let env = Env::new(ENG_AUDIO, false, vec![sonarr, radarr_instance()]).await;
    // Sonarr (first) consumes exactly the 1000-page budget and fails;
    // radarr then ingests from the normal page map in the same sweep.
    let records: Vec<HistoryRecord> = (1..=100).map(grab_record).collect();
    env.client
        .set_full_page_budget(history_page(1, 999_999, records), 1000);
    env.client.set_history_page(history_page(
        1,
        1,
        vec![radarr_record(13, "2023-11-14T03:00:00Z", "dl-radarr-1")],
    ));
    env.client.set_movie_file(MovieFile {
        id: 88,
        path: "/media/movie.mkv".to_string(),
        size: Some(100),
        mtime: Some(1_700_000_000),
        languages: vec![],
        media_info: None,
        ..MovieFile::default()
    });

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(report.failed_instances, vec!["a-sonarr-main".to_string()]);
    assert!(report.errors[0].contains("exceeded 1000 pages"));
    assert_eq!(report.ingested, 1, "radarr ingests in the same sweep");
    assert!(
        env.store
            .get_meta("last_poll_cursor.a-sonarr-main")
            .await
            .unwrap()
            .is_none(),
        "failed instance cursor must not advance"
    );
    let cursor = env
        .store
        .get_meta("last_poll_cursor.radarr-main")
        .await
        .unwrap()
        .unwrap();
    assert!(cursor.contains("\"id\":13"), "radarr cursor: {cursor}");
}

#[tokio::test]
async fn poller_due_work_failure_retains_ingested_count_in_report() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    env.client.set_episode_file(sonarr_file(
        42,
        "/media/show.mkv",
        100,
        1_700_000_000,
        &[(3, 1, 1)],
    ));
    env.client.set_history_page(history_page(
        1,
        1,
        vec![sonarr_record(11, "2023-11-14T01:00:00Z", "dl-sonarr-1")],
    ));
    // Due item whose stored expected_json is corrupt: process_item fails
    // in the due-work phase, after ingest already succeeded.
    let bad_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 99, &[1]);
    let spec = seed_spec(bad_key.clone(), InstanceKind::Sonarr);
    seed_item(&env.store, spec, NOW).await;
    let mut bad = env.item(&bad_key).await;
    bad.expected_json = "!!not-json".to_string();
    env.store.save_item(&bad, NOW).await.unwrap();

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert_eq!(
        report.ingested, 1,
        "ingest count retained despite due-work failure"
    );
    assert_eq!(report.failed_instances, vec!["sonarr-main".to_string()]);
    assert_eq!(report.errors.len(), 1);
    assert!(
        report.errors[0].contains("sonarr-main"),
        "{}",
        report.errors[0]
    );
}

fn stuck_sonarr_item() -> QueueItem {
    QueueItem {
        id: 77,
        download_id: Some("dl-force".to_string()),
        title: "Stuck.Show.S01E01".to_string(),
        status: Some("completed".to_string()),
        tracked_download_state: Some("importPending".to_string()),
        output_path: Some("/downloads/Stuck.Show.S01E01".to_string()),
        series_id: Some(7),
        episode_id: Some(3),
        ..QueueItem::default()
    }
}

fn sonarr_manual_candidate() -> ManualImportCandidate {
    ManualImportCandidate {
        path: "/downloads/Stuck.Show.S01E01/Stuck.Show.S01E01.mkv".to_string(),
        folder_path: Some("/downloads/Stuck.Show.S01E01".to_string()),
        download_id: Some("dl-force".to_string()),
        series_id: Some(7),
        episode_ids: vec![3],
        ..ManualImportCandidate::default()
    }
}

#[tokio::test]
async fn poller_sweep_runs_force_import_in_enforce() {
    let env = Env::new_with(ENG_AUDIO, false, vec![sonarr_instance()], |cfg| {
        cfg.engine.mode = EngineMode::Enforce;
    })
    .await;
    env.client.set_force_queue(vec![stuck_sonarr_item()]);
    env.client.set_manual_import_candidates(
        "/downloads/Stuck.Show.S01E01",
        vec![sonarr_manual_candidate()],
    );
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{report:?}");
    let calls = env.client.force_calls();
    assert!(
        calls.iter().any(|call| matches!(
            call,
            ForceCall::Scan {
                kind: InstanceKind::Sonarr,
                path,
                download_client_id,
                import_mode,
            } if path == "/downloads/Stuck.Show.S01E01"
                && download_client_id.as_deref() == Some("dl-force")
                && import_mode == "move"
        )),
        "calls: {calls:?}"
    );
    assert!(
        calls.iter().any(|call| matches!(
            call,
            ForceCall::ManualImport { files }
                if files.len() == 1
                    && files[0].series_id == Some(7)
                    && files[0].episode_ids == Some(vec![3])
                    && files[0].import_mode == "move"
        )),
        "calls: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| matches!(call, ForceCall::DeleteQueue { .. })),
        "calls: {calls:?}"
    );
    assert_eq!(env.notify_bodies().await.len(), 0);
}

#[tokio::test]
async fn poller_sweep_force_import_dry_run_has_no_mutations() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    env.client.set_force_queue(vec![stuck_sonarr_item()]);
    env.client.set_manual_import_candidates(
        "/downloads/Stuck.Show.S01E01",
        vec![sonarr_manual_candidate()],
    );
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{report:?}");
    let calls = env.client.force_calls();
    assert!(
        calls.iter().any(|call| matches!(
            call,
            ForceCall::Candidates { folder } if folder == "/downloads/Stuck.Show.S01E01"
        )),
        "calls: {calls:?}"
    );
    assert!(
        !calls.iter().any(|call| matches!(
            call,
            ForceCall::Scan { .. } | ForceCall::ManualImport { .. } | ForceCall::DeleteQueue { .. }
        )),
        "dry-run must not mutate: {calls:?}"
    );
}

#[tokio::test]
async fn poller_force_import_enforce_toggle_mutates_while_engine_dry_run() {
    let env = Env::new_with(ENG_AUDIO, false, vec![sonarr_instance()], |cfg| {
        cfg.engine.mode = EngineMode::DryRun;
        cfg.force_import.enforce = true;
    })
    .await;
    env.client.set_force_queue(vec![stuck_sonarr_item()]);
    env.client.set_manual_import_candidates(
        "/downloads/Stuck.Show.S01E01",
        vec![sonarr_manual_candidate()],
    );
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{report:?}");
    let calls = env.client.force_calls();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, ForceCall::Scan { .. })),
        "force import must mutate with the toggle on: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, ForceCall::ManualImport { .. })),
        "force import must manual-import with the toggle on: {calls:?}"
    );
}

#[tokio::test]
async fn poller_sweep_skips_force_import_when_disabled() {
    let env = Env::new_with(ENG_AUDIO, false, vec![sonarr_instance()], |cfg| {
        cfg.force_import.enabled = false;
    })
    .await;
    env.client.set_force_queue(vec![stuck_sonarr_item()]);
    env.client.set_manual_import_candidates(
        "/downloads/Stuck.Show.S01E01",
        vec![sonarr_manual_candidate()],
    );
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{report:?}");
    assert!(
        env.client.force_calls().is_empty(),
        "disabled force import must not call the client: {:?}",
        env.client.force_calls()
    );
}

#[tokio::test]
async fn poller_sweep_force_import_error_does_not_fail_sweep() {
    let env = Env::new_with(ENG_AUDIO, false, vec![sonarr_instance()], |cfg| {
        cfg.engine.mode = EngineMode::Enforce;
    })
    .await;
    env.client.set_force_queue(vec![stuck_sonarr_item()]);
    env.client.set_scan_error(err(ArrErrorKind::Http5xx, 500));
    env.client.set_history_page(history_page(1, 0, vec![]));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{report:?}");
    assert!(report.errors.is_empty(), "{report:?}");
    let calls = env.client.force_calls();
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, ForceCall::Scan { .. })),
        "calls: {calls:?}"
    );
}

#[tokio::test]
async fn sweep_stops_history_paging_after_crossing_cursor() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    env.store
        .set_meta(
            "last_poll_cursor.sonarr-main",
            r#"{"date":"2023-11-14T01:00:00Z","id":50}"#,
            NOW,
        )
        .await
        .unwrap();
    let page1: Vec<HistoryRecord> = (1..=100)
        .map(|id| {
            let mut record = grab_record(1000 + id);
            record.date = "2023-11-14T02:00:00Z".to_string();
            record
        })
        .collect();
    let mut page2: Vec<HistoryRecord> = (1..=99)
        .map(|id| {
            let mut record = grab_record(2000 + id);
            record.date = "2023-11-14T02:30:00Z".to_string();
            record
        })
        .collect();
    let mut older = grab_record(3000);
    older.date = "2023-11-14T00:30:00Z".to_string();
    page2.push(older);
    env.client.set_history_page(history_page(1, 999_999, page1));
    env.client.set_history_page(history_page(2, 999_999, page2));
    env.client.set_history_page(history_page(
        3,
        999_999,
        (1..=100).map(grab_record).collect(),
    ));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{:?}", report.errors);
    let pages: Vec<u32> = env.client.history_calls().iter().map(|q| q.page).collect();
    assert_eq!(pages, vec![1, 2]);
}

#[tokio::test]
async fn sweep_stops_history_paging_after_crossing_lookback() {
    let env = Env::new(ENG_AUDIO, false, vec![sonarr_instance()]).await;
    let page1: Vec<HistoryRecord> = (1..=100)
        .map(|id| {
            let mut record = grab_record(1000 + id);
            record.date = "2023-11-14T21:00:00Z".to_string();
            record
        })
        .collect();
    let mut page2: Vec<HistoryRecord> = (1..=99)
        .map(|id| {
            let mut record = grab_record(2000 + id);
            record.date = "2023-11-14T20:00:00Z".to_string();
            record
        })
        .collect();
    let mut older = grab_record(3000);
    older.date = "2023-11-12T00:00:00Z".to_string();
    page2.push(older);
    env.client.set_history_page(history_page(1, 999_999, page1));
    env.client.set_history_page(history_page(2, 999_999, page2));
    env.client.set_history_page(history_page(
        3,
        999_999,
        (1..=100).map(grab_record).collect(),
    ));

    let report = env.poller.sweep_once(NOW).await.unwrap();
    assert!(report.failed_instances.is_empty(), "{:?}", report.errors);
    let pages: Vec<u32> = env.client.history_calls().iter().map(|q| q.page).collect();
    assert_eq!(pages, vec![1, 2]);
}
