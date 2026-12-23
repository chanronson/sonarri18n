//! Shared integration-test helpers: fixture loading, wiremock *arr v3
//! request assertions, a counting fake ArrClient, and fake ffprobe scripts.

#![allow(dead_code)]

use async_trait::async_trait;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrLanguage, CommandStatus, CustomFormat, DeleteOutcome,
    Episode, EpisodeFile, HistoryPage, HistoryQuery, Movie, MovieFile, QualityProfile, QueueItem,
    ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::InstanceKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockBuilder, MockServer, Request};

/// Loads a named fixture from `tests/fixtures/arr/`.
pub fn arr_fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/arr/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read fixture {path}: {e}"))
}

fn request_path_and_query(request: &Request) -> String {
    match request.url.query() {
        Some(query) => format!("{}?{}", request.url.path(), query),
        None => request.url.path().to_string(),
    }
}

/// Asserts that at least one request was sent with the exact method and
/// path+query, and that every matching request carried `X-Api-Key: <api_key>`.
pub async fn assert_v3_request(
    server: &MockServer,
    expected_method: &str,
    exact_path_and_query: &str,
    api_key: &str,
) {
    let requests = server.received_requests().await.unwrap();
    let matching: Vec<&Request> = requests
        .iter()
        .filter(|request| {
            request
                .method
                .as_str()
                .eq_ignore_ascii_case(expected_method)
                && request_path_and_query(request) == exact_path_and_query
        })
        .collect();
    assert!(
        !matching.is_empty(),
        "expected {expected_method} {exact_path_and_query}; received: {:?}",
        requests
            .iter()
            .map(|r| format!("{} {}", r.method, request_path_and_query(r)))
            .collect::<Vec<_>>()
    );
    for request in matching {
        let actual = request
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok());
        assert_eq!(
            actual,
            Some(api_key),
            "missing or wrong X-Api-Key for {expected_method} {exact_path_and_query}"
        );
    }
}

/// Builds a wiremock stub matching an exact method, path+query, and
/// `X-Api-Key` header so the stub itself enforces the same contract as
/// [`assert_v3_request`].
pub fn v3_stub(expected_method: &str, exact_path_and_query: &str, api_key: &str) -> MockBuilder {
    let (path_only, query) = match exact_path_and_query.split_once('?') {
        Some((path_part, query_part)) => (path_part, Some(query_part)),
        None => (exact_path_and_query, None),
    };
    let mut mock = Mock::given(method(expected_method.to_ascii_uppercase()))
        .and(header("X-Api-Key", api_key))
        .and(path(path_only));
    if let Some(query) = query {
        for pair in query.split('&') {
            let (key, value) = pair
                .split_once('=')
                .unwrap_or_else(|| panic!("invalid query pair: {pair}"));
            mock = mock.and(query_param(key, value));
        }
    }
    mock
}

/// Small helper to turn a fixture file into a wiremock 200 response.
pub fn fixture_response(name: &str) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200).set_body_string(arr_fixture(name))
}

/// Counting fake *arr client. Read methods return configured metadata or
/// empty/default values; every mutating method increments the counter and
/// records its name.
pub struct FakeArrClient {
    pub languages: Vec<ArrLanguage>,
    pub profiles: Vec<QualityProfile>,
    pub formats: Vec<CustomFormat>,
    pub queue: Vec<QueueItem>,
    mutating_calls: AtomicUsize,
    mutating_log: Mutex<Vec<String>>,
}

impl FakeArrClient {
    pub fn new() -> Self {
        FakeArrClient {
            languages: Vec::new(),
            profiles: Vec::new(),
            formats: Vec::new(),
            queue: Vec::new(),
            mutating_calls: AtomicUsize::new(0),
            mutating_log: Mutex::new(Vec::new()),
        }
    }

    pub fn with_languages(languages: Vec<ArrLanguage>) -> Self {
        let mut fake = Self::new();
        fake.languages = languages;
        fake
    }

    pub fn mutating_call_count(&self) -> usize {
        self.mutating_calls.load(Ordering::SeqCst)
    }

    pub fn mutating_calls(&self) -> Vec<String> {
        self.mutating_log.lock().unwrap().clone()
    }

    fn record_mutation(&self, name: &str) -> Result<(), ArrError> {
        self.mutating_calls.fetch_add(1, Ordering::SeqCst);
        self.mutating_log.lock().unwrap().push(name.to_string());
        Err(ArrError::unsupported(name))
    }
}

impl Default for FakeArrClient {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ArrClient for FakeArrClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(ApiVersionInfo::default())
    }

    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(SystemStatus::default())
    }

    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        Ok(self.languages.clone())
    }

    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(self.profiles.clone())
    }

    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(self.formats.clone())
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

    async fn episodes_for_series(&self, _series_id: i64) -> Result<Vec<Episode>, ArrError> {
        Ok(Vec::new())
    }

    async fn episode_file(&self, _id: i64) -> Result<EpisodeFile, ArrError> {
        Ok(EpisodeFile::default())
    }

    async fn movie_file(&self, _id: i64) -> Result<MovieFile, ArrError> {
        Ok(MovieFile::default())
    }

    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(HistoryPage::default())
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        Ok(self.queue.clone())
    }

    async fn mark_failed(&self, _history_id: i64) -> Result<(), ArrError> {
        self.record_mutation("mark_failed")
    }

    async fn delete_file(
        &self,
        _kind: InstanceKind,
        _file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        self.record_mutation("delete_file")?;
        Ok(DeleteOutcome::AlreadyGone)
    }

    async fn search_episodes(&self, _episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.record_mutation("search_episodes")?;
        Ok(SearchCommand::default())
    }

    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        self.record_mutation("search_movies")?;
        Ok(SearchCommand::default())
    }

    async fn command_status(&self, _command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(CommandStatus::default())
    }

    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        self.record_mutation("release_push")?;
        Ok(())
    }
}

/// Wraps a probe body in a `cat` heredoc for a fake ffprobe script.
pub fn ffprobe_json_body(json: &str) -> String {
    format!("cat <<'SONARRI_FFPROBE_EOF'\n{json}\nSONARRI_FFPROBE_EOF")
}

/// Writes an executable fake ffprobe script into `dir`. The script answers
/// `-version` with a fixed version line and runs `probe_body` otherwise.
#[cfg(unix)]
pub fn write_ffprobe_script(dir: &Path, probe_body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-ffprobe.sh");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then\n  echo \"ffprobe version test\"\n  exit 0\nfi\n{}\n",
        probe_body
    );
    std::fs::write(&path, script).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    path
}

#[cfg(not(unix))]
pub fn write_ffprobe_script(dir: &Path, _probe_body: &str) -> PathBuf {
    let path = dir.join("fake-ffprobe.sh");
    std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
    path
}
