//! T15: Hydra release push mapping, fallback integration, exclusions, markers,
//! checkpoint (b), H-active §10.2.1 matrix, and startup wiring (§10.3, §12).

mod common;

use async_trait::async_trait;
use common::{arr_fixture, ffprobe_json_body, v3_stub, write_ffprobe_script};
use serde_json::Value;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandState, CommandStatus,
    CustomFormat, DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, HttpArrClient,
    Movie, MovieFile, QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, HydraConfig, InstanceConfig, InstanceKind};
use sonarri18n::engine::{DownloadPayload, Engine, ItemNotifyEvent};
use sonarri18n::hydra::{hydra_client_from_config, release_push_for, HydraCandidate, HydraError};
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::store::{
    make_item_key, ActionOutcome, ItemRow, ItemState, RecheckNextStep, RemediationStep, Store,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const NOW: i64 = 1_700_000_000_000;
const API_KEY: &str = "secret";
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;

fn hydra_config(base_url: &str) -> HydraConfig {
    HydraConfig {
        base_url: base_url.to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030, 5040],
        movie_categories: vec![2000],
    }
}

#[allow(clippy::too_many_arguments)]
fn item_json(
    title: &str,
    guid: &str,
    score: &str,
    language: &str,
    link: &str,
    size: i64,
    pub_date: &str,
    indexer: &str,
) -> Value {
    serde_json::json!({
        "title": title,
        "size": size,
        "pubDate": pub_date,
        "link": link,
        "guid": guid,
        "newznab:attr": [
            {"name": "language", "value": language},
            {"name": "hydraIndexerScore", "value": score},
            {"name": "hydraIndexerName", "value": indexer}
        ]
    })
}

fn results_json(items: Vec<Value>) -> String {
    serde_json::json!({"channel": {"item": items}}).to_string()
}

fn alpha_item() -> Value {
    item_json(
        "Show S01E01 1080p ENGLISH",
        "guid-alpha",
        "90",
        "en",
        "https://hydra.example/get/alpha.nzb?apikey=secret",
        1_073_741_824,
        "Wed, 01 Jan 2025 12:00:00 +0000",
        "IndexerOne",
    )
}

fn beta_item() -> Value {
    item_json(
        "Show S01E01 720p",
        "guid-beta",
        "80",
        "English",
        "https://hydra.example/get/beta.nzb",
        734_003_200,
        "2025-01-02T13:30:00+02:00",
        "IndexerTwo",
    )
}

async fn hydra_server(body: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body.to_string()))
        .mount(&server)
        .await;
    server
}

fn query_pairs(request: &wiremock::Request) -> HashMap<String, String> {
    request
        .url
        .query_pairs()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn guard_hit() -> QueueItem {
    QueueItem {
        id: 99,
        download_id: Some("other-download".to_string()),
        title: "English.HDTV.x264".to_string(),
        languages: Vec::new(),
        status: None,
        ..QueueItem::default()
    }
}

#[derive(Clone)]
struct ArrState {
    queue_responses: Vec<Vec<QueueItem>>,
    queue_calls: usize,
    series: Series,
    episodes: HashMap<i64, Episode>,
    episodes_for_series: Vec<Episode>,
    episode_files: HashMap<i64, EpisodeFile>,
    movies: HashMap<i64, Movie>,
    movie_files: HashMap<i64, MovieFile>,
    languages: Vec<ArrLanguage>,
    history: HistoryPage,
    command_state: CommandState,
    push_result: Result<(), ArrError>,
    push_results: Vec<Result<(), ArrError>>,
    pushes: Vec<ReleasePush>,
    mutating_calls: Vec<String>,
}

impl Default for ArrState {
    fn default() -> Self {
        let ep1 = Episode {
            id: 3,
            series_id: Some(7),
            season_number: Some(1),
            episode_number: Some(1),
            episode_file_id: Some(42),
            has_file: true,
        };
        let ep2 = Episode {
            id: 4,
            series_id: Some(7),
            season_number: Some(1),
            episode_number: Some(2),
            episode_file_id: Some(42),
            has_file: true,
        };
        let mut episodes = HashMap::new();
        episodes.insert(3, ep1.clone());
        episodes.insert(4, ep2.clone());
        let mut episode_files = HashMap::new();
        episode_files.insert(
            42,
            EpisodeFile {
                id: 42,
                path: "/media/show.mkv".to_string(),
                size: Some(8),
                mtime: Some(1_700_000_000),
                ..EpisodeFile::default()
            },
        );
        let mut movies = HashMap::new();
        movies.insert(
            9,
            Movie {
                id: 9,
                title: "Test Movie".to_string(),
                tmdb_id: Some(98765),
                imdb_id: Some("tt7654321".to_string()),
                year: Some(2021),
                movie_file_id: Some(88),
                ..Movie::default()
            },
        );
        let mut movie_files = HashMap::new();
        movie_files.insert(
            88,
            MovieFile {
                id: 88,
                path: "/media/show.mkv".to_string(),
                size: Some(8),
                mtime: Some(1_700_000_000),
                ..MovieFile::default()
            },
        );
        let history: HistoryPage = serde_json::from_str(
            r#"{"page":1,"pageSize":100,"totalRecords":1,"records":[{"id":302,"downloadId":"dl-1","date":"2026-12-22T03:00:00Z","eventType":"download","sourceTitle":"Test.Show.S01E01.New.1080p"}]}"#,
        )
        .unwrap();
        ArrState {
            queue_responses: vec![Vec::new()],
            queue_calls: 0,
            series: Series {
                id: 7,
                title: "Test Show".to_string(),
                tvdb_id: Some(123456),
                ..Series::default()
            },
            episodes,
            episodes_for_series: vec![ep1, ep2],
            episode_files,
            movies,
            movie_files,
            languages: vec![
                ArrLanguage {
                    id: 1,
                    name: "English".to_string(),
                },
                ArrLanguage {
                    id: 2,
                    name: "Japanese".to_string(),
                },
            ],
            history,
            command_state: CommandState::Completed,
            push_result: Ok(()),
            push_results: Vec::new(),
            pushes: Vec::new(),
            mutating_calls: Vec::new(),
        }
    }
}

struct HydraTestArr {
    state: Mutex<ArrState>,
}

impl HydraTestArr {
    fn new(state: ArrState) -> Self {
        HydraTestArr {
            state: Mutex::new(state),
        }
    }

    fn pushes(&self) -> Vec<ReleasePush> {
        self.state.lock().unwrap().pushes.clone()
    }

    fn set_queue_responses(&self, responses: Vec<Vec<QueueItem>>) {
        let mut state = self.state.lock().unwrap();
        state.queue_responses = responses;
        state.queue_calls = 0;
    }

    fn mutate(&self, name: &str) {
        self.state
            .lock()
            .unwrap()
            .mutating_calls
            .push(name.to_string());
    }
}

#[async_trait]
impl ArrClient for HydraTestArr {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }

    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }

    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        Ok(self.state.lock().unwrap().languages.clone())
    }

    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(Vec::new())
    }

    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }

    async fn series(&self, _id: i64) -> Result<Series, ArrError> {
        Ok(self.state.lock().unwrap().series.clone())
    }

    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .movies
            .get(&id)
            .cloned()
            .unwrap_or_default())
    }

    async fn episode(&self, id: i64) -> Result<Episode, ArrError> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .episodes
            .get(&id)
            .cloned()
            .unwrap_or_default())
    }

    async fn episodes_for_series(&self, _series_id: i64) -> Result<Vec<Episode>, ArrError> {
        Ok(self.state.lock().unwrap().episodes_for_series.clone())
    }

    async fn episode_file(&self, id: i64) -> Result<EpisodeFile, ArrError> {
        self.state
            .lock()
            .unwrap()
            .episode_files
            .get(&id)
            .cloned()
            .ok_or_else(|| ArrError::new(ArrErrorKind::NotFound, Some(404), "no file"))
    }

    async fn movie_file(&self, id: i64) -> Result<MovieFile, ArrError> {
        self.state
            .lock()
            .unwrap()
            .movie_files
            .get(&id)
            .cloned()
            .ok_or_else(|| ArrError::new(ArrErrorKind::NotFound, Some(404), "no file"))
    }

    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(self.state.lock().unwrap().history.clone())
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        let mut state = self.state.lock().unwrap();
        let idx = state.queue_calls;
        state.queue_calls += 1;
        if state.queue_responses.is_empty() {
            return Ok(Vec::new());
        }
        let idx = idx.min(state.queue_responses.len() - 1);
        Ok(state.queue_responses[idx].clone())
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

    async fn release_push(&self, push: &ReleasePush) -> Result<(), ArrError> {
        let mut state = self.state.lock().unwrap();
        state.mutating_calls.push("release_push".to_string());
        state.pushes.push(push.clone());
        if state.push_results.len() > 1 {
            state.push_results.remove(0)
        } else if let Some(result) = state.push_results.first() {
            result.clone()
        } else {
            state.push_result.clone()
        }
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    config: Arc<Config>,
    store: Arc<Store>,
    arr: Arc<HydraTestArr>,
    engine: Engine,
    db_path: PathBuf,
    kind: InstanceKind,
}

impl Rig {
    async fn new(
        kind: InstanceKind,
        tweak_cfg: impl FnOnce(&mut Config),
        tweak_arr: impl FnOnce(&mut ArrState),
    ) -> Rig {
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
        tweak_cfg(&mut cfg);

        let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
        );
        let db_path = dir.path().join("ledger.db");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let mut state = ArrState::default();
        tweak_arr(&mut state);
        let arr = Arc::new(HydraTestArr::new(state));
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert(name.to_string(), arr.clone());
        let config = Arc::new(cfg);
        let hydra = if config
            .hydra
            .as_ref()
            .is_some_and(|hydra| !hydra.base_url.trim().is_empty())
        {
            let mut env = HashMap::new();
            env.insert("NZBHYDRA_API_KEY".to_string(), "secret".to_string());
            hydra_client_from_config(&config, &env).unwrap()
        } else {
            None
        };
        let engine = Engine::new(store.clone(), config.clone(), probe, clients)
            .await
            .unwrap()
            .with_hydra(hydra);
        Rig {
            _dir: dir,
            config,
            store,
            arr,
            engine,
            db_path,
            kind,
        }
    }

    fn payload(&self) -> DownloadPayload {
        match self.kind {
            InstanceKind::Sonarr => DownloadPayload {
                kind: InstanceKind::Sonarr,
                instance: "sonarr-main".to_string(),
                item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3, 4]),
                media_id: 7,
                title: "Test Show".to_string(),
                episode_label: Some("S01E01E02".to_string()),
                episode_ids: vec![3, 4],
                download_id: Some("dl-1".to_string()),
                file_id: Some(42),
                path: Some("/media/show.mkv".to_string()),
                size: Some(8),
                mtime: Some(1_700_000_000),
                languages: Vec::new(),
                media_info: None,
                quality_profile_id: None,
                original_language: None,
            },
            InstanceKind::Radarr => DownloadPayload {
                kind: InstanceKind::Radarr,
                instance: "radarr-main".to_string(),
                item_key: make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]),
                media_id: 9,
                title: "Test Movie".to_string(),
                episode_label: None,
                episode_ids: Vec::new(),
                download_id: Some("dl-1".to_string()),
                file_id: Some(88),
                path: Some("/media/show.mkv".to_string()),
                size: Some(8),
                mtime: Some(1_700_000_000),
                languages: Vec::new(),
                media_info: None,
                quality_profile_id: None,
                original_language: None,
            },
        }
    }

    async fn accept(&self, now_ms: i64) -> sonarri18n::engine::ProcessResult {
        self.engine
            .accept_download(&self.payload(), now_ms)
            .await
            .unwrap()
    }

    async fn process(&self, key: &str, now_ms: i64) -> sonarri18n::engine::ProcessResult {
        self.engine.process_item(key, now_ms).await.unwrap()
    }

    async fn item(&self, key: &str) -> ItemRow {
        self.store.get_item(key).await.unwrap().unwrap()
    }

    async fn actions(&self, key: &str) -> Vec<sonarri18n::store::ActionRow> {
        let row = self.item(key).await;
        self.store.list_actions(row.pk).await.unwrap()
    }

    async fn due_at(&self, key: &str, at: i64) {
        let mut row = self.item(key).await;
        row.next_action_at = Some(at);
        row.lease_owner = None;
        row.lease_expires_at = None;
        self.store.save_item(&row, at).await.unwrap();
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

fn hydra_only(cfg: &mut Config) {
    cfg.remediation.mark_failed = false;
    cfg.remediation.delete_wrong_file = false;
    cfg.remediation.arr_search = false;
    cfg.remediation.hydra_fallback = true;
}

fn matrix_flags(cfg: &mut Config, m: bool, d: bool, s: bool, base_url: &str) {
    cfg.remediation.mark_failed = m;
    cfg.remediation.delete_wrong_file = d;
    cfg.remediation.arr_search = s;
    cfg.remediation.hydra_fallback = true;
    cfg.hydra = Some(hydra_config(base_url));
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn release_push_mapping_is_exact_camel_case_and_utc() {
    let mut candidate = HydraCandidate {
        title: "Show S01E01 1080p".to_string(),
        normalized_title: "show s01e01 1080p".to_string(),
        title_tokens: Vec::new(),
        size: 1_073_741_824,
        pub_date: "Wed, 01 Jan 2025 12:00:00 +0000".to_string(),
        link: Some("https://hydra.example/get/alpha.nzb".to_string()),
        enclosure_url: Some("https://hydra.example/get/enclosure.nzb".to_string()),
        guid: "guid-alpha".to_string(),
        indexer: "IndexerOne".to_string(),
        language_attr: None,
        score: 50.0,
        download_url: Some("https://hydra.example/get/alpha.nzb".to_string()),
    };
    let push = release_push_for(&candidate);
    assert_eq!(push.title, "Show S01E01 1080p");
    assert_eq!(push.download_url, "https://hydra.example/get/alpha.nzb");
    assert_eq!(push.protocol, "usenet");
    assert_eq!(push.publish_date, "2025-01-01T12:00:00Z");
    assert_eq!(push.size, 1_073_741_824);
    assert_eq!(push.indexer, "IndexerOne");

    let json = serde_json::to_value(&push).unwrap();
    let keys: Vec<&str> = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 6);
    for key in [
        "title",
        "downloadUrl",
        "protocol",
        "publishDate",
        "size",
        "indexer",
    ] {
        assert!(json.get(key).is_some(), "missing camelCase key {key}");
    }
    for wrong in ["Title", "DownloadUrl", "Protocol", "PublishDate", "Indexer"] {
        assert!(
            json.get(wrong).is_none(),
            "unexpected PascalCase key {wrong}"
        );
    }
    assert_eq!(json["publishDate"], "2025-01-01T12:00:00Z");

    // ISO 8601 with offset is converted to UTC; enclosure fallback used when
    // download_url is absent and link is missing; empty indexer defaults.
    candidate.pub_date = "2025-01-02T13:30:00+02:00".to_string();
    candidate.download_url = None;
    candidate.link = None;
    candidate.indexer = String::new();
    candidate.enclosure_url = Some("https://hydra.example/get/enclosure.nzb".to_string());
    let push = release_push_for(&candidate);
    assert_eq!(push.publish_date, "2025-01-02T11:30:00Z");
    assert_eq!(push.download_url, "https://hydra.example/get/enclosure.nzb");
    assert_eq!(push.indexer, "NZBHydra2");

    // Relative raw link with no resolved download_url is not pushable.
    candidate.enclosure_url = Some("/relative.nzb".to_string());
    let push = release_push_for(&candidate);
    assert_eq!(push.download_url, "");
}

#[tokio::test]
async fn release_push_client_posts_camel_case_and_maps_pascal_case_validation() {
    let mut cfg = Config::default();
    cfg.instances.push(InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    let instance = cfg.instances[0].clone();
    let push = ReleasePush::new(
        "Show S01E01 1080p",
        "https://hydra.example/get/alpha.nzb?token=raw-secret-value",
        "2025-01-01T12:00:00Z",
        123,
        "IndexerOne",
    );

    let server = MockServer::start().await;
    v3_stub("POST", "/api/v3/release/push", API_KEY)
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    // instance base_url is wrong for the server; use a server-backed instance.
    let server_instance = InstanceConfig {
        base_url: server.uri(),
        ..instance.clone()
    };
    let client = HttpArrClient::new(
        &server_instance,
        API_KEY.to_string(),
        reqwest::Client::new(),
    );
    client.release_push(&push).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method.as_str(), "POST");
    assert_eq!(requests[0].url.path(), "/api/v3/release/push");
    assert_eq!(
        requests[0]
            .headers
            .get("x-api-key")
            .and_then(|v| v.to_str().ok()),
        Some(API_KEY)
    );
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 6);
    assert_eq!(body["title"], "Show S01E01 1080p");
    assert_eq!(
        body["downloadUrl"],
        "https://hydra.example/get/alpha.nzb?token=raw-secret-value"
    );
    assert_eq!(body["protocol"], "usenet");
    assert_eq!(body["publishDate"], "2025-01-01T12:00:00Z");
    assert_eq!(body["size"], 123);
    assert_eq!(body["indexer"], "IndexerOne");
    assert!(body.get("Title").is_none());
    assert!(body.get("DownloadUrl").is_none());
    let _ = &client;

    let server = MockServer::start().await;
    v3_stub("POST", "/api/v3/release/push", API_KEY)
        .respond_with(
            ResponseTemplate::new(400).set_body_string(arr_fixture("release_push_rejected.json")),
        )
        .mount(&server)
        .await;
    let rejected_instance = InstanceConfig {
        base_url: server.uri(),
        ..cfg.instances.remove(0)
    };
    let client = HttpArrClient::new(
        &rejected_instance,
        API_KEY.to_string(),
        reqwest::Client::new(),
    );
    let error = client.release_push(&push).await.unwrap_err();
    assert_eq!(error.kind, ArrErrorKind::Rejected);
    assert_eq!(error.status, Some(400));
    assert!(error.message.contains("title: Title is required"));
    assert!(error
        .message
        .contains("downloadUrl: DownloadUrl must be an absolute URL"));
    assert!(error.message.contains("protocol: Protocol must be usenet"));
    assert!(error
        .message
        .contains("publishDate: PublishDate is invalid"));
    assert!(error.message.contains("indexer: Indexer is required"));
    assert!(!error.message.contains("Title:"));
    assert!(!error.message.contains("DownloadUrl:"));
}

#[tokio::test]
async fn release_push_error_paths_redact_echoed_download_url() {
    let secret_url = "https://hydra.example/get/alpha.nzb?apikey=SECRET";
    let echo_body = format!("{} {} tail", "x".repeat(150), secret_url);
    let push = ReleasePush::new(
        "Show S01E01 1080p ENGLISH",
        secret_url,
        "2025-01-01T12:00:00Z",
        1_073_741_824,
        "IndexerOne",
    );
    for (status, expected_kind) in [
        (500u16, ArrErrorKind::Http5xx),
        (422u16, ArrErrorKind::Rejected),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v3/release/push"))
            .respond_with(ResponseTemplate::new(status).set_body_string(echo_body.clone()))
            .mount(&server)
            .await;
        let instance = InstanceConfig {
            kind: InstanceKind::Sonarr,
            name: "sonarr-main".to_string(),
            base_url: server.uri(),
            url_base: String::new(),
            api_key_env: "SONARR_API_KEY".to_string(),
            default_languages: None,
            check_mode: None,
        };
        let client =
            HttpArrClient::new(&instance, "arr-secret".to_string(), reqwest::Client::new());
        let error = client.release_push(&push).await.unwrap_err();
        assert_eq!(error.kind, expected_kind, "status {status}");
        assert_eq!(error.status, Some(status));
        for text in [error.to_string(), error.message.clone()] {
            assert!(!text.contains("SECRET"), "status {status}: {text}");
            assert!(!text.contains("apikey="), "status {status}: {text}");
            assert!(!text.contains("alpha.nzb"), "status {status}: {text}");
            assert!(!text.contains("hydra.example"), "status {status}: {text}");
        }
    }
}

#[tokio::test]
async fn hydra_push_5xx_echo_redacts_stored_action_detail() {
    let secret_url = "https://hydra.example/get/alpha.nzb?apikey=SECRET";
    let echo_body = format!("{} {} tail", "x".repeat(150), secret_url);

    // Wiremock *arr server serving the reads needed before release/push and a
    // 500 error body echoing the full downloadUrl.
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
        (
            "/api/v3/episode/4",
            r#"{"id":4,"seriesId":7,"seasonNumber":1,"episodeNumber":2}"#,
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

    let hydra_item = item_json(
        "Show S01E01 1080p ENGLISH",
        "guid-alpha",
        "90",
        "en",
        secret_url,
        1_073_741_824,
        "Wed, 01 Jan 2025 12:00:00 +0000",
        "IndexerOne",
    );
    let hydra_server = hydra_server(&results_json(vec![hydra_item])).await;

    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();
    let mut cfg = Config::default();
    cfg.engine.mode = EngineMode::Enforce;
    cfg.remediation.mark_failed = false;
    cfg.remediation.delete_wrong_file = false;
    cfg.remediation.arr_search = false;
    cfg.remediation.hydra_fallback = true;
    cfg.hydra = Some(hydra_config(&hydra_server.uri()));
    cfg.path_map.insert(
        "/media".to_string(),
        media_dir.to_string_lossy().into_owned(),
    );
    let instance = InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: arr_server.uri(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    };
    cfg.instances.push(instance.clone());
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));
    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let http_arr = Arc::new(HttpArrClient::new(
        &instance,
        "arr-secret".to_string(),
        reqwest::Client::new(),
    ));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    clients.insert("sonarr-main".to_string(), http_arr);
    let mut env = HashMap::new();
    env.insert("NZBHYDRA_API_KEY".to_string(), "secret".to_string());
    let hydra_client = hydra_client_from_config(&cfg, &env).unwrap();
    let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
        .await
        .unwrap()
        .with_hydra(hydra_client);
    let payload = DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: "sonarr-main".to_string(),
        item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3, 4]),
        media_id: 7,
        title: "Test Show".to_string(),
        episode_label: Some("S01E01E02".to_string()),
        episode_ids: vec![3, 4],
        download_id: Some("dl-1".to_string()),
        file_id: Some(42),
        path: Some("/media/show.mkv".to_string()),
        size: Some(8),
        mtime: Some(1_700_000_000),
        languages: Vec::new(),
        media_info: None,
        quality_profile_id: None,
        original_language: None,
    };
    engine.accept_download(&payload, NOW).await.unwrap();
    let row = store.get_item(&payload.item_key).await.unwrap().unwrap();
    let actions = store.list_actions(row.pk).await.unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::Error);
    let detail = &actions[0].detail_json;
    assert!(!detail.contains("SECRET"), "detail leaked secret: {detail}");
    assert!(
        !detail.contains("apikey="),
        "detail leaked apikey key: {detail}"
    );
    assert!(!detail.contains("alpha.nzb"), "detail leaked URL: {detail}");
    assert!(
        !detail.contains("hydra.example"),
        "detail leaked URL: {detail}"
    );
}

#[tokio::test]
async fn hydra_fallback_queries_per_episode_and_pushes_one_best() {
    // Multi-episode: one tvsearch per episode, global best pushed once; the
    // winning candidate comes from episode 2.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(query_param("tvdbid", "123456"))
        .and(query_param("season", "1"))
        .and(query_param("ep", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_string(results_json(vec![beta_item()])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(query_param("tvdbid", "123456"))
        .and(query_param("season", "1"))
        .and(query_param("ep", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_string(results_json(vec![alpha_item()])))
        .mount(&server)
        .await;
    let rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&server.uri()));
        },
        |_| {},
    )
    .await;
    let p = rig.payload();
    rig.accept(NOW).await;

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let mut queries: Vec<HashMap<String, String>> = requests.iter().map(query_pairs).collect();
    queries.sort_by_key(|q| q.get("ep").cloned().unwrap_or_default());
    for (query, expected_ep) in queries.iter().zip(["1", "2"]) {
        assert_eq!(query.get("t").map(String::as_str), Some("tvsearch"));
        assert_eq!(query.get("tvdbid").map(String::as_str), Some("123456"));
        assert_eq!(query.get("season").map(String::as_str), Some("1"));
        assert_eq!(query.get("ep").map(String::as_str), Some(expected_ep));
        assert_eq!(query.get("cat").map(String::as_str), Some("5030,5040"));
        assert_eq!(query.get("o").map(String::as_str), Some("json"));
        assert_eq!(query.get("apikey").map(String::as_str), Some(API_KEY));
    }

    let pushes = rig.arr.pushes();
    assert_eq!(pushes.len(), 1, "exactly one global best push per attempt");
    let push = &pushes[0];
    assert_eq!(push.title, "Show S01E01 1080p ENGLISH");
    assert_eq!(
        push.download_url,
        "https://hydra.example/get/alpha.nzb?apikey=secret"
    );
    assert_eq!(push.protocol, "usenet");
    assert_eq!(push.publish_date, "2025-01-01T12:00:00Z");
    assert_eq!(push.size, 1_073_741_824);
    assert_eq!(push.indexer, "IndexerOne");

    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(row.remediation_attempts, 1);
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::Success);
    assert!(!actions[0].detail_json.contains("hydra.example"));
    assert!(!actions[0].detail_json.contains("alpha.nzb"));
    assert!(!actions[0].detail_json.contains("downloadUrl"));

    // Radarr source fields: tmdbId/imdbId (tt stripped) query and push.
    let radarr_server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_string(results_json(vec![alpha_item()])))
        .mount(&radarr_server)
        .await;
    let radarr = Rig::new(
        InstanceKind::Radarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&radarr_server.uri()));
        },
        |_| {},
    )
    .await;
    let radarr_payload = radarr.payload();
    radarr.accept(NOW).await;
    let requests = radarr_server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let query = query_pairs(&requests[0]);
    assert_eq!(query.get("t").map(String::as_str), Some("movie"));
    assert_eq!(query.get("imdbid").map(String::as_str), Some("7654321"));
    assert_eq!(query.get("tmdbid").map(String::as_str), Some("98765"));
    assert_eq!(query.get("cat").map(String::as_str), Some("2000"));
    assert_eq!(query.get("o").map(String::as_str), Some("json"));
    assert_eq!(radarr.arr.pushes().len(), 1);
    let row = radarr.item(&radarr_payload.item_key).await;
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));

    // No episode numbers: no Hydra search, exact marker, hydra_skipped
    // notify with state Fail/reason hydra_skipped and payload actions.
    let notify_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/notify"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&notify_server)
        .await;
    let empty_hydra = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_string(results_json(vec![alpha_item()])))
        .mount(&empty_hydra)
        .await;
    let skipped = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&empty_hydra.uri()));
            cfg.notify.url = format!("{}/notify", notify_server.uri());
        },
        |state| {
            state.episodes.clear();
            state.episodes_for_series.clear();
        },
    )
    .await;
    let p = skipped.payload();
    let result = skipped.accept(NOW).await;
    assert!(empty_hydra.received_requests().await.unwrap().is_empty());
    let row = skipped.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let actions = skipped.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(
        actions[0].detail_json,
        r#"{"marker":"hydra_skipped_no_episode_numbers"}"#
    );
    assert_eq!(
        skipped
            .notify_count(&p.item_key, "Fail", "hydra_skipped")
            .await,
        1
    );
    let trigger = result
        .notifications
        .iter()
        .find(|t| t.event == ItemNotifyEvent::HydraSkipped)
        .expect("hydra_skipped trigger");
    assert_eq!(trigger.state, "Fail");
    assert_eq!(trigger.reason, "hydra_skipped");
    assert_eq!(trigger.actions, vec!["hydra_push".to_string()]);
    let notify = NotifyService::new(skipped.config.clone(), skipped.store.clone());
    notify.dispatch(trigger).await.unwrap();
    let notify_requests = notify_server.received_requests().await.unwrap();
    assert_eq!(notify_requests.len(), 1);
    let payload: Value = serde_json::from_slice(&notify_requests[0].body).unwrap();
    assert_eq!(payload["event"], "hydra_skipped");
    assert_eq!(payload["state"], "Fail");
    assert_eq!(payload["reason"], "hydra_skipped");
    assert_eq!(payload["actions"], serde_json::json!(["hydra_push"]));

    // No candidate and bad dates: hydra_no_candidate exact marker, end round.
    let empty_server = hydra_server(r#"{"channel":{"item":[]}}"#).await;
    let no_candidate = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&empty_server.uri()));
        },
        |_| {},
    )
    .await;
    let p = no_candidate.payload();
    no_candidate.accept(NOW).await;
    let actions = no_candidate.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(actions[0].detail_json, r#"{"marker":"hydra_no_candidate"}"#);
    let row = no_candidate.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));

    let bad_dates_body = results_json(vec![
        item_json(
            "Show S01E01 BADDATE",
            "guid-bad",
            "10",
            "en",
            "https://hydra.example/get/bad.nzb",
            10,
            "not-a-date",
            "IndexerOne",
        ),
        {
            let mut item = beta_item();
            item.as_object_mut().unwrap().remove("pubDate");
            item
        },
    ]);
    let bad_server = hydra_server(&bad_dates_body).await;
    let bad_dates = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&bad_server.uri()));
        },
        |_| {},
    )
    .await;
    let p = bad_dates.payload();
    bad_dates.accept(NOW).await;
    let actions = bad_dates.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(actions[0].detail_json, r#"{"marker":"hydra_no_candidate"}"#);

    // Push 4xx: camelCase client call, title+guid recorded, excluded later
    // round so the second-best candidate is pushed. Stored detail omits URL.
    let reject_server = hydra_server(&results_json(vec![alpha_item(), beta_item()])).await;
    let reject_rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&reject_server.uri()));
        },
        |state| {
            state.push_results = vec![
                Err(ArrError::new(
                    ArrErrorKind::Rejected,
                    Some(422),
                    "HTTP 422: title: Title is required; downloadUrl: DownloadUrl must be an absolute URL",
                )),
                Ok(()),
            ];
        },
    )
    .await;
    let p = reject_rig.payload();
    reject_rig.accept(NOW).await;
    let row = reject_rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    let pushes = reject_rig.arr.pushes();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].title, "Show S01E01 1080p ENGLISH");
    let actions = reject_rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::Rejected);
    let detail: Value = serde_json::from_str(&actions[0].detail_json).unwrap();
    assert_eq!(detail["marker"], "hydra_candidate_rejected");
    assert_eq!(detail["title"], "Show S01E01 1080p ENGLISH");
    assert_eq!(detail["guid"], "guid-alpha");
    assert!(!actions[0].detail_json.contains("hydra.example"));
    assert!(!actions[0].detail_json.contains("alpha.nzb"));

    reject_rig.due_at(&p.item_key, NOW).await;
    reject_rig.process(&p.item_key, NOW).await;
    let pushes = reject_rig.arr.pushes();
    assert_eq!(pushes.len(), 2);
    assert_eq!(pushes[1].title, "Show S01E01 720p");
    assert_eq!(pushes[1].indexer, "IndexerTwo");
    let row = reject_rig.item(&p.item_key).await;
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));

    // Only excluded candidate on a later round => hydra_no_candidate.
    let only_rejected_server = hydra_server(&results_json(vec![alpha_item()])).await;
    let only_rejected = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&only_rejected_server.uri()));
        },
        |state| {
            state.push_result = Err(ArrError::new(
                ArrErrorKind::Rejected,
                Some(400),
                "HTTP 400: title rejected",
            ));
        },
    )
    .await;
    let p = only_rejected.payload();
    only_rejected.accept(NOW).await;
    only_rejected.due_at(&p.item_key, NOW).await;
    only_rejected.process(&p.item_key, NOW).await;
    let actions = only_rejected.actions(&p.item_key).await;
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[1].step, "hydra_push");
    assert_eq!(actions[1].outcome, ActionOutcome::NoOp);
    assert_eq!(actions[1].detail_json, r#"{"marker":"hydra_no_candidate"}"#);

    // Push 5xx: error action, candidate NOT excluded, retried later round.
    let error_server = hydra_server(&results_json(vec![alpha_item()])).await;
    let error_rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&error_server.uri()));
        },
        |state| {
            state.push_result = Err(ArrError::new(ArrErrorKind::Http5xx, Some(500), "boom"));
        },
    )
    .await;
    let p = error_rig.payload();
    error_rig.accept(NOW).await;
    let actions = error_rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::Error);
    assert!(!actions[0].detail_json.contains("hydra.example"));
    error_rig.due_at(&p.item_key, NOW).await;
    error_rig.process(&p.item_key, NOW).await;
    assert_eq!(error_rig.arr.pushes().len(), 2);
    let actions = error_rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 2);
    assert!(actions.iter().all(|a| a.outcome == ActionOutcome::Error));
    assert!(actions
        .iter()
        .all(|a| !a.detail_json.contains("hydra_candidate_rejected")));

    // Checkpoint (b) before push: guard stop preserves current_step=hydra_push
    // and does not increment remediation_attempts; wake re-runs only guard b.
    let guard_server = hydra_server(&results_json(vec![alpha_item()])).await;
    let guard_rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&guard_server.uri()));
        },
        |state| {
            state.queue_responses = vec![Vec::new(), vec![guard_hit()]];
        },
    )
    .await;
    let p = guard_rig.payload();
    guard_rig.accept(NOW).await;
    let row = guard_rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::HydraPush));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.next_action_at, Some(NOW + 1_800_000));
    assert!(guard_rig.arr.pushes().is_empty());
    assert!(guard_server.received_requests().await.unwrap().is_empty());
    let actions = guard_rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "queue_guard_stop");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(actions[0].attempt_no, 1);
    assert!(actions[0].detail_json.contains(r#""checkpoint":"b""#));

    guard_rig.arr.set_queue_responses(vec![Vec::new()]);
    guard_rig.due_at(&p.item_key, NOW).await;
    guard_rig.process(&p.item_key, NOW).await;
    let row = guard_rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.current_step, Some(RemediationStep::FinalRecheck));
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.guard_stops, 1);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.next_action_at, Some(NOW + 300_000));
    assert_eq!(guard_rig.arr.pushes().len(), 1);
    let actions = guard_rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[1].step, "hydra_push");
    assert_eq!(actions[1].outcome, ActionOutcome::Success);
    assert_eq!(actions[1].attempt_no, 1);
}

#[tokio::test]
async fn hydra_marker_actions_record_exact_detail_json() {
    // hydra_no_candidate
    let server = hydra_server(r#"{"channel":{"item":[]}}"#).await;
    let rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&server.uri()));
        },
        |_| {},
    )
    .await;
    let p = rig.payload();
    rig.accept(NOW).await;
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(actions[0].detail_json, r#"{"marker":"hydra_no_candidate"}"#);

    // hydra_skipped_no_episode_numbers
    let server = hydra_server(r#"{"channel":{"item":[]}}"#).await;
    let rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            hydra_only(cfg);
            cfg.hydra = Some(hydra_config(&server.uri()));
        },
        |state| {
            state.episodes.clear();
            state.episodes_for_series.clear();
        },
    )
    .await;
    let p = rig.payload();
    rig.accept(NOW).await;
    let actions = rig.actions(&p.item_key).await;
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].step, "hydra_push");
    assert_eq!(actions[0].outcome, ActionOutcome::NoOp);
    assert_eq!(
        actions[0].detail_json,
        r#"{"marker":"hydra_skipped_no_episode_numbers"}"#
    );
}

async fn run_matrix_row(server: &MockServer, m: bool, d: bool, s: bool, max_attempts: u32) {
    let rig = Rig::new(
        InstanceKind::Sonarr,
        |cfg| {
            matrix_flags(cfg, m, d, s, &server.uri());
            cfg.engine.max_attempts = max_attempts;
        },
        |_| {},
    )
    .await;
    let p = rig.payload();

    // Expected wait memory after accept and after each intermediate wake:
    // (recheck_next_step, delay_ms).
    let waits: Vec<(Option<RecheckNextStep>, i64)> = match (m, d, s) {
        (true, true, true) => vec![
            (Some(RecheckNextStep::ArrSearch), 60_000),
            (Some(RecheckNextStep::HydraPush), 300_000),
            (None, 300_000),
        ],
        (true, true, false) => vec![(Some(RecheckNextStep::HydraPush), 60_000), (None, 300_000)],
        (true, false, true) => vec![
            (Some(RecheckNextStep::ArrSearch), 60_000),
            (Some(RecheckNextStep::HydraPush), 300_000),
            (None, 300_000),
        ],
        (true, false, false) => vec![(Some(RecheckNextStep::HydraPush), 60_000), (None, 300_000)],
        (false, true, true) => vec![(Some(RecheckNextStep::HydraPush), 300_000), (None, 300_000)],
        (false, true, false) => vec![(None, 300_000)],
        (false, false, true) => vec![(Some(RecheckNextStep::HydraPush), 300_000), (None, 300_000)],
        (false, false, false) => vec![(None, 300_000)],
    };

    rig.accept(NOW).await;
    let mut at = NOW;
    for (idx, (expected_next, expected_delay)) in waits.iter().enumerate() {
        let row = rig.item(&p.item_key).await;
        assert_eq!(
            row.state,
            ItemState::WaitingAction,
            "M={m} D={d} S={s} wait {idx}"
        );
        assert_eq!(
            row.current_step,
            Some(RemediationStep::FinalRecheck),
            "M={m} D={d} S={s} wait {idx}"
        );
        assert_eq!(
            row.recheck_next_step, *expected_next,
            "M={m} D={d} S={s} wait {idx}"
        );
        assert_eq!(
            row.next_action_at,
            Some(at + expected_delay),
            "M={m} D={d} S={s} wait {idx}"
        );
        assert_eq!(row.remediation_attempts, 1);
        assert_eq!(row.lease_owner, None);
        at = row.next_action_at.unwrap();
        rig.due_at(&p.item_key, at).await;
        rig.process(&p.item_key, at).await;
    }

    let row = rig.item(&p.item_key).await;
    if max_attempts == 1 {
        assert_eq!(row.state, ItemState::DoneExhausted, "M={m} D={d} S={s}");
        assert_eq!(row.current_step, None);
        assert_eq!(row.recheck_next_step, None);
        assert_eq!(row.next_action_at, None);
        assert_eq!(row.remediation_attempts, 1);
        assert_eq!(
            rig.notify_count(&p.item_key, "DoneExhausted", "attempts_exhausted")
                .await,
            1
        );
    } else {
        assert_eq!(row.state, ItemState::WaitingAction, "M={m} D={d} S={s}");
        assert_eq!(row.current_step, None);
        assert_eq!(row.recheck_next_step, None);
        assert_eq!(row.next_action_at, Some(at + 1_800_000));
        assert_eq!(row.remediation_attempts, 1);
    }

    let expected_steps: Vec<&str> = match (m, d, s) {
        (true, true, true) => vec![
            "mark_failed",
            "delete_file",
            "arr_search",
            "hydra_push",
            "final_recheck",
        ],
        (true, true, false) => vec!["mark_failed", "delete_file", "hydra_push", "final_recheck"],
        (true, false, true) => vec!["mark_failed", "arr_search", "hydra_push", "final_recheck"],
        (true, false, false) => vec!["mark_failed", "hydra_push", "final_recheck"],
        (false, true, true) => vec!["delete_file", "arr_search", "hydra_push", "final_recheck"],
        (false, true, false) => vec!["delete_file", "hydra_push", "final_recheck"],
        (false, false, true) => vec!["arr_search", "hydra_push", "final_recheck"],
        (false, false, false) => vec!["hydra_push", "final_recheck"],
    };
    let actions = rig.actions(&p.item_key).await;
    let steps: Vec<&str> = actions.iter().map(|a| a.step.as_str()).collect();
    assert_eq!(steps, expected_steps, "M={m} D={d} S={s}");
    let hydra_actions: Vec<_> = actions.iter().filter(|a| a.step == "hydra_push").collect();
    assert_eq!(hydra_actions.len(), 1, "M={m} D={d} S={s}");
    assert_eq!(hydra_actions[0].outcome, ActionOutcome::Success);
    assert_eq!(actions.last().unwrap().step, "final_recheck");
    assert_eq!(actions.last().unwrap().outcome, ActionOutcome::NoGrab);
    assert_eq!(rig.arr.pushes().len(), 1, "one push per attempt round");
}

#[tokio::test]
async fn hydra_active_matrix_all_eight_m_d_s_rows_follow_spec_sequences() {
    let server = hydra_server(&results_json(vec![alpha_item()])).await;
    for m in [false, true] {
        for d in [false, true] {
            for s in [false, true] {
                run_matrix_row(&server, m, d, s, 3).await;
            }
        }
    }
    // Same eight rows at max_attempts=1 end DoneExhausted + notify.
    for m in [false, true] {
        for d in [false, true] {
            for s in [false, true] {
                run_matrix_row(&server, m, d, s, 1).await;
            }
        }
    }
}

fn startup_config(hydra: Option<HydraConfig>) -> Config {
    let mut cfg = Config {
        hydra,
        ..Config::default()
    };
    cfg.language.chinese_family = sonarri18n::lang::ChineseFamily::Strict;
    cfg
}

async fn empty_engine(cfg: &Config) -> Engine {
    let dir = tempfile::tempdir().unwrap();
    let script = write_ffprobe_script(dir.path(), &ffprobe_json_body(JPN_AUDIO));
    let probe = Arc::new(
        ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
    );
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    // Keep the temp dir alive for the duration of this function only; the
    // probe script was already version-checked and no probing occurs here.
    std::mem::forget(dir);
    Engine::new(store, Arc::new(cfg.clone()), probe, HashMap::new())
        .await
        .unwrap()
}

#[tokio::test]
async fn hydra_startup_with_section_and_env_key_wires_client() {
    let cfg = startup_config(Some(hydra_config("http://127.0.0.1:5076")));
    let mut env = HashMap::new();
    env.insert("NZBHYDRA_API_KEY".to_string(), "secret".to_string());
    let client = hydra_client_from_config(&cfg, &env)
        .unwrap()
        .expect("hydra client when section present");
    assert!(format!("{client:?}").contains("Strict"));

    let engine = empty_engine(&cfg).await;
    assert!(!engine.has_hydra());
    let engine = engine.with_hydra(Some(client));
    assert!(engine.has_hydra());

    let missing = hydra_client_from_config(&cfg, &HashMap::new());
    assert!(matches!(missing, Err(HydraError::Config(_))));
    let mut empty_env = HashMap::new();
    empty_env.insert("NZBHYDRA_API_KEY".to_string(), String::new());
    let empty = hydra_client_from_config(&cfg, &empty_env);
    assert!(matches!(empty, Err(HydraError::Config(_))));
}

#[tokio::test]
async fn hydra_startup_without_section_leaves_engine_without_hydra() {
    let cfg = startup_config(None);
    let mut env = HashMap::new();
    env.insert("NZBHYDRA_API_KEY".to_string(), "secret".to_string());
    assert!(hydra_client_from_config(&cfg, &env).unwrap().is_none());
    env.insert("NZBHYDRA_API_KEY".to_string(), String::new());
    assert!(hydra_client_from_config(&cfg, &env).unwrap().is_none());

    let engine = empty_engine(&cfg).await.with_hydra(None);
    assert!(!engine.has_hydra());
}
