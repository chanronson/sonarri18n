//! Expected-language derivation (§7 total order, §7.1 Radarr profile,
//! §7.2 Sonarr custom formats) and check-mode resolution. Verdict
//! evaluation itself stays in `evidence::evaluate_verdict`, called with
//! `config.language.chinese_family` at every verdict call site.

use crate::arr::{ArrClient, CustomFormat, LanguageRef, QualityProfile, QueueItem};
use crate::config::{
    map_media_path, Config, DerivationStrategy, EngineMode, InstanceConfig, InstanceKind,
    InstanceOverrides, OverridesConfig,
};
use crate::evidence::{
    CheckMode, EvidenceSource, ExpectedLanguages, RawMediaInfo, ReasonCode, Verdict,
};
use crate::health::HealthRegistry;
use crate::lang::{
    language_map_from_entries, normalise_language, ChineseFamily, LangCode, LanguageMap,
};
use crate::probe::{title_language_tokens, ProbeCache, ProbeService};
use crate::store::{
    arr_fingerprint, local_fingerprint, ActionOutcome, FileCheckRow, FileIdentity, ItemRow,
    ItemSeed, ItemState, NewAction, NotifyDedup, Store, StoreError,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq)]
pub struct DerivationInput {
    pub kind: InstanceKind,
    pub media_id: i64,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub original_language: Option<LanguageRef>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DerivationResult {
    pub expected: Option<ExpectedLanguages>,
    pub check_mode: CheckMode,
}

fn item_id(input: &DerivationInput) -> Option<String> {
    match input.kind {
        InstanceKind::Sonarr => input.tvdb_id,
        InstanceKind::Radarr => input.tmdb_id,
    }
    .map(|id| id.to_string())
}

fn normalise_list(
    values: &[LangCode],
    family: ChineseFamily,
    map: &LanguageMap,
) -> BTreeSet<LangCode> {
    values
        .iter()
        .filter_map(|value| normalise_language(value, family, Some(map)))
        .collect()
}

fn expected_from(
    values: Option<&Vec<LangCode>>,
    family: ChineseFamily,
    map: &LanguageMap,
) -> Option<ExpectedLanguages> {
    let codes = normalise_list(values?, family, map);
    (!codes.is_empty()).then_some(ExpectedLanguages { codes })
}

/// Resolves a tolerant language reference (§7, §7.1, §7.2, §8.6):
/// an id (bare numeric, or `id` present on an object) resolves through
/// the `GET /language` id-to-name map and never falls back to a literal
/// name on a map miss; a bare name normalises via §8.6. `Any`/`Original`
/// resolve to no language. Nothing is guessed.
fn resolve_language_ref(
    reference: &LanguageRef,
    family: ChineseFamily,
    map: &LanguageMap,
) -> Option<LangCode> {
    match reference {
        LanguageRef::Id(id) => map
            .name_for_id(*id)
            .and_then(|name| normalise_language(name, family, Some(map))),
        LanguageRef::Name(name) => normalise_language(name, family, Some(map)),
        LanguageRef::Object { id, name } => match id {
            Some(id) => map
                .name_for_id(*id)
                .and_then(|name| normalise_language(name, family, Some(map))),
            None => name
                .as_deref()
                .and_then(|name| normalise_language(name, family, Some(map))),
        },
    }
}

fn profile_languages(
    kind: InstanceKind,
    profile: Option<&QualityProfile>,
    custom_formats: &[CustomFormat],
    family: ChineseFamily,
    map: &LanguageMap,
) -> BTreeSet<LangCode> {
    let Some(profile) = profile else {
        return BTreeSet::new();
    };
    match kind {
        InstanceKind::Radarr => profile
            .language
            .as_ref()
            .and_then(|language| resolve_language_ref(language, family, map))
            .into_iter()
            .collect(),
        InstanceKind::Sonarr => {
            // Only formats listed in formatItems participate; score is
            // ignored for required=true language specs (§7.2).
            let listed: BTreeSet<i64> = profile
                .format_items
                .iter()
                .map(|item| item.format_id)
                .collect();
            let mut codes = BTreeSet::new();
            for format in custom_formats {
                if !listed.contains(&format.id) {
                    continue;
                }
                for spec in &format.specs {
                    if !spec
                        .implementation
                        .trim()
                        .eq_ignore_ascii_case("LanguageSpecification")
                    {
                        continue;
                    }
                    if !spec.required || spec.negate || spec.except_language {
                        continue;
                    }
                    // spec.value is consulted only when spec.language is absent.
                    let Some(source) = spec.language.as_ref().or(spec.value.as_ref()) else {
                        continue;
                    };
                    if let Some(code) = resolve_language_ref(source, family, map) {
                        codes.insert(code);
                    }
                }
            }
            codes
        }
    }
}

fn title_key(title: &str) -> String {
    title.trim().to_lowercase()
}

fn lookup_title<'a>(
    map: &'a BTreeMap<String, Vec<LangCode>>,
    title: &str,
) -> Option<&'a Vec<LangCode>> {
    let wanted = title_key(title);
    if wanted.is_empty() {
        return None;
    }
    map.iter()
        .find(|(key, _)| title_key(key) == wanted)
        .map(|(_, values)| values)
}

fn lookup_check_mode_title(map: &BTreeMap<String, CheckMode>, title: &str) -> Option<CheckMode> {
    let wanted = title_key(title);
    if wanted.is_empty() {
        return None;
    }
    map.iter()
        .find(|(key, _)| title_key(key) == wanted)
        .map(|(_, mode)| *mode)
}

fn global_id_map(
    overrides: &OverridesConfig,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_ids,
        InstanceKind::Radarr => &overrides.radarr_ids,
    }
}

fn global_title_map(
    overrides: &OverridesConfig,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_titles,
        InstanceKind::Radarr => &overrides.radarr_titles,
    }
}

fn instance_id_map(
    overrides: &InstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_ids,
        InstanceKind::Radarr => &overrides.radarr_ids,
    }
}

fn instance_title_map(
    overrides: &InstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_titles,
        InstanceKind::Radarr => &overrides.radarr_titles,
    }
}

fn resolve_check_mode(
    input: &DerivationInput,
    config: &Config,
    instance: &InstanceConfig,
) -> CheckMode {
    let id = item_id(input);
    let instance_overrides = config.overrides.instance.get(&instance.name);
    if let (Some(id), Some(overrides)) = (&id, instance_overrides) {
        if let Some(mode) = overrides.check_mode_ids.get(id) {
            return *mode;
        }
    }
    if let Some(id) = &id {
        if let Some(mode) = config.overrides.check_mode_ids.get(id) {
            return *mode;
        }
    }
    if let Some(overrides) = instance_overrides {
        if let Some(mode) = lookup_check_mode_title(&overrides.check_mode_titles, &input.title) {
            return mode;
        }
    }
    if let Some(mode) = lookup_check_mode_title(&config.overrides.check_mode_titles, &input.title) {
        return mode;
    }
    if let Some(mode) = instance.check_mode {
        return mode;
    }
    config.engine.check_mode
}

/// Computes `E` and `check_mode` for one item (§7 total order).
/// Stops at the first rank returning a non-empty, normalisable value;
/// rank 9 (`expected: None`, `no_expected_language`) is reached only
/// when ranks 1-8 yield nothing, never by guessing.
pub fn derive_languages(
    input: &DerivationInput,
    profile: Option<&QualityProfile>,
    custom_formats: &[CustomFormat],
    language_map: &LanguageMap,
    config: &Config,
    instance: &InstanceConfig,
) -> DerivationResult {
    // `profile_or_config` is the only v1 derivation strategy (§7, A1);
    // the enum has no other variant, so unknown values cannot reach here.
    let DerivationStrategy::ProfileOrConfig = config.language.derivation_strategy;
    let family = config.language.chinese_family;
    let check_mode = resolve_check_mode(input, config, instance);
    let instance_overrides = config.overrides.instance.get(&instance.name);
    let id = item_id(input);

    // Rank 1: instance ID. Rank 2: global ID.
    for candidate in [
        instance_overrides.and_then(|overrides| {
            id.as_ref()
                .and_then(|id| instance_id_map(overrides, input.kind).get(id))
        }),
        id.as_ref()
            .and_then(|id| global_id_map(&config.overrides, input.kind).get(id)),
    ] {
        if let Some(expected) = expected_from(candidate, family, language_map) {
            return DerivationResult {
                expected: Some(expected),
                check_mode,
            };
        }
    }
    // Rank 3: instance title. Rank 4: global title.
    for candidate in [
        instance_overrides.and_then(|overrides| {
            lookup_title(instance_title_map(overrides, input.kind), &input.title)
        }),
        lookup_title(
            global_title_map(&config.overrides, input.kind),
            &input.title,
        ),
    ] {
        if let Some(expected) = expected_from(candidate, family, language_map) {
            return DerivationResult {
                expected: Some(expected),
                check_mode,
            };
        }
    }
    // Rank 5: profile (§7.1 Radarr / §7.2 Sonarr).
    let profile_codes =
        profile_languages(input.kind, profile, custom_formats, family, language_map);
    if !profile_codes.is_empty() {
        return DerivationResult {
            expected: Some(ExpectedLanguages {
                codes: profile_codes,
            }),
            check_mode,
        };
    }
    // Rank 6: original language, only when the fallback is enabled.
    if config.language.use_original_language_fallback {
        if let Some(code) = input
            .original_language
            .as_ref()
            .and_then(|reference| resolve_language_ref(reference, family, language_map))
        {
            return DerivationResult {
                expected: Some(ExpectedLanguages {
                    codes: BTreeSet::from([code]),
                }),
                check_mode,
            };
        }
    }
    // Rank 7: instance default (explicit [] skips this rank only).
    if let Some(expected) = expected_from(instance.default_languages.as_ref(), family, language_map)
    {
        return DerivationResult {
            expected: Some(expected),
            check_mode,
        };
    }
    // Rank 8: global default (explicit [] skips this rank only).
    if let Some(expected) = expected_from(
        Some(&config.language.default_languages),
        family,
        language_map,
    ) {
        return DerivationResult {
            expected: Some(expected),
            check_mode,
        };
    }
    // Rank 9: no expected language; never guess.
    DerivationResult {
        expected: None,
        check_mode,
    }
}

// ---------------------------------------------------------------------------
// Engine state machine, guards, retries, dry-run, and notifications (T9)
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("unknown instance {0:?}")]
    UnknownInstance(String),
    #[error("missing arr client for instance {0:?}")]
    MissingArrClient(String),
    #[error("item not found: {0}")]
    ItemNotFound(String),
    #[error("invalid engine state: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemNotifyEvent {
    Fail,
    UnknownFinal,
    RemediationExhausted,
    WouldRemediate,
    HydraSkipped,
}

impl ItemNotifyEvent {
    pub fn as_str(&self) -> &'static str {
        match self {
            ItemNotifyEvent::Fail => "fail",
            ItemNotifyEvent::UnknownFinal => "unknown_final",
            ItemNotifyEvent::RemediationExhausted => "remediation_exhausted",
            ItemNotifyEvent::WouldRemediate => "would_remediate",
            ItemNotifyEvent::HydraSkipped => "hydra_skipped",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyTrigger {
    pub event: ItemNotifyEvent,
    pub item_key: String,
    pub state: String,
    pub reason: String,
    pub actions: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessResult {
    pub notifications: Vec<NotifyTrigger>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadPayload {
    pub kind: InstanceKind,
    pub instance: String,
    pub item_key: String,
    pub media_id: i64,
    pub title: String,
    pub episode_label: Option<String>,
    pub episode_ids: Vec<i64>,
    pub download_id: Option<String>,
    pub file_id: Option<i64>,
    pub path: Option<String>,
    pub size: Option<i64>,
    pub mtime: Option<i64>,
    pub languages: Vec<LanguageRef>,
    pub media_info: Option<RawMediaInfo>,
    pub quality_profile_id: Option<i64>,
    pub original_language: Option<LanguageRef>,
}

fn resolve_language_ref_opt(
    reference: &LanguageRef,
    family: ChineseFamily,
    map: Option<&LanguageMap>,
) -> Option<LangCode> {
    match reference {
        LanguageRef::Id(id) => map
            .and_then(|m| m.name_for_id(*id))
            .and_then(|name| normalise_language(name, family, map)),
        LanguageRef::Name(name) => normalise_language(name, family, map),
        LanguageRef::Object { id, name } => match id {
            Some(id) => map
                .and_then(|m| m.name_for_id(*id))
                .and_then(|name| normalise_language(name, family, map)),
            None => name
                .as_deref()
                .and_then(|name| normalise_language(name, family, map)),
        },
    }
}

/// Already-correct queue guard (§9.4): excludes the failed item's own
/// `downloadId`, scans the entire queue title with whole `[A-Za-z]+`
/// segments, normalises queue `languages` via §8.6, and hits iff any
/// remaining queue item has a guard language in `expected`.
pub fn queue_guard_hit(
    items: &[QueueItem],
    exclude_download_id: Option<&str>,
    expected: &ExpectedLanguages,
    family: ChineseFamily,
    map: Option<&LanguageMap>,
) -> bool {
    for item in items {
        if let (Some(exclude), Some(download_id)) =
            (exclude_download_id, item.download_id.as_deref())
        {
            if exclude == download_id {
                continue;
            }
        }
        let mut guard = title_language_tokens(&item.title, family);
        for language in &item.languages {
            if let Some(code) = resolve_language_ref_opt(language, family, map) {
                guard.insert(code);
            }
        }
        if guard.iter().any(|code| expected.codes.contains(code)) {
            return true;
        }
    }
    false
}

fn reason_code_text(reason: ReasonCode) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn evidence_text(source: EvidenceSource) -> String {
    serde_json::to_value(source)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn kind_text(kind: InstanceKind) -> &'static str {
    match kind {
        InstanceKind::Sonarr => "sonarr",
        InstanceKind::Radarr => "radarr",
    }
}

fn expected_to_json(expected: Option<&ExpectedLanguages>) -> String {
    let codes: Vec<String> = expected
        .map(|expected| expected.codes.iter().cloned().collect())
        .unwrap_or_default();
    serde_json::to_string(&codes).unwrap_or_else(|_| "[]".to_string())
}

fn expected_from_json(json: &str) -> Result<ExpectedLanguages, EngineError> {
    if json.trim().is_empty() {
        return Ok(ExpectedLanguages {
            codes: BTreeSet::new(),
        });
    }
    let codes: Vec<LangCode> = serde_json::from_str(json)
        .map_err(|err| EngineError::Invalid(format!("invalid expected_json: {err}")))?;
    Ok(ExpectedLanguages {
        codes: codes.into_iter().collect(),
    })
}

fn probe_retry_reason(reason: ReasonCode) -> bool {
    matches!(
        reason,
        ReasonCode::ProbeTimeout
            | ReasonCode::ProbeFailed
            | ReasonCode::DownloadInProgress
            | ReasonCode::PathUnreachable
    )
}

fn is_terminal(state: ItemState) -> bool {
    matches!(
        state,
        ItemState::DonePass
            | ItemState::DoneUnknown
            | ItemState::DoneExhausted
            | ItemState::DoneManual
            | ItemState::DoneGone
            | ItemState::WouldRemediate
    )
}

fn clear_lease(item: &mut ItemRow) {
    item.lease_owner = None;
    item.lease_expires_at = None;
}

fn clear_resume(item: &mut ItemRow) {
    item.current_step = None;
    item.recheck_next_step = None;
    item.arr_command_id = None;
    item.arr_search_issued_at = None;
    item.round_started_at = None;
}

#[cfg(unix)]
fn stat_fields(meta: &std::fs::Metadata) -> (i64, u64, i64) {
    use std::os::unix::fs::MetadataExt;
    let mtime_ns = meta.mtime().saturating_mul(1_000_000_000) + meta.mtime_nsec();
    let ctime_ns = meta.ctime().saturating_mul(1_000_000_000) + meta.ctime_nsec();
    (mtime_ns, meta.ino(), ctime_ns)
}

#[cfg(not(unix))]
fn stat_fields(_meta: &std::fs::Metadata) -> (i64, u64, i64) {
    (0, 0, 0)
}

/// Formats `(season, episode)` webhook pairs as sorted, deduplicated
/// `SxxExx` labels joined by `","`. Empty input (Radarr) returns `None`.
pub fn format_episode_label(episodes: &[(i64, i64)]) -> Option<String> {
    if episodes.is_empty() {
        return None;
    }
    let mut pairs: Vec<(i64, i64)> = episodes.to_vec();
    pairs.sort_unstable();
    pairs.dedup();
    Some(
        pairs
            .iter()
            .map(|(season, episode)| format!("S{season:02}E{episode:02}"))
            .collect::<Vec<_>>()
            .join(","),
    )
}

pub struct Engine {
    store: Arc<Store>,
    config: Arc<Config>,
    probe: Arc<ProbeService>,
    arr_clients: HashMap<String, Arc<dyn ArrClient>>,
    language_maps: HashMap<String, LanguageMap>,
    quality_profiles: HashMap<String, Vec<QualityProfile>>,
    custom_formats: HashMap<String, Vec<CustomFormat>>,
    health_registry: Option<Arc<HealthRegistry>>,
}

impl Engine {
    /// Attaches the shared instance health registry (T10 startup step 7;
    /// mirrors the Task 15 `with_hydra` pattern).
    pub fn with_health_registry(mut self, registry: Arc<HealthRegistry>) -> Self {
        self.health_registry = Some(registry);
        self
    }

    pub fn health_registry(&self) -> Option<&Arc<HealthRegistry>> {
        self.health_registry.as_ref()
    }

    /// Boots the engine and caches each instance's language map, quality
    /// profiles, and custom formats until restart (§7). Per-instance read
    /// failures log and leave that cache empty instead of failing startup.
    pub async fn new(
        store: Arc<Store>,
        config: Arc<Config>,
        probe: Arc<ProbeService>,
        arr_clients: HashMap<String, Arc<dyn ArrClient>>,
    ) -> Result<Self, EngineError> {
        let family = config.language.chinese_family;
        let mut language_maps = HashMap::new();
        let mut quality_profiles = HashMap::new();
        let mut custom_formats = HashMap::new();

        for instance in &config.instances {
            let Some(client) = arr_clients.get(&instance.name) else {
                tracing::warn!(
                    instance = %instance.name,
                    "no arr client configured; using empty derivation cache"
                );
                continue;
            };
            let languages = match client.languages().await {
                Ok(languages) => languages,
                Err(error) => {
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "failed to load language map; using empty cache"
                    );
                    Vec::new()
                }
            };
            let entries: Vec<(i64, String)> = languages
                .into_iter()
                .map(|language| (language.id, language.name))
                .collect();
            language_maps.insert(
                instance.name.clone(),
                language_map_from_entries(&entries, family),
            );

            let profiles = match client.quality_profiles().await {
                Ok(profiles) => profiles,
                Err(error) => {
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "failed to load quality profiles; using empty cache"
                    );
                    Vec::new()
                }
            };
            quality_profiles.insert(instance.name.clone(), profiles);

            let formats = match client.custom_formats().await {
                Ok(formats) => formats,
                Err(error) => {
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "failed to load custom formats; using empty cache"
                    );
                    Vec::new()
                }
            };
            custom_formats.insert(instance.name.clone(), formats);
        }

        Ok(Engine {
            store,
            config,
            probe,
            arr_clients,
            language_maps,
            quality_profiles,
            custom_formats,
            health_registry: None,
        })
    }

    async fn file_identity(&self, payload: &DownloadPayload) -> FileIdentity {
        let file_id = payload.file_id.unwrap_or(0);
        let arr_path = payload.path.as_deref().unwrap_or("");
        if let Some(mapped) = map_media_path(&self.config.path_map, arr_path) {
            if let Ok(meta) = tokio::fs::metadata(&mapped).await {
                if meta.is_file() {
                    let (mtime_ns, inode, ctime_ns) = stat_fields(&meta);
                    let size = meta.len() as i64;
                    let fingerprint = local_fingerprint(
                        &payload.instance,
                        payload.kind,
                        file_id,
                        arr_path,
                        size,
                        mtime_ns,
                        inode as i64,
                        ctime_ns,
                    );
                    return FileIdentity {
                        file_id: payload.file_id,
                        download_id: payload.download_id.clone(),
                        history_id: None,
                        path: payload.path.clone(),
                        size: Some(size),
                        mtime_ns: Some(mtime_ns),
                        inode: Some(inode as i64),
                        ctime_ns: Some(ctime_ns),
                        file_fingerprint: Some(fingerprint),
                    };
                }
            }
        }
        let fingerprint = arr_fingerprint(
            &payload.instance,
            payload.kind,
            file_id,
            arr_path,
            payload.size,
            payload.mtime,
        );
        FileIdentity {
            file_id: payload.file_id,
            download_id: payload.download_id.clone(),
            history_id: None,
            path: payload.path.clone(),
            size: payload.size,
            mtime_ns: payload.mtime,
            inode: None,
            ctime_ns: None,
            file_fingerprint: Some(fingerprint),
        }
    }

    /// Computes the current file identity for *arr-reported fields with
    /// the same local-stat rule as ingest (used by poller reconciliation).
    #[allow(clippy::too_many_arguments)]
    pub async fn file_identity_from_arr(
        &self,
        instance: &str,
        kind: InstanceKind,
        file_id: Option<i64>,
        path: Option<&str>,
        size: Option<i64>,
        mtime: Option<i64>,
        download_id: Option<String>,
        history_id: Option<i64>,
    ) -> FileIdentity {
        let payload = DownloadPayload {
            kind,
            instance: instance.to_string(),
            item_key: String::new(),
            media_id: 0,
            title: String::new(),
            episode_label: None,
            episode_ids: Vec::new(),
            download_id,
            file_id,
            path: path.map(str::to_string),
            size,
            mtime,
            languages: Vec::new(),
            media_info: None,
            quality_profile_id: None,
            original_language: None,
        };
        let mut identity = self.file_identity(&payload).await;
        identity.history_id = history_id;
        identity
    }

    fn item_seed(
        &self,
        payload: &DownloadPayload,
        identity: &FileIdentity,
        expected_json: String,
        check_mode: CheckMode,
    ) -> ItemSeed {
        ItemSeed {
            item_key: payload.item_key.clone(),
            instance: payload.instance.clone(),
            kind: payload.kind,
            media_id: payload.media_id,
            title: payload.title.clone(),
            episode_label: payload.episode_label.clone(),
            episode_ids_json: serde_json::to_string(&payload.episode_ids)
                .unwrap_or_else(|_| "[]".to_string()),
            file_id: identity.file_id,
            download_id: identity.download_id.clone(),
            history_id: identity.history_id,
            path: identity.path.clone(),
            size: identity.size,
            mtime_ns: identity.mtime_ns,
            inode: identity.inode,
            ctime_ns: identity.ctime_ns,
            file_fingerprint: identity.file_fingerprint.clone(),
            expected_json,
            check_mode,
            verdict: None,
            reason: None,
            evidence_source: None,
            corroboration_json: None,
            state: ItemState::Pending,
            next_action_at: None,
            annotation: None,
        }
    }

    pub async fn accept_download(
        &self,
        payload: &DownloadPayload,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let instance = self
            .config
            .instance_by_name(&payload.instance)
            .ok_or_else(|| EngineError::UnknownInstance(payload.instance.clone()))?;
        if !self.arr_clients.contains_key(&payload.instance) {
            return Err(EngineError::MissingArrClient(payload.instance.clone()));
        }
        let empty_map = LanguageMap::default();
        let language_map = self
            .language_maps
            .get(&payload.instance)
            .unwrap_or(&empty_map);
        let profiles = self
            .quality_profiles
            .get(&payload.instance)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let formats = self
            .custom_formats
            .get(&payload.instance)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let profile = payload
            .quality_profile_id
            .and_then(|id| profiles.iter().find(|profile| profile.id == id));
        let input = DerivationInput {
            kind: payload.kind,
            media_id: payload.media_id,
            tvdb_id: (payload.kind == InstanceKind::Sonarr).then_some(payload.media_id),
            tmdb_id: (payload.kind == InstanceKind::Radarr).then_some(payload.media_id),
            title: payload.title.clone(),
            original_language: payload.original_language.clone(),
        };
        let derivation = derive_languages(
            &input,
            profile,
            formats,
            language_map,
            &self.config,
            instance,
        );
        let expected_json = expected_to_json(derivation.expected.as_ref());
        let identity = self.file_identity(payload).await;
        let fingerprint = identity.file_fingerprint.clone().unwrap_or_default();
        let seed = self.item_seed(payload, &identity, expected_json, derivation.check_mode);

        let item = match self.store.get_item(&payload.item_key).await? {
            Some(existing) => {
                let same_fingerprint =
                    existing.file_fingerprint.as_deref() == Some(fingerprint.as_str());
                let new_download_id = payload
                    .download_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .is_some();
                let manual_revival = existing.state == ItemState::DoneManual
                    && new_download_id
                    && existing.download_id != payload.download_id;
                if same_fingerprint && !manual_revival {
                    if existing.state == ItemState::Pending {
                        self.store.upsert_item(&seed, now_ms).await?
                    } else {
                        return Ok(ProcessResult::default());
                    }
                } else {
                    if existing.state == ItemState::InProgress
                        && existing
                            .lease_expires_at
                            .is_some_and(|expires| expires >= now_ms)
                    {
                        return Ok(ProcessResult::default());
                    }
                    self.store.upsert_item(&seed, now_ms).await?;
                    let mut row = self
                        .store
                        .apply_new_file_identity(existing.pk, &identity, now_ms)
                        .await?;
                    row.verdict = None;
                    row.reason = None;
                    row.evidence_source = None;
                    row.corroboration_json = None;
                    row
                }
            }
            None => self.store.upsert_item(&seed, now_ms).await?,
        };

        let lease_owner = format!("engine:{}", std::process::id());
        let claimed = self
            .store
            .claim_item(
                &item.item_key,
                &lease_owner,
                now_ms,
                self.config.engine.lease_secs as i64,
            )
            .await?;
        if !claimed {
            return Ok(ProcessResult::default());
        }
        let item = self
            .store
            .get_item(&item.item_key)
            .await?
            .ok_or_else(|| EngineError::Invalid("item missing after claim".to_string()))?;
        self.process_claimed(item, payload.media_info.as_ref(), now_ms)
            .await
    }

    pub async fn process_item(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let existing = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        if is_terminal(existing.state) {
            return Ok(ProcessResult::default());
        }
        if existing.state == ItemState::WaitingAction
            && existing
                .next_action_at
                .is_none_or(|next_action_at| next_action_at > now_ms)
        {
            return Ok(ProcessResult::default());
        }
        let lease_owner = format!("engine:{}", std::process::id());
        let claimed = self
            .store
            .claim_item(
                item_key,
                &lease_owner,
                now_ms,
                self.config.engine.lease_secs as i64,
            )
            .await?;
        if !claimed {
            return Ok(ProcessResult::default());
        }
        let item = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::Invalid("item missing after claim".to_string()))?;
        self.process_claimed(item, None, now_ms).await
    }

    async fn process_claimed(
        &self,
        mut item: ItemRow,
        media_info: Option<&RawMediaInfo>,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let expected = expected_from_json(&item.expected_json)?;

        // Manual-import guard: no downloadId => SkippedManual, log-only.
        if item
            .download_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_none()
        {
            item.verdict = Some(Verdict::SkippedManual);
            item.reason = Some(ReasonCode::ManualImport);
            item.evidence_source = Some(EvidenceSource::None);
            item.corroboration_json = None;
            item.state = ItemState::DoneManual;
            item.next_action_at = None;
            clear_lease(&mut item);
            clear_resume(&mut item);
            self.record_check(&item, now_ms).await?;
            self.store.save_item(&item, now_ms).await?;
            tracing::info!(
                instance = %item.instance,
                item = %item.item_key,
                verdict = "SkippedManual",
                reason = "manual_import",
                evidence = "none",
                action = "skipped_manual",
                attempt = item.remediation_attempts,
                "manual import skipped"
            );
            return Ok(ProcessResult::default());
        }

        // Derivation rank 9: no expected language exits immediately.
        if expected.codes.is_empty() {
            item.verdict = Some(Verdict::Unknown);
            item.reason = Some(ReasonCode::NoExpectedLanguage);
            item.evidence_source = Some(EvidenceSource::None);
            item.corroboration_json = None;
            item.state = ItemState::DoneUnknown;
            item.next_action_at = None;
            clear_lease(&mut item);
            clear_resume(&mut item);
            self.record_check(&item, now_ms).await?;
            self.log_non_pass(&item, "unknown_final");
            let trigger = self
                .save_and_notify(
                    &mut item,
                    ItemNotifyEvent::UnknownFinal,
                    "DoneUnknown",
                    "no_expected_language",
                    now_ms,
                )
                .await?;
            return Ok(ProcessResult {
                notifications: trigger.into_iter().collect(),
            });
        }

        let path = item.path.clone().unwrap_or_default();
        let language_map = self.language_maps.get(&item.instance);
        let cache: Arc<dyn ProbeCache> = self.store.clone();
        let outcome = self
            .probe
            .inspect(
                Some(cache),
                &path,
                media_info,
                &expected,
                item.check_mode,
                language_map,
            )
            .await;

        item.verdict = Some(outcome.verdict);
        item.reason = Some(outcome.reason);
        item.evidence_source = Some(outcome.evidence_source);
        item.corroboration_json = outcome
            .corroboration
            .as_ref()
            .map(|corroboration| serde_json::to_string(corroboration).unwrap_or_default());
        self.record_check(&item, now_ms).await?;
        let reason_str = reason_code_text(outcome.reason);

        match outcome.verdict {
            Verdict::Pass => {
                item.state = ItemState::DonePass;
                item.next_action_at = None;
                clear_lease(&mut item);
                clear_resume(&mut item);
                self.store.save_item(&item, now_ms).await?;
                tracing::debug!(
                    instance = %item.instance,
                    item = %item.item_key,
                    verdict = "Pass",
                    reason = %reason_str,
                    evidence = %evidence_text(outcome.evidence_source),
                    action = "pass",
                    attempt = item.remediation_attempts,
                    "verdict pass"
                );
                Ok(ProcessResult::default())
            }
            Verdict::Fail => {
                if self.config.engine.mode == EngineMode::DryRun {
                    item.state = ItemState::WouldRemediate;
                    item.next_action_at = None;
                    clear_lease(&mut item);
                    clear_resume(&mut item);
                    self.log_non_pass(&item, "would_remediate");
                    self.record_dry_run_intents(&item, now_ms).await?;
                    let trigger = self
                        .save_and_notify(
                            &mut item,
                            ItemNotifyEvent::WouldRemediate,
                            "WouldRemediate",
                            &reason_str,
                            now_ms,
                        )
                        .await?;
                    Ok(ProcessResult {
                        notifications: trigger.into_iter().collect(),
                    })
                } else {
                    item.state = ItemState::WaitingAction;
                    item.next_action_at = None;
                    clear_lease(&mut item);
                    clear_resume(&mut item);
                    self.log_non_pass(&item, "fail");
                    let trigger = self
                        .save_and_notify(
                            &mut item,
                            ItemNotifyEvent::Fail,
                            "Fail",
                            &reason_str,
                            now_ms,
                        )
                        .await?;
                    Ok(ProcessResult {
                        notifications: trigger.into_iter().collect(),
                    })
                }
            }
            Verdict::Unknown => {
                if probe_retry_reason(outcome.reason) {
                    item.probe_retries = item.probe_retries.saturating_add(1);
                    if item.probe_retries >= self.config.engine.unknown_retries {
                        item.state = ItemState::DoneUnknown;
                        item.next_action_at = None;
                        clear_lease(&mut item);
                        clear_resume(&mut item);
                        self.log_non_pass(&item, "unknown_final");
                        let trigger = self
                            .save_and_notify(
                                &mut item,
                                ItemNotifyEvent::UnknownFinal,
                                "DoneUnknown",
                                "probe_retry_exhausted",
                                now_ms,
                            )
                            .await?;
                        Ok(ProcessResult {
                            notifications: trigger.into_iter().collect(),
                        })
                    } else {
                        item.state = ItemState::WaitingAction;
                        item.next_action_at = Some(now_ms.saturating_add(
                            (self.config.engine.probe_retry_delay_secs as i64).saturating_mul(1000),
                        ));
                        clear_lease(&mut item);
                        self.store.save_item(&item, now_ms).await?;
                        tracing::info!(
                            instance = %item.instance,
                            item = %item.item_key,
                            verdict = "Unknown",
                            reason = %reason_str,
                            evidence = %evidence_text(outcome.evidence_source),
                            action = "probe_retry",
                            attempt = item.remediation_attempts,
                            "probe retry scheduled"
                        );
                        Ok(ProcessResult::default())
                    }
                } else {
                    item.state = ItemState::DoneUnknown;
                    item.next_action_at = None;
                    clear_lease(&mut item);
                    clear_resume(&mut item);
                    self.log_non_pass(&item, "unknown_final");
                    let trigger = self
                        .save_and_notify(
                            &mut item,
                            ItemNotifyEvent::UnknownFinal,
                            "DoneUnknown",
                            &reason_str,
                            now_ms,
                        )
                        .await?;
                    Ok(ProcessResult {
                        notifications: trigger.into_iter().collect(),
                    })
                }
            }
            Verdict::SkippedManual => {
                item.state = ItemState::DoneManual;
                item.next_action_at = None;
                clear_lease(&mut item);
                clear_resume(&mut item);
                self.store.save_item(&item, now_ms).await?;
                Ok(ProcessResult::default())
            }
        }
    }

    async fn record_check(&self, item: &ItemRow, now_ms: i64) -> Result<(), EngineError> {
        if let Some(fingerprint) = &item.file_fingerprint {
            let check = FileCheckRow {
                file_fingerprint: fingerprint.clone(),
                item_pk: item.pk,
                verdict: item.verdict,
                reason: item.reason,
                evidence_source: item.evidence_source,
                corroboration_json: item.corroboration_json.clone(),
                at: now_ms,
            };
            self.store.record_file_check(&check).await?;
        }
        Ok(())
    }

    fn log_non_pass(&self, item: &ItemRow, action: &str) {
        let reason = item.reason.map(reason_code_text).unwrap_or_default();
        let evidence = item.evidence_source.map(evidence_text).unwrap_or_default();
        let verdict = item
            .verdict
            .and_then(|verdict| serde_json::to_value(verdict).ok())
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default();
        tracing::info!(
            instance = %item.instance,
            item = %item.item_key,
            verdict = %verdict,
            reason = %reason,
            evidence = %evidence,
            action = %action,
            attempt = item.remediation_attempts,
            "verdict"
        );
    }

    async fn record_dry_run_intents(&self, item: &ItemRow, now_ms: i64) -> Result<(), EngineError> {
        let attempt_no = item.remediation_attempts;
        let reason = item.reason.map(reason_code_text).unwrap_or_default();
        let evidence = item.evidence_source.map(evidence_text).unwrap_or_default();

        let mut steps: Vec<(&'static str, String)> = Vec::new();
        if self.config.remediation.mark_failed {
            let detail = serde_json::json!({
                "would_mark_failed": true,
                "history_id": item.history_id,
                "download_id": item.download_id,
            })
            .to_string();
            steps.push(("mark_failed", detail));
        }
        if self.config.remediation.delete_wrong_file {
            let detail = serde_json::json!({
                "would_delete_file": true,
                "kind": kind_text(item.kind),
                "file_id": item.file_id,
            })
            .to_string();
            steps.push(("delete_file", detail));
        }
        if self.config.remediation.arr_search {
            let detail = match item.kind {
                InstanceKind::Sonarr => {
                    let episode_ids: Vec<i64> =
                        serde_json::from_str(&item.episode_ids_json).unwrap_or_default();
                    serde_json::json!({
                        "would_search": true,
                        "kind": "sonarr",
                        "episode_ids": episode_ids,
                    })
                }
                InstanceKind::Radarr => serde_json::json!({
                    "would_search": true,
                    "kind": "radarr",
                    "movie_ids": [item.media_id],
                }),
            }
            .to_string();
            steps.push(("arr_search", detail));
        }
        if self.config.hydra.is_some() && self.config.remediation.hydra_fallback {
            steps.push((
                "hydra_push",
                r#"{"would_search_hydra":true,"dry_run":true}"#.to_string(),
            ));
        }

        for (step, detail_json) in steps {
            self.store
                .insert_action(&NewAction {
                    item_pk: item.pk,
                    attempt_no,
                    step: step.to_string(),
                    outcome: ActionOutcome::Intent,
                    detail_json,
                    at: now_ms,
                })
                .await?;
            tracing::info!(
                instance = %item.instance,
                item = %item.item_key,
                verdict = "Fail",
                reason = %reason,
                evidence = %evidence,
                action = %step,
                attempt = attempt_no,
                "dry-run would-be action"
            );
        }
        Ok(())
    }

    async fn enforce_action_names(&self, item_pk: i64) -> Result<Vec<String>, EngineError> {
        let rows = self.store.list_actions(item_pk).await?;
        let mut names = Vec::new();
        for row in rows {
            if row.outcome == ActionOutcome::Intent {
                continue;
            }
            if !names.contains(&row.step) {
                names.push(row.step);
            }
        }
        Ok(names)
    }

    async fn save_and_notify(
        &self,
        item: &mut ItemRow,
        event: ItemNotifyEvent,
        state: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<Option<NotifyTrigger>, EngineError> {
        let dedup = NotifyDedup {
            item_key: item.item_key.clone(),
            state: state.to_string(),
            reason: reason.to_string(),
        };
        let inserted = self
            .store
            .save_item_and_notify(item, Some(&dedup), now_ms)
            .await?;
        if !inserted {
            return Ok(None);
        }
        let actions = self.enforce_action_names(item.pk).await?;
        Ok(Some(NotifyTrigger {
            event,
            item_key: item.item_key.clone(),
            state: state.to_string(),
            reason: reason.to_string(),
            actions,
        }))
    }
}
