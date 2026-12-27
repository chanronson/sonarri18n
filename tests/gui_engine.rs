//! T3: live overrides, effective engine mode, and GUI controls.

mod common;

use async_trait::async_trait;
use sonarri18n::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, Movie, MovieFile,
    QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use sonarri18n::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use sonarri18n::engine::{
    derive_languages, derive_languages_with_live, resolve_check_mode, resolve_check_mode_with_live,
    DerivationInput, DownloadPayload, Engine, EngineError,
};
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::lang::language_map_from_entries;
use sonarri18n::lang::ChineseFamily;
use sonarri18n::library::LibraryQueueOutcome;
use sonarri18n::live::{load_live_state, LiveOverrides, LiveState};
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::RedactSet;
use sonarri18n::store::{
    make_item_key, ActionOutcome, FileCheckRow, GuiOverrideWrite, ItemRow, ItemState,
    RemediationStep, Store, StoreError,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

const NOW: i64 = 1_700_000_000_000;
const JPN_AUDIO: &str = r#"{"streams":[{"codec_type":"audio","tags":{"language":"jpn"}}]}"#;
const MULTI_LANGUAGE_PROBE: &str = r#"{"streams":[
  {"codec_type":"audio","tags":{"language":"eng"}},
  {"codec_type":"subtitle","tags":{"language":"deu"}},
  {"codec_type":"audio","tags":{"language":"jpn"}},
  {"codec_type":"subtitle","tags":{"language":"eng"}},
  {"codec_type":"audio","tags":{"language":"eng"}},
  {"codec_type":"subtitle","tags":{"language":"jpn"}},
  {"codec_type":"audio","tags":{"language":"fra"}},
  {"codec_type":"subtitle","tags":{"language":"eng"}},
  {"codec_type":"subtitle","disposition":{"forced":1},"tags":{"language":"spa"}}
]}"#;
const EMPTY_PROBE: &str = r#"{"streams":[]}"#;

#[derive(Default)]
struct ArrState {
    delete_result: Option<Result<DeleteOutcome, ArrError>>,
    delete_calls: Vec<(InstanceKind, i64)>,
    fail_languages: bool,
    fail_series: bool,
    claim_on_series: Option<ConcurrentClaim>,
    history: HistoryPage,
    queue: Vec<QueueItem>,
    mutating_log: Vec<String>,
}

struct ConcurrentClaim {
    store: Arc<Store>,
    item_key: String,
    now_ms: i64,
    lease_secs: i64,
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

    fn set_fail_languages(&self, fail: bool) {
        self.state.lock().unwrap().fail_languages = fail;
    }

    fn set_fail_series(&self, fail: bool) {
        self.state.lock().unwrap().fail_series = fail;
    }

    fn set_claim_on_series(
        &self,
        store: Arc<Store>,
        item_key: String,
        now_ms: i64,
        lease_secs: i64,
    ) {
        self.state.lock().unwrap().claim_on_series = Some(ConcurrentClaim {
            store,
            item_key,
            now_ms,
            lease_secs,
        });
    }

    fn set_delete_result(&self, result: Result<DeleteOutcome, ArrError>) {
        self.state.lock().unwrap().delete_result = Some(result);
    }

    fn delete_calls(&self) -> usize {
        self.state.lock().unwrap().delete_calls.len()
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
        if self.state.lock().unwrap().fail_languages {
            return Err(ArrError::new(
                ArrErrorKind::Connection,
                None,
                "languages unavailable",
            ));
        }
        Ok(Vec::new())
    }
    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        Ok(Vec::new())
    }
    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        Ok(Vec::new())
    }
    async fn series(&self, _id: i64) -> Result<Series, ArrError> {
        if self.state.lock().unwrap().fail_series {
            return Err(ArrError::new(
                ArrErrorKind::Connection,
                None,
                "series unavailable",
            ));
        }
        let claim = self.state.lock().unwrap().claim_on_series.take();
        if let Some(claim) = claim {
            let claimed = claim
                .store
                .claim_item(
                    &claim.item_key,
                    "poller:concurrent",
                    claim.now_ms,
                    claim.lease_secs,
                )
                .await
                .unwrap();
            assert!(claimed, "concurrent claim must win during series fetch");
        }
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
        Err(ArrError::new(
            ArrErrorKind::NotFound,
            Some(404),
            "no episode file",
        ))
    }
    async fn movie_file(&self, _id: i64) -> Result<MovieFile, ArrError> {
        Err(ArrError::new(
            ArrErrorKind::NotFound,
            Some(404),
            "no movie file",
        ))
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
        kind: InstanceKind,
        file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        let mut state = self.state.lock().unwrap();
        state.delete_calls.push((kind, file_id));
        state
            .delete_result
            .clone()
            .unwrap_or(Ok(DeleteOutcome::Deleted))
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

struct Rig {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    arr: Arc<ScriptedArr>,
    engine: Engine,
    live: Arc<RwLock<LiveState>>,
}

impl Rig {
    async fn new(mode: EngineMode, tweak: impl FnOnce(&mut Config)) -> Rig {
        Self::with_probe_body(JPN_AUDIO, mode, tweak).await
    }

    async fn with_probe_body(
        probe_body: &str,
        mode: EngineMode,
        tweak: impl FnOnce(&mut Config),
    ) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let media_dir = dir.path().join("media");
        std::fs::create_dir_all(&media_dir).unwrap();
        std::fs::write(media_dir.join("show.mkv"), b"fake-mkv").unwrap();

        let mut cfg = Config::default();
        cfg.engine.mode = mode;
        cfg.remediation.mark_failed = false;
        cfg.remediation.delete_wrong_file = false;
        cfg.remediation.arr_search = false;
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
            default_languages: Some(vec!["en".to_string()]),
            check_mode: None,
        });
        tweak(&mut cfg);

        let script =
            common::write_ffprobe_script(dir.path(), &common::ffprobe_json_body(probe_body));
        let probe = Arc::new(
            ProbeService::new(&cfg.probe, &cfg.language, &cfg.path_map, Some(script)).unwrap(),
        );
        let db_path = dir.path().join("ledger.db");
        let store = Arc::new(Store::open(&db_path).await.unwrap());
        let arr = Arc::new(ScriptedArr::new());
        let mut clients: HashMap<String, Arc<dyn ArrClient>> = HashMap::new();
        clients.insert("sonarr-main".to_string(), arr.clone());
        let live = Arc::new(RwLock::new(LiveState::default()));
        let engine = Engine::new(store.clone(), Arc::new(cfg), probe, clients)
            .await
            .unwrap()
            .with_redactor(Arc::new(RedactSet::from_values(
                ["supersecret".to_string()],
            )))
            .with_live_state(live.clone());
        Rig {
            _dir: dir,
            store,
            arr,
            engine,
            live,
        }
    }

    fn payload(&self, media_id: i64, episode_ids: &[i64], download_id: &str) -> DownloadPayload {
        DownloadPayload {
            kind: InstanceKind::Sonarr,
            instance: "sonarr-main".to_string(),
            item_key: make_item_key("sonarr-main", InstanceKind::Sonarr, media_id, episode_ids),
            media_id,
            title: "Test Show".to_string(),
            episode_label: Some("S01E01".to_string()),
            episode_ids: episode_ids.to_vec(),
            download_id: Some(download_id.to_string()),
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

    async fn accept(&self, payload: &DownloadPayload, now_ms: i64) -> ItemRow {
        self.engine.accept_download(payload, now_ms).await.unwrap();
        self.item(&payload.item_key).await
    }

    async fn item(&self, key: &str) -> ItemRow {
        self.store.get_item(key).await.unwrap().unwrap()
    }

    async fn save(&self, row: &ItemRow) {
        self.store.save_item(row, NOW).await.unwrap();
    }

    async fn actions(&self, key: &str) -> Vec<sonarri18n::store::ActionRow> {
        let row = self.item(key).await;
        self.store.list_actions(row.pk).await.unwrap()
    }
}

fn radarr_input() -> DerivationInput {
    DerivationInput {
        kind: InstanceKind::Radarr,
        media_id: 42,
        tvdb_id: None,
        tmdb_id: Some(100),
        title: "My Movie".to_string(),
        original_language: None,
    }
}

fn radarr_instance() -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Radarr,
        name: "inst1".to_string(),
        base_url: "http://localhost:7878".to_string(),
        url_base: String::new(),
        api_key_env: "RADARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn codes(result: &sonarri18n::engine::DerivationResult) -> Vec<String> {
    result
        .expected
        .as_ref()
        .map(|expected| expected.codes.iter().cloned().collect())
        .unwrap_or_default()
}

#[test]
fn live_language_precedence_beats_config_at_each_rank() {
    let mut config = Config::default();
    let inst = radarr_instance();
    let input = radarr_input();
    let map = language_map_from_entries(&[], ChineseFamily::Macrolanguage);

    // Config entries at all four ranks.
    config
        .overrides
        .instance
        .entry("inst1".to_string())
        .or_default()
        .radarr_ids
        .insert("100".to_string(), vec!["fr".to_string()]);
    config
        .overrides
        .radarr_ids
        .insert("100".to_string(), vec!["de".to_string()]);
    config
        .overrides
        .instance
        .entry("inst1".to_string())
        .or_default()
        .radarr_titles
        .insert("my movie".to_string(), vec!["es".to_string()]);
    config
        .overrides
        .radarr_titles
        .insert("my movie".to_string(), vec!["it".to_string()]);
    config.language.default_languages = vec!["en".to_string()];

    // Live entries at all four ranks. `sonarr_*` entries must never match Radarr.
    let mut live = LiveOverrides::default();
    live.sonarr_ids
        .insert("100".to_string(), vec!["zh-hans".to_string()]);
    live.sonarr_titles
        .insert("my movie".to_string(), vec!["zh-hans".to_string()]);
    assert_eq!(
        codes(&derive_languages_with_live(
            &input,
            None,
            &[],
            &map,
            &config,
            &inst,
            &live
        )),
        vec!["fr"],
        "sonarr live language maps must not match Radarr"
    );
    live.radarr_ids
        .insert("100".to_string(), vec!["ko".to_string()]);
    live.radarr_titles
        .insert("my movie".to_string(), vec!["ru".to_string()]);
    let inst_live = live.instance.entry("inst1".to_string()).or_default();
    inst_live
        .radarr_ids
        .insert("100".to_string(), vec!["ja".to_string()]);
    inst_live
        .radarr_titles
        .insert("My Movie".to_string(), vec!["pt".to_string()]);

    let run = |live: &LiveOverrides, config: &Config, inst: &InstanceConfig| {
        codes(&derive_languages_with_live(
            &input,
            None,
            &[],
            &map,
            config,
            inst,
            live,
        ))
    };

    assert_eq!(run(&live, &config, &inst), vec!["ja"], "live instance ID");
    live.instance.get_mut("inst1").unwrap().radarr_ids.clear();
    assert_eq!(
        run(&live, &config, &inst),
        vec!["fr"],
        "config instance ID beats live global ID"
    );
    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .radarr_ids
        .clear();
    assert_eq!(run(&live, &config, &inst), vec!["ko"], "live global ID");
    live.radarr_ids.clear();
    assert_eq!(run(&live, &config, &inst), vec!["de"], "config global ID");
    config.overrides.radarr_ids.clear();
    assert_eq!(
        run(&live, &config, &inst),
        vec!["pt"],
        "live instance title (case-insensitive)"
    );
    live.instance
        .get_mut("inst1")
        .unwrap()
        .radarr_titles
        .clear();
    assert_eq!(
        run(&live, &config, &inst),
        vec!["es"],
        "config instance title"
    );
    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .radarr_titles
        .clear();
    assert_eq!(run(&live, &config, &inst), vec!["ru"], "live global title");
    live.radarr_titles.clear();
    assert_eq!(
        run(&live, &config, &inst),
        vec!["it"],
        "config global title"
    );
    config.overrides.radarr_titles.clear();
    assert_eq!(run(&live, &config, &inst), vec!["en"], "global default");

    // The compatibility wrapper ignores live overrides by construction.
    assert_eq!(
        codes(&derive_languages(&input, None, &[], &map, &config, &inst)),
        vec!["en"]
    );

    // Non-exact title does not match a live title key.
    live.radarr_titles
        .insert("my movie".to_string(), vec!["ru".to_string()]);
    let mut other = input.clone();
    other.title = "My Movie Extra".to_string();
    assert_eq!(
        codes(&derive_languages_with_live(
            &other,
            None,
            &[],
            &map,
            &config,
            &inst,
            &live
        )),
        vec!["en"]
    );
}

#[tokio::test]
async fn live_check_mode_precedence_per_kind_and_incomplete_cache_path() {
    let mut config = Config::default();
    let mut inst = radarr_instance();
    let input = radarr_input();
    config.engine.check_mode = CheckMode::Audio;
    inst.check_mode = Some(CheckMode::All);
    let inst_cfg = config
        .overrides
        .instance
        .entry("inst1".to_string())
        .or_default();
    inst_cfg
        .check_mode_ids
        .insert("100".to_string(), CheckMode::Subtitles);
    inst_cfg
        .check_mode_titles
        .insert("my movie".to_string(), CheckMode::Audio);
    config
        .overrides
        .check_mode_ids
        .insert("100".to_string(), CheckMode::All);
    config
        .overrides
        .check_mode_titles
        .insert("my movie".to_string(), CheckMode::Subtitles);

    let mut live = LiveOverrides::default();
    live.instance
        .entry("inst1".to_string())
        .or_default()
        .radarr_check_mode_ids
        .insert("100".to_string(), CheckMode::Audio);
    live.radarr_check_mode_ids
        .insert("100".to_string(), CheckMode::Any);
    live.instance
        .entry("inst1".to_string())
        .or_default()
        .radarr_check_mode_titles
        .insert("My Movie".to_string(), CheckMode::Subtitles);
    live.radarr_check_mode_titles
        .insert("my movie".to_string(), CheckMode::Any);
    // Sonarr check-mode maps must never match a Radarr item.
    live.sonarr_check_mode_ids
        .insert("100".to_string(), CheckMode::All);
    live.sonarr_check_mode_titles
        .insert("my movie".to_string(), CheckMode::All);

    let run = |live: &LiveOverrides, config: &Config, inst: &InstanceConfig| {
        resolve_check_mode_with_live(&input, config, inst, live)
    };

    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Audio,
        "live instance ID"
    );
    live.instance
        .get_mut("inst1")
        .unwrap()
        .radarr_check_mode_ids
        .clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Subtitles,
        "config instance ID"
    );
    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .check_mode_ids
        .clear();
    assert_eq!(run(&live, &config, &inst), CheckMode::Any, "live global ID");
    live.radarr_check_mode_ids.clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::All,
        "config global ID"
    );
    config.overrides.check_mode_ids.clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Subtitles,
        "live instance title"
    );
    live.instance
        .get_mut("inst1")
        .unwrap()
        .radarr_check_mode_titles
        .clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Audio,
        "config instance title"
    );
    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .check_mode_titles
        .clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Any,
        "live global title"
    );
    live.radarr_check_mode_titles.clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Subtitles,
        "config global title"
    );
    config.overrides.check_mode_titles.clear();
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::All,
        "instance default"
    );
    inst.check_mode = None;
    assert_eq!(
        run(&live, &config, &inst),
        CheckMode::Audio,
        "engine default"
    );
    assert_eq!(resolve_check_mode(&input, &config, &inst), CheckMode::Audio);

    // load_live_state fills global and instance maps per kind.
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("ledger.db");
    let store = Store::open(&db_path).await.unwrap();
    store
        .set_gui_setting("engine_mode", Some("enforce"), NOW)
        .await
        .unwrap();
    let write = |scope: &str,
                 instance: &str,
                 kind: &str,
                 match_type: &str,
                 match_value: &str,
                 languages_json: Option<&str>,
                 check_mode: Option<&str>| GuiOverrideWrite {
        scope: scope.to_string(),
        instance: instance.to_string(),
        kind: kind.to_string(),
        match_type: match_type.to_string(),
        match_value: match_value.to_string(),
        languages_json: languages_json.map(str::to_string),
        check_mode: check_mode.map(str::to_string),
    };
    for row in [
        write(
            "global",
            "",
            "sonarr",
            "id",
            "100",
            Some("[\"fr\"]"),
            Some("audio"),
        ),
        write(
            "global",
            "",
            "radarr",
            "id",
            "100",
            Some("[\"de\"]"),
            Some("subtitles"),
        ),
        write(
            "instance",
            "sonarr-main",
            "sonarr",
            "title",
            "My Show",
            Some("[\"es\"]"),
            Some("all"),
        ),
        write("global", "", "radarr", "title", "Film", None, Some("any")),
    ] {
        store.upsert_gui_override(&row, NOW).await.unwrap();
    }
    let loaded = load_live_state(&store).await.unwrap();
    assert_eq!(loaded.mode, Some(EngineMode::Enforce));
    assert_eq!(
        loaded.overrides.sonarr_ids.get("100"),
        Some(&vec!["fr".to_string()])
    );
    assert_eq!(
        loaded.overrides.radarr_ids.get("100"),
        Some(&vec!["de".to_string()])
    );
    assert_eq!(
        loaded.overrides.sonarr_check_mode_ids.get("100"),
        Some(&CheckMode::Audio)
    );
    assert_eq!(
        loaded.overrides.radarr_check_mode_ids.get("100"),
        Some(&CheckMode::Subtitles)
    );
    assert!(loaded.overrides.sonarr_titles.is_empty());
    assert!(loaded.overrides.radarr_titles.is_empty());
    assert_eq!(
        loaded.overrides.radarr_check_mode_titles.get("Film"),
        Some(&CheckMode::Any)
    );
    let inst_live = loaded.overrides.instance.get("sonarr-main").unwrap();
    assert_eq!(
        inst_live.sonarr_titles.get("My Show"),
        Some(&vec!["es".to_string()])
    );
    assert_eq!(
        inst_live.sonarr_check_mode_titles.get("My Show"),
        Some(&CheckMode::All)
    );
    assert!(inst_live.radarr_ids.is_empty());
    assert!(inst_live.radarr_check_mode_ids.is_empty());

    // A row with neither languages nor check_mode is invalid.
    store
        .upsert_gui_override(&write("global", "", "sonarr", "id", "999", None, None), NOW)
        .await
        .unwrap();
    match load_live_state(&store).await {
        Err(StoreError::Invalid(_)) => {}
        other => panic!("expected Invalid for empty override row, got {other:?}"),
    }
    store
        .set_gui_setting("engine_mode", Some("bogus"), NOW)
        .await
        .unwrap();
    match load_live_state(&store).await {
        Err(StoreError::Invalid(_)) => {}
        other => panic!("expected Invalid for bogus engine_mode, got {other:?}"),
    }

    // Engine normal derivation path uses live languages and check mode.
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    {
        let mut guard = rig.live.write().unwrap();
        guard
            .overrides
            .sonarr_ids
            .insert("7".to_string(), vec!["fr".to_string()]);
        guard
            .overrides
            .sonarr_check_mode_ids
            .insert("7".to_string(), CheckMode::Subtitles);
    }
    let p = rig.payload(7, &[1], "dl-1");
    let row = rig.accept(&p, NOW).await;
    let expected: Vec<String> = serde_json::from_str(&row.expected_json).unwrap();
    assert_eq!(expected, vec!["fr"]);
    assert_eq!(row.check_mode, CheckMode::Subtitles);

    // Incomplete-cache path calls resolve_check_mode_with_live.
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    rig.arr.set_fail_languages(true);
    assert!(!rig.engine.refresh_instance_cache("sonarr-main").await);
    {
        let mut guard = rig.live.write().unwrap();
        guard
            .overrides
            .sonarr_check_mode_ids
            .insert("7".to_string(), CheckMode::All);
    }
    let p = rig.payload(7, &[1], "dl-1");
    let row = rig.accept(&p, NOW).await;
    assert!(row.cache_incomplete);
    assert!(row.expected_json.trim().is_empty() || row.expected_json == "[]");
    assert_eq!(row.check_mode, CheckMode::All);
}

#[tokio::test]
async fn accept_persists_actual_audio_and_subtitles_and_file_check() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let item = rig.accept(&p, NOW).await;
    assert_eq!(item.audio_json, "[\"ja\"]");
    assert_eq!(item.subtitles_json, "[]");
    let checks = rig.store.list_file_checks(item.pk).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].audio_json, "[\"ja\"]");
    assert_eq!(checks[0].subtitles_json, "[]");
}

#[tokio::test]
async fn accept_persists_multiple_audio_and_subtitle_codes_in_stream_order() {
    let rig = Rig::with_probe_body(MULTI_LANGUAGE_PROBE, EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let item = rig.accept(&p, NOW).await;
    assert_eq!(item.audio_json, r#"["en","ja","fr"]"#);
    assert_eq!(item.subtitles_json, r#"["de","en","ja"]"#);
    let audio: Vec<String> = serde_json::from_str(&item.audio_json).unwrap();
    let subtitles: Vec<String> = serde_json::from_str(&item.subtitles_json).unwrap();
    assert_eq!(audio, vec!["en", "ja", "fr"]);
    assert_eq!(subtitles, vec!["de", "en", "ja"]);
    let checks = rig.store.list_file_checks(item.pk).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].audio_json, item.audio_json);
    assert_eq!(checks[0].subtitles_json, item.subtitles_json);
}

#[tokio::test]
async fn gui_recheck_refreshes_stale_file_check_on_same_fingerprint() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    rig.engine.queue_library_file(&p, NOW).await.unwrap();
    let item = rig.item(&p.item_key).await;
    let fingerprint = item.file_fingerprint.clone().unwrap();

    let stale = FileCheckRow {
        file_fingerprint: fingerprint.clone(),
        item_pk: item.pk,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::None),
        corroboration_json: Some("{\"stale\":true}".to_string()),
        audio_json: "[]".to_string(),
        subtitles_json: "[]".to_string(),
        at: NOW - 1_000,
    };
    rig.store.record_file_check(&stale).await.unwrap();

    rig.engine.gui_recheck(&p.item_key, NOW + 10).await.unwrap();
    let row = rig.item(&p.item_key).await;
    let checks = rig.store.list_file_checks(row.pk).await.unwrap();
    let matching: Vec<_> = checks
        .iter()
        .filter(|check| check.file_fingerprint == fingerprint)
        .collect();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].audio_json, "[\"ja\"]");
    assert_eq!(matching[0].verdict, row.verdict);
    assert_eq!(matching[0].verdict, Some(Verdict::Fail));
    assert_eq!(matching[0].at, NOW + 10);
}

#[tokio::test]
async fn new_file_identity_clears_stale_language_evidence() {
    let rig = Rig::with_probe_body(EMPTY_PROBE, EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    row.audio_json = r#"["ja","fr"]"#.to_string();
    row.subtitles_json = r#"["en","de"]"#.to_string();
    rig.save(&row).await;

    let mut changed = rig.payload(7, &[1], "dl-2");
    changed.path = Some("/media/show2.mkv".to_string());
    changed.size = Some(9);
    let row = rig.accept(&changed, NOW + 10).await;
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    let checks = rig.store.list_file_checks(row.pk).await.unwrap();
    assert_eq!(checks.len(), 2);
    let new_check = checks
        .iter()
        .find(|check| Some(check.file_fingerprint.as_str()) == row.file_fingerprint.as_deref())
        .unwrap();
    assert_eq!(new_check.audio_json, "[]");
    assert_eq!(new_check.subtitles_json, "[]");
}

#[tokio::test]
async fn manual_skip_and_no_expected_language_clear_stale_language_evidence() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;

    // Manual skip: no download_id on a non-library-scan row.
    let p_manual = rig.payload(8, &[2], "dl-manual");
    let mut row = rig.accept(&p_manual, NOW).await;
    row.download_id = None;
    row.state = ItemState::Pending;
    row.file_fingerprint = Some("L|manual-fp".to_string());
    row.audio_json = r#"["ja","fr"]"#.to_string();
    row.subtitles_json = r#"["en","de"]"#.to_string();
    rig.save(&row).await;
    rig.engine
        .process_item(&p_manual.item_key, NOW + 10)
        .await
        .unwrap();
    let row = rig.item(&p_manual.item_key).await;
    assert_eq!(row.state, ItemState::DoneManual);
    assert_eq!(row.verdict, Some(Verdict::SkippedManual));
    assert_eq!(row.reason, Some(ReasonCode::ManualImport));
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    let checks = rig.store.list_file_checks(row.pk).await.unwrap();
    let check = checks
        .iter()
        .find(|check| check.file_fingerprint == "L|manual-fp")
        .unwrap();
    assert_eq!(check.audio_json, "[]");
    assert_eq!(check.subtitles_json, "[]");

    // No expected language: derivation rank 9 exits before probing.
    let p_none = rig.payload(9, &[3], "dl-none");
    let mut row = rig.accept(&p_none, NOW).await;
    row.expected_json = "[]".to_string();
    row.state = ItemState::Pending;
    row.file_fingerprint = Some("L|no-expected-fp".to_string());
    row.audio_json = r#"["ja"]"#.to_string();
    row.subtitles_json = r#"["en"]"#.to_string();
    rig.save(&row).await;
    rig.engine
        .process_item(&p_none.item_key, NOW + 10)
        .await
        .unwrap();
    let row = rig.item(&p_none.item_key).await;
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.reason, Some(ReasonCode::NoExpectedLanguage));
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    let checks = rig.store.list_file_checks(row.pk).await.unwrap();
    let check = checks
        .iter()
        .find(|check| check.file_fingerprint == "L|no-expected-fp")
        .unwrap();
    assert_eq!(check.audio_json, "[]");
    assert_eq!(check.subtitles_json, "[]");
}

#[tokio::test]
async fn library_revive_clears_stale_language_evidence() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(10, &[4], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    row.state = ItemState::DoneManual;
    row.audio_json = r#"["ja"]"#.to_string();
    row.subtitles_json = r#"["en"]"#.to_string();
    rig.save(&row).await;
    let checks_before = rig.store.list_file_checks(row.pk).await.unwrap().len();

    let library = rig.payload(10, &[4], "");
    assert_eq!(
        rig.engine
            .queue_library_file(&library, NOW + 10)
            .await
            .unwrap(),
        LibraryQueueOutcome::Revived
    );
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::Pending);
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    // Revive resets the row without recording a new file check.
    assert_eq!(
        rig.store.list_file_checks(row.pk).await.unwrap().len(),
        checks_before
    );
}

#[tokio::test]
async fn invalid_languages_json_returns_store_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();
    let row = store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "sonarr".to_string(),
                match_type: "id".to_string(),
                match_value: "100".to_string(),
                languages_json: Some("{not-json".to_string()),
                check_mode: Some("any".to_string()),
            },
            NOW,
        )
        .await
        .unwrap();
    match load_live_state(&store).await {
        Err(StoreError::Invalid(message)) => {
            assert!(message.contains(&row.id.to_string()));
            assert!(message.contains("languages_json"));
        }
        other => panic!("expected StoreError::Invalid, got {other:?}"),
    }
}

#[tokio::test]
async fn mode_override_changes_effective_mode_and_enforce_decisions() {
    let rig = Rig::new(EngineMode::Enforce, |cfg| {
        cfg.remediation.mark_failed = true;
    })
    .await;
    assert_eq!(rig.engine.effective_mode(), EngineMode::Enforce);
    assert!(Arc::ptr_eq(&rig.engine.live_state(), &rig.live));

    // Live DryRun overrides config Enforce.
    rig.live.write().unwrap().mode = Some(EngineMode::DryRun);
    assert_eq!(rig.engine.effective_mode(), EngineMode::DryRun);
    let p1 = rig.payload(7, &[1], "dl-1");
    let row = rig.accept(&p1, NOW).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.remediation_attempts, 0);
    assert!(rig.arr.mutating_calls().is_empty());

    // Live Enforce overrides config DryRun and takes enforce decisions.
    rig.live.write().unwrap().mode = Some(EngineMode::Enforce);
    assert_eq!(rig.engine.effective_mode(), EngineMode::Enforce);
    let p2 = rig.payload(8, &[2], "dl-1");
    let row = rig.accept(&p2, NOW).await;
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);
    let actions = rig.actions(&p2.item_key).await;
    assert!(actions
        .iter()
        .any(|action| action.step == "mark_failed" && action.outcome == ActionOutcome::Success));

    // No live mode inherits config mode.
    rig.live.write().unwrap().mode = None;
    let rig_dry = Rig::new(EngineMode::DryRun, |_| {}).await;
    assert_eq!(rig_dry.engine.effective_mode(), EngineMode::DryRun);
}

#[tokio::test]
async fn recheck_resets_and_refuses_busy() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    assert_eq!(row.state, ItemState::WouldRemediate);

    row.state = ItemState::WaitingAction;
    row.next_action_at = Some(NOW + 999_999);
    row.probe_retries = 3;
    row.remediation_attempts = 2;
    row.current_step = Some(RemediationStep::FinalRecheck);
    row.recheck_next_step = Some(sonarri18n::store::RecheckNextStep::ArrSearch);
    row.arr_command_id = Some(9);
    row.arr_search_issued_at = Some(NOW);
    row.round_started_at = Some(NOW);
    row.lease_owner = None;
    row.lease_expires_at = Some(NOW + 1);
    rig.save(&row).await;

    rig.engine.gui_recheck(&p.item_key, NOW + 10).await.unwrap();
    let mut row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.next_action_at, None);
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);
    assert_eq!(row.arr_command_id, None);
    assert_eq!(row.arr_search_issued_at, None);
    assert_eq!(row.round_started_at, None);
    assert_eq!(row.lease_owner, None);
    assert_eq!(row.lease_expires_at, None);

    // Leased/InProgress refuses with item_busy without changing the row.
    row.state = ItemState::InProgress;
    row.lease_owner = Some("engine:1".to_string());
    row.lease_expires_at = Some(NOW + 10_000);
    rig.save(&row).await;
    match rig.engine.gui_recheck(&p.item_key, NOW + 20).await {
        Err(EngineError::Conflict(message)) => assert_eq!(message, "item_busy"),
        other => panic!("expected item_busy conflict, got {other:?}"),
    }
    let unchanged = rig.item(&p.item_key).await;
    assert_eq!(unchanged.state, ItemState::InProgress);
    assert_eq!(unchanged.probe_retries, 0);
    assert_eq!(unchanged.remediation_attempts, 2);

    match rig.engine.gui_recheck("missing-key", NOW).await {
        Err(EngineError::ItemNotFound(key)) => assert_eq!(key, "missing-key"),
        other => panic!("expected ItemNotFound, got {other:?}"),
    }
}

#[tokio::test]
async fn force_remediate_refuses_dry_run_and_runs_enforce() {
    let rig = Rig::new(EngineMode::DryRun, |cfg| {
        cfg.remediation.mark_failed = true;
    })
    .await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    assert_eq!(row.state, ItemState::WouldRemediate);

    row.state = ItemState::WouldRemediate;
    row.remediation_attempts = 1;
    row.probe_retries = 2;
    row.next_action_at = Some(NOW + 50_000);
    row.current_step = Some(RemediationStep::FinalRecheck);
    rig.save(&row).await;

    match rig.engine.gui_force_remediate(&p.item_key, NOW + 100).await {
        Err(EngineError::Conflict(message)) => assert_eq!(message, "dry_run_active"),
        other => panic!("expected dry_run_active, got {other:?}"),
    }
    let unchanged = rig.item(&p.item_key).await;
    assert_eq!(unchanged.state, ItemState::WouldRemediate);
    assert_eq!(unchanged.remediation_attempts, 1);
    assert!(rig.arr.mutating_calls().is_empty());

    rig.live.write().unwrap().mode = Some(EngineMode::Enforce);
    rig.engine
        .gui_force_remediate(&p.item_key, NOW + 200)
        .await
        .unwrap();
    let mut row = rig.item(&p.item_key).await;
    assert_eq!(row.remediation_attempts, 2);
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);
    let actions = rig.actions(&p.item_key).await;
    assert!(actions
        .iter()
        .any(|action| action.step == "mark_failed" && action.attempt_no == 2));

    // Busy refusal in Enforce.
    row.state = ItemState::InProgress;
    row.lease_owner = Some("engine:1".to_string());
    row.lease_expires_at = Some(NOW + 10_000);
    rig.save(&row).await;
    match rig.engine.gui_force_remediate(&p.item_key, NOW + 300).await {
        Err(EngineError::Conflict(message)) => assert_eq!(message, "item_busy"),
        other => panic!("expected item_busy, got {other:?}"),
    }
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);

    match rig
        .engine
        .gui_force_remediate("missing-key", NOW + 300)
        .await
    {
        Err(EngineError::ItemNotFound(key)) => assert_eq!(key, "missing-key"),
        other => panic!("expected ItemNotFound, got {other:?}"),
    }
}

#[tokio::test]
async fn delete_file_result_action_outcomes_and_already_gone() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    row.remediation_attempts = 2;
    rig.save(&row).await;
    let original_state = row.state;

    // Missing item -> ItemNotFound.
    match rig.engine.gui_delete_file("missing-key", NOW).await {
        Err(EngineError::ItemNotFound(key)) => assert_eq!(key, "missing-key"),
        other => panic!("expected ItemNotFound, got {other:?}"),
    }

    // Deleted.
    rig.arr.set_delete_result(Ok(DeleteOutcome::Deleted));
    let result = rig
        .engine
        .gui_delete_file(&p.item_key, NOW + 1)
        .await
        .unwrap();
    assert_eq!(result.outcome, "deleted");
    assert_eq!(result.message, "");
    let actions = rig.actions(&p.item_key).await;
    let action = actions.last().unwrap();
    assert_eq!(action.step, "delete_file");
    assert_eq!(action.outcome, ActionOutcome::Success);
    assert_eq!(action.attempt_no, 2);
    assert_eq!(action.detail_json, r#"{"source":"gui"}"#);
    assert_eq!(rig.item(&p.item_key).await.state, original_state);

    // AlreadyGone.
    rig.arr.set_delete_result(Ok(DeleteOutcome::AlreadyGone));
    let result = rig
        .engine
        .gui_delete_file(&p.item_key, NOW + 2)
        .await
        .unwrap();
    assert_eq!(result.outcome, "already_gone");
    assert_eq!(result.message, "");
    let actions = rig.actions(&p.item_key).await;
    let action = actions.last().unwrap();
    assert_eq!(action.step, "delete_file");
    assert_eq!(action.outcome, ActionOutcome::NoOp);
    assert_eq!(action.detail_json, r#"{"source":"gui"}"#);

    // Rejected with redaction.
    rig.arr.set_delete_result(Ok(DeleteOutcome::Rejected {
        status: 400,
        message: "bad supersecret value".to_string(),
    }));
    let result = rig
        .engine
        .gui_delete_file(&p.item_key, NOW + 3)
        .await
        .unwrap();
    assert_eq!(result.outcome, "rejected");
    assert!(result.message.contains("REDACTED"));
    assert!(!result.message.contains("supersecret"));
    let actions = rig.actions(&p.item_key).await;
    let action = actions.last().unwrap();
    assert_eq!(action.outcome, ActionOutcome::Rejected);
    let detail: serde_json::Value = serde_json::from_str(&action.detail_json).unwrap();
    assert_eq!(detail["source"], "gui");
    assert_eq!(detail["status"], 400);
    assert!(detail["message"].as_str().unwrap().contains("REDACTED"));
    assert!(!action.detail_json.contains("supersecret"));
    assert_eq!(
        action.detail_json,
        r#"{"source":"gui","status":400,"message":"bad REDACTED value"}"#
    );

    // ArrError NotFound counts as already_gone.
    rig.arr.set_delete_result(Err(ArrError::new(
        ArrErrorKind::NotFound,
        Some(404),
        "gone",
    )));
    let result = rig
        .engine
        .gui_delete_file(&p.item_key, NOW + 4)
        .await
        .unwrap();
    assert_eq!(result.outcome, "already_gone");
    assert_eq!(result.message, "");
    let actions = rig.actions(&p.item_key).await;
    let action = actions.last().unwrap();
    assert_eq!(action.outcome, ActionOutcome::NoOp);
    assert_eq!(action.detail_json, r#"{"source":"gui"}"#);

    // Other ArrError with status -> error, redacted detail.
    rig.arr.set_delete_result(Err(ArrError::new(
        ArrErrorKind::Http5xx,
        Some(500),
        "boom supersecret",
    )));
    let result = rig
        .engine
        .gui_delete_file(&p.item_key, NOW + 5)
        .await
        .unwrap();
    assert_eq!(result.outcome, "error");
    assert!(result.message.contains("REDACTED"));
    assert!(!result.message.contains("supersecret"));
    let actions = rig.actions(&p.item_key).await;
    let action = actions.last().unwrap();
    assert_eq!(action.outcome, ActionOutcome::Error);
    let detail: serde_json::Value = serde_json::from_str(&action.detail_json).unwrap();
    assert_eq!(detail["source"], "gui");
    assert_eq!(detail["status"], 500);
    assert_eq!(detail["message"], "boom REDACTED");
    assert_eq!(
        action.detail_json,
        r#"{"source":"gui","status":500,"message":"boom REDACTED"}"#
    );

    // Other ArrError without status -> error, no status key.
    rig.arr.set_delete_result(Err(ArrError::new(
        ArrErrorKind::Timeout,
        None,
        "timeout supersecret",
    )));
    let result = rig
        .engine
        .gui_delete_file(&p.item_key, NOW + 6)
        .await
        .unwrap();
    assert_eq!(result.outcome, "error");
    let actions = rig.actions(&p.item_key).await;
    let action = actions.last().unwrap();
    let detail: serde_json::Value = serde_json::from_str(&action.detail_json).unwrap();
    assert_eq!(detail["source"], "gui");
    assert!(detail.get("status").is_none());
    assert_eq!(detail["message"], "timeout REDACTED");
    assert_eq!(
        action.detail_json,
        r#"{"source":"gui","message":"timeout REDACTED"}"#
    );

    // No file_id -> Conflict("no_file_id"), no action row, no *arr call.
    let calls_before = rig.arr.delete_calls();
    let p2 = rig.payload(9, &[3], "dl-9");
    let mut no_file = p2.clone();
    no_file.file_id = None;
    let mut seed_row = rig.accept(&no_file, NOW).await;
    assert_eq!(seed_row.file_id, None);
    seed_row.state = original_state;
    rig.save(&seed_row).await;
    let action_count = rig.actions(&no_file.item_key).await.len();
    match rig.engine.gui_delete_file(&no_file.item_key, NOW + 7).await {
        Err(EngineError::Conflict(message)) => assert_eq!(message, "no_file_id"),
        other => panic!("expected no_file_id conflict, got {other:?}"),
    }
    assert_eq!(rig.arr.delete_calls(), calls_before);
    assert_eq!(rig.actions(&no_file.item_key).await.len(), action_count);
}

#[tokio::test]
async fn gui_recheck_rederives_existing_item_with_live_overrides() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    assert_eq!(row.expected_json, r#"["en"]"#);
    assert_eq!(row.check_mode, CheckMode::Any);
    assert_eq!(row.verdict, Some(Verdict::Fail));
    assert_eq!(row.state, ItemState::WouldRemediate);

    // Stable existing item with stale stored expected set.
    row.expected_json = r#"["en"]"#.to_string();
    row.check_mode = CheckMode::Any;
    row.verdict = Some(Verdict::Pass);
    row.reason = Some(ReasonCode::Ok);
    row.state = ItemState::DonePass;
    row.probe_retries = 0;
    rig.save(&row).await;
    {
        let mut guard = rig.live.write().unwrap();
        guard
            .overrides
            .sonarr_ids
            .insert("7".to_string(), vec!["ja".to_string()]);
    }
    rig.engine.gui_recheck(&p.item_key, NOW + 10).await.unwrap();
    let mut row = rig.item(&p.item_key).await;
    assert_eq!(row.expected_json, r#"["ja"]"#);
    assert_eq!(row.check_mode, CheckMode::Any);
    assert_eq!(row.verdict, Some(Verdict::Pass));
    assert_eq!(row.state, ItemState::DonePass);

    // A live check-mode override also refreshes and changes the verdict:
    // audio-only file has no subtitles, so subtitles mode is Unknown.
    row.verdict = Some(Verdict::Pass);
    row.state = ItemState::DonePass;
    rig.save(&row).await;
    {
        let mut guard = rig.live.write().unwrap();
        guard
            .overrides
            .sonarr_check_mode_ids
            .insert("7".to_string(), CheckMode::Subtitles);
    }
    rig.engine.gui_recheck(&p.item_key, NOW + 20).await.unwrap();
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.expected_json, r#"["ja"]"#);
    assert_eq!(row.check_mode, CheckMode::Subtitles);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert_eq!(row.probe_retries, 0);
}

#[tokio::test]
async fn gui_force_remediate_rederives_existing_item_with_live_overrides() {
    let rig = Rig::new(EngineMode::Enforce, |cfg| {
        cfg.remediation.mark_failed = true;
    })
    .await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    assert_eq!(row.verdict, Some(Verdict::Fail));
    assert_eq!(row.state, ItemState::WaitingAction);
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);

    // Stable existing item with stale stored expected/check mode.
    row.expected_json = r#"["en"]"#.to_string();
    row.check_mode = CheckMode::Any;
    row.verdict = Some(Verdict::Pass);
    row.reason = Some(ReasonCode::Ok);
    row.state = ItemState::DonePass;
    rig.save(&row).await;
    {
        let mut guard = rig.live.write().unwrap();
        guard
            .overrides
            .sonarr_ids
            .insert("7".to_string(), vec!["ja".to_string()]);
        guard
            .overrides
            .sonarr_check_mode_ids
            .insert("7".to_string(), CheckMode::Audio);
    }
    rig.engine
        .gui_force_remediate(&p.item_key, NOW + 100)
        .await
        .unwrap();
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.expected_json, r#"["ja"]"#);
    assert_eq!(row.check_mode, CheckMode::Audio);
    assert_eq!(row.verdict, Some(Verdict::Pass));
    assert_eq!(row.state, ItemState::DonePass);
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);
}

#[tokio::test]
async fn gui_recheck_fails_closed_when_rederivation_fails() {
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    row.expected_json = r#"["en"]"#.to_string();
    row.verdict = Some(Verdict::Pass);
    row.state = ItemState::DonePass;
    rig.save(&row).await;
    {
        let mut guard = rig.live.write().unwrap();
        guard
            .overrides
            .sonarr_ids
            .insert("7".to_string(), vec!["ja".to_string()]);
    }
    rig.arr.set_fail_series(true);
    rig.engine.gui_recheck(&p.item_key, NOW + 10).await.unwrap();
    let row = rig.item(&p.item_key).await;
    assert!(row.expected_json.trim().is_empty() || row.expected_json == "[]");
    assert!(row.cache_incomplete);
    assert_eq!(row.verdict, Some(Verdict::Unknown));
    assert_eq!(row.reason, Some(ReasonCode::NoExpectedLanguage));
    assert_eq!(row.state, ItemState::DoneUnknown);
}

#[tokio::test]
async fn gui_recheck_and_force_reject_concurrent_claim_during_rederivation() {
    // Re-check in dry-run.
    let rig = Rig::new(EngineMode::DryRun, |_| {}).await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    row.expected_json = r#"["en"]"#.to_string();
    row.check_mode = CheckMode::Any;
    row.state = ItemState::DonePass;
    row.verdict = Some(Verdict::Pass);
    rig.save(&row).await;
    rig.live
        .write()
        .unwrap()
        .overrides
        .sonarr_ids
        .insert("7".to_string(), vec!["ja".to_string()]);
    rig.arr
        .set_claim_on_series(rig.store.clone(), p.item_key.clone(), NOW + 10, 120);
    match rig.engine.gui_recheck(&p.item_key, NOW + 10).await {
        Err(EngineError::Conflict(message)) => assert_eq!(message, "item_busy"),
        other => panic!("expected item_busy conflict, got {other:?}"),
    }
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::InProgress);
    assert_eq!(row.lease_owner.as_deref(), Some("poller:concurrent"));
    assert_eq!(row.expected_json, r#"["en"]"#);
    assert_eq!(row.next_action_at, None);
    assert!(rig.arr.mutating_calls().is_empty());
    assert!(rig.actions(&p.item_key).await.is_empty());

    // Force remediation in enforce mode.
    let rig = Rig::new(EngineMode::Enforce, |cfg| {
        cfg.remediation.mark_failed = true;
    })
    .await;
    let p = rig.payload(7, &[1], "dl-1");
    let mut row = rig.accept(&p, NOW).await;
    row.expected_json = r#"["en"]"#.to_string();
    row.check_mode = CheckMode::Any;
    row.state = ItemState::DonePass;
    row.verdict = Some(Verdict::Pass);
    row.remediation_attempts = 1;
    rig.save(&row).await;
    let next_action_before = rig.item(&p.item_key).await.next_action_at;
    rig.live
        .write()
        .unwrap()
        .overrides
        .sonarr_ids
        .insert("7".to_string(), vec!["ja".to_string()]);
    let mutations_before = rig.arr.mutating_calls();
    rig.arr
        .set_claim_on_series(rig.store.clone(), p.item_key.clone(), NOW + 100, 120);
    match rig.engine.gui_force_remediate(&p.item_key, NOW + 100).await {
        Err(EngineError::Conflict(message)) => assert_eq!(message, "item_busy"),
        other => panic!("expected item_busy conflict, got {other:?}"),
    }
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::InProgress);
    assert_eq!(row.lease_owner.as_deref(), Some("poller:concurrent"));
    assert_eq!(row.expected_json, r#"["en"]"#);
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(row.next_action_at, next_action_before);
    assert_eq!(rig.arr.mutating_calls(), mutations_before);
}

#[tokio::test]
async fn mode_switch_does_not_auto_remediate_would_remediate() {
    let rig = Rig::new(EngineMode::DryRun, |cfg| {
        cfg.remediation.mark_failed = true;
    })
    .await;
    let p = rig.payload(7, &[1], "dl-1");
    let row = rig.accept(&p, NOW).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.remediation_attempts, 0);
    assert!(rig.arr.mutating_calls().is_empty());

    rig.live.write().unwrap().mode = Some(EngineMode::Enforce);
    assert_eq!(rig.engine.effective_mode(), EngineMode::Enforce);

    // A normal poll/process pass does not auto-remediate the waiting item.
    let result = rig
        .engine
        .process_item(&p.item_key, NOW + 1_000)
        .await
        .unwrap();
    assert!(result.notifications.is_empty());
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.state, ItemState::WouldRemediate);
    assert_eq!(row.remediation_attempts, 0);
    assert!(rig.arr.mutating_calls().is_empty());

    // Explicit force is required to start a round.
    rig.engine
        .gui_force_remediate(&p.item_key, NOW + 2_000)
        .await
        .unwrap();
    let row = rig.item(&p.item_key).await;
    assert_eq!(row.remediation_attempts, 1);
    assert_eq!(rig.arr.mutating_calls(), vec!["mark_failed"]);
}
