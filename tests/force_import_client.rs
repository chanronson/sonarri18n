mod common;

use common::{arr_fixture, assert_v3_request, fixture_response, v3_stub};
use serde_json::{json, Value};
use sonarri18n::arr::{ArrClient, ArrErrorKind, HttpArrClient, IdRef, ManualImportFile};
use sonarri18n::config::{InstanceConfig, InstanceKind};
use sonarri18n::health::{HealthRegistry, HealthyArrClient};
use std::sync::Arc;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_KEY: &str = "secret";

fn instance(base_url: &str, kind: InstanceKind) -> InstanceConfig {
    let name = match kind {
        InstanceKind::Sonarr => "sonarr-main",
        InstanceKind::Radarr => "radarr-main",
    };
    InstanceConfig {
        kind,
        name: name.to_string(),
        base_url: base_url.to_string(),
        url_base: String::new(),
        api_key_env: "ARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn client_for(server: &MockServer, kind: InstanceKind) -> HttpArrClient {
    HttpArrClient::new(
        &instance(&server.uri(), kind),
        API_KEY.to_string(),
        reqwest::Client::new(),
    )
}

async fn command_bodies(server: &MockServer) -> Vec<Value> {
    let requests = server.received_requests().await.unwrap();
    requests
        .iter()
        .filter(|request| {
            request.method.as_str() == "POST" && request.url.path() == "/api/v3/command"
        })
        .map(|request| serde_json::from_slice::<Value>(&request.body).unwrap())
        .collect()
}

#[tokio::test]
async fn queue_reads_sonarr_and_radarr_force_fields() {
    let sonarr_server = MockServer::start().await;
    v3_stub("GET", "/api/v3/queue", API_KEY)
        .respond_with(fixture_response("queue_sonarr_force.json"))
        .mount(&sonarr_server)
        .await;
    let queue = client_for(&sonarr_server, InstanceKind::Sonarr)
        .queue()
        .await
        .unwrap();
    assert_eq!(queue.len(), 1);
    let item = &queue[0];
    assert_eq!(item.id, 701);
    assert_eq!(item.download_id.as_deref(), Some("guid-sonarr-force"));
    assert_eq!(item.title, "Test.Show.S01E01.1080p.WEB-DL");
    assert_eq!(item.status.as_deref(), Some("completed"));
    assert_eq!(
        item.tracked_download_state.as_deref(),
        Some("importPending")
    );
    assert_eq!(
        item.output_path.as_deref(),
        Some("/downloads/complete/Test.Show.S01E01")
    );
    assert_eq!(item.series_id, Some(7));
    assert_eq!(item.episode_id, Some(3));
    assert_eq!(item.movie_id, None);
    assert_eq!(item.status_messages.len(), 2);
    assert_eq!(item.status_messages[0].title, "Test.Show.S01E01");
    assert_eq!(
        item.status_messages[0].messages,
        vec!["No files found are eligible for import in /downloads/complete/Test.Show.S01E01"]
    );
    assert_eq!(item.status_messages[1].title, "Test.Show.S01E01.Other");
    assert_eq!(
        item.status_messages[1].messages,
        vec!["Single status message"]
    );
    assert_v3_request(&sonarr_server, "GET", "/api/v3/queue", API_KEY).await;

    let radarr_server = MockServer::start().await;
    v3_stub("GET", "/api/v3/queue", API_KEY)
        .respond_with(fixture_response("queue_radarr_force.json"))
        .mount(&radarr_server)
        .await;
    let queue = client_for(&radarr_server, InstanceKind::Radarr)
        .queue()
        .await
        .unwrap();
    assert_eq!(queue.len(), 1);
    let item = &queue[0];
    assert_eq!(item.id, 801);
    assert_eq!(item.download_id.as_deref(), Some("guid-radarr-force"));
    assert_eq!(
        item.tracked_download_state.as_deref(),
        Some("importBlocked")
    );
    assert_eq!(
        item.output_path.as_deref(),
        Some("/downloads/complete/Test.Movie.2021")
    );
    assert_eq!(item.movie_id, Some(9));
    assert_eq!(item.series_id, None);
    assert_eq!(item.episode_id, None);
    assert_eq!(item.status_messages.len(), 1);
    assert_eq!(
        item.status_messages[0].messages,
        vec!["No files found are eligible for import in /downloads/complete/Test.Movie.2021"]
    );
    assert_v3_request(&radarr_server, "GET", "/api/v3/queue", API_KEY).await;
}

#[tokio::test]
async fn delete_queue_item_sends_remove_and_blocklist_flags() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v3/queue/77"))
        .and(query_param("removeFromClient", "true"))
        .and(query_param("blocklist", "false"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let client = client_for(&server, InstanceKind::Sonarr);
    client.delete_queue_item(77, true, false).await.unwrap();
    assert_v3_request(
        &server,
        "DELETE",
        "/api/v3/queue/77?removeFromClient=true&blocklist=false",
        API_KEY,
    )
    .await;

    let error_server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/api/v3/queue/77"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(
            ResponseTemplate::new(500).set_body_string(format!("upstream failure token={API_KEY}")),
        )
        .mount(&error_server)
        .await;
    let err = client_for(&error_server, InstanceKind::Radarr)
        .delete_queue_item(77, true, false)
        .await
        .unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::Http5xx);
    assert_eq!(err.status, Some(500));
    assert!(err.message.contains("HTTP 500"), "message: {}", err.message);
    assert!(!err.message.contains(API_KEY), "leaked: {}", err.message);
    assert!(err.message.contains("REDACTED"), "message: {}", err.message);
}

#[tokio::test]
async fn scan_downloaded_uses_kind_command_name() {
    let sonarr_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v3/command"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"id":11,"status":"queued"}"#))
        .mount(&sonarr_server)
        .await;
    client_for(&sonarr_server, InstanceKind::Sonarr)
        .scan_downloaded(
            InstanceKind::Sonarr,
            "/downloads/complete/Test Show",
            Some("client-sonarr"),
            "move",
        )
        .await
        .unwrap();
    let bodies = command_bodies(&sonarr_server).await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0],
        json!({
            "name": "DownloadedEpisodesScan",
            "path": "/downloads/complete/Test Show",
            "downloadClientId": "client-sonarr",
            "importMode": "move",
        })
    );
    assert_v3_request(&sonarr_server, "POST", "/api/v3/command", API_KEY).await;

    let radarr_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v3/command"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(202).set_body_string("accepted"))
        .mount(&radarr_server)
        .await;
    client_for(&radarr_server, InstanceKind::Radarr)
        .scan_downloaded(
            InstanceKind::Radarr,
            "/movies/Test.Movie.2021",
            None,
            "move",
        )
        .await
        .unwrap();
    let bodies = command_bodies(&radarr_server).await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0],
        json!({
            "name": "DownloadedMoviesScan",
            "path": "/movies/Test.Movie.2021",
            "downloadClientId": null,
            "importMode": "move",
        })
    );
    assert_v3_request(&radarr_server, "POST", "/api/v3/command", API_KEY).await;
}

async fn mount_manual_import(server: &MockServer, folder: &str, body: &str) {
    Mock::given(method("GET"))
        .and(path("/api/v3/manualimport"))
        .and(query_param("folder", folder))
        .and(query_param("filterExistingFiles", "false"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(server)
        .await;
}

async fn assert_manual_import_request(server: &MockServer, folder: &str) {
    let requests = server.received_requests().await.unwrap();
    let matching: Vec<_> = requests
        .iter()
        .filter(|request| {
            request.method.as_str() == "GET" && request.url.path() == "/api/v3/manualimport"
        })
        .collect();
    assert_eq!(matching.len(), 1);
    let request = matching[0];
    assert_eq!(
        request
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(API_KEY)
    );
    let pairs: Vec<(String, String)> = request
        .url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    assert!(pairs.contains(&("folder".to_string(), folder.to_string())));
    assert!(pairs.contains(&("filterExistingFiles".to_string(), "false".to_string())));
    let raw_query = request.url.query().unwrap_or_default();
    assert!(raw_query.contains("filterExistingFiles=false"));
    assert!(
        !raw_query.contains(' '),
        "raw query not encoded: {raw_query}"
    );
}

#[tokio::test]
async fn manual_import_candidates_encodes_folder_and_parses_variants() {
    let folder = "/downloads/complete/Test Show";
    let server = MockServer::start().await;
    mount_manual_import(&server, folder, &arr_fixture("manualimport_sonarr.json")).await;
    let candidates = client_for(&server, InstanceKind::Sonarr)
        .manual_import_candidates(folder)
        .await
        .unwrap();
    assert_sample_sonarr_candidates(&candidates);
    assert_manual_import_request(&server, folder).await;

    let radarr_folder = "/downloads/complete/Test.Movie.2021";
    let radarr_server = MockServer::start().await;
    mount_manual_import(
        &radarr_server,
        radarr_folder,
        &arr_fixture("manualimport_radarr.json"),
    )
    .await;
    let candidates = client_for(&radarr_server, InstanceKind::Radarr)
        .manual_import_candidates(radarr_folder)
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(
        candidate.path,
        "/downloads/complete/Test.Movie.2021/Test.Movie.2021.1080p.mkv"
    );
    assert_eq!(
        candidate.folder_path.as_deref(),
        Some("/downloads/complete/Test.Movie.2021")
    );
    assert_eq!(candidate.download_id.as_deref(), Some("guid-radarr-force"));
    assert_eq!(candidate.movie_id, Some(9));
    assert_eq!(candidate.series_id, None);
    assert_eq!(candidate.movie, Some(IdRef { id: Some(9) }));
    assert!(candidate.quality.is_some());
    assert!(candidate.languages.is_some());
    assert_eq!(candidate.release_group.as_deref(), Some("GRP"));
    assert_manual_import_request(&radarr_server, radarr_folder).await;

    // null response.
    let null_server = MockServer::start().await;
    mount_manual_import(&null_server, "/tv/show", "null").await;
    let candidates = client_for(&null_server, InstanceKind::Sonarr)
        .manual_import_candidates("/tv/show")
        .await
        .unwrap();
    assert!(candidates.is_empty());

    // records envelope.
    let records_server = MockServer::start().await;
    mount_manual_import(
        &records_server,
        "/tv/show",
        r#"{"records":[{"path":"/tv/show/a.mkv","seriesId":7}],"totalRecords":1}"#,
    )
    .await;
    let candidates = client_for(&records_server, InstanceKind::Sonarr)
        .manual_import_candidates("/tv/show")
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path, "/tv/show/a.mkv");
    assert_eq!(candidates[0].series_id, Some(7));

    // items envelope.
    let items_server = MockServer::start().await;
    mount_manual_import(
        &items_server,
        "/tv/show",
        r#"{"items":[{"path":"/tv/show/b.mkv","movieId":9}]}"#,
    )
    .await;
    let candidates = client_for(&items_server, InstanceKind::Radarr)
        .manual_import_candidates("/tv/show")
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path, "/tv/show/b.mkv");
    assert_eq!(candidates[0].movie_id, Some(9));

    // Single object response with tolerant field aliases and unknown fields.
    let single_server = MockServer::start().await;
    mount_manual_import(
        &single_server,
        "/tv/show",
        r#"{"path":"/tv/show/c.mkv","download_id":"dl-1","episode_ids":[1,"2"],"unknown":true}"#,
    )
    .await;
    let candidates = client_for(&single_server, InstanceKind::Sonarr)
        .manual_import_candidates("/tv/show")
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].download_id.as_deref(), Some("dl-1"));
    assert_eq!(candidates[0].episode_ids, vec![1, 2]);

    // Bad JSON uses invalid_json_error and sanitizes secrets.
    let bad_server = MockServer::start().await;
    mount_manual_import(&bad_server, "/tv/show", &format!("not-json-{API_KEY}")).await;
    let err = client_for(&bad_server, InstanceKind::Sonarr)
        .manual_import_candidates("/tv/show")
        .await
        .unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::BadPayload);
    assert!(
        err.message
            .contains("invalid payload from GET /manualimport"),
        "message: {}",
        err.message
    );
    assert!(!err.message.contains(API_KEY), "leaked: {}", err.message);
}

fn assert_sample_sonarr_candidates(candidates: &[sonarri18n::arr::ManualImportCandidate]) {
    assert_eq!(candidates.len(), 2);
    let candidate = &candidates[0];
    assert_eq!(
        candidate.path,
        "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv"
    );
    assert_eq!(
        candidate.folder_path.as_deref(),
        Some("/downloads/complete/Test.Show.S01E01")
    );
    assert_eq!(candidate.download_id.as_deref(), Some("guid-sonarr-force"));
    assert_eq!(candidate.series_id, Some(7));
    assert_eq!(candidate.movie_id, None);
    assert_eq!(candidate.episode_ids, vec![3]);
    assert_eq!(candidate.series, Some(IdRef { id: Some(7) }));
    assert_eq!(candidate.movie, None);
    assert_eq!(
        candidate.episodes,
        vec![IdRef { id: Some(3) }, IdRef { id: Some(4) }]
    );
    assert!(candidate.quality.is_some());
    assert!(candidate.languages.is_some());
    assert_eq!(candidate.release_group.as_deref(), Some("GRP"));

    let second = &candidates[1];
    assert_eq!(second.path, "/downloads/complete/Other/file.mkv");
    assert_eq!(
        second.folder_path.as_deref(),
        Some("/downloads/complete/Other")
    );
    assert_eq!(second.download_id.as_deref(), Some("other-guid"));
    assert_eq!(second.series_id, Some(8));
    assert_eq!(second.movie_id, Some(10));
    assert_eq!(second.episode_ids, vec![5, 6]);
    assert_eq!(second.series, None);
    assert_eq!(second.movie, Some(IdRef { id: Some(10) }));
    assert_eq!(second.episodes, vec![IdRef { id: Some(4) }]);
    assert_eq!(second.release_group.as_deref(), Some("OTHER"));
}

fn sonarr_file() -> ManualImportFile {
    ManualImportFile {
        path: "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv".to_string(),
        folder_path: Some("/downloads/complete/Test.Show.S01E01".to_string()),
        import_mode: "move".to_string(),
        series_id: Some(7),
        episode_ids: Some(vec![3]),
        movie_id: None,
        quality: Some(json!({"quality": {"id": 7, "name": "Bluray-1080p"}})),
        languages: Some(json!([{"id": 1, "name": "English"}])),
        release_group: Some("GRP".to_string()),
        download_id: Some("guid-sonarr-force".to_string()),
    }
}

fn radarr_file() -> ManualImportFile {
    ManualImportFile {
        path: "/downloads/complete/Test.Movie.2021/Test.Movie.2021.1080p.mkv".to_string(),
        folder_path: Some("/downloads/complete/Test.Movie.2021".to_string()),
        import_mode: "move".to_string(),
        series_id: None,
        episode_ids: None,
        movie_id: Some(9),
        quality: Some(json!({"quality": {"id": 7, "name": "Bluray-1080p"}})),
        languages: Some(json!([{"id": 1, "name": "English"}])),
        release_group: Some("GRP".to_string()),
        download_id: Some("guid-radarr-force".to_string()),
    }
}

#[tokio::test]
async fn manual_import_posts_files_payload() {
    let sonarr_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v3/command"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(201).set_body_string("{}"))
        .mount(&sonarr_server)
        .await;
    client_for(&sonarr_server, InstanceKind::Sonarr)
        .manual_import(&[sonarr_file()])
        .await
        .unwrap();
    let bodies = command_bodies(&sonarr_server).await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["name"], "ManualImport");
    let files = bodies[0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0],
        json!({
            "path": "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv",
            "folderPath": "/downloads/complete/Test.Show.S01E01",
            "importMode": "move",
            "seriesId": 7,
            "episodeIds": [3],
            "quality": {"quality": {"id": 7, "name": "Bluray-1080p"}},
            "languages": [{"id": 1, "name": "English"}],
            "releaseGroup": "GRP",
            "downloadId": "guid-sonarr-force",
        })
    );
    assert!(files[0].get("movieId").is_none());
    assert_v3_request(&sonarr_server, "POST", "/api/v3/command", API_KEY).await;

    let radarr_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v3/command"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(202).set_body_string("accepted"))
        .mount(&radarr_server)
        .await;
    client_for(&radarr_server, InstanceKind::Radarr)
        .manual_import(&[radarr_file()])
        .await
        .unwrap();
    let bodies = command_bodies(&radarr_server).await;
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0]["name"], "ManualImport");
    let files = bodies[0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0],
        json!({
            "path": "/downloads/complete/Test.Movie.2021/Test.Movie.2021.1080p.mkv",
            "folderPath": "/downloads/complete/Test.Movie.2021",
            "importMode": "move",
            "movieId": 9,
            "quality": {"quality": {"id": 7, "name": "Bluray-1080p"}},
            "languages": [{"id": 1, "name": "English"}],
            "releaseGroup": "GRP",
            "downloadId": "guid-radarr-force",
        })
    );
    assert!(files[0].get("seriesId").is_none());
    assert!(files[0].get("episodeIds").is_none());
    assert_v3_request(&radarr_server, "POST", "/api/v3/command", API_KEY).await;
}

struct RecordingClient {
    delete_calls: std::sync::atomic::AtomicUsize,
    scan_calls: std::sync::atomic::AtomicUsize,
    candidates_calls: std::sync::atomic::AtomicUsize,
    import_calls: std::sync::atomic::AtomicUsize,
}

impl RecordingClient {
    fn new() -> Self {
        RecordingClient {
            delete_calls: std::sync::atomic::AtomicUsize::new(0),
            scan_calls: std::sync::atomic::AtomicUsize::new(0),
            candidates_calls: std::sync::atomic::AtomicUsize::new(0),
            import_calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl ArrClient for RecordingClient {
    async fn api_version(
        &self,
    ) -> Result<sonarri18n::arr::ApiVersionInfo, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn status(&self) -> Result<sonarri18n::arr::SystemStatus, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn languages(
        &self,
    ) -> Result<Vec<sonarri18n::arr::ArrLanguage>, sonarri18n::arr::ArrError> {
        Ok(Vec::new())
    }
    async fn quality_profiles(
        &self,
    ) -> Result<Vec<sonarri18n::arr::QualityProfile>, sonarri18n::arr::ArrError> {
        Ok(Vec::new())
    }
    async fn custom_formats(
        &self,
    ) -> Result<Vec<sonarri18n::arr::CustomFormat>, sonarri18n::arr::ArrError> {
        Ok(Vec::new())
    }
    async fn series(&self, _id: i64) -> Result<sonarri18n::arr::Series, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn movie(&self, _id: i64) -> Result<sonarri18n::arr::Movie, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn episode(
        &self,
        _id: i64,
    ) -> Result<sonarri18n::arr::Episode, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn episodes_for_series(
        &self,
        _series_id: i64,
    ) -> Result<Vec<sonarri18n::arr::Episode>, sonarri18n::arr::ArrError> {
        Ok(Vec::new())
    }
    async fn episode_file(
        &self,
        _id: i64,
    ) -> Result<sonarri18n::arr::EpisodeFile, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn movie_file(
        &self,
        _id: i64,
    ) -> Result<sonarri18n::arr::MovieFile, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn history(
        &self,
        _query: &sonarri18n::arr::HistoryQuery,
    ) -> Result<sonarri18n::arr::HistoryPage, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn queue(&self) -> Result<Vec<sonarri18n::arr::QueueItem>, sonarri18n::arr::ArrError> {
        Ok(Vec::new())
    }
    async fn mark_failed(&self, _history_id: i64) -> Result<(), sonarri18n::arr::ArrError> {
        Ok(())
    }
    async fn delete_file(
        &self,
        _kind: InstanceKind,
        _file_id: i64,
    ) -> Result<sonarri18n::arr::DeleteOutcome, sonarri18n::arr::ArrError> {
        Ok(sonarri18n::arr::DeleteOutcome::Deleted)
    }
    async fn search_episodes(
        &self,
        _episode_ids: &[i64],
    ) -> Result<sonarri18n::arr::SearchCommand, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn search_movies(
        &self,
        _movie_ids: &[i64],
    ) -> Result<sonarri18n::arr::SearchCommand, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn command_status(
        &self,
        _command_id: i64,
    ) -> Result<sonarri18n::arr::CommandStatus, sonarri18n::arr::ArrError> {
        Ok(Default::default())
    }
    async fn release_push(
        &self,
        _push: &sonarri18n::arr::ReleasePush,
    ) -> Result<(), sonarri18n::arr::ArrError> {
        Ok(())
    }
    async fn delete_queue_item(
        &self,
        _queue_id: i64,
        _remove_from_client: bool,
        _blocklist: bool,
    ) -> Result<(), sonarri18n::arr::ArrError> {
        self.delete_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    async fn scan_downloaded(
        &self,
        _kind: InstanceKind,
        _path: &str,
        _download_client_id: Option<&str>,
        _import_mode: &str,
    ) -> Result<(), sonarri18n::arr::ArrError> {
        self.scan_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
    async fn manual_import_candidates(
        &self,
        _folder: &str,
    ) -> Result<Vec<sonarri18n::arr::ManualImportCandidate>, sonarri18n::arr::ArrError> {
        self.candidates_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Vec::new())
    }
    async fn manual_import(
        &self,
        _files: &[ManualImportFile],
    ) -> Result<(), sonarri18n::arr::ArrError> {
        self.import_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn healthy_client_delegates_force_methods_and_records() {
    let cfg = instance("http://127.0.0.1:9", InstanceKind::Sonarr);
    let registry = HealthRegistry::new(std::slice::from_ref(&cfg));
    let tracker = registry.register("sonarr-main");
    let inner = Arc::new(RecordingClient::new());
    let wrapped = HealthyArrClient {
        inner: inner.clone(),
        tracker: tracker.clone(),
    };

    wrapped.delete_queue_item(1, true, false).await.unwrap();
    wrapped
        .scan_downloaded(InstanceKind::Sonarr, "/tv/show", None, "move")
        .await
        .unwrap();
    wrapped.manual_import_candidates("/tv/show").await.unwrap();
    wrapped.manual_import(&[sonarr_file()]).await.unwrap();

    assert_eq!(
        inner.delete_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        inner.scan_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        inner
            .candidates_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        inner.import_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(tracker.snapshot().consecutive_failures, 0);
}
