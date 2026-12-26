//! Expected-language derivation (§7 total order, §7.1 Radarr profile,
//! §7.2 Sonarr custom formats) and check-mode resolution. Verdict
//! evaluation itself stays in `evidence::evaluate_verdict`, called with
//! `config.language.chinese_family` at every verdict call site.

use crate::arr::client::redact_download_url_text;
use crate::arr::{
    ArrClient, ArrError, ArrErrorKind, CustomFormat, DeleteOutcome, Episode, HistoryQuery,
    HistoryRecord, LanguageRef, QualityProfile, QueueItem, SearchCommand,
};
use crate::config::{
    map_media_path, Config, DerivationStrategy, EngineMode, InstanceConfig, InstanceKind,
    InstanceOverrides, OverridesConfig,
};
use crate::evidence::{
    CheckMode, EvidenceSource, ExpectedLanguages, RawMediaInfo, ReasonCode, Verdict,
};
use crate::health::HealthRegistry;
use crate::hydra::{
    release_push_for, select_candidate, ExcludedCandidates, HydraClient, HydraEndpoint, HydraError,
    HydraQuery, HYDRA_HTTP_TIMEOUT,
};
use crate::instances::InstanceManager;
use crate::lang::{
    language_map_from_entries, language_matches, normalise_language, ChineseFamily, LangCode,
    LanguageMap, MatchClass,
};
use crate::library::{LibraryQueueOutcome, LIBRARY_SCAN_ANNOTATION};
use crate::live::{LiveInstanceOverrides, LiveOverrides, LiveState};
use crate::probe::{title_language_tokens, ProbeCache, ProbeService};
use crate::redact::{redact, RedactSet};
use crate::store::{
    arr_fingerprint, local_fingerprint, ActionOutcome, ActionRow, FileCheckRow, FileIdentity,
    ItemRow, ItemSeed, ItemState, NewAction, NotifyDedup, RecheckNextStep, RemediationStep, Store,
    StoreError,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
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

fn live_instance_id_map(
    overrides: &LiveInstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_ids,
        InstanceKind::Radarr => &overrides.radarr_ids,
    }
}

fn live_instance_title_map(
    overrides: &LiveInstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_titles,
        InstanceKind::Radarr => &overrides.radarr_titles,
    }
}

fn live_global_id_map(
    overrides: &LiveOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_ids,
        InstanceKind::Radarr => &overrides.radarr_ids,
    }
}

fn live_global_title_map(
    overrides: &LiveOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, Vec<LangCode>> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_titles,
        InstanceKind::Radarr => &overrides.radarr_titles,
    }
}

fn live_instance_check_mode_ids(
    overrides: &LiveInstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, CheckMode> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_check_mode_ids,
        InstanceKind::Radarr => &overrides.radarr_check_mode_ids,
    }
}

fn live_instance_check_mode_titles(
    overrides: &LiveInstanceOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, CheckMode> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_check_mode_titles,
        InstanceKind::Radarr => &overrides.radarr_check_mode_titles,
    }
}

fn live_global_check_mode_ids(
    overrides: &LiveOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, CheckMode> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_check_mode_ids,
        InstanceKind::Radarr => &overrides.radarr_check_mode_ids,
    }
}

fn live_global_check_mode_titles(
    overrides: &LiveOverrides,
    kind: InstanceKind,
) -> &BTreeMap<String, CheckMode> {
    match kind {
        InstanceKind::Sonarr => &overrides.sonarr_check_mode_titles,
        InstanceKind::Radarr => &overrides.radarr_check_mode_titles,
    }
}

/// Resolves check mode consulting live overrides before config at each
/// rank (§6/§7). Live maps are kind-specific.
pub fn resolve_check_mode_with_live(
    input: &DerivationInput,
    config: &Config,
    instance: &InstanceConfig,
    live: &LiveOverrides,
) -> CheckMode {
    let id = item_id(input);
    let live_instance = live.instance.get(&instance.name);
    let config_instance = config.overrides.instance.get(&instance.name);

    // Rank 1: instance ID (live then config). Rank 2: global ID.
    if let Some(id) = &id {
        if let Some(overrides) = live_instance {
            if let Some(mode) = live_instance_check_mode_ids(overrides, input.kind).get(id) {
                return *mode;
            }
        }
        if let Some(overrides) = config_instance {
            if let Some(mode) = overrides.check_mode_ids.get(id) {
                return *mode;
            }
        }
        if let Some(mode) = live_global_check_mode_ids(live, input.kind).get(id) {
            return *mode;
        }
        if let Some(mode) = config.overrides.check_mode_ids.get(id) {
            return *mode;
        }
    }
    // Rank 3: instance title (live then config). Rank 4: global title.
    if let Some(overrides) = live_instance {
        if let Some(mode) = lookup_check_mode_title(
            live_instance_check_mode_titles(overrides, input.kind),
            &input.title,
        ) {
            return mode;
        }
    }
    if let Some(overrides) = config_instance {
        if let Some(mode) = lookup_check_mode_title(&overrides.check_mode_titles, &input.title) {
            return mode;
        }
    }
    if let Some(mode) = lookup_check_mode_title(
        live_global_check_mode_titles(live, input.kind),
        &input.title,
    ) {
        return mode;
    }
    if let Some(mode) = lookup_check_mode_title(&config.overrides.check_mode_titles, &input.title) {
        return mode;
    }
    if let Some(mode) = instance.check_mode {
        return mode;
    }
    config.engine.check_mode
}

pub fn resolve_check_mode(
    input: &DerivationInput,
    config: &Config,
    instance: &InstanceConfig,
) -> CheckMode {
    resolve_check_mode_with_live(input, config, instance, &LiveOverrides::default())
}

/// Computes `E` and `check_mode` for one item (§7 total order), with live
/// overrides consulted before config at each rank. Stops at the first rank
/// returning a non-empty, normalisable value.
pub fn derive_languages_with_live(
    input: &DerivationInput,
    profile: Option<&QualityProfile>,
    custom_formats: &[CustomFormat],
    language_map: &LanguageMap,
    config: &Config,
    instance: &InstanceConfig,
    live: &LiveOverrides,
) -> DerivationResult {
    // `profile_or_config` is the only v1 derivation strategy (§7, A1);
    // the enum has no other variant, so unknown values cannot reach here.
    let DerivationStrategy::ProfileOrConfig = config.language.derivation_strategy;
    let family = config.language.chinese_family;
    let check_mode = resolve_check_mode_with_live(input, config, instance, live);
    let instance_overrides = config.overrides.instance.get(&instance.name);
    let live_instance = live.instance.get(&instance.name);
    let id = item_id(input);

    // Rank 1: instance ID (live then config). Rank 2: global ID.
    for candidate in [
        live_instance.and_then(|overrides| {
            id.as_ref()
                .and_then(|id| live_instance_id_map(overrides, input.kind).get(id))
        }),
        instance_overrides.and_then(|overrides| {
            id.as_ref()
                .and_then(|id| instance_id_map(overrides, input.kind).get(id))
        }),
        id.as_ref()
            .and_then(|id| live_global_id_map(live, input.kind).get(id)),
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
    // Rank 3: instance title (live then config). Rank 4: global title.
    for candidate in [
        live_instance.and_then(|overrides| {
            lookup_title(live_instance_title_map(overrides, input.kind), &input.title)
        }),
        instance_overrides.and_then(|overrides| {
            lookup_title(instance_title_map(overrides, input.kind), &input.title)
        }),
        lookup_title(live_global_title_map(live, input.kind), &input.title),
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

/// Compatibility wrapper: derives with no live overrides.
pub fn derive_languages(
    input: &DerivationInput,
    profile: Option<&QualityProfile>,
    custom_formats: &[CustomFormat],
    language_map: &LanguageMap,
    config: &Config,
    instance: &InstanceConfig,
) -> DerivationResult {
    derive_languages_with_live(
        input,
        profile,
        custom_formats,
        language_map,
        config,
        instance,
        &LiveOverrides::default(),
    )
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
    #[error("conflict: {0}")]
    Conflict(String),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiDeleteResult {
    pub outcome: String,
    pub message: String,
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
        if guard.iter().any(|code| {
            expected.codes.iter().any(|expected_code| {
                language_matches(expected_code, Some(code), family) == MatchClass::Match
            })
        }) {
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

fn lang_codes_to_json(codes: &[LangCode]) -> String {
    serde_json::to_string(codes).unwrap_or_else(|_| "[]".to_string())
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

const QUEUE_GUARD_MAX_STOPS: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepResult {
    Continue,
    EndRound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuardCheckpoint {
    /// (a) round start, before the `remediation_attempts` increment (§9.4).
    RoundStart,
    /// (b) before a Hydra push (§9.4).
    BeforeHydraPush,
    /// (c) at every `final_recheck` wait/recheck (§9.4, §9.5.1).
    Recheck,
}

impl GuardCheckpoint {
    fn as_str(self) -> &'static str {
        match self {
            GuardCheckpoint::RoundStart => "a",
            GuardCheckpoint::BeforeHydraPush => "b",
            GuardCheckpoint::Recheck => "c",
        }
    }
}

struct GuardDecision {
    stopped: bool,
    notifications: Vec<NotifyTrigger>,
}

enum CurrentFile {
    /// No change of file identity relative to the stored row.
    Same,
    /// A new file identity for this logical item.
    Changed(FileIdentity),
    /// Expected absence (e.g. 404 after delete), never `DoneGone`.
    ExpectedAbsence,
    /// Stored-file 404 on a row satisfying `is_done_gone_eligible`.
    DoneGone,
    /// Typed non-404 lookup failure (401/403/5xx/network): the file
    /// identity is unverified, so the item holds without step advance.
    LookupFailed,
}

fn is_rejected_arr_error(error: &ArrError) -> bool {
    matches!(error.kind, ArrErrorKind::Rejected | ArrErrorKind::NotFound)
}

fn is_push_rejected(error: &ArrError) -> bool {
    matches!(error.kind, ArrErrorKind::Rejected | ArrErrorKind::NotFound)
        || error
            .status
            .is_some_and(|status| (400..500).contains(&status))
}

fn history_record_ms(date: &str) -> Option<i64> {
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(date) {
        return Some(parsed.timestamp_millis());
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc2822(date) {
        return Some(parsed.timestamp_millis());
    }
    None
}

fn compare_history(a: &HistoryRecord, b: &HistoryRecord) -> std::cmp::Ordering {
    (history_record_ms(&a.date), a.date.as_str(), a.id).cmp(&(
        history_record_ms(&b.date),
        b.date.as_str(),
        b.id,
    ))
}

fn latest_download_record(records: Vec<HistoryRecord>, download_id: &str) -> Option<HistoryRecord> {
    records
        .into_iter()
        .filter(|record| record.event_type.eq_ignore_ascii_case("download"))
        .filter(|record| record.download_id.as_deref() == Some(download_id))
        .max_by(compare_history)
}

fn history_grab_after(records: Vec<HistoryRecord>, started_ms: i64) -> Option<String> {
    records
        .into_iter()
        .find(|record| {
            record.event_type.eq_ignore_ascii_case("grab")
                && history_record_ms(&record.date).is_some_and(|ms| ms >= started_ms)
        })
        .map(|record| {
            record
                .download_id
                .unwrap_or_else(|| "history_grab".to_string())
        })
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

enum HydraSource {
    Sonarr {
        title: String,
        tvdb_id: Option<i64>,
        episodes: Vec<(u32, u32)>,
    },
    Radarr {
        title: String,
        year: Option<u32>,
        tmdb_id: Option<i64>,
        imdb_id: Option<String>,
    },
}

fn strip_imdb_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed
        .strip_prefix("tt")
        .or_else(|| trimmed.strip_prefix("TT"))
        .unwrap_or(trimmed)
        .trim();
    (!digits.is_empty()).then(|| digits.to_string())
}

fn normalize_title_key(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn build_excluded_candidates(actions: &[ActionRow]) -> ExcludedCandidates {
    let mut excluded = ExcludedCandidates::default();
    for action in actions {
        if action.step != "hydra_push" {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&action.detail_json) else {
            continue;
        };
        let marker = value.get("marker").and_then(serde_json::Value::as_str);
        if action.outcome != ActionOutcome::Rejected && marker != Some("hydra_candidate_rejected") {
            continue;
        }
        let guid = value
            .get("guid")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|guid| !guid.is_empty());
        if let Some(guid) = guid {
            excluded.guids.insert(guid.to_string());
            continue;
        }
        let title = value
            .get("title")
            .or_else(|| value.get("release_title"))
            .or_else(|| value.get("candidate_title"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty());
        if let Some(title) = title {
            excluded
                .normalized_titles
                .insert(normalize_title_key(title));
        }
    }
    excluded
}

fn is_absolute_http_url(raw: &str) -> bool {
    reqwest::Url::parse(raw.trim())
        .ok()
        .is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

#[derive(Default)]
struct InstanceCaches {
    language_maps: HashMap<String, LanguageMap>,
    quality_profiles: HashMap<String, Vec<QualityProfile>>,
    custom_formats: HashMap<String, Vec<CustomFormat>>,
    /// Instances whose languages, profiles, and formats all loaded OK.
    complete: HashSet<String>,
}

pub struct Engine {
    store: Arc<Store>,
    config: Arc<Config>,
    probe: Arc<ProbeService>,
    instances: Arc<InstanceManager>,
    caches: Arc<Mutex<InstanceCaches>>,
    health_registry: Option<Arc<HealthRegistry>>,
    hydra: Option<Arc<HydraClient>>,
    redactor: Arc<RedactSet>,
    live: Arc<RwLock<LiveState>>,
}

impl Engine {
    /// Attaches the shared live state used by the GUI and engine (§6).
    pub fn with_live_state(mut self, live: Arc<RwLock<LiveState>>) -> Self {
        self.live = live;
        self
    }

    /// Returns the shared live state handle.
    pub fn live_state(&self) -> Arc<RwLock<LiveState>> {
        self.live.clone()
    }

    /// Effective config snapshot overlaid with stored runtime settings and
    /// the live GUI mode override.
    pub fn effective_config(&self) -> Config {
        let live = self.read_live_state();
        live.effective_config(&self.config)
    }

    /// Live `engine_mode` if set, else effective `config.engine.mode`.
    pub fn effective_mode(&self) -> EngineMode {
        self.effective_config().engine.mode
    }

    fn read_live_state(&self) -> LiveState {
        self.live
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn resolve_hydra_client(
        &self,
        live: &LiveState,
        effective: &Config,
    ) -> (Option<crate::config::HydraConfig>, Option<Arc<HydraClient>>) {
        let Some(hydra_cfg) = effective.hydra.clone() else {
            return (None, None);
        };
        if live.settings.is_some() {
            let api_key = live
                .settings
                .as_ref()
                .and_then(|settings| settings.hydra.as_ref())
                .map(|hydra| hydra.api_key.clone())
                .unwrap_or_default();
            if api_key.is_empty() {
                return (Some(hydra_cfg), None);
            }
            let client = HydraClient::new(
                &hydra_cfg,
                api_key,
                effective.language.chinese_family,
                HYDRA_HTTP_TIMEOUT,
            )
            .with_redactor(self.redactor.clone());
            (Some(hydra_cfg), Some(Arc::new(client)))
        } else {
            (Some(hydra_cfg), self.hydra.clone())
        }
    }

    /// Static boot-configured Hydra API key, if a client was attached.
    pub fn static_hydra_api_key(&self) -> Option<String> {
        self.hydra.as_ref().and_then(|hydra| {
            let key = hydra.api_key();
            (!key.is_empty()).then(|| key.to_string())
        })
    }

    /// Attaches the shared instance health registry (T10 startup step 7;
    /// mirrors the Task 15 `with_hydra` pattern).
    pub fn with_health_registry(mut self, registry: Arc<HealthRegistry>) -> Self {
        self.health_registry = Some(registry);
        self
    }

    /// Attaches the shared redaction set for stored action details and
    /// structured logs (§14, AG4).
    pub fn with_redactor(mut self, set: Arc<RedactSet>) -> Self {
        self.redactor = set;
        self
    }

    /// Replaces the runtime instance manager owned by the engine (§5).
    pub fn with_instance_manager(mut self, manager: Arc<InstanceManager>) -> Self {
        self.instances = manager;
        self
    }

    /// Returns the shared runtime instance manager handle (§5).
    pub fn instance_manager(&self) -> Arc<InstanceManager> {
        self.instances.clone()
    }

    pub fn health_registry(&self) -> Option<&Arc<HealthRegistry>> {
        self.health_registry.as_ref()
    }

    /// Attaches the Hydra client when `[hydra]` is configured (§10.3).
    pub fn with_hydra(mut self, hydra: Option<Arc<HydraClient>>) -> Self {
        self.hydra = hydra;
        self
    }

    /// True iff `with_hydra(Some(_))` was applied.
    pub fn has_hydra(&self) -> bool {
        self.hydra.is_some()
    }

    /// Boots the engine and caches each instance's language map, quality
    /// profiles, and custom formats until restart (§7). Per-instance read
    /// failures log and leave that cache incomplete instead of failing
    /// startup; incomplete caches derive no expected language (AG1).
    pub async fn new(
        store: Arc<Store>,
        config: Arc<Config>,
        probe: Arc<ProbeService>,
        arr_clients: HashMap<String, Arc<dyn ArrClient>>,
    ) -> Result<Self, EngineError> {
        let instances = InstanceManager::new(
            Arc::new(HealthRegistry::new(&[])),
            Arc::new(RedactSet::empty()),
        );
        for instance in &config.instances {
            if let Some(client) = arr_clients.get(&instance.name).cloned() {
                instances.insert_existing_client(instance.clone(), client);
            } else {
                tracing::warn!(
                    instance = %instance.name,
                    "no arr client configured; using empty derivation cache"
                );
            }
        }

        let family = config.language.chinese_family;
        let mut caches = InstanceCaches::default();

        for instance in instances.configs() {
            let Some(client) = instances.client(&instance.name) else {
                tracing::warn!(
                    instance = %instance.name,
                    "no arr client configured; using empty derivation cache"
                );
                continue;
            };
            let mut complete = true;
            let languages = match client.languages().await {
                Ok(languages) => languages,
                Err(error) => {
                    complete = false;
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
            caches.language_maps.insert(
                instance.name.clone(),
                language_map_from_entries(&entries, family),
            );

            let profiles = match client.quality_profiles().await {
                Ok(profiles) => profiles,
                Err(error) => {
                    complete = false;
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "failed to load quality profiles; using empty cache"
                    );
                    Vec::new()
                }
            };
            caches
                .quality_profiles
                .insert(instance.name.clone(), profiles);

            let formats = match client.custom_formats().await {
                Ok(formats) => formats,
                Err(error) => {
                    complete = false;
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "failed to load custom formats; using empty cache"
                    );
                    Vec::new()
                }
            };
            caches.custom_formats.insert(instance.name.clone(), formats);
            if complete {
                caches.complete.insert(instance.name.clone());
            }
        }

        let engine = Engine {
            store,
            config,
            probe,
            instances,
            caches: Arc::new(Mutex::new(caches)),
            health_registry: None,
            hydra: None,
            redactor: Arc::new(RedactSet::empty()),
            live: Arc::new(RwLock::new(LiveState::default())),
        };
        // Boot load succeeded for an instance: revive terminal Unknowns a
        // previous run stamped cache_incomplete while its cache was down.
        let now_ms = chrono::Utc::now().timestamp_millis();
        for instance in engine.instances.configs() {
            if engine.cache_complete(&instance.name) {
                if let Err(error) = engine
                    .revive_cache_incomplete_unknowns(&instance.name, now_ms)
                    .await
                {
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "boot cache revival failed"
                    );
                }
            }
        }
        Ok(engine)
    }

    /// True iff languages, profiles, and formats all loaded OK for the
    /// instance at boot or at the last [`Self::refresh_instance_cache`].
    pub fn cache_complete(&self, instance: &str) -> bool {
        self.caches.lock().unwrap().complete.contains(instance)
    }

    fn cached_language_map(&self, instance: &str) -> Option<LanguageMap> {
        self.caches
            .lock()
            .unwrap()
            .language_maps
            .get(instance)
            .cloned()
    }

    /// Reloads languages, profiles, and formats for one instance.
    /// Returns completeness after the refresh; any failure leaves the
    /// instance incomplete so derivation yields no expected language.
    /// On an incomplete→complete transition, cache-caused terminal
    /// Unknown items for the instance are revived (see
    /// [`Self::revive_cache_incomplete_unknowns`]).
    pub async fn refresh_instance_cache(&self, instance: &str) -> bool {
        let now_ms = chrono::Utc::now().timestamp_millis();
        self.refresh_instance_cache_at(instance, now_ms).await
    }

    fn apply_refresh_results(
        &self,
        instance: &str,
        languages: Result<Vec<crate::arr::ArrLanguage>, ArrError>,
        profiles: Result<Vec<QualityProfile>, ArrError>,
        formats: Result<Vec<CustomFormat>, ArrError>,
    ) -> bool {
        let family = self.effective_config().language.chinese_family;
        let mut complete = true;
        let mut guard = self.caches.lock().unwrap();
        match languages {
            Ok(languages) => {
                let entries: Vec<(i64, String)> = languages
                    .into_iter()
                    .map(|language| (language.id, language.name))
                    .collect();
                guard.language_maps.insert(
                    instance.to_string(),
                    language_map_from_entries(&entries, family),
                );
            }
            Err(error) => {
                complete = false;
                tracing::warn!(instance = %instance, error = %error, "cache refresh: languages failed");
            }
        }
        match profiles {
            Ok(profiles) => {
                guard
                    .quality_profiles
                    .insert(instance.to_string(), profiles);
            }
            Err(error) => {
                complete = false;
                tracing::warn!(instance = %instance, error = %error, "cache refresh: profiles failed");
            }
        }
        match formats {
            Ok(formats) => {
                guard.custom_formats.insert(instance.to_string(), formats);
            }
            Err(error) => {
                complete = false;
                tracing::warn!(instance = %instance, error = %error, "cache refresh: formats failed");
            }
        }
        if complete {
            guard.complete.insert(instance.to_string());
        } else {
            guard.complete.remove(instance);
        }
        complete
    }

    pub async fn refresh_instance_cache_at(&self, instance: &str, now_ms: i64) -> bool {
        let was_complete = self.cache_complete(instance);
        let Some(client) = self.instances.client(instance) else {
            self.caches.lock().unwrap().complete.remove(instance);
            return false;
        };
        let languages = client.languages().await;
        let profiles = client.quality_profiles().await;
        let formats = client.custom_formats().await;
        let complete = self.apply_refresh_results(instance, languages, profiles, formats);
        if complete && !was_complete {
            if let Err(error) = self
                .revive_cache_incomplete_unknowns(instance, now_ms)
                .await
            {
                tracing::warn!(instance = %instance, error = %error, "cache revival failed");
            }
        }
        complete
    }

    /// Drops all cached derivation metadata for one instance.
    pub fn forget_instance_cache(&self, name: &str) {
        let mut guard = self.caches.lock().unwrap();
        guard.language_maps.remove(name);
        guard.quality_profiles.remove(name);
        guard.custom_formats.remove(name);
        guard.complete.remove(name);
    }

    /// Clears one instance's cache entry and reloads languages, profiles,
    /// and custom formats through the runtime manager client. The instance
    /// is marked complete only when all three loads succeed.
    pub async fn reload_instance_cache(&self, name: &str, now_ms: i64) {
        let was_complete = self.cache_complete(name);
        self.forget_instance_cache(name);
        let Some(client) = self.instances.client(name) else {
            tracing::warn!(instance = %name, "cache reload: no arr client configured");
            return;
        };
        let languages = client.languages().await;
        let profiles = client.quality_profiles().await;
        let formats = client.custom_formats().await;
        let complete = self.apply_refresh_results(name, languages, profiles, formats);
        if complete && !was_complete {
            if let Err(error) = self.revive_cache_incomplete_unknowns(name, now_ms).await {
                tracing::warn!(instance = %name, error = %error, "cache revival failed");
            }
        }
    }

    /// Revives terminal cache-caused Unknowns for one instance. Each
    /// candidate is re-derived with its REAL quality profile (fetched
    /// from *arr, resolved against the cached profile list) before it
    /// flips to Pending; a fetch/resolution failure leaves the row
    /// terminal Unknown with `cache_incomplete=1` and mutates nothing.
    pub async fn revive_cache_incomplete_unknowns(
        &self,
        instance: &str,
        now_ms: i64,
    ) -> Result<usize, EngineError> {
        let keys = self
            .store
            .list_cache_incomplete_unknown_keys(instance)
            .await?;
        let mut revived = 0usize;
        for key in &keys {
            let Some(mut row) = self.store.get_item(key).await? else {
                continue;
            };
            match self.rederive_for_item(&row).await {
                Ok(derivation) => {
                    row.expected_json = expected_to_json(derivation.expected.as_ref());
                    row.check_mode = derivation.check_mode;
                    row.cache_incomplete = false;
                    row.state = ItemState::Pending;
                    row.probe_retries = 0;
                    row.next_action_at = Some(now_ms);
                    clear_resume(&mut row);
                    clear_lease(&mut row);
                    self.store.save_item(&row, now_ms).await?;
                    revived += 1;
                }
                Err(error) => {
                    tracing::warn!(
                        instance = %instance,
                        item = %key,
                        error = %error,
                        "cache revival deferred: re-derivation incomplete"
                    );
                }
            }
        }
        Ok(revived)
    }

    /// Re-derives expected languages for a stored item using its real
    /// derivation identity: series/movie fetched from *arr for the
    /// item's media id (quality profile id + original language), the
    /// profile resolved from the cached profile list, custom formats
    /// from cache (Sonarr). Any fetch failure, incomplete cache, or
    /// unresolved profile id is an error — never a profile-less guess.
    async fn rederive_for_item(&self, item: &ItemRow) -> Result<DerivationResult, EngineError> {
        let instance = self
            .instance_config(&item.instance)
            .ok_or_else(|| EngineError::UnknownInstance(item.instance.clone()))?;
        if !self.cache_complete(&item.instance) {
            return Err(EngineError::Invalid(format!(
                "cache incomplete for instance {:?}",
                item.instance
            )));
        }
        let client = self.arr_client(&item.instance)?;
        let (profile_id, original_language) = match item.kind {
            InstanceKind::Sonarr => {
                let series = client.series(item.media_id).await.map_err(|error| {
                    EngineError::Invalid(format!("series fetch failed: {error}"))
                })?;
                (series.quality_profile_id, series.original_language)
            }
            InstanceKind::Radarr => {
                let movie = client.movie(item.media_id).await.map_err(|error| {
                    EngineError::Invalid(format!("movie fetch failed: {error}"))
                })?;
                (movie.quality_profile_id, movie.original_language)
            }
        };
        let (language_map, profiles, formats) = {
            let guard = self.caches.lock().unwrap();
            (
                guard
                    .language_maps
                    .get(&item.instance)
                    .cloned()
                    .unwrap_or_default(),
                guard
                    .quality_profiles
                    .get(&item.instance)
                    .cloned()
                    .unwrap_or_default(),
                guard
                    .custom_formats
                    .get(&item.instance)
                    .cloned()
                    .unwrap_or_default(),
            )
        };
        let profile = match profile_id {
            None => None,
            Some(id) => Some(
                profiles
                    .iter()
                    .find(|profile| profile.id == id)
                    .ok_or_else(|| {
                        EngineError::Invalid(format!(
                            "quality profile {id} unresolved in cache for instance {:?}",
                            item.instance
                        ))
                    })?
                    .clone(),
            ),
        };
        let input = DerivationInput {
            kind: item.kind,
            media_id: item.media_id,
            tvdb_id: (item.kind == InstanceKind::Sonarr).then_some(item.media_id),
            tmdb_id: (item.kind == InstanceKind::Radarr).then_some(item.media_id),
            title: item.title.clone(),
            original_language,
        };
        let live = self.read_live_state();
        let config = live.effective_config(&self.config);
        Ok(derive_languages_with_live(
            &input,
            profile.as_ref(),
            &formats,
            &language_map,
            &config,
            &instance,
            &live.overrides,
        ))
    }

    async fn file_identity(&self, payload: &DownloadPayload) -> FileIdentity {
        let file_id = payload.file_id.unwrap_or(0);
        let arr_path = payload.path.as_deref().unwrap_or("");
        let config = self.effective_config();
        if let Some(mapped) = map_media_path(&config.path_map, arr_path) {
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
        cache_incomplete: bool,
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
            cache_incomplete,
        }
    }

    async fn prepare_download_payload(
        &self,
        payload: &DownloadPayload,
        now_ms: i64,
        refresh_cache: bool,
    ) -> Result<(String, CheckMode, bool, FileIdentity), EngineError> {
        let instance = self
            .instance_config(&payload.instance)
            .ok_or_else(|| EngineError::UnknownInstance(payload.instance.clone()))?;
        if self.instances.client(&payload.instance).is_none() {
            return Err(EngineError::MissingArrClient(payload.instance.clone()));
        }
        // Webhook-only deployments get no sweep-start refresh: retry an
        // incomplete cache synchronously at entry (failure stays incomplete).
        // Library scans refresh once per instance before queueing files.
        if refresh_cache && !self.cache_complete(&payload.instance) {
            self.refresh_instance_cache_at(&payload.instance, now_ms)
                .await;
        }
        let (language_map, profiles, formats, cache_complete) = {
            let guard = self.caches.lock().unwrap();
            (
                guard
                    .language_maps
                    .get(&payload.instance)
                    .cloned()
                    .unwrap_or_default(),
                guard
                    .quality_profiles
                    .get(&payload.instance)
                    .cloned()
                    .unwrap_or_default(),
                guard
                    .custom_formats
                    .get(&payload.instance)
                    .cloned()
                    .unwrap_or_default(),
                guard.complete.contains(&payload.instance),
            )
        };
        let profile = payload
            .quality_profile_id
            .and_then(|id| profiles.iter().find(|profile| profile.id == id));
        let profile_unresolved =
            cache_complete && payload.quality_profile_id.is_some() && profile.is_none();
        let input = DerivationInput {
            kind: payload.kind,
            media_id: payload.media_id,
            tvdb_id: (payload.kind == InstanceKind::Sonarr).then_some(payload.media_id),
            tmdb_id: (payload.kind == InstanceKind::Radarr).then_some(payload.media_id),
            title: payload.title.clone(),
            original_language: payload.original_language.clone(),
        };
        // Incomplete cache (or unresolved profile id): never fall back to
        // config defaults (AG1). expected=None + cache_incomplete flag
        // flows to a revivable Unknown(no_expected_language).
        let cache_incomplete = !cache_complete || profile_unresolved;
        let live = self.read_live_state();
        let config = live.effective_config(&self.config);
        let derivation = if cache_complete && !profile_unresolved {
            derive_languages_with_live(
                &input,
                profile,
                &formats,
                &language_map,
                &config,
                &instance,
                &live.overrides,
            )
        } else {
            DerivationResult {
                expected: None,
                check_mode: resolve_check_mode_with_live(
                    &input,
                    &config,
                    &instance,
                    &live.overrides,
                ),
            }
        };
        let expected_json = expected_to_json(derivation.expected.as_ref());
        let identity = self.file_identity(payload).await;
        Ok((
            expected_json,
            derivation.check_mode,
            cache_incomplete,
            identity,
        ))
    }

    pub async fn accept_download(
        &self,
        payload: &DownloadPayload,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let (expected_json, check_mode, cache_incomplete, identity) =
            self.prepare_download_payload(payload, now_ms, true).await?;
        let fingerprint = identity.file_fingerprint.clone().unwrap_or_default();
        let seed = self.item_seed(
            payload,
            &identity,
            expected_json,
            check_mode,
            cache_incomplete,
        );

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
                    row.audio_json = "[]".to_string();
                    row.subtitles_json = "[]".to_string();
                    row
                }
            }
            None => self.store.upsert_item(&seed, now_ms).await?,
        };

        let lease_owner = format!("engine:{}", std::process::id());
        let lease_secs = self.effective_config().engine.lease_secs as i64;
        let claimed = self
            .store
            .claim_item(&item.item_key, &lease_owner, now_ms, lease_secs)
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

    /// Creates or revives a ledger row for an existing library file without
    /// claiming or probing it. The poller processes the row on its normal
    /// due-work path under the live effective mode.
    pub async fn queue_library_file(
        &self,
        payload: &DownloadPayload,
        now_ms: i64,
    ) -> Result<LibraryQueueOutcome, EngineError> {
        let (expected_json, check_mode, cache_incomplete, identity) = self
            .prepare_download_payload(payload, now_ms, false)
            .await?;
        let fingerprint = identity.file_fingerprint.clone().unwrap_or_default();
        let mut seed = self.item_seed(
            payload,
            &identity,
            expected_json,
            check_mode,
            cache_incomplete,
        );
        let payload_has_download_id = payload
            .download_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty());
        if !payload_has_download_id {
            seed.annotation = Some(LIBRARY_SCAN_ANNOTATION.to_string());
        }

        let existing = match self.store.get_item(&payload.item_key).await? {
            Some(row) => Some(row),
            None => {
                if self.store.insert_item_if_absent(&seed, now_ms).await? {
                    return Ok(LibraryQueueOutcome::Created);
                }
                self.store.get_item(&payload.item_key).await?
            }
        };
        let Some(existing) = existing else {
            return Err(EngineError::Invalid(
                "item missing after library insert".to_string(),
            ));
        };
        if existing.state == ItemState::Pending
            && existing.annotation.as_deref() == Some(LIBRARY_SCAN_ANNOTATION)
        {
            self.store
                .update_pending_library_derivation(
                    &existing.item_key,
                    existing.updated_at,
                    &seed.expected_json,
                    seed.check_mode,
                    seed.cache_incomplete,
                    now_ms,
                )
                .await?;
            return Ok(LibraryQueueOutcome::Unchanged);
        }
        if matches!(
            existing.state,
            ItemState::Pending | ItemState::InProgress | ItemState::WaitingAction
        ) {
            return Ok(LibraryQueueOutcome::Unchanged);
        }
        let same_fingerprint = existing.file_fingerprint.as_deref() == Some(fingerprint.as_str());
        if same_fingerprint && existing.state == ItemState::DonePass {
            return Ok(LibraryQueueOutcome::Unchanged);
        }

        let has_download_id = existing
            .download_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|value| !value.is_empty());
        let mut row = existing.clone();
        row.title = seed.title;
        row.episode_label = seed.episode_label;
        row.episode_ids_json = seed.episode_ids_json;
        row.expected_json = seed.expected_json;
        row.check_mode = seed.check_mode;
        row.cache_incomplete = seed.cache_incomplete;
        row.annotation = if has_download_id {
            existing.annotation.clone()
        } else {
            Some(LIBRARY_SCAN_ANNOTATION.to_string())
        };
        row.download_id = existing.download_id.clone();
        row.history_id = existing.history_id;
        row.state = ItemState::Pending;
        row.probe_retries = 0;
        row.next_action_at = None;
        row.current_step = None;
        row.recheck_next_step = None;
        row.arr_command_id = None;
        row.arr_search_issued_at = None;
        row.round_started_at = None;
        row.lease_owner = None;
        row.lease_expires_at = None;
        row.verdict = None;
        row.reason = None;
        row.evidence_source = None;
        row.corroboration_json = None;
        row.audio_json = "[]".to_string();
        row.subtitles_json = "[]".to_string();
        if !same_fingerprint {
            row.file_id = identity.file_id;
            row.path = identity.path;
            row.size = identity.size;
            row.mtime_ns = identity.mtime_ns;
            row.inode = identity.inode;
            row.ctime_ns = identity.ctime_ns;
            row.file_fingerprint = identity.file_fingerprint;
            row.guard_stops = 0;
        }
        let applied = self
            .store
            .update_item_if_not_busy(&row, existing.updated_at, now_ms)
            .await?;
        Ok(if applied {
            LibraryQueueOutcome::Revived
        } else {
            LibraryQueueOutcome::Unchanged
        })
    }

    pub async fn process_item(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let mut existing = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        // Polling-independent entry refresh (see accept_download). A
        // successful refresh may revive this very item; reload after it.
        if !self.cache_complete(&existing.instance) {
            self.refresh_instance_cache_at(&existing.instance.clone(), now_ms)
                .await;
            existing = self
                .store
                .get_item(item_key)
                .await?
                .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        }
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
        let lease_secs = self.effective_config().engine.lease_secs as i64;
        let claimed = self
            .store
            .claim_item(item_key, &lease_owner, now_ms, lease_secs)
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
        let mut expected = expected_from_json(&item.expected_json)?;

        // Manual-import guard: no downloadId => SkippedManual, log-only,
        // except files explicitly queued by a library scan.
        if item
            .download_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_none()
            && item.annotation.as_deref() != Some(LIBRARY_SCAN_ANNOTATION)
        {
            item.verdict = Some(Verdict::SkippedManual);
            item.reason = Some(ReasonCode::ManualImport);
            item.evidence_source = Some(EvidenceSource::None);
            item.corroboration_json = None;
            item.audio_json = "[]".to_string();
            item.subtitles_json = "[]".to_string();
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

        // Cache-incomplete flag: re-derive with the real profile now that
        // the cache is complete (covers items flagged while incomplete
        // but not yet terminal when the refresh happened). A failed or
        // unresolved profile fetch keeps the flag and the empty expected
        // set, so the rank-9 exit below stays Unknown with zero mutations.
        // A successful derivation always clears the flag.
        if item.cache_incomplete {
            if !expected.codes.is_empty() {
                item.cache_incomplete = false;
            } else if self.cache_complete(&item.instance) {
                match self.rederive_for_item(&item).await {
                    Ok(derivation) => {
                        item.cache_incomplete = false;
                        if let Some(rederived) = derivation.expected {
                            item.expected_json = expected_to_json(Some(&rederived));
                            item.check_mode = derivation.check_mode;
                            expected = rederived;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            instance = %item.instance,
                            item = %item.item_key,
                            error = %error,
                            "re-derivation incomplete; keeping cache_incomplete flag"
                        );
                    }
                }
            }
        }

        // Derivation rank 9: no expected language exits immediately.
        if expected.codes.is_empty() {
            item.verdict = Some(Verdict::Unknown);
            item.reason = Some(ReasonCode::NoExpectedLanguage);
            item.evidence_source = Some(EvidenceSource::None);
            item.corroboration_json = None;
            item.audio_json = "[]".to_string();
            item.subtitles_json = "[]".to_string();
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

        let mut guard_a_checked = false;
        if self.effective_mode() == EngineMode::Enforce {
            match item.current_step {
                Some(RemediationStep::FinalRecheck) => {
                    return self.final_recheck_wake(item, now_ms).await;
                }
                Some(_) => return self.resume_enforce_item(item, now_ms).await,
                None => {
                    // A checkpoint (a) stop leaves `current_step=NULL` per
                    // §10.2.1. The durable `queue_guard_stop` action with
                    // checkpoint "a" identifies this wake without schema
                    // changes. Re-run ONLY guard (a) before any probe.
                    if self.is_round_start_guard_stop(&item).await? {
                        let mut notifications = Vec::new();
                        let guard = self
                            .guard_checkpoint(&mut item, GuardCheckpoint::RoundStart, now_ms)
                            .await?;
                        notifications.extend(guard.notifications);
                        if guard.stopped {
                            return Ok(ProcessResult { notifications });
                        }
                        guard_a_checked = true;
                    }
                }
            }
        }

        self.probe_and_decide(item, media_info, now_ms, false, guard_a_checked)
            .await
    }

    /// Detects a durable checkpoint (a) guard-stop wait from the ledger:
    /// `WaitingAction`, `current_step=NULL`, and last action
    /// `queue_guard_stop` with checkpoint "a" and the `probe_retries` value
    /// recorded when that stop was written (§9.5.1 guard-stop resume).
    ///
    /// A passing wake that proceeds into `probe_and_decide` invalidates this
    /// marker on every outcome: Pass/Fail terminate or append a step action,
    /// and an intermediate Unknown probe retry increments `probe_retries`.
    /// Therefore a probe-retry wait is never mistaken for a guard-stop wake.
    async fn is_round_start_guard_stop(&self, item: &ItemRow) -> Result<bool, EngineError> {
        if item.current_step.is_some() || item.state != ItemState::WaitingAction {
            return Ok(false);
        }
        let actions = self.store.list_actions(item.pk).await?;
        Ok(actions.last().is_some_and(|action| {
            if action.step != "queue_guard_stop" || action.outcome != ActionOutcome::NoOp {
                return false;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&action.detail_json) else {
                return false;
            };
            value.get("checkpoint").and_then(|v| v.as_str()) == Some("a")
                && value.get("probe_retries").and_then(|v| v.as_u64())
                    == Some(u64::from(item.probe_retries))
        }))
    }

    /// Probes a file identity and applies the verdict rules (§9.3, §9.4).
    /// `recheck_new_file` marks the step-3 new-file branch of §9.5.1, where
    /// `Fail` records `all_replacements_wrong` instead of starting a round.
    async fn probe_and_decide(
        &self,
        mut item: ItemRow,
        media_info: Option<&RawMediaInfo>,
        now_ms: i64,
        recheck_new_file: bool,
        guard_a_checked: bool,
    ) -> Result<ProcessResult, EngineError> {
        let expected = expected_from_json(&item.expected_json)?;
        let path = item.path.clone().unwrap_or_default();
        let owned_map = self.cached_language_map(&item.instance);
        let language_map = owned_map.as_ref();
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
        item.audio_json = lang_codes_to_json(&outcome.audio);
        item.subtitles_json = lang_codes_to_json(&outcome.subtitles);
        self.record_check(&item, now_ms).await?;
        let reason_str = reason_code_text(outcome.reason);
        let config = self.effective_config();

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
                if self.effective_mode() == EngineMode::DryRun {
                    item.state = ItemState::WouldRemediate;
                    item.next_action_at = None;
                    clear_lease(&mut item);
                    clear_resume(&mut item);
                    self.log_non_pass(&item, "would_remediate");
                    self.record_dry_run_intents(&item, now_ms).await?;
                    let dedup = NotifyDedup {
                        item_key: item.item_key.clone(),
                        state: "WouldRemediate".to_string(),
                        reason: reason_str.clone(),
                    };
                    let inserted = self
                        .store
                        .save_item_and_notify(&item, Some(&dedup), now_ms)
                        .await?;
                    let notifications = if inserted {
                        vec![NotifyTrigger {
                            event: ItemNotifyEvent::WouldRemediate,
                            item_key: item.item_key.clone(),
                            state: "WouldRemediate".to_string(),
                            reason: reason_str,
                            actions: Vec::new(),
                        }]
                    } else {
                        Vec::new()
                    };
                    Ok(ProcessResult { notifications })
                } else if recheck_new_file {
                    self.record_new_wrong_file_recheck(&mut item, now_ms)
                        .await?;
                    Ok(ProcessResult::default())
                } else {
                    self.log_non_pass(&item, "fail");
                    let mut notifications: Vec<NotifyTrigger> = self
                        .save_and_notify(
                            &mut item,
                            ItemNotifyEvent::Fail,
                            "Fail",
                            &reason_str,
                            now_ms,
                        )
                        .await?
                        .into_iter()
                        .collect();
                    let round = self
                        .enforce_round(item, &expected, now_ms, guard_a_checked)
                        .await?;
                    notifications.extend(round.notifications);
                    Ok(ProcessResult { notifications })
                }
            }
            Verdict::Unknown => {
                if probe_retry_reason(outcome.reason) {
                    item.probe_retries = item.probe_retries.saturating_add(1);
                    if item.probe_retries >= config.engine.unknown_retries {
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
                            (config.engine.probe_retry_delay_secs as i64).saturating_mul(1000),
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
                audio_json: item.audio_json.clone(),
                subtitles_json: item.subtitles_json.clone(),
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
        let config = self.effective_config();

        let mut steps: Vec<(&'static str, String)> = Vec::new();
        if config.remediation.mark_failed {
            let detail = serde_json::json!({
                "would_mark_failed": true,
                "history_id": item.history_id,
                "download_id": item.download_id,
            })
            .to_string();
            steps.push(("mark_failed", detail));
        }
        if config.remediation.delete_wrong_file {
            let detail = serde_json::json!({
                "would_delete_file": true,
                "kind": kind_text(item.kind),
                "file_id": item.file_id,
            })
            .to_string();
            steps.push(("delete_file", detail));
        }
        if config.remediation.arr_search {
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
        if config.hydra.is_some() && config.remediation.hydra_fallback {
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
                    detail_json: redact(&detail_json, &self.redactor),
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

    fn instance_config(&self, instance: &str) -> Option<InstanceConfig> {
        self.instances.config(instance)
    }

    fn arr_client(&self, instance: &str) -> Result<Arc<dyn ArrClient>, EngineError> {
        self.instances
            .client(instance)
            .ok_or_else(|| EngineError::MissingArrClient(instance.to_string()))
    }

    fn hydra_active(&self) -> bool {
        let config = self.effective_config();
        config.hydra.is_some() && config.remediation.hydra_fallback
    }

    fn next_after_mark_failed(&self) -> Option<RecheckNextStep> {
        let config = self.effective_config();
        if config.remediation.arr_search {
            Some(RecheckNextStep::ArrSearch)
        } else if config.hydra.is_some() && config.remediation.hydra_fallback {
            Some(RecheckNextStep::HydraPush)
        } else {
            None
        }
    }

    fn next_after_arr_search(&self) -> Option<RecheckNextStep> {
        if self.hydra_active() {
            Some(RecheckNextStep::HydraPush)
        } else {
            None
        }
    }

    async fn insert_enforce_action(
        &self,
        item: &ItemRow,
        step: &str,
        outcome: ActionOutcome,
        detail: serde_json::Value,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        self.store
            .insert_action(&NewAction {
                item_pk: item.pk,
                attempt_no: item.remediation_attempts,
                step: step.to_string(),
                outcome,
                detail_json: redact(&detail.to_string(), &self.redactor),
                at: now_ms,
            })
            .await?;
        Ok(())
    }

    /// Queue-guard checkpoint (§9.4) shared by checkpoints (a), (b), and (c).
    /// A stop records `queue_guard_stop`, increments `guard_stops` only, and
    /// preserves `current_step` / `recheck_next_step` until termination.
    async fn guard_checkpoint(
        &self,
        item: &mut ItemRow,
        checkpoint: GuardCheckpoint,
        now_ms: i64,
    ) -> Result<GuardDecision, EngineError> {
        let expected = expected_from_json(&item.expected_json)?;
        let client = self.arr_client(&item.instance)?;
        // Fail closed: a queue read error stops exactly like a guard hit
        // (guard_stops += 1, steps preserved, cooldown, termination at 3).
        #[derive(PartialEq)]
        enum GuardOutcome {
            Miss,
            Hit,
            ReadError,
        }
        let family = self.effective_config().language.chinese_family;
        let owned_map = self.cached_language_map(&item.instance);
        let outcome = match client.queue().await {
            Ok(queue) => {
                if queue_guard_hit(
                    &queue,
                    item.download_id.as_deref(),
                    &expected,
                    family,
                    owned_map.as_ref(),
                ) {
                    GuardOutcome::Hit
                } else {
                    GuardOutcome::Miss
                }
            }
            Err(error) => {
                tracing::warn!(
                    instance = %item.instance,
                    item = %item.item_key,
                    error = %error,
                    "queue guard read failed; failing closed with guard stop"
                );
                GuardOutcome::ReadError
            }
        };
        if outcome == GuardOutcome::Miss {
            return Ok(GuardDecision {
                stopped: false,
                notifications: Vec::new(),
            });
        }
        item.guard_stops = item.guard_stops.saturating_add(1);
        let detail = serde_json::json!({
            "marker": "queue_guard_stop",
            "checkpoint": checkpoint.as_str(),
            "download_id": item.download_id.clone(),
            "guard_stops": item.guard_stops,
            "probe_retries": item.probe_retries,
            "reason": match outcome {
                GuardOutcome::ReadError => "queue_read_error",
                _ => "queue_hit",
            },
        });
        self.insert_enforce_action(
            item,
            "queue_guard_stop",
            ActionOutcome::NoOp,
            detail,
            now_ms,
        )
        .await?;
        if item.guard_stops >= QUEUE_GUARD_MAX_STOPS {
            let notifications = self
                .finish_exhausted(item, "queue_guard_persistent", now_ms)
                .await?;
            return Ok(GuardDecision {
                stopped: true,
                notifications,
            });
        }
        item.state = ItemState::WaitingAction;
        item.next_action_at = Some(now_ms.saturating_add(
            (self.effective_config().engine.attempt_cooldown_secs as i64).saturating_mul(1000),
        ));
        clear_lease(item);
        self.store.save_item(item, now_ms).await?;
        Ok(GuardDecision {
            stopped: true,
            notifications: Vec::new(),
        })
    }

    /// Checkpoint (b) before a Hydra push (§9.4, §10.2.1). A stop preserves
    /// `current_step=hydra_push`.
    async fn guard_checkpoint_before_hydra_push(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
    ) -> Result<GuardDecision, EngineError> {
        self.guard_checkpoint(item, GuardCheckpoint::BeforeHydraPush, now_ms)
            .await
    }

    /// Persists the `hydra_push` intent, runs queue-guard checkpoint (b),
    /// and executes the single Hydra search/push for this attempt round.
    async fn hydra_push_with_guard(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
        notifications: &mut Vec<NotifyTrigger>,
    ) -> Result<(), EngineError> {
        if item.current_step != Some(RemediationStep::HydraPush) {
            item.current_step = Some(RemediationStep::HydraPush);
            item.recheck_next_step = None;
            self.store.save_item(item, now_ms).await?;
        }
        let guard = self
            .guard_checkpoint_before_hydra_push(item, now_ms)
            .await?;
        notifications.extend(guard.notifications);
        if guard.stopped {
            return Ok(());
        }
        self.hydra_push_step(item, now_ms, notifications).await
    }

    async fn record_hydra_marker(
        &self,
        item: &ItemRow,
        marker: &str,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        self.insert_enforce_action(
            item,
            "hydra_push",
            ActionOutcome::NoOp,
            serde_json::json!({ "marker": marker }),
            now_ms,
        )
        .await
    }

    async fn hydra_push_step(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
        notifications: &mut Vec<NotifyTrigger>,
    ) -> Result<(), EngineError> {
        let attempt_no = item.remediation_attempts;
        if self
            .store
            .has_success_action(item.pk, attempt_no, "hydra_push")
            .await?
        {
            let delay =
                (self.effective_config().engine.search_grab_delay_secs as i64).saturating_mul(1000);
            item.arr_command_id = None;
            item.arr_search_issued_at = None;
            self.write_final_recheck_wait(item, None, now_ms.saturating_add(delay), now_ms)
                .await?;
            return Ok(());
        }
        if item.current_step != Some(RemediationStep::HydraPush) {
            item.current_step = Some(RemediationStep::HydraPush);
            item.recheck_next_step = None;
            self.store.save_item(item, now_ms).await?;
        }
        let live = self.read_live_state();
        let config = live.effective_config(&self.config);
        let (hydra_cfg, hydra) = self.resolve_hydra_client(&live, &config);
        let Some(hydra_cfg) = hydra_cfg else {
            let detail = serde_json::json!({
                "stage": "config",
                "error": "hydra section missing",
            });
            self.insert_enforce_action(item, "hydra_push", ActionOutcome::Error, detail, now_ms)
                .await?;
            notifications.extend(self.end_round(item, now_ms).await?);
            return Ok(());
        };
        let Some(hydra) = hydra else {
            let detail = serde_json::json!({
                "stage": "client",
                "error": "hydra client not configured",
            });
            self.insert_enforce_action(item, "hydra_push", ActionOutcome::Error, detail, now_ms)
                .await?;
            notifications.extend(self.end_round(item, now_ms).await?);
            return Ok(());
        };
        let client = self.arr_client(&item.instance)?;
        let source = match self.load_hydra_source(item, client.as_ref()).await {
            Ok(source) => source,
            Err(error) => {
                let detail = serde_json::json!({
                    "stage": "source",
                    "status": error.status,
                    "kind": error.kind.to_string(),
                    "message": error.message,
                });
                self.insert_enforce_action(
                    item,
                    "hydra_push",
                    ActionOutcome::Error,
                    detail,
                    now_ms,
                )
                .await?;
                notifications.extend(self.end_round(item, now_ms).await?);
                return Ok(());
            }
        };
        let queries: Vec<HydraQuery> = match source {
            HydraSource::Sonarr {
                title,
                tvdb_id,
                episodes,
            } => {
                if episodes.is_empty() {
                    self.record_hydra_marker(item, "hydra_skipped_no_episode_numbers", now_ms)
                        .await?;
                    let trigger = self
                        .save_and_notify(
                            item,
                            ItemNotifyEvent::HydraSkipped,
                            "Fail",
                            "hydra_skipped",
                            now_ms,
                        )
                        .await?;
                    if let Some(trigger) = trigger {
                        notifications.push(trigger);
                    }
                    notifications.extend(self.end_round(item, now_ms).await?);
                    return Ok(());
                }
                episodes
                    .into_iter()
                    .map(|(season, episode)| HydraQuery {
                        kind: InstanceKind::Sonarr,
                        title: title.clone(),
                        year: None,
                        tvdb_id,
                        tmdb_id: None,
                        imdb_id: None,
                        season: Some(season),
                        episode: Some(episode),
                        text: None,
                        categories: hydra_cfg.tv_categories.clone(),
                        endpoint: HydraEndpoint::UsenetOnly,
                    })
                    .collect()
            }
            HydraSource::Radarr {
                title,
                year,
                tmdb_id,
                imdb_id,
            } => vec![HydraQuery {
                kind: InstanceKind::Radarr,
                title,
                year,
                tvdb_id: None,
                tmdb_id,
                imdb_id,
                season: None,
                episode: None,
                text: None,
                categories: hydra_cfg.movie_categories.clone(),
                endpoint: HydraEndpoint::UsenetOnly,
            }],
        };

        let actions = self.store.list_actions(item.pk).await?;
        let excluded = build_excluded_candidates(&actions);
        let expected = expected_from_json(&item.expected_json)?;
        let empty_map = LanguageMap::default();
        let owned_map = self.cached_language_map(&item.instance);
        let map = owned_map.as_ref().unwrap_or(&empty_map);
        let candidates = match hydra.search_many(&queries, Some(map)).await {
            Ok(candidates) => candidates,
            Err(error) => {
                let (status, message) = match &error {
                    HydraError::Http { status, message } => (Some(*status), message.clone()),
                    other => (None, other.to_string()),
                };
                let detail = serde_json::json!({
                    "stage": "search",
                    "status": status,
                    "message": message,
                });
                self.insert_enforce_action(
                    item,
                    "hydra_push",
                    ActionOutcome::Error,
                    detail,
                    now_ms,
                )
                .await?;
                notifications.extend(self.end_round(item, now_ms).await?);
                return Ok(());
            }
        };
        let Some(candidate) = select_candidate(
            candidates,
            &expected,
            config.language.chinese_family,
            &excluded,
        ) else {
            self.record_hydra_marker(item, "hydra_no_candidate", now_ms)
                .await?;
            notifications.extend(self.end_round(item, now_ms).await?);
            return Ok(());
        };
        let push = release_push_for(&candidate);
        if !is_absolute_http_url(&push.download_url) {
            // Defensive re-check: never push a candidate without an absolute
            // http(s) URL (link -> enclosure fallback already applied).
            self.record_hydra_marker(item, "hydra_no_candidate", now_ms)
                .await?;
            notifications.extend(self.end_round(item, now_ms).await?);
            return Ok(());
        }
        let download_url = push.download_url.clone();
        match client.release_push(&push).await {
            Ok(()) => {
                let detail = serde_json::json!({
                    "marker": "hydra_push_accepted",
                    "title": candidate.title,
                    "guid": candidate.guid,
                    "indexer": push.indexer,
                    "publish_date": push.publish_date,
                    "size": push.size,
                });
                self.insert_enforce_action(
                    item,
                    "hydra_push",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
                item.arr_command_id = None;
                item.arr_search_issued_at = None;
                let delay = (self.effective_config().engine.search_grab_delay_secs as i64)
                    .saturating_mul(1000);
                self.write_final_recheck_wait(item, None, now_ms.saturating_add(delay), now_ms)
                    .await?;
            }
            Err(error) if is_push_rejected(&error) => {
                let detail = serde_json::json!({
                    "marker": "hydra_candidate_rejected",
                    "title": candidate.title,
                    "guid": candidate.guid,
                    "status": error.status,
                    "message": redact_download_url_text(&error.message, &download_url),
                });
                self.insert_enforce_action(
                    item,
                    "hydra_push",
                    ActionOutcome::Rejected,
                    detail,
                    now_ms,
                )
                .await?;
                tracing::warn!(
                    instance = %item.instance,
                    item = %item.item_key,
                    action = "hydra_push",
                    attempt = attempt_no,
                    guid = %candidate.guid,
                    status = ?error.status,
                    "hydra candidate rejected by arr"
                );
                item.arr_command_id = None;
                item.arr_search_issued_at = None;
                notifications.extend(self.end_round(item, now_ms).await?);
            }
            Err(error) => {
                let detail = serde_json::json!({
                    "marker": "hydra_push_error",
                    "title": candidate.title,
                    "guid": candidate.guid,
                    "status": error.status,
                    "kind": error.kind.to_string(),
                    "message": redact_download_url_text(&error.message, &download_url),
                });
                self.insert_enforce_action(
                    item,
                    "hydra_push",
                    ActionOutcome::Error,
                    detail,
                    now_ms,
                )
                .await?;
                tracing::warn!(
                    instance = %item.instance,
                    item = %item.item_key,
                    action = "hydra_push",
                    attempt = attempt_no,
                    guid = %candidate.guid,
                    status = ?error.status,
                    "hydra push failed"
                );
                item.arr_command_id = None;
                item.arr_search_issued_at = None;
                notifications.extend(self.end_round(item, now_ms).await?);
            }
        }
        Ok(())
    }

    async fn load_hydra_source(
        &self,
        item: &ItemRow,
        client: &dyn ArrClient,
    ) -> Result<HydraSource, ArrError> {
        match item.kind {
            InstanceKind::Sonarr => {
                let series = client.series(item.media_id).await?;
                let title = if series.title.trim().is_empty() {
                    item.title.clone()
                } else {
                    series.title.clone()
                };
                let ids: Vec<i64> =
                    serde_json::from_str(&item.episode_ids_json).unwrap_or_default();
                let mut numbers: HashMap<i64, (u32, u32)> = HashMap::new();
                let mut first_error: Option<ArrError> = None;
                let mut episode_ok = false;
                for id in &ids {
                    match client.episode(*id).await {
                        Ok(episode) => {
                            episode_ok = true;
                            if let (Some(season), Some(number)) =
                                (episode.season_number, episode.episode_number)
                            {
                                if let (Ok(season), Ok(number)) =
                                    (u32::try_from(season), u32::try_from(number))
                                {
                                    numbers.insert(*id, (season, number));
                                }
                            }
                        }
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                if ids.iter().any(|id| !numbers.contains_key(id)) {
                    match client.episodes_for_series(item.media_id).await {
                        Ok(episodes) => {
                            for episode in episodes {
                                if !ids.contains(&episode.id) {
                                    continue;
                                }
                                if numbers.contains_key(&episode.id) {
                                    continue;
                                }
                                if let (Some(season), Some(number)) =
                                    (episode.season_number, episode.episode_number)
                                {
                                    if let (Ok(season), Ok(number)) =
                                        (u32::try_from(season), u32::try_from(number))
                                    {
                                        numbers.insert(episode.id, (season, number));
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                if numbers.is_empty() && !episode_ok {
                    if let Some(error) = first_error {
                        return Err(error);
                    }
                }
                let episode_ids: BTreeSet<i64> = ids.iter().copied().collect();
                let episodes: Vec<(u32, u32)> = if ids.iter().all(|id| numbers.contains_key(id))
                    && numbers.len() >= episode_ids.len()
                {
                    ids.iter()
                        .filter_map(|id| numbers.get(id).copied())
                        .collect()
                } else {
                    Vec::new()
                };
                Ok(HydraSource::Sonarr {
                    title,
                    tvdb_id: series.tvdb_id,
                    episodes,
                })
            }
            InstanceKind::Radarr => {
                let movie = client.movie(item.media_id).await?;
                let title = if movie.title.trim().is_empty() {
                    item.title.clone()
                } else {
                    movie.title.clone()
                };
                let year = movie.year.and_then(|year| u32::try_from(year).ok());
                let imdb_id = movie.imdb_id.as_deref().and_then(strip_imdb_prefix);
                Ok(HydraSource::Radarr {
                    title,
                    year,
                    tmdb_id: movie.tmdb_id,
                    imdb_id,
                })
            }
        }
    }

    async fn enforce_round(
        &self,
        mut item: ItemRow,
        _expected: &ExpectedLanguages,
        now_ms: i64,
        skip_guard_a: bool,
    ) -> Result<ProcessResult, EngineError> {
        let mut notifications = Vec::new();
        // Checkpoint (a) runs FIRST, before the round-start increment and cap.
        // On a wake from a guard (a) stop, guard (a) already passed before the
        // probe in that wake; do not run the guard twice (§9.5.1).
        if !skip_guard_a {
            let guard = self
                .guard_checkpoint(&mut item, GuardCheckpoint::RoundStart, now_ms)
                .await?;
            notifications.extend(guard.notifications);
            if guard.stopped {
                return Ok(ProcessResult { notifications });
            }
        }

        // All mutating steps off in enforce: no round starts, no attempt
        // increment; record `no_mutating_steps` and terminate (§10.2.1).
        let config = self.effective_config();
        let hydra_active = config.hydra.is_some() && config.remediation.hydra_fallback;
        if !config.remediation.mark_failed
            && !config.remediation.delete_wrong_file
            && !config.remediation.arr_search
            && !hydra_active
        {
            let detail = serde_json::json!({"marker": "no_mutating_steps"});
            self.insert_enforce_action(
                &item,
                "no_mutating_steps",
                ActionOutcome::NoOp,
                detail,
                now_ms,
            )
            .await?;
            notifications.extend(
                self.finish_exhausted(&mut item, "no_mutating_steps", now_ms)
                    .await?,
            );
            return Ok(ProcessResult { notifications });
        }

        if item.remediation_attempts >= config.engine.max_attempts {
            notifications.extend(
                self.finish_exhausted(&mut item, "attempts_exhausted", now_ms)
                    .await?,
            );
            return Ok(ProcessResult { notifications });
        }
        item.remediation_attempts = item.remediation_attempts.saturating_add(1);
        item.round_started_at = Some(now_ms);
        item.current_step = None;
        item.recheck_next_step = None;
        item.arr_command_id = None;
        item.arr_search_issued_at = None;
        self.store.save_item(&item, now_ms).await?;
        self.run_enforce_ladder(&mut item, now_ms, &mut notifications)
            .await?;
        Ok(ProcessResult { notifications })
    }

    async fn resume_enforce_item(
        &self,
        mut item: ItemRow,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let mut notifications = Vec::new();
        match item.current_step {
            Some(RemediationStep::MarkFailed) => {
                self.run_mark_failed_path(&mut item, now_ms, &mut notifications)
                    .await?;
            }
            Some(RemediationStep::DeleteFile) => {
                let result = self.delete_file_step(&mut item, now_ms).await?;
                if result == StepResult::EndRound {
                    notifications.extend(self.end_round(&mut item, now_ms).await?);
                } else {
                    let config = self.effective_config();
                    if config.remediation.mark_failed {
                        let delay = (config.engine.post_failure_search_delay_secs as i64)
                            .saturating_mul(1000);
                        let next = self.next_after_mark_failed();
                        item.arr_command_id = None;
                        item.arr_search_issued_at = None;
                        self.write_final_recheck_wait(
                            &mut item,
                            next,
                            now_ms.saturating_add(delay),
                            now_ms,
                        )
                        .await?;
                    } else if config.remediation.arr_search {
                        notifications.extend(self.arr_search_step(&mut item, now_ms).await?);
                    } else if config.hydra.is_some() && config.remediation.hydra_fallback {
                        self.hydra_push_with_guard(&mut item, now_ms, &mut notifications)
                            .await?;
                    } else {
                        notifications.extend(self.end_round(&mut item, now_ms).await?);
                    }
                }
            }
            Some(RemediationStep::ArrSearch) => {
                notifications.extend(self.arr_search_step(&mut item, now_ms).await?);
            }
            Some(RemediationStep::HydraPush) => {
                // Wake after a checkpoint (b) guard stop: re-run only that
                // guard, then continue at hydra_push (same attempt).
                self.hydra_push_with_guard(&mut item, now_ms, &mut notifications)
                    .await?;
            }
            Some(RemediationStep::FinalRecheck) => {
                return self.final_recheck_wake(item, now_ms).await;
            }
            None => {
                notifications.extend(self.end_round(&mut item, now_ms).await?);
            }
        }
        Ok(ProcessResult { notifications })
    }

    async fn run_enforce_ladder(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
        notifications: &mut Vec<NotifyTrigger>,
    ) -> Result<(), EngineError> {
        let config = self.effective_config();
        if config.remediation.mark_failed {
            return self.run_mark_failed_path(item, now_ms, notifications).await;
        }
        if config.remediation.delete_wrong_file {
            let result = self.delete_file_step(item, now_ms).await?;
            if result == StepResult::EndRound {
                notifications.extend(self.end_round(item, now_ms).await?);
                return Ok(());
            }
        }
        let config = self.effective_config();
        if config.remediation.arr_search {
            notifications.extend(self.arr_search_step(item, now_ms).await?);
            return Ok(());
        }
        if config.hydra.is_some() && config.remediation.hydra_fallback {
            self.hydra_push_with_guard(item, now_ms, notifications)
                .await?;
            return Ok(());
        }
        notifications.extend(self.end_round(item, now_ms).await?);
        Ok(())
    }

    async fn run_mark_failed_path(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
        notifications: &mut Vec<NotifyTrigger>,
    ) -> Result<(), EngineError> {
        let result = self.mark_failed_step(item, now_ms).await?;
        if result == StepResult::EndRound {
            notifications.extend(self.end_round(item, now_ms).await?);
            return Ok(());
        }
        let config = self.effective_config();
        if config.remediation.delete_wrong_file {
            let delete = self.delete_file_step(item, now_ms).await?;
            if delete == StepResult::EndRound {
                notifications.extend(self.end_round(item, now_ms).await?);
                return Ok(());
            }
        }
        let delay = (self
            .effective_config()
            .engine
            .post_failure_search_delay_secs as i64)
            .saturating_mul(1000);
        let next = self.next_after_mark_failed();
        item.arr_command_id = None;
        item.arr_search_issued_at = None;
        self.write_final_recheck_wait(item, next, now_ms.saturating_add(delay), now_ms)
            .await?;
        Ok(())
    }

    async fn mark_failed_step(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
    ) -> Result<StepResult, EngineError> {
        let attempt_no = item.remediation_attempts;
        if self
            .store
            .has_success_action(item.pk, attempt_no, "mark_failed")
            .await?
        {
            return Ok(StepResult::Continue);
        }
        let client = self.arr_client(&item.instance)?;
        item.current_step = Some(RemediationStep::MarkFailed);
        self.store.save_item(item, now_ms).await?;
        let lookup = self
            .lookup_latest_download_history(item, client.as_ref())
            .await;
        match lookup {
            Ok(Some(record)) => {
                let history_id = record.id;
                item.history_id = Some(history_id);
                self.store.save_item(item, now_ms).await?;
                match client.mark_failed(history_id).await {
                    Ok(()) => {
                        let detail = serde_json::json!({
                            "history_id": history_id,
                            "download_id": item.download_id.clone(),
                            "result": "marked_failed",
                        });
                        self.insert_enforce_action(
                            item,
                            "mark_failed",
                            ActionOutcome::Success,
                            detail,
                            now_ms,
                        )
                        .await?;
                        Ok(StepResult::Continue)
                    }
                    Err(error) if is_rejected_arr_error(&error) => {
                        let detail = serde_json::json!({
                            "history_id": history_id,
                            "download_id": item.download_id.clone(),
                            "status": error.status,
                            "message": error.message,
                        });
                        self.insert_enforce_action(
                            item,
                            "mark_failed",
                            ActionOutcome::Rejected,
                            detail,
                            now_ms,
                        )
                        .await?;
                        Ok(StepResult::Continue)
                    }
                    Err(error) => {
                        let detail = serde_json::json!({
                            "history_id": history_id,
                            "download_id": item.download_id.clone(),
                            "status": error.status,
                            "message": error.message,
                        });
                        self.insert_enforce_action(
                            item,
                            "mark_failed",
                            ActionOutcome::Error,
                            detail,
                            now_ms,
                        )
                        .await?;
                        Ok(StepResult::EndRound)
                    }
                }
            }
            Ok(None) => {
                let detail = serde_json::json!({
                    "history_id": serde_json::Value::Null,
                    "download_id": item.download_id.clone(),
                    "result": "no_history_record",
                });
                self.insert_enforce_action(
                    item,
                    "mark_failed",
                    ActionOutcome::NoOp,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::Continue)
            }
            Err(error) if is_rejected_arr_error(&error) => {
                let detail = serde_json::json!({
                    "download_id": item.download_id.clone(),
                    "status": error.status,
                    "message": error.message,
                });
                self.insert_enforce_action(
                    item,
                    "mark_failed",
                    ActionOutcome::Rejected,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::Continue)
            }
            Err(error) => {
                let detail = serde_json::json!({
                    "download_id": item.download_id.clone(),
                    "status": error.status,
                    "message": error.message,
                });
                self.insert_enforce_action(
                    item,
                    "mark_failed",
                    ActionOutcome::Error,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::EndRound)
            }
        }
    }

    async fn lookup_latest_download_history(
        &self,
        item: &ItemRow,
        client: &dyn ArrClient,
    ) -> Result<Option<HistoryRecord>, ArrError> {
        let Some(download_id) = item.download_id.clone() else {
            return Ok(None);
        };
        let exact_query = HistoryQuery {
            since: None,
            page: 1,
            page_size: 100,
            download_id: Some(download_id.clone()),
        };
        match client.history(&exact_query).await {
            Ok(page) => {
                if let Some(record) = latest_download_record(page.records, &download_id) {
                    return Ok(Some(record));
                }
            }
            Err(error) if is_rejected_arr_error(&error) => {}
            Err(error) => return Err(error),
        }
        for page_no in 1..=5u32 {
            let query = HistoryQuery {
                since: None,
                page: page_no,
                page_size: 100,
                download_id: None,
            };
            let page = match client.history(&query).await {
                Ok(page) => page,
                Err(error) if is_rejected_arr_error(&error) => break,
                Err(error) => return Err(error),
            };
            if page.records.is_empty() {
                break;
            }
            if let Some(record) = latest_download_record(page.records, &download_id) {
                return Ok(Some(record));
            }
        }
        Ok(None)
    }

    async fn delete_file_step(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
    ) -> Result<StepResult, EngineError> {
        let attempt_no = item.remediation_attempts;
        if self
            .store
            .has_success_action(item.pk, attempt_no, "delete_file")
            .await?
        {
            return Ok(StepResult::Continue);
        }
        let client = self.arr_client(&item.instance)?;
        item.current_step = Some(RemediationStep::DeleteFile);
        self.store.save_item(item, now_ms).await?;
        let Some(file_id) = item.file_id else {
            let detail = serde_json::json!({
                "kind": kind_text(item.kind),
                "file_id": serde_json::Value::Null,
                "result": "no_file_id",
            });
            self.insert_enforce_action(item, "delete_file", ActionOutcome::NoOp, detail, now_ms)
                .await?;
            return Ok(StepResult::Continue);
        };
        match client.delete_file(item.kind, file_id).await {
            Ok(DeleteOutcome::Deleted) => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "file_id": file_id,
                    "result": "deleted",
                });
                self.insert_enforce_action(
                    item,
                    "delete_file",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::Continue)
            }
            Ok(DeleteOutcome::AlreadyGone) => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "file_id": file_id,
                    "result": "already_gone",
                });
                self.insert_enforce_action(
                    item,
                    "delete_file",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::Continue)
            }
            Ok(DeleteOutcome::Rejected { status, message }) => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "file_id": file_id,
                    "status": status,
                    "message": message,
                });
                self.insert_enforce_action(
                    item,
                    "delete_file",
                    ActionOutcome::Rejected,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::Continue)
            }
            Err(error) if error.kind == ArrErrorKind::NotFound => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "file_id": file_id,
                    "result": "already_gone",
                });
                self.insert_enforce_action(
                    item,
                    "delete_file",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::Continue)
            }
            Err(error) => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "file_id": file_id,
                    "status": error.status,
                    "message": error.message,
                });
                self.insert_enforce_action(
                    item,
                    "delete_file",
                    ActionOutcome::Error,
                    detail,
                    now_ms,
                )
                .await?;
                Ok(StepResult::EndRound)
            }
        }
    }

    async fn arr_search_step(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
    ) -> Result<Vec<NotifyTrigger>, EngineError> {
        let client = self.arr_client(&item.instance)?;
        let attempt_no = item.remediation_attempts;
        if let Some(command_id) = item.arr_command_id {
            if item.current_step != Some(RemediationStep::ArrSearch) {
                item.current_step = Some(RemediationStep::ArrSearch);
                self.store.save_item(item, now_ms).await?;
            }
            if !self
                .store
                .has_success_action(item.pk, attempt_no, "arr_search")
                .await?
            {
                let detail = serde_json::json!({
                    "command_id": command_id,
                    "resumed": true,
                });
                self.insert_enforce_action(
                    item,
                    "arr_search",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
            }
            return self
                .poll_command_and_wait(item, client.as_ref(), command_id, now_ms)
                .await;
        }
        if self
            .store
            .has_success_action(item.pk, attempt_no, "arr_search")
            .await?
        {
            let delay =
                (self.effective_config().engine.search_grab_delay_secs as i64).saturating_mul(1000);
            let next_action_at = match item.arr_search_issued_at {
                Some(issued) => now_ms.max(issued.saturating_add(delay)),
                None => now_ms.saturating_add(delay),
            };
            item.arr_command_id = None;
            item.arr_search_issued_at = None;
            let next = self.next_after_arr_search();
            self.write_final_recheck_wait(item, next, next_action_at, now_ms)
                .await?;
            return Ok(Vec::new());
        }
        if item.current_step == Some(RemediationStep::ArrSearch) {
            if let Some(marker) = self.detect_grab_after(item, client.as_ref()).await {
                let detail = serde_json::json!({
                    "grab_detected": true,
                    "marker": marker,
                });
                self.insert_enforce_action(
                    item,
                    "arr_search",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
                let delay = (self.effective_config().engine.search_grab_delay_secs as i64)
                    .saturating_mul(1000);
                let started = item.round_started_at.unwrap_or(now_ms);
                let next_action_at = now_ms.max(started.saturating_add(delay));
                item.arr_command_id = None;
                item.arr_search_issued_at = None;
                let next = self.next_after_arr_search();
                self.write_final_recheck_wait(item, next, next_action_at, now_ms)
                    .await?;
                return Ok(Vec::new());
            }
        }

        item.current_step = Some(RemediationStep::ArrSearch);
        item.recheck_next_step = None;
        self.store.save_item(item, now_ms).await?;
        let (search_result, request_detail) = match item.kind {
            InstanceKind::Sonarr => {
                let ids: Vec<i64> =
                    serde_json::from_str(&item.episode_ids_json).unwrap_or_default();
                let result: Result<SearchCommand, ArrError> = client.search_episodes(&ids).await;
                (
                    result,
                    serde_json::json!({
                        "kind": "sonarr",
                        "episode_ids": ids,
                    }),
                )
            }
            InstanceKind::Radarr => {
                let result: Result<SearchCommand, ArrError> =
                    client.search_movies(&[item.media_id]).await;
                (
                    result,
                    serde_json::json!({
                        "kind": "radarr",
                        "movie_ids": [item.media_id],
                    }),
                )
            }
        };
        match search_result {
            Ok(command) => {
                let command_id = command.id;
                item.arr_command_id = Some(command_id);
                item.arr_search_issued_at = Some(now_ms);
                self.store.save_item(item, now_ms).await?;
                let mut detail = request_detail;
                if let Some(map) = detail.as_object_mut() {
                    map.insert(
                        "command_id".to_string(),
                        serde_json::Value::from(command_id),
                    );
                }
                self.insert_enforce_action(
                    item,
                    "arr_search",
                    ActionOutcome::Success,
                    detail,
                    now_ms,
                )
                .await?;
                self.poll_command_and_wait(item, client.as_ref(), command_id, now_ms)
                    .await
            }
            Err(error) if is_rejected_arr_error(&error) => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "status": error.status,
                    "message": error.message,
                });
                self.insert_enforce_action(
                    item,
                    "arr_search",
                    ActionOutcome::Rejected,
                    detail,
                    now_ms,
                )
                .await?;
                item.arr_command_id = None;
                item.arr_search_issued_at = None;
                if self.hydra_active() {
                    let mut notifications = Vec::new();
                    self.hydra_push_with_guard(item, now_ms, &mut notifications)
                        .await?;
                    Ok(notifications)
                } else {
                    self.end_round(item, now_ms).await
                }
            }
            Err(error) => {
                let detail = serde_json::json!({
                    "kind": kind_text(item.kind),
                    "status": error.status,
                    "message": error.message,
                });
                self.insert_enforce_action(
                    item,
                    "arr_search",
                    ActionOutcome::Error,
                    detail,
                    now_ms,
                )
                .await?;
                item.arr_command_id = None;
                item.arr_search_issued_at = None;
                self.end_round(item, now_ms).await
            }
        }
    }

    async fn poll_command_and_wait(
        &self,
        item: &mut ItemRow,
        client: &dyn ArrClient,
        command_id: i64,
        now_ms: i64,
    ) -> Result<Vec<NotifyTrigger>, EngineError> {
        let config = self.effective_config();
        let max_attempts = config.engine.command_poll_max_attempts.max(1);
        let interval = Duration::from_secs(config.engine.command_poll_interval_secs);
        for attempt in 0..max_attempts {
            match client.command_status(command_id).await {
                Ok(status) => {
                    if status.status.is_terminal() {
                        break;
                    }
                }
                Err(error) if error.kind == ArrErrorKind::NotFound => {
                    break;
                }
                Err(error) => {
                    let detail = serde_json::json!({
                        "command_id": command_id,
                        "poll_error": true,
                        "status": error.status,
                        "message": error.message,
                    });
                    self.insert_enforce_action(
                        item,
                        "arr_search",
                        ActionOutcome::Error,
                        detail,
                        now_ms,
                    )
                    .await?;
                    item.arr_command_id = None;
                    item.arr_search_issued_at = None;
                    return self.end_round(item, now_ms).await;
                }
            }
            if attempt + 1 < max_attempts {
                if interval.is_zero() {
                    tokio::task::yield_now().await;
                } else {
                    tokio::time::sleep(interval).await;
                }
            }
        }
        let delay =
            (self.effective_config().engine.search_grab_delay_secs as i64).saturating_mul(1000);
        let issued_at = item.arr_search_issued_at.unwrap_or(now_ms);
        let next_action_at = now_ms.max(issued_at.saturating_add(delay));
        item.arr_command_id = None;
        item.arr_search_issued_at = None;
        let next = self.next_after_arr_search();
        self.write_final_recheck_wait(item, next, next_action_at, now_ms)
            .await?;
        Ok(Vec::new())
    }

    async fn detect_grab_after(&self, item: &ItemRow, client: &dyn ArrClient) -> Option<String> {
        if let Ok(queue) = client.queue().await {
            for entry in queue {
                if let Some(download_id) = entry.download_id {
                    if Some(download_id.as_str()) != item.download_id.as_deref() {
                        return Some(format!("queue:{download_id}"));
                    }
                }
            }
        }
        let started = item.round_started_at.unwrap_or(0);
        for page_no in 1..=3u32 {
            let query = HistoryQuery {
                since: None,
                page: page_no,
                page_size: 100,
                download_id: None,
            };
            let page = match client.history(&query).await {
                Ok(page) => page,
                Err(_) => break,
            };
            if page.records.is_empty() {
                break;
            }
            if let Some(download_id) = history_grab_after(page.records.clone(), started) {
                return Some(download_id);
            }
            if page.records.len() < query.page_size as usize {
                break;
            }
        }
        None
    }

    /// Ordered `final_recheck` resume action (§9.5.1, same attempt):
    /// guard(c) -> stored-file lookup -> new-file probe or `current_step :=
    /// recheck_next_step` / round end. `remediation_attempts` and
    /// `actions.attempt_no` never change on wake.
    async fn final_recheck_wake(
        &self,
        mut item: ItemRow,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let mut notifications = Vec::new();
        // 1. Queue-guard checkpoint (c).
        let guard = self
            .guard_checkpoint(&mut item, GuardCheckpoint::Recheck, now_ms)
            .await?;
        notifications.extend(guard.notifications);
        if guard.stopped {
            return Ok(ProcessResult { notifications });
        }

        // 2. Current-file lookup for the item (by ids, §13.1).
        let client = self.arr_client(&item.instance)?;
        match self
            .lookup_current_file(&item, client.as_ref(), now_ms)
            .await?
        {
            CurrentFile::DoneGone => {
                item.state = ItemState::DoneGone;
                item.next_action_at = None;
                clear_lease(&mut item);
                clear_resume(&mut item);
                self.store.save_item(&item, now_ms).await?;
                tracing::debug!(
                    instance = %item.instance,
                    item = %item.item_key,
                    "stored file gone; marked DoneGone"
                );
                return Ok(ProcessResult { notifications });
            }
            CurrentFile::Changed(identity) => {
                // 3. New file identity transition, then probe the new file.
                item = self
                    .store
                    .apply_new_file_identity(item.pk, &identity, now_ms)
                    .await?;
                return self.probe_and_decide(item, None, now_ms, true, false).await;
            }
            CurrentFile::LookupFailed => {
                // Typed read failure: the file identity is unverified. Hold
                // the wait with step fields and actions untouched; retry after
                // one attempt cooldown. No step advance, no mutating call.
                item.state = ItemState::WaitingAction;
                item.next_action_at = Some(
                    now_ms.saturating_add(
                        (self.effective_config().engine.attempt_cooldown_secs as i64)
                            .saturating_mul(1000),
                    ),
                );
                clear_lease(&mut item);
                self.store.save_item(&item, now_ms).await?;
                return Ok(ProcessResult { notifications });
            }
            CurrentFile::Same | CurrentFile::ExpectedAbsence => {}
        }

        // 4. Same file still current: advance to `recheck_next_step` in this
        // attempt, or end the round if `recheck_next_step IS NULL`.
        let next = item.recheck_next_step;
        item.recheck_next_step = None;
        match next {
            Some(next_step) => {
                item.current_step = Some(next_step.to_remediation_step());
                self.store.save_item(&item, now_ms).await?;
                match next_step {
                    RecheckNextStep::MarkFailed => {
                        self.run_mark_failed_path(&mut item, now_ms, &mut notifications)
                            .await?;
                    }
                    RecheckNextStep::DeleteFile => {
                        let result = self.delete_file_step(&mut item, now_ms).await?;
                        if result == StepResult::EndRound
                            || !self.effective_config().remediation.arr_search
                        {
                            notifications.extend(self.end_round(&mut item, now_ms).await?);
                        } else {
                            notifications.extend(self.arr_search_step(&mut item, now_ms).await?);
                        }
                    }
                    RecheckNextStep::ArrSearch => {
                        notifications.extend(self.arr_search_step(&mut item, now_ms).await?);
                    }
                    RecheckNextStep::HydraPush => {
                        self.hydra_push_with_guard(&mut item, now_ms, &mut notifications)
                            .await?;
                    }
                }
            }
            None => {
                let detail = serde_json::json!({
                    "result": "no_grab",
                    "file_id": item.file_id,
                    "recheck_next_step": serde_json::Value::Null,
                });
                self.insert_enforce_action(
                    &item,
                    "final_recheck",
                    ActionOutcome::NoGrab,
                    detail,
                    now_ms,
                )
                .await?;
                notifications.extend(self.end_round(&mut item, now_ms).await?);
            }
        }
        Ok(ProcessResult { notifications })
    }

    /// Looks up the item's current stored file by ids (§13.1) and compares
    /// its fingerprint with the stored row. Non-404 lookup errors are typed
    /// errors: no `DoneGone`, no reset.
    async fn lookup_current_file(
        &self,
        item: &ItemRow,
        client: &dyn ArrClient,
        now_ms: i64,
    ) -> Result<CurrentFile, EngineError> {
        let Some(stored_id) = item.file_id else {
            return Ok(CurrentFile::ExpectedAbsence);
        };
        let current_id: Option<i64> = match item.kind {
            InstanceKind::Sonarr => {
                let wanted: Vec<i64> =
                    serde_json::from_str(&item.episode_ids_json).unwrap_or_default();
                match client.episodes_for_series(item.media_id).await {
                    Ok(episodes) => {
                        let mut matching: Vec<&Episode> = episodes
                            .iter()
                            .filter(|ep| {
                                wanted.contains(&ep.id) && ep.episode_file_id.unwrap_or(0) > 0
                            })
                            .collect();
                        matching.sort_by_key(|ep| ep.id);
                        matching.first().and_then(|ep| ep.episode_file_id)
                    }
                    Err(error) => {
                        tracing::warn!(
                            instance = %item.instance,
                            item = %item.item_key,
                            error = %error,
                            "recheck current file lookup failed"
                        );
                        return Ok(CurrentFile::LookupFailed);
                    }
                }
            }
            InstanceKind::Radarr => match client.movie(item.media_id).await {
                Ok(movie) => movie.movie_file_id.filter(|id| *id > 0),
                Err(error) => {
                    tracing::warn!(
                        instance = %item.instance,
                        item = %item.item_key,
                        error = %error,
                        "recheck current file lookup failed"
                    );
                    return Ok(CurrentFile::LookupFailed);
                }
            },
        };
        let Some(file_id) = current_id else {
            return Ok(CurrentFile::ExpectedAbsence);
        };
        let loaded = match item.kind {
            InstanceKind::Sonarr => client
                .episode_file(file_id)
                .await
                .map(|file| (file.path, file.size, file.mtime)),
            InstanceKind::Radarr => client
                .movie_file(file_id)
                .await
                .map(|file| (file.path, file.size, file.mtime)),
        };
        let (path, size, mtime) = match loaded {
            Ok(info) => info,
            Err(error) if error.kind == ArrErrorKind::NotFound => {
                if self
                    .store
                    .is_done_gone_eligible(&item.item_key, now_ms)
                    .await?
                {
                    return Ok(CurrentFile::DoneGone);
                }
                // WaitingAction rows are never `is_done_gone_eligible`:
                // expected absence, proceed with the ladder.
                return Ok(CurrentFile::ExpectedAbsence);
            }
            Err(error) => {
                tracing::warn!(
                    instance = %item.instance,
                    item = %item.item_key,
                    error = %error,
                    "recheck stored file lookup failed"
                );
                return Ok(CurrentFile::LookupFailed);
            }
        };
        let path = (!path.is_empty()).then_some(path.as_str());
        let identity = self
            .file_identity_from_arr(
                &item.instance,
                item.kind,
                Some(file_id),
                path,
                size,
                mtime,
                item.download_id.clone(),
                item.history_id,
            )
            .await;
        if file_id != stored_id || identity.file_fingerprint != item.file_fingerprint {
            Ok(CurrentFile::Changed(identity))
        } else {
            Ok(CurrentFile::Same)
        }
    }

    /// Step-3 new-wrong-file branch of §9.5.1: record
    /// `final_recheck` / `all_replacements_wrong` for the current attempt,
    /// clear step fields, and wait one cooldown before the next round.
    async fn record_new_wrong_file_recheck(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        let detail = serde_json::json!({
            "result": "all_replacements_wrong",
            "file_id": item.file_id,
            "file_fingerprint": item.file_fingerprint,
        });
        self.insert_enforce_action(
            item,
            "final_recheck",
            ActionOutcome::AllReplacementsWrong,
            detail,
            now_ms,
        )
        .await?;
        clear_resume(item);
        item.state = ItemState::WaitingAction;
        item.next_action_at = Some(now_ms.saturating_add(
            (self.effective_config().engine.attempt_cooldown_secs as i64).saturating_mul(1000),
        ));
        clear_lease(item);
        self.store.save_item(item, now_ms).await?;
        Ok(())
    }

    async fn write_final_recheck_wait(
        &self,
        item: &mut ItemRow,
        next: Option<RecheckNextStep>,
        next_action_at: i64,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        item.current_step = Some(RemediationStep::FinalRecheck);
        item.recheck_next_step = next;
        item.state = ItemState::WaitingAction;
        item.next_action_at = Some(next_action_at);
        clear_lease(item);
        self.store.save_item(item, now_ms).await?;
        Ok(())
    }

    async fn end_round(
        &self,
        item: &mut ItemRow,
        now_ms: i64,
    ) -> Result<Vec<NotifyTrigger>, EngineError> {
        clear_resume(item);
        let config = self.effective_config();
        if item.remediation_attempts >= config.engine.max_attempts {
            return self
                .finish_exhausted(item, "attempts_exhausted", now_ms)
                .await;
        }
        let cooldown_ms = (config.engine.attempt_cooldown_secs as i64).saturating_mul(1000);
        item.state = ItemState::WaitingAction;
        item.next_action_at = Some(now_ms.saturating_add(cooldown_ms));
        clear_lease(item);
        self.store.save_item(item, now_ms).await?;
        Ok(Vec::new())
    }

    async fn finish_exhausted(
        &self,
        item: &mut ItemRow,
        reason: &str,
        now_ms: i64,
    ) -> Result<Vec<NotifyTrigger>, EngineError> {
        item.state = ItemState::DoneExhausted;
        item.next_action_at = None;
        clear_lease(item);
        clear_resume(item);
        self.log_non_pass(item, "remediation_exhausted");
        let trigger = self
            .save_and_notify(
                item,
                ItemNotifyEvent::RemediationExhausted,
                "DoneExhausted",
                reason,
                now_ms,
            )
            .await?;
        Ok(trigger.into_iter().collect())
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

    fn gui_item_busy(item: &ItemRow, now_ms: i64) -> bool {
        item.state == ItemState::InProgress
            || (item.lease_owner.is_some()
                && item
                    .lease_expires_at
                    .is_none_or(|expires| expires >= now_ms))
    }

    /// Re-derives expected languages and check mode for a GUI explicit
    /// action with the current live overrides. On any derivation failure
    /// (incomplete cache, *arr fetch error, unresolved profile) fail
    /// closed: expected empty with `cache_incomplete` set, matching the
    /// incomplete-cache ingress semantics. Check mode still resolves from
    /// live/config maps because it does not depend on profile data.
    async fn refresh_derivation_for_gui(&self, item: &mut ItemRow) {
        match self.rederive_for_item(item).await {
            Ok(derivation) => {
                item.expected_json = expected_to_json(derivation.expected.as_ref());
                item.check_mode = derivation.check_mode;
                item.cache_incomplete = false;
            }
            Err(error) => {
                tracing::warn!(
                    instance = %item.instance,
                    item = %item.item_key,
                    error = %error,
                    "GUI re-derivation incomplete; failing closed"
                );
                if let Some(instance) = self.instance_config(&item.instance) {
                    let input = DerivationInput {
                        kind: item.kind,
                        media_id: item.media_id,
                        tvdb_id: (item.kind == InstanceKind::Sonarr).then_some(item.media_id),
                        tmdb_id: (item.kind == InstanceKind::Radarr).then_some(item.media_id),
                        title: item.title.clone(),
                        original_language: None,
                    };
                    let live = self.read_live_state();
                    let config = live.effective_config(&self.config);
                    item.check_mode =
                        resolve_check_mode_with_live(&input, &config, &instance, &live.overrides);
                }
                item.expected_json = expected_to_json(None);
                item.cache_incomplete = true;
            }
        }
    }

    /// Persists GUI re-derivation output and resets the item atomically.
    /// Re-reads the row and refuses busy/concurrently changed items without
    /// overwriting state, lease, or progress.
    async fn persist_gui_derivation_and_reset(
        &self,
        item_key: &str,
        expected_updated_at: i64,
        derived: &ItemRow,
        next_action_at: Option<i64>,
        now_ms: i64,
    ) -> Result<(), EngineError> {
        let current = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        if Self::gui_item_busy(&current, now_ms) {
            return Err(EngineError::Conflict("item_busy".to_string()));
        }
        let applied = self
            .store
            .gui_apply_derivation_and_reset(
                item_key,
                expected_updated_at,
                &derived.expected_json,
                derived.check_mode,
                derived.cache_incomplete,
                next_action_at,
                now_ms,
            )
            .await?;
        if !applied {
            return Err(EngineError::Conflict("item_busy".to_string()));
        }
        Ok(())
    }

    /// GUI explicit re-check (§7): refuses leased/InProgress items, resets
    /// state to Pending with probe retries cleared, keeps remediation
    /// attempts, then runs the normal processing path.
    pub async fn gui_recheck(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let mut item = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        if Self::gui_item_busy(&item, now_ms) {
            return Err(EngineError::Conflict("item_busy".to_string()));
        }
        let original_updated_at = item.updated_at;
        self.refresh_derivation_for_gui(&mut item).await;
        self.persist_gui_derivation_and_reset(item_key, original_updated_at, &item, None, now_ms)
            .await?;
        self.process_item(item_key, now_ms).await
    }

    /// GUI explicit force remediation (§7): requires effective Enforce,
    /// refuses leased/InProgress items, resets to Pending due now, and
    /// keeps remediation attempts and normal guards/caps.
    pub async fn gui_force_remediate(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<ProcessResult, EngineError> {
        let mut item = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        if self.effective_mode() != EngineMode::Enforce {
            return Err(EngineError::Conflict("dry_run_active".to_string()));
        }
        if Self::gui_item_busy(&item, now_ms) {
            return Err(EngineError::Conflict("item_busy".to_string()));
        }
        let original_updated_at = item.updated_at;
        self.refresh_derivation_for_gui(&mut item).await;
        if self.effective_mode() != EngineMode::Enforce {
            return Err(EngineError::Conflict("dry_run_active".to_string()));
        }
        self.persist_gui_derivation_and_reset(
            item_key,
            original_updated_at,
            &item,
            Some(now_ms),
            now_ms,
        )
        .await?;
        self.process_item(item_key, now_ms).await
    }

    /// GUI explicit delete-file action (§7). Calls only the *arr API and
    /// records a `delete_file` action; never changes item state or unlinks
    /// local files.
    pub async fn gui_delete_file(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<GuiDeleteResult, EngineError> {
        let item = self
            .store
            .get_item(item_key)
            .await?
            .ok_or_else(|| EngineError::ItemNotFound(item_key.to_string()))?;
        let Some(file_id) = item.file_id else {
            return Err(EngineError::Conflict("no_file_id".to_string()));
        };
        let client = self.arr_client(&item.instance)?;
        let (outcome, action_outcome, message, detail_json) =
            match client.delete_file(item.kind, file_id).await {
                Ok(DeleteOutcome::Deleted) => (
                    "deleted",
                    ActionOutcome::Success,
                    String::new(),
                    r#"{"source":"gui"}"#.to_string(),
                ),
                Ok(DeleteOutcome::AlreadyGone) => (
                    "already_gone",
                    ActionOutcome::NoOp,
                    String::new(),
                    r#"{"source":"gui"}"#.to_string(),
                ),
                Ok(DeleteOutcome::Rejected { status, message }) => {
                    let redacted = redact(&message, &self.redactor);
                    let detail = format!(
                        r#"{{"source":"gui","status":{},"message":{}}}"#,
                        status,
                        serde_json::to_string(&redacted).unwrap_or_else(|_| "\"\"".to_string())
                    );
                    ("rejected", ActionOutcome::Rejected, redacted, detail)
                }
                Err(error) if error.kind == ArrErrorKind::NotFound => (
                    "already_gone",
                    ActionOutcome::NoOp,
                    String::new(),
                    r#"{"source":"gui"}"#.to_string(),
                ),
                Err(error) => {
                    let redacted = redact(&error.message, &self.redactor);
                    let message_json =
                        serde_json::to_string(&redacted).unwrap_or_else(|_| "\"\"".to_string());
                    let detail = match error.status {
                        Some(status) => format!(
                            r#"{{"source":"gui","status":{},"message":{}}}"#,
                            status, message_json
                        ),
                        None => {
                            format!(r#"{{"source":"gui","message":{}}}"#, message_json)
                        }
                    };
                    ("error", ActionOutcome::Error, redacted, detail)
                }
            };
        self.store
            .insert_action(&NewAction {
                item_pk: item.pk,
                attempt_no: item.remediation_attempts,
                step: "delete_file".to_string(),
                outcome: action_outcome,
                detail_json,
                at: now_ms,
            })
            .await?;
        Ok(GuiDeleteResult {
            outcome: outcome.to_string(),
            message,
        })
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
