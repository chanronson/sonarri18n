use async_trait::async_trait;
use serde_json::{json, Value};
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, EpisodeRef, HistoryPage, HistoryQuery, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, InstanceConfig, InstanceKind};
use sonarri18n::engine::Engine;
use sonarri18n::gui::runtime_from_config;
use sonarri18n::health::HealthRegistry;
use sonarri18n::live::LiveState;
use sonarri18n::notify::NotifyService;
use sonarri18n::poller::Poller;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::new_redact_set;
use sonarri18n::server::{router, AppState};
use sonarri18n::store::{make_item_key, ItemState, Store};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const USERNAME: &str = "admin";
const PASSWORD: &str = "gui-super-secret-pw";
const SONARR_KEY: &str = "arr-super-secret-111";
const RADARR_KEY: &str = "arr-super-secret-222";

#[derive(Default)]
struct ArrState {
    episode_files: Vec<EpisodeFile>,
    movie_files: Vec<MovieFile>,
    episode_files_error: Option<ArrError>,
    movie_files_error: Option<ArrError>,
    mutations: Vec<String>,
}

struct ScriptedArr {
    state: Mutex<ArrState>,
}

impl ScriptedArr {
    fn new() -> Self {
        ScriptedArr {
            state: Mutex::new(ArrState::default()),
        }
    }

    fn set_episode_files(&self, files: Vec<EpisodeFile>) {
        let mut state = self.state.lock().unwrap();
        state.episode_files = files;
        state.episode_files_error = None;
    }

    fn set_movie_files(&self, files: Vec<MovieFile>) {
        let mut state = self.state.lock().unwrap();
        state.movie_files = files;
        state.movie_files_error = None;
    }

    fn set_episode_files_error(&self, error: ArrError) {
        let mut state = self.state.lock().unwrap();
        state.episode_files = Vec::new();
        state.episode_files_error = Some(error);
    }

    fn mutations(&self) -> Vec<String> {
        self.state.lock().unwrap().mutations.clone()
    }

    fn mutate(&self, name: &str) {
        self.state.lock().unwrap().mutations.push(name.to_string());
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
    async fn series(&self, id: i64) -> Result<Series, ArrError> {
        Ok(Series {
            id,
            title: "Test Show".to_string(),
            ..Series::default()
        })
    }
    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        Ok(Movie {
            id,
            title: "Test Movie".to_string(),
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
    async fn all_series(&self) -> Result<Vec<Series>, ArrError> {
        Ok(vec![Series {
            id: 7,
            title: "Test Show".to_string(),
            ..Series::default()
        }])
    }
    async fn all_movies(&self) -> Result<Vec<Movie>, ArrError> {
        Ok(vec![Movie {
            id: 9,
            title: "Test Movie".to_string(),
            movie_file_id: Some(88),
            ..Movie::default()
        }])
    }
    async fn episode_files(&self, series_id: i64) -> Result<Vec<EpisodeFile>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.episode_files_error {
            return Err(error.clone());
        }
        if series_id != 7 {
            return Ok(Vec::new());
        }
        Ok(state.episode_files.clone())
    }
    async fn movie_files(&self, movie_id: i64) -> Result<Vec<MovieFile>, ArrError> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.movie_files_error {
            return Err(error.clone());
        }
        if movie_id != 9 {
            return Ok(Vec::new());
        }
        Ok(state.movie_files.clone())
    }
    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(HistoryPage::default())
    }
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(Vec::new())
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
        Ok(SearchCommand::default())
    }
    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.mutate("search_movies");
        Ok(SearchCommand::default())
    }
    async fn command_status(&self, _command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus::default())
    }
    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        self.mutate("release_push");
        Ok(())
    }
}

fn env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    env.insert("SONARRI18N_GUI_USERNAME".to_string(), USERNAME.to_string());
    env.insert("SONARRI18N_GUI_PASSWORD".to_string(), PASSWORD.to_string());
    env.insert("SONARR_API_KEY".to_string(), SONARR_KEY.to_string());
    env.insert("RADARR_API_KEY".to_string(), RADARR_KEY.to_string());
    env
}

fn instance(kind: InstanceKind, name: &str, key_env: &str) -> InstanceConfig {
    InstanceConfig {
        kind,
        name: name.to_string(),
        base_url: "http://127.0.0.1:9".to_string(),
        url_base: String::new(),
        api_key_env: key_env.to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn config(include_radarr: bool) -> Config {
    let mut config = Config::default();
    config.gui.enabled = true;
    config.gui.session_ttl_secs = 3600;
    config.instances.push(instance(
        InstanceKind::Sonarr,
        "sonarr-main",
        "SONARR_API_KEY",
    ));
    if include_radarr {
        config.instances.push(instance(
            InstanceKind::Radarr,
            "radarr-main",
            "RADARR_API_KEY",
        ));
    }
    config
}

struct TestServer {
    base_url: String,
    shutdown: CancellationToken,
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    arr: Arc<ScriptedArr>,
    poll_trigger: Arc<Notify>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

async fn start_server(config: Config, arr: Arc<ScriptedArr>) -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("ledger.db")).await.unwrap());
    let probe = Arc::new(
        ProbeService::new(&config.probe, &config.language, &config.path_map, None).unwrap(),
    );
    let config = Arc::new(config);
    let health = Arc::new(HealthRegistry::new(&config.instances));
    let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
    for instance in &config.instances {
        clients.insert(instance.name.clone(), arr.clone());
    }
    let env = env();
    let redactor = Arc::new(new_redact_set(&config, &env));
    let live = Arc::new(RwLock::new(LiveState::default()));
    let engine = Arc::new(
        Engine::new(
            store.clone(),
            config.clone(),
            probe.clone(),
            clients.clone(),
        )
        .await
        .unwrap()
        .with_health_registry(health.clone())
        .with_redactor(redactor.clone())
        .with_live_state(live.clone()),
    );
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    let poller = Poller::new(
        store.clone(),
        engine.clone(),
        config.clone(),
        clients.clone(),
        health.clone(),
        notify.clone(),
    );
    let poll_trigger = poller.trigger_handle();
    let gui =
        runtime_from_config(&config, &env, live.clone(), poll_trigger.clone(), redactor).unwrap();
    let state = AppState {
        config,
        store: store.clone(),
        instances: engine.instance_manager(),
        engine,
        probe,
        health,
        notify,
        live,
        poll_trigger: poll_trigger.clone(),
        gui,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    tokio::spawn(async move {
        axum::serve(listener, router(state))
            .with_graceful_shutdown(async move {
                token.cancelled().await;
            })
            .await
            .unwrap();
    });
    TestServer {
        base_url: format!("http://127.0.0.1:{port}"),
        shutdown,
        _dir: dir,
        store,
        arr,
        poll_trigger,
    }
}

async fn login(base: &str) -> (String, String) {
    let response = reqwest::Client::new()
        .post(format!("{base}/api/auth/login"))
        .json(&json!({"username": USERNAME, "password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let header = response
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let token = header
        .strip_prefix("sonarri18n_gui_session=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let body: Value = response.json().await.unwrap();
    (token, body["csrf_token"].as_str().unwrap().to_string())
}

fn cookie(token: &str) -> String {
    format!("sonarri18n_gui_session={token}")
}

async fn wait_scan_report(base: &str, token: &str) -> Value {
    let client = reqwest::Client::new();
    for _ in 0..200 {
        let response = client
            .get(format!("{base}/api/library/scan/status"))
            .header("cookie", cookie(token))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let body: Value = response.json().await.unwrap();
        if body["running"] == false {
            return body;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("library scan did not finish");
}

#[tokio::test]
async fn scan_route_requires_auth_and_csrf() {
    let arr = Arc::new(ScriptedArr::new());
    let server = start_server(config(true), arr).await;
    let base = &server.base_url;
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{base}/api/library/scan"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401);
    let response = client
        .get(format!("{base}/api/library/scan/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401);

    let (token, _csrf) = login(base).await;
    let response = client
        .post(format!("{base}/api/library/scan"))
        .header("cookie", cookie(&token))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 403);
}

#[tokio::test]
async fn scan_route_returns_404_when_gui_disabled() {
    let mut cfg = config(true);
    cfg.gui.enabled = false;
    let arr = Arc::new(ScriptedArr::new());
    let server = start_server(cfg, arr).await;
    let response = reqwest::Client::new()
        .post(format!("{}/api/library/scan", server.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 404);
}

#[tokio::test]
async fn scan_route_returns_counts_creates_rows_and_triggers_poller() {
    let arr = Arc::new(ScriptedArr::new());
    arr.set_episode_files(vec![EpisodeFile {
        id: 42,
        series_id: Some(7),
        path: "/tv/Test Show/S01E01.mkv".to_string(),
        size: Some(100),
        mtime: Some(1_700_000_000),
        episodes: vec![EpisodeRef {
            id: 3,
            season_number: Some(1),
            episode_number: Some(1),
        }],
        ..EpisodeFile::default()
    }]);
    arr.set_movie_files(vec![MovieFile {
        id: 88,
        movie_id: Some(9),
        path: "/movies/Test Movie.mkv".to_string(),
        size: Some(200),
        mtime: Some(1_700_000_001),
        ..MovieFile::default()
    }]);
    let server = start_server(config(true), arr).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    let trigger = server.poll_trigger.clone();
    let waiter = tokio::spawn(async move {
        trigger.notified().await;
        true
    });

    let response = reqwest::Client::new()
        .post(format!("{base}/api/library/scan"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 202);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["started"], true);
    assert_eq!(body["running"], true);

    let status = wait_scan_report(base, &token).await;
    assert_eq!(status["running"], false);
    let report = &status["report"];
    assert_eq!(report["scanned"], 2);
    assert_eq!(report["created"], 2);
    assert_eq!(report["revived"], 0);
    assert_eq!(report["unchanged"], 0);
    assert_eq!(report["failed"], 0);
    let instances = report["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 2);
    let sonarr = instances
        .iter()
        .find(|entry| entry["instance"] == "sonarr-main")
        .unwrap();
    assert_eq!(sonarr["kind"], "sonarr");
    assert_eq!(sonarr["created"], 1);
    assert_eq!(sonarr["error"], Value::Null);
    let radarr = instances
        .iter()
        .find(|entry| entry["instance"] == "radarr-main")
        .unwrap();
    assert_eq!(radarr["kind"], "radarr");
    assert_eq!(radarr["created"], 1);

    assert!(tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .unwrap()
        .unwrap());
    let sonarr_key = make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3]);
    let row = server.store.get_item(&sonarr_key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.annotation.as_deref(), Some("library_scan"));
    let radarr_key = make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]);
    let row = server.store.get_item(&radarr_key).await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert!(server.arr.mutations().is_empty());
}

#[tokio::test]
async fn scan_route_redacts_instance_error() {
    let arr = Arc::new(ScriptedArr::new());
    arr.set_episode_files_error(ArrError::new(
        ArrErrorKind::Http5xx,
        Some(500),
        format!("upstream leaked {SONARR_KEY}"),
    ));
    let server = start_server(config(false), arr).await;
    let base = &server.base_url;
    let (token, csrf) = login(base).await;
    let response = reqwest::Client::new()
        .post(format!("{base}/api/library/scan"))
        .header("cookie", cookie(&token))
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 202);
    let post_text = response.text().await.unwrap();
    assert!(!post_text.contains(SONARR_KEY));
    let status = wait_scan_report(base, &token).await;
    let text = serde_json::to_string(&status).unwrap();
    assert!(text.contains("REDACTED"));
    assert!(!text.contains(SONARR_KEY));
    assert!(status["report"]["instances"][0]["error"]
        .as_str()
        .unwrap()
        .contains("REDACTED"));
}
