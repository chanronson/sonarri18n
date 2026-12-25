mod common;

use common::{ffprobe_json_body, write_ffprobe_script};
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, EpisodeRef, HistoryPage, HistoryQuery, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::Engine;
use sonarri18n::evidence::Verdict;
use sonarri18n::library::{scan_library, LibraryScanReport};
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::RedactSet;
use sonarri18n::store::{make_item_key, ItemState, Store};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const NOW: i64 = 1_700_000_000_000;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;

fn instance(kind: InstanceKind, name: &str) -> InstanceConfig {
    InstanceConfig {
        kind,
        name: name.to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "ARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

#[derive(Default)]
struct ScanState {
    series: Vec<Series>,
    episode_files: HashMap<i64, Vec<EpisodeFile>>,
    movies: Vec<Movie>,
    movie_files: HashMap<i64, Vec<MovieFile>>,
    series_list_error: Option<ArrError>,
    movies_list_error: Option<ArrError>,
    episode_files_error: Option<ArrError>,
    movie_files_error: Option<ArrError>,
    episodes_by_series: HashMap<i64, Result<Vec<Episode>, ArrError>>,
    languages_error: Option<ArrError>,
    languages_calls: usize,
    mutations: Vec<String>,
}

struct ScanClient {
    state: Mutex<ScanState>,
}

impl ScanClient {
    fn new() -> Self {
        ScanClient {
            state: Mutex::new(ScanState::default()),
        }
    }

    fn mutations(&self) -> Vec<String> {
        self.state.lock().unwrap().mutations.clone()
    }
}

#[async_trait::async_trait]
impl ArrClient for ScanClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }
    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }
    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.languages_calls += 1;
        if let Some(error) = &state.languages_error {
            return Err(error.clone());
        }
        Ok(vec![ArrLanguage {
            id: 1,
            name: "English".to_string(),
        }])
    }
    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(Vec::new())
    }
    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }
    async fn series(&self, id: i64) -> Result<Series, ArrError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .series
            .iter()
            .find(|series| series.id == id)
            .cloned()
            .unwrap_or_default())
    }
    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        let state = self.state.lock().unwrap();
        Ok(state
            .movies
            .iter()
            .find(|movie| movie.id == id)
            .cloned()
            .unwrap_or_default())
    }
    async fn episode(&self, _id: i64) -> Result<Episode, ArrError> {
        Ok(Episode::default())
    }
    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError> {
        self.state
            .lock()
            .unwrap()
            .episodes_by_series
            .get(&series_id)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()))
    }
    async fn episode_file(&self, _id: i64) -> Result<EpisodeFile, ArrError> {
        Err(ArrError::unsupported("episode_file"))
    }
    async fn movie_file(&self, _id: i64) -> Result<MovieFile, ArrError> {
        Err(ArrError::unsupported("movie_file"))
    }
    async fn all_series(&self) -> Result<Vec<Series>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.series_list_error {
            return Err(error.clone());
        }
        Ok(state.series.clone())
    }
    async fn all_movies(&self) -> Result<Vec<Movie>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.movies_list_error {
            return Err(error.clone());
        }
        Ok(state.movies.clone())
    }
    async fn episode_files(&self, series_id: i64) -> Result<Vec<EpisodeFile>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.episode_files_error {
            return Err(error.clone());
        }
        Ok(state
            .episode_files
            .get(&series_id)
            .cloned()
            .unwrap_or_default())
    }
    async fn movie_files(&self, movie_id: i64) -> Result<Vec<MovieFile>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.movie_files_error {
            return Err(error.clone());
        }
        Ok(state
            .movie_files
            .get(&movie_id)
            .cloned()
            .unwrap_or_default())
    }
    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(HistoryPage::default())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(Vec::new())
    }
    async fn mark_failed(&self, _history_id: i64) -> Result<(), ArrError> {
        self.state
            .lock()
            .unwrap()
            .mutations
            .push("mark_failed".to_string());
        Ok(())
    }
    async fn delete_file(
        &self,
        _kind: InstanceKind,
        _file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        self.state
            .lock()
            .unwrap()
            .mutations
            .push("delete_file".to_string());
        Ok(DeleteOutcome::Deleted)
    }
    async fn search_episodes(&self, _episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.state
            .lock()
            .unwrap()
            .mutations
            .push("search_episodes".to_string());
        Ok(SearchCommand::default())
    }
    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.state
            .lock()
            .unwrap()
            .mutations
            .push("search_movies".to_string());
        Ok(SearchCommand::default())
    }
    async fn command_status(&self, _command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus::default())
    }
    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        self.state
            .lock()
            .unwrap()
            .mutations
            .push("release_push".to_string());
        Ok(())
    }
}

struct Env {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    engine: Engine,
    sonarr: Arc<ScanClient>,
    radarr: Arc<ScanClient>,
}

impl Env {
    async fn new(mode: EngineMode, script_body: Option<&str>) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
        let mut cfg = Config::default();
        cfg.engine.mode = mode;
        cfg.path_map.insert(
            "/media".to_string(),
            media_dir.to_string_lossy().into_owned(),
        );
        cfg.instances
            .push(instance(InstanceKind::Sonarr, "sonarr-main"));
        cfg.instances
            .push(instance(InstanceKind::Radarr, "radarr-main"));
        let ffprobe = match script_body {
            Some(body) => write_ffprobe_script(dir.path(), &ffprobe_json_body(body)),
            None => dir.path().join("missing-ffprobe"),
        };
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(ffprobe)).unwrap(),
        );
        let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
        let sonarr = Arc::new(ScanClient::new());
        let radarr = Arc::new(ScanClient::new());
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert("sonarr-main".to_string(), sonarr.clone());
        clients.insert("radarr-main".to_string(), radarr.clone());
        let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
            .await
            .unwrap();
        Env {
            _dir: dir,
            store,
            engine,
            sonarr,
            radarr,
        }
    }
}

fn episode_file(
    id: i64,
    series_id: Option<i64>,
    path: &str,
    episodes: Vec<EpisodeRef>,
) -> EpisodeFile {
    EpisodeFile {
        id,
        series_id,
        path: path.to_string(),
        size: Some(100),
        mtime: Some(1_700_000_000),
        episodes,
        ..EpisodeFile::default()
    }
}

fn episode_ref(id: i64, season: i32, number: i32) -> EpisodeRef {
    EpisodeRef {
        id,
        season_number: Some(season),
        episode_number: Some(number),
    }
}

fn series(id: i64, title: &str) -> Series {
    Series {
        id,
        title: title.to_string(),
        tvdb_id: Some(1000 + id),
        ..Series::default()
    }
}

fn movie(id: i64, title: &str) -> Movie {
    Movie {
        id,
        title: title.to_string(),
        tmdb_id: Some(2000 + id),
        ..Movie::default()
    }
}

fn movie_with_file(id: i64, title: &str, file_id: i64) -> Movie {
    Movie {
        movie_file_id: Some(file_id),
        ..movie(id, title)
    }
}

fn movie_file(id: i64, movie_id: Option<i64>, path: &str) -> MovieFile {
    MovieFile {
        id,
        movie_id,
        path: path.to_string(),
        size: Some(200),
        mtime: Some(1_700_000_001),
        ..MovieFile::default()
    }
}

#[tokio::test]
async fn scan_sonarr_maps_episode_files_and_creates_items() {
    let env = Env::new(EngineMode::DryRun, None).await;
    {
        let mut state = env.sonarr.state.lock().unwrap();
        state.series = vec![series(7, "Test Show")];
        state.episode_files.insert(
            7,
            vec![
                episode_file(
                    42,
                    Some(7),
                    "/tv/Test Show/S01E01E02.mkv",
                    vec![episode_ref(3, 1, 1), episode_ref(4, 1, 2)],
                ),
                episode_file(43, Some(7), "/tv/Test Show/S02E03.mkv", Vec::new()),
            ],
        );
        state.episodes_by_series.insert(
            7,
            Ok(vec![Episode {
                id: 5,
                series_id: Some(7),
                season_number: Some(2),
                episode_number: Some(3),
                episode_file_id: Some(43),
                has_file: true,
            }]),
        );
    }

    let report = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(
        report,
        LibraryScanReport {
            scanned: 2,
            created: 2,
            revived: 0,
            unchanged: 0,
            failed: 0,
            instances: vec![
                sonarri18n::library::LibraryInstanceReport {
                    instance: "radarr-main".to_string(),
                    kind: "radarr".to_string(),
                    ..Default::default()
                },
                sonarri18n::library::LibraryInstanceReport {
                    instance: "sonarr-main".to_string(),
                    kind: "sonarr".to_string(),
                    scanned: 2,
                    created: 2,
                    ..Default::default()
                },
            ],
        }
    );

    let key_a = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3, 4]);
    let row_a = env.store.get_item(&key_a).await.unwrap().unwrap();
    assert_eq!(row_a.state, ItemState::Pending);
    assert_eq!(row_a.annotation.as_deref(), Some("library_scan"));
    assert_eq!(row_a.title, "Test Show");
    assert_eq!(row_a.episode_label.as_deref(), Some("S01E01,S01E02"));
    assert_eq!(row_a.episode_ids_json, "[3,4]");
    assert_eq!(row_a.path.as_deref(), Some("/tv/Test Show/S01E01E02.mkv"));
    assert_eq!(row_a.expected_json, r#"["en"]"#);

    let key_b = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[5]);
    let row_b = env.store.get_item(&key_b).await.unwrap().unwrap();
    assert_eq!(row_b.state, ItemState::Pending);
    assert_eq!(row_b.episode_label.as_deref(), Some("S02E03"));
    assert_eq!(row_b.episode_ids_json, "[5]");
}

#[tokio::test]
async fn scan_radarr_maps_movie_files_and_creates_items() {
    let env = Env::new(EngineMode::DryRun, None).await;
    {
        let mut state = env.radarr.state.lock().unwrap();
        state.movies = vec![movie_with_file(9, "Test Movie", 88)];
        state.movie_files.insert(
            9,
            vec![movie_file(
                88,
                Some(9),
                "/movies/Test Movie (2021)/Test.Movie.mkv",
            )],
        );
    }

    let report = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(report.scanned, 1);
    assert_eq!(report.created, 1);
    assert_eq!(report.failed, 0);
    let key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    let row = env.store.get_item(&key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.annotation.as_deref(), Some("library_scan"));
    assert_eq!(row.title, "Test Movie");
    assert_eq!(row.episode_label, None);
    assert_eq!(row.episode_ids_json, "[]");
    assert_eq!(
        row.path.as_deref(),
        Some("/movies/Test Movie (2021)/Test.Movie.mkv")
    );
    assert_eq!(row.expected_json, r#"["en"]"#);
}

#[tokio::test]
async fn scan_counts_malformed_files_as_failed_without_rows() {
    let env = Env::new(EngineMode::DryRun, None).await;
    {
        let mut state = env.sonarr.state.lock().unwrap();
        state.series = vec![series(7, "Test Show")];
        state.episode_files.insert(
            7,
            vec![
                episode_file(1, Some(7), "", vec![episode_ref(3, 1, 1)]),
                episode_file(2, Some(7), "/tv/no-episodes.mkv", Vec::new()),
                episode_file(
                    3,
                    Some(7),
                    "/tv/bad-file-id.mkv",
                    vec![episode_ref(4, 1, 1)],
                ),
            ],
        );
        state.episode_files.get_mut(&7).unwrap()[2].id = 0;
    }
    {
        let mut state = env.radarr.state.lock().unwrap();
        state.movies = vec![movie_with_file(9, "Test Movie", 88)];
        state
            .movie_files
            .insert(9, vec![movie_file(0, Some(9), "/movies/bad-file-id.mkv")]);
    }

    let report = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    let sonarr = report
        .instances
        .iter()
        .find(|entry| entry.instance == "sonarr-main")
        .unwrap();
    assert_eq!(sonarr.scanned, 3);
    assert_eq!(sonarr.failed, 3);
    assert_eq!(sonarr.created, 0);
    let radarr = report
        .instances
        .iter()
        .find(|entry| entry.instance == "radarr-main")
        .unwrap();
    assert_eq!(radarr.scanned, 1);
    assert_eq!(radarr.failed, 1);
    assert_eq!(report.created, 0);
    assert_eq!(report.failed, 4);
    for episode_ids in [vec![3], vec![4]] {
        let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &episode_ids);
        assert!(env.store.get_item(&key).await.unwrap().is_none());
    }
    let key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    assert!(env.store.get_item(&key).await.unwrap().is_none());
}

#[tokio::test]
async fn scan_isolates_instance_list_errors_and_continues() {
    let env = Env::new(EngineMode::DryRun, None).await;
    env.sonarr.state.lock().unwrap().series_list_error = Some(ArrError::new(
        ArrErrorKind::Http5xx,
        Some(500),
        "secret arr-super-secret-111 leaked",
    ));
    {
        let mut state = env.radarr.state.lock().unwrap();
        state.movies = vec![movie_with_file(9, "Test Movie", 88)];
        state
            .movie_files
            .insert(9, vec![movie_file(88, Some(9), "/movies/Test.mkv")]);
    }

    let redactor = RedactSet::from_values(vec!["arr-super-secret-111".to_string()]);
    let report = scan_library(&env.engine, &redactor, NOW).await;
    let sonarr = report
        .instances
        .iter()
        .find(|entry| entry.instance == "sonarr-main")
        .unwrap();
    let error = sonarr.error.as_deref().unwrap();
    assert!(error.contains("REDACTED"));
    assert!(!error.contains("arr-super-secret-111"));
    let radarr = report
        .instances
        .iter()
        .find(|entry| entry.instance == "radarr-main")
        .unwrap();
    assert_eq!(radarr.created, 1);
    let key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    assert!(env.store.get_item(&key).await.unwrap().is_some());
}

#[tokio::test]
async fn scan_is_idempotent_for_done_pass_and_revives_done_manual() {
    let env = Env::new(EngineMode::DryRun, None).await;
    {
        let mut state = env.sonarr.state.lock().unwrap();
        state.series = vec![series(7, "Test Show")];
        state.episode_files.insert(
            7,
            vec![episode_file(
                42,
                Some(7),
                "/tv/Test Show/S01E01.mkv",
                vec![episode_ref(3, 1, 1)],
            )],
        );
    }

    let first = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(first.created, 1);
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let mut row = env.store.get_item(&key).await.unwrap().unwrap();
    row.state = ItemState::DonePass;
    env.store.save_item(&row, NOW).await.unwrap();

    let second = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(second.unchanged, 1);
    assert_eq!(second.revived, 0);
    assert_eq!(
        env.store.get_item(&key).await.unwrap().unwrap().state,
        ItemState::DonePass
    );

    row.state = ItemState::DoneManual;
    env.store.save_item(&row, NOW).await.unwrap();
    let third = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(third.revived, 1);
    let row = env.store.get_item(&key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.annotation.as_deref(), Some("library_scan"));
}

#[tokio::test]
async fn scanned_mismatch_respects_dry_run_and_enforce() {
    let dry = Env::new(EngineMode::DryRun, Some(JPN_AUDIO)).await;
    {
        let mut state = dry.sonarr.state.lock().unwrap();
        state.series = vec![series(7, "Test Show")];
        state.episode_files.insert(
            7,
            vec![episode_file(
                42,
                Some(7),
                "/media/show.mkv",
                vec![episode_ref(3, 1, 1)],
            )],
        );
    }
    scan_library(&dry.engine, &RedactSet::empty(), NOW).await;
    let key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    dry.engine.process_item(&key, NOW).await.unwrap();
    let row = dry.store.get_item(&key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.verdict, Some(Verdict::Fail));
    assert_eq!(dry.sonarr.mutations(), Vec::<String>::new());
    assert_eq!(dry.radarr.mutations(), Vec::<String>::new());

    let enforce = Env::new(EngineMode::Enforce, Some(JPN_AUDIO)).await;
    {
        let mut state = enforce.sonarr.state.lock().unwrap();
        state.series = vec![series(7, "Test Show")];
        state.episode_files.insert(
            7,
            vec![episode_file(
                42,
                Some(7),
                "/media/show.mkv",
                vec![episode_ref(3, 1, 1)],
            )],
        );
    }
    scan_library(&enforce.engine, &RedactSet::empty(), NOW).await;
    enforce.engine.process_item(&key, NOW).await.unwrap();
    let row = enforce.store.get_item(&key).await.unwrap().unwrap();
    assert_eq!(row.verdict, Some(Verdict::Fail));
    assert!(
        enforce
            .sonarr
            .mutations()
            .iter()
            .any(|step| step == "delete_file"),
        "mutations: {:?}",
        enforce.sonarr.mutations()
    );
}

#[tokio::test]
async fn scan_rejects_non_positive_ids_and_missing_episode_ids() {
    let env = Env::new(EngineMode::DryRun, None).await;
    {
        let mut state = env.sonarr.state.lock().unwrap();
        state.series = vec![series(0, "Bad Show"), series(7, "Test Show")];
        state.episode_files.insert(
            7,
            vec![
                episode_file(
                    1,
                    Some(7),
                    "/tv/bad-episode.mkv",
                    vec![EpisodeRef::default()],
                ),
                episode_file(2, Some(0), "/tv/bad-series.mkv", vec![episode_ref(3, 1, 1)]),
            ],
        );
    }
    {
        let mut state = env.radarr.state.lock().unwrap();
        state.movies = vec![
            movie_with_file(0, "Bad Movie", 88),
            movie_with_file(9, "Test Movie", 88),
        ];
        state
            .movie_files
            .insert(9, vec![movie_file(88, Some(0), "/movies/bad.mkv")]);
    }

    let report = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(report.created, 0);
    let sonarr = report
        .instances
        .iter()
        .find(|entry| entry.instance == "sonarr-main")
        .unwrap();
    assert_eq!(sonarr.scanned, 2);
    assert_eq!(sonarr.failed, 3);
    let radarr = report
        .instances
        .iter()
        .find(|entry| entry.instance == "radarr-main")
        .unwrap();
    assert_eq!(radarr.scanned, 1);
    assert_eq!(radarr.failed, 2);
    assert_eq!(report.failed, 5);
    for (media_id, episode_ids) in [(7, vec![0]), (7, vec![3])] {
        let key = make_item_key("sonarr-main", InstanceKind::Sonarr, media_id, &episode_ids);
        assert!(env.store.get_item(&key).await.unwrap().is_none());
    }
    let key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    assert!(env.store.get_item(&key).await.unwrap().is_none());
}

#[tokio::test]
async fn scan_refreshes_incomplete_cache_once_per_instance() {
    let env = Env::new(EngineMode::DryRun, None).await;
    {
        let mut state = env.sonarr.state.lock().unwrap();
        state.languages_error = Some(ArrError::new(
            ArrErrorKind::Http5xx,
            Some(500),
            "languages unavailable",
        ));
    }
    assert!(
        !env.engine
            .refresh_instance_cache_at("sonarr-main", NOW)
            .await
    );
    {
        let mut state = env.sonarr.state.lock().unwrap();
        state.languages_calls = 0;
        state.series = vec![series(7, "Test Show")];
        state.episode_files.insert(
            7,
            (0..3)
                .map(|index| {
                    episode_file(
                        40 + index,
                        Some(7),
                        &format!("/tv/Test Show/S01E0{}.mkv", index + 1),
                        vec![episode_ref(3 + index, 1, index as i32 + 1)],
                    )
                })
                .collect(),
        );
    }

    let report = scan_library(&env.engine, &RedactSet::empty(), NOW).await;
    assert_eq!(report.created, 3);
    assert_eq!(
        env.sonarr.state.lock().unwrap().languages_calls,
        1,
        "scan must refresh an incomplete cache once, not once per file"
    );
}
