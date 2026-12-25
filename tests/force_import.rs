use async_trait::async_trait;
use serde_json::json;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, IdRef, ManualImportCandidate,
    ManualImportFile, Movie, MovieFile, QualityProfile, QueueItem, QueueStatusMessage, ReleasePush,
    SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{InstanceConfig, InstanceKind};
use sonarri18n::force_import::{
    candidate_matches, candidate_to_file, is_no_files_error, is_stuck, scan_paths,
    ForceImportReport, ForceImporter,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn sonarr_instance() -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://sonarr:8989".to_string(),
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
        base_url: "http://radarr:7878".to_string(),
        url_base: String::new(),
        api_key_env: "RADARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn stuck_item(id: i64) -> QueueItem {
    QueueItem {
        id,
        status: Some("completed".to_string()),
        tracked_download_state: Some("importPending".to_string()),
        ..QueueItem::default()
    }
}

fn sonarr_candidate(
    path: &str,
    folder: &str,
    series_id: i64,
    episode_ids: &[i64],
    download_id: &str,
) -> ManualImportCandidate {
    ManualImportCandidate {
        path: path.to_string(),
        folder_path: Some(folder.to_string()),
        download_id: Some(download_id.to_string()),
        series_id: Some(series_id),
        movie_id: None,
        episode_ids: episode_ids.to_vec(),
        series: None,
        movie: None,
        episodes: Vec::new(),
        quality: None,
        languages: None,
        release_group: None,
    }
}

fn radarr_candidate(
    path: &str,
    folder: &str,
    movie_id: i64,
    download_id: &str,
) -> ManualImportCandidate {
    ManualImportCandidate {
        path: path.to_string(),
        folder_path: Some(folder.to_string()),
        download_id: Some(download_id.to_string()),
        series_id: None,
        movie_id: Some(movie_id),
        episode_ids: Vec::new(),
        series: None,
        movie: None,
        episodes: Vec::new(),
        quality: None,
        languages: None,
        release_group: None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Call {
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

struct ScriptedClient {
    queue: Mutex<Result<Vec<QueueItem>, ArrError>>,
    candidates: Mutex<HashMap<String, Result<Vec<ManualImportCandidate>, ArrError>>>,
    scan_error: Option<ArrError>,
    delete_error: Option<ArrError>,
    manual_import_error: Option<ArrError>,
    calls: Mutex<Vec<Call>>,
}

impl ScriptedClient {
    fn new(queue: Vec<QueueItem>) -> Self {
        ScriptedClient {
            queue: Mutex::new(Ok(queue)),
            candidates: Mutex::new(HashMap::new()),
            scan_error: None,
            delete_error: None,
            manual_import_error: None,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn with_candidates(self, folder: &str, candidates: Vec<ManualImportCandidate>) -> Self {
        self.candidates
            .lock()
            .unwrap()
            .insert(folder.to_string(), Ok(candidates));
        self
    }

    fn with_candidate_error(self, folder: &str, error: ArrError) -> Self {
        self.candidates
            .lock()
            .unwrap()
            .insert(folder.to_string(), Err(error));
        self
    }

    fn with_scan_error(mut self, error: ArrError) -> Self {
        self.scan_error = Some(error);
        self
    }

    fn set_queue(&self, queue: Result<Vec<QueueItem>, ArrError>) {
        *self.queue.lock().unwrap() = queue;
    }

    fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ArrClient for ScriptedClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        Ok(Default::default())
    }

    async fn status(&self) -> Result<SystemStatus, ArrError> {
        Ok(Default::default())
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
        Ok(Default::default())
    }

    async fn movie(&self, _id: i64) -> Result<Movie, ArrError> {
        Ok(Default::default())
    }

    async fn episode(&self, _id: i64) -> Result<Episode, ArrError> {
        Ok(Default::default())
    }

    async fn episodes_for_series(&self, _series_id: i64) -> Result<Vec<Episode>, ArrError> {
        Ok(Vec::new())
    }

    async fn episode_file(&self, _id: i64) -> Result<EpisodeFile, ArrError> {
        Ok(Default::default())
    }

    async fn movie_file(&self, _id: i64) -> Result<MovieFile, ArrError> {
        Ok(Default::default())
    }

    async fn history(&self, _query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        Ok(Default::default())
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        self.queue.lock().unwrap().clone()
    }

    async fn mark_failed(&self, _history_id: i64) -> Result<(), ArrError> {
        Ok(())
    }

    async fn delete_file(
        &self,
        _kind: InstanceKind,
        _file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        Ok(DeleteOutcome::Deleted)
    }

    async fn search_episodes(&self, _episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        Ok(Default::default())
    }

    async fn search_movies(&self, _movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        Ok(Default::default())
    }

    async fn command_status(&self, _command_id: i64) -> Result<CommandStatus, ArrError> {
        Ok(Default::default())
    }

    async fn release_push(&self, _push: &ReleasePush) -> Result<(), ArrError> {
        Ok(())
    }

    async fn delete_queue_item(
        &self,
        queue_id: i64,
        remove_from_client: bool,
        blocklist: bool,
    ) -> Result<(), ArrError> {
        self.calls.lock().unwrap().push(Call::DeleteQueue {
            queue_id,
            remove_from_client,
            blocklist,
        });
        if let Some(error) = &self.delete_error {
            return Err(error.clone());
        }
        Ok(())
    }

    async fn scan_downloaded(
        &self,
        kind: InstanceKind,
        path: &str,
        download_client_id: Option<&str>,
        import_mode: &str,
    ) -> Result<(), ArrError> {
        self.calls.lock().unwrap().push(Call::Scan {
            kind,
            path: path.to_string(),
            download_client_id: download_client_id.map(str::to_string),
            import_mode: import_mode.to_string(),
        });
        if let Some(error) = &self.scan_error {
            return Err(error.clone());
        }
        Ok(())
    }

    async fn manual_import_candidates(
        &self,
        folder: &str,
    ) -> Result<Vec<ManualImportCandidate>, ArrError> {
        self.calls.lock().unwrap().push(Call::Candidates {
            folder: folder.to_string(),
        });
        match self.candidates.lock().unwrap().get(folder).cloned() {
            Some(result) => result,
            None => Ok(Vec::new()),
        }
    }

    async fn manual_import(&self, files: &[ManualImportFile]) -> Result<(), ArrError> {
        self.calls.lock().unwrap().push(Call::ManualImport {
            files: files.to_vec(),
        });
        if let Some(error) = &self.manual_import_error {
            return Err(error.clone());
        }
        Ok(())
    }
}

#[test]
fn stuck_states_detected_case_insensitively() {
    let mut item = QueueItem::default();
    assert!(!is_stuck(&item));

    for state in [
        "warning",
        "WARNING",
        "error",
        "Error",
        "importPending",
        "IMPORTPENDING",
        "importBlocked",
        "importblocked",
    ] {
        item.tracked_download_state = Some(state.to_string());
        item.status = Some("queued".to_string());
        assert!(is_stuck(&item), "tracked state {state} must be stuck");
    }
    for state in ["ok", "importing", "queued", ""] {
        item.tracked_download_state = Some(state.to_string());
        item.status = Some("queued".to_string());
        assert!(!is_stuck(&item), "tracked state {state} must not be stuck");
    }

    item.tracked_download_state = Some("ok".to_string());
    for status in ["completed", "Completed", "COMPLETED"] {
        item.status = Some(status.to_string());
        assert!(is_stuck(&item), "status {status} must be stuck");
    }
    item.status = Some("queued".to_string());
    assert!(!is_stuck(&item));
}

#[test]
fn no_files_error_matches_status_messages() {
    let mut item = QueueItem::default();
    assert!(!is_no_files_error(&item));

    let cases = [
        (
            vec!["No files found are eligible for import in /downloads/x"],
            true,
        ),
        (vec!["something else", "NO FILES FOUND"], true),
        (vec!["Nothing is Eligible For Import"], true),
        (vec!["import failed for another reason"], false),
    ];
    for (messages, expected) in cases {
        item.status_messages = vec![QueueStatusMessage {
            title: "item".to_string(),
            messages: messages
                .iter()
                .map(|message| (*message).to_string())
                .collect(),
        }];
        assert_eq!(is_no_files_error(&item), expected, "messages: {messages:?}");
    }
}

#[test]
fn scan_paths_include_folder_then_parent() {
    assert_eq!(scan_paths("/tv/show"), vec!["/tv/show", "/tv"]);
    assert_eq!(scan_paths("/tv"), vec!["/tv"]);
    assert_eq!(
        scan_paths("/tv/show/season"),
        vec!["/tv/show/season", "/tv/show"]
    );
    assert!(scan_paths("/").is_empty());
    assert!(scan_paths("").is_empty());
}

#[test]
fn candidate_matches_path_or_download_id() {
    let candidate = ManualImportCandidate {
        path: "/downloads/Show/file.mkv".to_string(),
        download_id: Some("guid-1".to_string()),
        ..ManualImportCandidate::default()
    };
    assert!(candidate_matches(&candidate, "/downloads/Show", None));
    assert!(!candidate_matches(&candidate, "/downloads/Other", None));
    assert!(candidate_matches(
        &candidate,
        "/downloads/Other",
        Some("guid-1")
    ));
    assert!(!candidate_matches(
        &candidate,
        "/downloads/Other",
        Some("guid-2")
    ));
    assert!(!candidate_matches(&candidate, "/downloads/Other", Some("")));
    assert!(!candidate_matches(&candidate, "", None));

    let no_download_id = ManualImportCandidate {
        path: "/downloads/Other/file.mkv".to_string(),
        download_id: None,
        ..ManualImportCandidate::default()
    };
    assert!(!candidate_matches(
        &no_download_id,
        "/downloads/Show",
        Some("guid-1")
    ));

    let empty_download_id = ManualImportCandidate {
        path: "/downloads/Other/file.mkv".to_string(),
        download_id: Some(String::new()),
        ..ManualImportCandidate::default()
    };
    assert!(!candidate_matches(
        &empty_download_id,
        "/downloads/Show",
        Some("")
    ));
}

#[test]
fn sonarr_and_radarr_candidate_mapping() {
    let quality = json!({"quality": {"id": 7, "name": "Bluray-1080p"}});
    let languages = json!([{"id": 1, "name": "English"}]);
    let sonarr = ManualImportCandidate {
        path: "/tv/show/a.mkv".to_string(),
        folder_path: Some("/tv/show".to_string()),
        download_id: Some("dl-cand".to_string()),
        series_id: Some(7),
        movie_id: None,
        episode_ids: vec![4],
        series: Some(IdRef { id: Some(7) }),
        movie: None,
        episodes: vec![IdRef { id: Some(3) }, IdRef { id: Some(4) }],
        quality: Some(quality.clone()),
        languages: Some(languages.clone()),
        release_group: Some("GRP".to_string()),
    };
    let file = candidate_to_file(
        &sonarr,
        InstanceKind::Sonarr,
        Some(99),
        Some(88),
        &[5],
        Some("dl-queue"),
    )
    .unwrap();
    assert_eq!(file.path, "/tv/show/a.mkv");
    assert_eq!(file.folder_path.as_deref(), Some("/tv/show"));
    assert_eq!(file.import_mode, "move");
    assert_eq!(file.series_id, Some(7));
    assert_eq!(file.episode_ids, Some(vec![3, 4]));
    assert_eq!(file.movie_id, None);
    assert_eq!(file.quality, Some(quality));
    assert_eq!(file.languages, Some(languages));
    assert_eq!(file.release_group.as_deref(), Some("GRP"));
    assert_eq!(file.download_id.as_deref(), Some("dl-cand"));

    let sonarr_nested = ManualImportCandidate {
        path: "/tv/b.mkv".to_string(),
        series: Some(IdRef { id: Some(12) }),
        ..ManualImportCandidate::default()
    };
    let file = candidate_to_file(
        &sonarr_nested,
        InstanceKind::Sonarr,
        Some(99),
        None,
        &[44, 45],
        Some("dl-hint"),
    )
    .unwrap();
    assert_eq!(file.series_id, Some(12));
    assert_eq!(file.episode_ids, Some(vec![44, 45]));
    assert_eq!(file.download_id.as_deref(), Some("dl-hint"));
    assert_eq!(file.folder_path, None);

    let empty_path = ManualImportCandidate {
        path: String::new(),
        series_id: Some(1),
        episode_ids: vec![1],
        ..ManualImportCandidate::default()
    };
    assert!(candidate_to_file(&empty_path, InstanceKind::Sonarr, None, None, &[], None).is_none());

    let no_series = ManualImportCandidate {
        path: "/tv/c.mkv".to_string(),
        episode_ids: vec![1],
        ..ManualImportCandidate::default()
    };
    assert!(candidate_to_file(&no_series, InstanceKind::Sonarr, None, None, &[], None).is_none());

    let no_episodes = ManualImportCandidate {
        path: "/tv/d.mkv".to_string(),
        series_id: Some(1),
        ..ManualImportCandidate::default()
    };
    assert!(
        candidate_to_file(&no_episodes, InstanceKind::Sonarr, Some(1), None, &[], None).is_none()
    );

    let radarr = ManualImportCandidate {
        path: "/movies/m.mkv".to_string(),
        movie: Some(IdRef { id: Some(9) }),
        ..ManualImportCandidate::default()
    };
    let file = candidate_to_file(
        &radarr,
        InstanceKind::Radarr,
        Some(77),
        Some(10),
        &[3],
        Some("dl-q"),
    )
    .unwrap();
    assert_eq!(file.movie_id, Some(9));
    assert_eq!(file.series_id, None);
    assert_eq!(file.episode_ids, None);
    assert_eq!(file.download_id.as_deref(), Some("dl-q"));

    let radarr_hint = ManualImportCandidate {
        path: "/movies/n.mkv".to_string(),
        ..ManualImportCandidate::default()
    };
    let file =
        candidate_to_file(&radarr_hint, InstanceKind::Radarr, None, Some(5), &[], None).unwrap();
    assert_eq!(file.movie_id, Some(5));

    let radarr_missing = ManualImportCandidate {
        path: "/movies/o.mkv".to_string(),
        ..ManualImportCandidate::default()
    };
    assert!(
        candidate_to_file(&radarr_missing, InstanceKind::Radarr, None, None, &[], None).is_none()
    );
}

#[tokio::test]
async fn sonarr_stuck_item_issues_scan_and_manual_import() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let path = "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv";
    let mut item = stuck_item(701);
    item.output_path = Some(folder.to_string());
    item.series_id = Some(7);
    item.episode_id = Some(3);
    item.download_id = Some("guid-sonarr-force".to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidates(
        folder,
        vec![sonarr_candidate(path, folder, 7, &[3], "guid-sonarr-force")],
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    let calls = fake.calls();
    assert_eq!(calls.len(), 3, "calls: {calls:?}");
    assert_eq!(
        calls[0],
        Call::Scan {
            kind: InstanceKind::Sonarr,
            path: folder.to_string(),
            download_client_id: Some("guid-sonarr-force".to_string()),
            import_mode: "move".to_string(),
        }
    );
    let Call::Scan {
        download_client_id, ..
    } = &calls[0]
    else {
        panic!("expected scan call, got {:?}", calls[0]);
    };
    assert_eq!(download_client_id.as_deref(), Some("guid-sonarr-force"));
    assert_eq!(
        calls[1],
        Call::Candidates {
            folder: folder.to_string(),
        }
    );
    let Call::ManualImport { files } = &calls[2] else {
        panic!("expected manual import call, got {:?}", calls[2]);
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, path);
    assert_eq!(files[0].folder_path.as_deref(), Some(folder));
    assert_eq!(files[0].import_mode, "move");
    assert_eq!(files[0].series_id, Some(7));
    assert_eq!(files[0].episode_ids, Some(vec![3]));
    assert_eq!(files[0].movie_id, None);
    assert_eq!(files[0].download_id.as_deref(), Some("guid-sonarr-force"));
    assert_eq!(
        report,
        ForceImportReport {
            scanned: 1,
            handled: 1,
            manual_imports: 1,
            deleted: 0,
            planned: 0,
            failures: 0,
        }
    );
}

#[tokio::test]
async fn radarr_stuck_item_issues_scan_and_manual_import() {
    let folder = "/downloads/complete/Test.Movie.2021";
    let path = "/downloads/complete/Test.Movie.2021/Test.Movie.2021.1080p.mkv";
    let mut item = stuck_item(801);
    item.tracked_download_state = Some("importBlocked".to_string());
    item.output_path = Some(folder.to_string());
    item.movie_id = Some(9);
    item.download_id = Some("guid-radarr-force".to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidates(
        folder,
        vec![radarr_candidate(path, folder, 9, "guid-radarr-force")],
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&radarr_instance(), &client, true)
        .await
        .unwrap();

    let calls = fake.calls();
    assert_eq!(calls.len(), 3, "calls: {calls:?}");
    assert_eq!(
        calls[0],
        Call::Scan {
            kind: InstanceKind::Radarr,
            path: folder.to_string(),
            download_client_id: Some("guid-radarr-force".to_string()),
            import_mode: "move".to_string(),
        }
    );
    assert_eq!(
        calls[1],
        Call::Candidates {
            folder: folder.to_string(),
        }
    );
    let Call::ManualImport { files } = &calls[2] else {
        panic!("expected manual import call, got {:?}", calls[2]);
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].movie_id, Some(9));
    assert_eq!(files[0].series_id, None);
    assert_eq!(files[0].episode_ids, None);
    let json = serde_json::to_value(&files[0]).unwrap();
    assert_eq!(json.get("movieId"), Some(&json!(9)));
    assert!(json.get("seriesId").is_none());
    assert_eq!(report.manual_imports, 1);
    assert_eq!(report.deleted, 0);
    assert_eq!(report.failures, 0);
}

#[tokio::test]
async fn no_files_error_deletes_queue_without_scan() {
    let mut item = stuck_item(701);
    item.output_path = Some("/downloads/complete/Test.Show.S01E01".to_string());
    item.status_messages = vec![QueueStatusMessage {
        title: "Test.Show.S01E01".to_string(),
        messages: vec![
            "No files found are eligible for import in /downloads/complete/Test.Show.S01E01"
                .to_string(),
        ],
    }];

    let fake = Arc::new(ScriptedClient::new(vec![item]));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    assert_eq!(
        fake.calls(),
        vec![Call::DeleteQueue {
            queue_id: 701,
            remove_from_client: true,
            blocklist: false,
        }]
    );
    assert_eq!(
        report,
        ForceImportReport {
            scanned: 1,
            handled: 1,
            manual_imports: 0,
            deleted: 1,
            planned: 0,
            failures: 0,
        }
    );
}

#[tokio::test]
async fn empty_folder_deletes_queue_after_scans() {
    let folder = "/downloads/complete/Empty";
    let mut item = stuck_item(702);
    item.tracked_download_state = Some("error".to_string());
    item.output_path = Some(folder.to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    assert_eq!(
        fake.calls(),
        vec![
            Call::Scan {
                kind: InstanceKind::Sonarr,
                path: folder.to_string(),
                download_client_id: None,
                import_mode: "move".to_string(),
            },
            Call::Candidates {
                folder: folder.to_string(),
            },
            Call::Candidates {
                folder: "/downloads/complete".to_string(),
            },
            Call::DeleteQueue {
                queue_id: 702,
                remove_from_client: true,
                blocklist: false,
            },
        ]
    );
    assert_eq!(report.deleted, 1);
    assert_eq!(report.failures, 0);
    assert_eq!(report.manual_imports, 0);
}

#[tokio::test]
async fn manual_import_lookup_error_does_not_delete() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let mut item = stuck_item(703);
    item.tracked_download_state = Some("warning".to_string());
    item.output_path = Some(folder.to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidate_error(
        folder,
        ArrError::new(
            ArrErrorKind::BadPayload,
            None,
            "manual import lookup failed",
        ),
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    let calls = fake.calls();
    assert!(
        !calls
            .iter()
            .any(|call| matches!(call, Call::DeleteQueue { .. } | Call::ManualImport { .. })),
        "must not delete or import after lookup error: {calls:?}"
    );
    assert_eq!(
        calls,
        vec![
            Call::Scan {
                kind: InstanceKind::Sonarr,
                path: folder.to_string(),
                download_client_id: None,
                import_mode: "move".to_string(),
            },
            Call::Candidates {
                folder: folder.to_string(),
            },
            Call::Candidates {
                folder: "/downloads/complete".to_string(),
            },
        ]
    );
    assert_eq!(report.deleted, 0);
    assert_eq!(report.manual_imports, 0);
    assert_eq!(report.failures, 1);
    assert_eq!(report.handled, 1);
}

#[tokio::test]
async fn dry_run_plans_without_mutating() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let path = "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv";
    let mut item = stuck_item(704);
    item.output_path = Some(folder.to_string());
    item.series_id = Some(7);
    item.episode_id = Some(3);
    item.download_id = Some("guid-sonarr-force".to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidates(
        folder,
        vec![sonarr_candidate(path, folder, 7, &[3], "guid-sonarr-force")],
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, false)
        .await
        .unwrap();

    assert_eq!(
        fake.calls(),
        vec![Call::Candidates {
            folder: folder.to_string(),
        }]
    );
    assert_eq!(
        report,
        ForceImportReport {
            scanned: 1,
            handled: 1,
            manual_imports: 0,
            deleted: 0,
            planned: 2,
            failures: 0,
        }
    );
}

#[tokio::test]
async fn handled_item_is_not_processed_twice_same_mode() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let path = "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv";
    let mut item = stuck_item(705);
    item.output_path = Some(folder.to_string());
    item.series_id = Some(7);
    item.episode_id = Some(3);
    item.download_id = Some("guid-sonarr-force".to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidates(
        folder,
        vec![sonarr_candidate(path, folder, 7, &[3], "guid-sonarr-force")],
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();

    importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    assert_eq!(fake.calls().len(), 3);

    fake.clear_calls();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    assert!(fake.calls().is_empty());
    assert_eq!(report, ForceImportReport::default());
}

#[tokio::test]
async fn mode_change_reprocesses() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let path = "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv";
    let mut item = stuck_item(706);
    item.output_path = Some(folder.to_string());
    item.series_id = Some(7);
    item.episode_id = Some(3);
    item.download_id = Some("guid-sonarr-force".to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidates(
        folder,
        vec![sonarr_candidate(path, folder, 7, &[3], "guid-sonarr-force")],
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();

    importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    fake.clear_calls();

    let report = importer
        .process_instance(&sonarr_instance(), &client, false)
        .await
        .unwrap();
    assert_eq!(
        fake.calls(),
        vec![Call::Candidates {
            folder: folder.to_string(),
        }]
    );
    assert_eq!(report.scanned, 1);
    assert_eq!(report.handled, 1);
    assert_eq!(report.planned, 2);

    fake.clear_calls();
    let report = importer
        .process_instance(&sonarr_instance(), &client, false)
        .await
        .unwrap();
    assert!(fake.calls().is_empty());
    assert_eq!(report, ForceImportReport::default());
}

#[tokio::test]
async fn missing_output_path_marks_handled_without_mutation() {
    let mut item = stuck_item(707);
    item.output_path = None;

    let fake = Arc::new(ScriptedClient::new(vec![item]));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    assert!(fake.calls().is_empty());
    assert_eq!(report.scanned, 1);
    assert_eq!(report.handled, 1);
    assert_eq!(report.failures, 1);
    assert_eq!(report.deleted, 0);

    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    assert!(fake.calls().is_empty());
    assert_eq!(report, ForceImportReport::default());

    let mut empty_item = stuck_item(708);
    empty_item.output_path = Some(String::new());
    let fake = Arc::new(ScriptedClient::new(vec![empty_item]));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    assert!(fake.calls().is_empty());
    assert_eq!(report.failures, 1);
    assert_eq!(report.handled, 1);
}

#[tokio::test]
async fn leaving_queue_prunes_handled_state() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let mut item = stuck_item(709);
    item.output_path = Some(folder.to_string());

    let fake = Arc::new(ScriptedClient::new(vec![item.clone()]));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();

    importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    fake.clear_calls();

    fake.set_queue(Ok(Vec::new()));
    importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    assert!(fake.calls().is_empty());

    fake.set_queue(Ok(vec![item]));
    importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();
    assert!(
        fake.calls()
            .iter()
            .any(|call| matches!(call, Call::DeleteQueue { queue_id: 709, .. })),
        "item must be reprocessed after pruning: {:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn scan_error_still_proceeds_to_manual_import() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let path = "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv";
    let mut item = stuck_item(710);
    item.output_path = Some(folder.to_string());
    item.series_id = Some(7);
    item.episode_id = Some(3);
    item.download_id = Some("guid-sonarr-force".to_string());

    let fake = Arc::new(
        ScriptedClient::new(vec![item])
            .with_scan_error(ArrError::new(
                ArrErrorKind::Rejected,
                Some(400),
                "scan command rejected",
            ))
            .with_candidates(
                folder,
                vec![sonarr_candidate(path, folder, 7, &[3], "guid-sonarr-force")],
            ),
    );
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    let calls = fake.calls();
    assert_eq!(calls.len(), 3, "calls: {calls:?}");
    assert!(matches!(calls[0], Call::Scan { .. }));
    assert_eq!(
        calls[1],
        Call::Candidates {
            folder: folder.to_string(),
        }
    );
    assert!(
        matches!(&calls[2], Call::ManualImport { files } if files.len() == 1),
        "expected manual import after scan error, got {:?}",
        calls[2]
    );
    assert_eq!(report.failures, 1);
    assert_eq!(report.manual_imports, 1);
    assert_eq!(report.deleted, 0);
}

#[tokio::test]
async fn parent_scan_path_finds_candidates() {
    let folder = "/downloads/complete/Test.Show.S01E01";
    let parent = "/downloads/complete";
    let path = "/downloads/complete/Test.Show.S01E01/Test.Show.S01E01.1080p.mkv";
    let mut item = stuck_item(711);
    item.output_path = Some(folder.to_string());
    item.series_id = Some(7);
    item.episode_id = Some(3);
    item.download_id = Some("guid-sonarr-force".to_string());

    // The folder path read returns empty; only the parent path has candidates.
    let fake = Arc::new(ScriptedClient::new(vec![item]).with_candidates(
        parent,
        vec![sonarr_candidate(path, folder, 7, &[3], "guid-sonarr-force")],
    ));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let report = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap();

    let calls = fake.calls();
    assert_eq!(calls.len(), 4, "calls: {calls:?}");
    assert!(matches!(&calls[0], Call::Scan { path, .. } if path == folder));
    assert_eq!(
        calls[1],
        Call::Candidates {
            folder: folder.to_string(),
        }
    );
    assert_eq!(
        calls[2],
        Call::Candidates {
            folder: parent.to_string(),
        }
    );
    assert!(
        matches!(&calls[3], Call::ManualImport { files } if files.len() == 1),
        "expected manual import from parent scan path, got {:?}",
        calls[3]
    );
    assert_eq!(report.manual_imports, 1);
    assert_eq!(report.deleted, 0);
    assert_eq!(report.failures, 0);
}

#[tokio::test]
async fn queue_read_error_returns_err() {
    let fake = Arc::new(ScriptedClient::new(Vec::new()));
    fake.set_queue(Err(ArrError::new(
        ArrErrorKind::Connection,
        None,
        "queue unavailable",
    )));
    let client: Arc<dyn ArrClient> = fake.clone();
    let importer = ForceImporter::new();
    let error = importer
        .process_instance(&sonarr_instance(), &client, true)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ArrErrorKind::Connection);
}
