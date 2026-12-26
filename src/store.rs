//! SQLite ledger: schema, leases, transitions, notify dedup, probe cache (§13).

use crate::config::InstanceKind;
use crate::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use crate::probe::{ProbeCache, ProbeCacheKey, ProbeError, ProbeOutcome};
use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};
use sqlx::{Row, SqlitePool};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("store SQLx error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("store JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("store invalid value: {0}")]
    Invalid(String),
}

fn invalid(message: impl Into<String>) -> StoreError {
    StoreError::Invalid(message.into())
}

/// Lifecycle state stored verbatim PascalCase (§9.3 stored literals).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemState {
    Pending,
    InProgress,
    WaitingAction,
    DonePass,
    DoneUnknown,
    DoneExhausted,
    DoneManual,
    DoneGone,
    WouldRemediate,
}

impl ItemState {
    pub fn as_str(&self) -> &'static str {
        match self {
            ItemState::Pending => "Pending",
            ItemState::InProgress => "InProgress",
            ItemState::WaitingAction => "WaitingAction",
            ItemState::DonePass => "DonePass",
            ItemState::DoneUnknown => "DoneUnknown",
            ItemState::DoneExhausted => "DoneExhausted",
            ItemState::DoneManual => "DoneManual",
            ItemState::DoneGone => "DoneGone",
            ItemState::WouldRemediate => "WouldRemediate",
        }
    }
}

impl fmt::Display for ItemState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemState {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "Pending" => ItemState::Pending,
            "InProgress" => ItemState::InProgress,
            "WaitingAction" => ItemState::WaitingAction,
            "DonePass" => ItemState::DonePass,
            "DoneUnknown" => ItemState::DoneUnknown,
            "DoneExhausted" => ItemState::DoneExhausted,
            "DoneManual" => ItemState::DoneManual,
            "DoneGone" => ItemState::DoneGone,
            "WouldRemediate" => ItemState::WouldRemediate,
            other => return Err(invalid(format!("unknown item state {other:?}"))),
        })
    }
}

/// In-flight remediation step (§9.5.1); SQL strings are snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemediationStep {
    MarkFailed,
    DeleteFile,
    ArrSearch,
    HydraPush,
    FinalRecheck,
}

impl RemediationStep {
    pub fn as_str(&self) -> &'static str {
        match self {
            RemediationStep::MarkFailed => "mark_failed",
            RemediationStep::DeleteFile => "delete_file",
            RemediationStep::ArrSearch => "arr_search",
            RemediationStep::HydraPush => "hydra_push",
            RemediationStep::FinalRecheck => "final_recheck",
        }
    }
}

impl fmt::Display for RemediationStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RemediationStep {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "mark_failed" => RemediationStep::MarkFailed,
            "delete_file" => RemediationStep::DeleteFile,
            "arr_search" => RemediationStep::ArrSearch,
            "hydra_push" => RemediationStep::HydraPush,
            "final_recheck" => RemediationStep::FinalRecheck,
            other => return Err(invalid(format!("unknown remediation step {other:?}"))),
        })
    }
}

/// Ladder step to run after a successful `final_recheck` (§9.5.1).
/// `Option::None` writes SQL `NULL`, never `""` or `"null"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecheckNextStep {
    MarkFailed,
    DeleteFile,
    ArrSearch,
    HydraPush,
}

impl RecheckNextStep {
    pub fn as_str(&self) -> &'static str {
        match self {
            RecheckNextStep::MarkFailed => "mark_failed",
            RecheckNextStep::DeleteFile => "delete_file",
            RecheckNextStep::ArrSearch => "arr_search",
            RecheckNextStep::HydraPush => "hydra_push",
        }
    }
    pub fn to_remediation_step(&self) -> RemediationStep {
        match self {
            RecheckNextStep::MarkFailed => RemediationStep::MarkFailed,
            RecheckNextStep::DeleteFile => RemediationStep::DeleteFile,
            RecheckNextStep::ArrSearch => RemediationStep::ArrSearch,
            RecheckNextStep::HydraPush => RemediationStep::HydraPush,
        }
    }
}

impl fmt::Display for RecheckNextStep {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RecheckNextStep {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "mark_failed" => RecheckNextStep::MarkFailed,
            "delete_file" => RecheckNextStep::DeleteFile,
            "arr_search" => RecheckNextStep::ArrSearch,
            "hydra_push" => RecheckNextStep::HydraPush,
            other => return Err(invalid(format!("unknown recheck next step {other:?}"))),
        })
    }
}

impl From<RemediationStep> for Option<RecheckNextStep> {
    fn from(step: RemediationStep) -> Self {
        match step {
            RemediationStep::MarkFailed => Some(RecheckNextStep::MarkFailed),
            RemediationStep::DeleteFile => Some(RecheckNextStep::DeleteFile),
            RemediationStep::ArrSearch => Some(RecheckNextStep::ArrSearch),
            RemediationStep::HydraPush => Some(RecheckNextStep::HydraPush),
            RemediationStep::FinalRecheck => None,
        }
    }
}

/// Action outcome (§9.5.1 plus `all_replacements_wrong` / `no_grab`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionOutcome {
    Success,
    Rejected,
    Error,
    NoOp,
    Intent,
    AllReplacementsWrong,
    NoGrab,
}

impl ActionOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            ActionOutcome::Success => "success",
            ActionOutcome::Rejected => "rejected",
            ActionOutcome::Error => "error",
            ActionOutcome::NoOp => "no_op",
            ActionOutcome::Intent => "intent",
            ActionOutcome::AllReplacementsWrong => "all_replacements_wrong",
            ActionOutcome::NoGrab => "no_grab",
        }
    }
}

impl fmt::Display for ActionOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ActionOutcome {
    type Err = StoreError;
    fn from_str(s: &str) -> Result<Self, StoreError> {
        Ok(match s {
            "success" => ActionOutcome::Success,
            "rejected" => ActionOutcome::Rejected,
            "error" => ActionOutcome::Error,
            "no_op" => ActionOutcome::NoOp,
            "intent" => ActionOutcome::Intent,
            "all_replacements_wrong" => ActionOutcome::AllReplacementsWrong,
            "no_grab" => ActionOutcome::NoGrab,
            other => return Err(invalid(format!("unknown action outcome {other:?}"))),
        })
    }
}

fn kind_str(kind: InstanceKind) -> &'static str {
    match kind {
        InstanceKind::Sonarr => "sonarr",
        InstanceKind::Radarr => "radarr",
    }
}

fn parse_kind(s: &str) -> Result<InstanceKind, StoreError> {
    match s {
        "sonarr" => Ok(InstanceKind::Sonarr),
        "radarr" => Ok(InstanceKind::Radarr),
        other => Err(invalid(format!("unknown instance kind {other:?}"))),
    }
}

/// `instance|kind|media_id|sorted(episode_ids).join(",")` (§9.5).
/// Duplicate episode ids collapse after sorting.
pub fn make_item_key(
    instance_name: &str,
    kind: InstanceKind,
    media_id: i64,
    episode_ids: &[i64],
) -> String {
    let mut ids: Vec<i64> = episode_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let joined = ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}|{}|{}|{}",
        instance_name,
        kind_str(kind),
        media_id,
        joined
    )
}

/// Local-stat fingerprint: `L|instance|kind|file_id|path|size|mtime_ns|inode|ctime_ns` (§9.4).
#[allow(clippy::too_many_arguments)]
pub fn local_fingerprint(
    instance: &str,
    kind: InstanceKind,
    file_id: i64,
    path: &str,
    size: i64,
    mtime_ns: i64,
    inode: i64,
    ctime_ns: i64,
) -> String {
    format!(
        "L|{}|{}|{}|{}|{}|{}|{}|{}",
        instance,
        kind_str(kind),
        file_id,
        path,
        size,
        mtime_ns,
        inode,
        ctime_ns
    )
}

/// *arr-reported fingerprint: `A|instance|kind|file_id|path|size|mtime`
/// when size and mtime are both present, else size only (§9.4).
pub fn arr_fingerprint(
    instance: &str,
    kind: InstanceKind,
    file_id: i64,
    path: &str,
    size: Option<i64>,
    mtime: Option<i64>,
) -> String {
    let mut out = format!("A|{}|{}|{}|{}", instance, kind_str(kind), file_id, path);
    if let Some(size) = size {
        out.push_str(&format!("|{size}"));
        if let Some(mtime) = mtime {
            out.push_str(&format!("|{mtime}"));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRow {
    pub pk: i64,
    pub item_key: String,
    pub instance: String,
    pub kind: InstanceKind,
    pub media_id: i64,
    pub title: String,
    pub episode_label: Option<String>,
    pub episode_ids_json: String,
    pub file_id: Option<i64>,
    pub download_id: Option<String>,
    pub history_id: Option<i64>,
    pub path: Option<String>,
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    pub inode: Option<i64>,
    pub ctime_ns: Option<i64>,
    pub file_fingerprint: Option<String>,
    pub expected_json: String,
    pub check_mode: CheckMode,
    pub verdict: Option<Verdict>,
    pub reason: Option<ReasonCode>,
    pub evidence_source: Option<EvidenceSource>,
    pub corroboration_json: Option<String>,
    pub audio_json: String,
    pub subtitles_json: String,
    pub state: ItemState,
    pub probe_retries: u32,
    pub remediation_attempts: u32,
    pub guard_stops: u32,
    pub next_action_at: Option<i64>,
    pub current_step: Option<RemediationStep>,
    pub recheck_next_step: Option<RecheckNextStep>,
    pub arr_command_id: Option<i64>,
    pub arr_search_issued_at: Option<i64>,
    pub round_started_at: Option<i64>,
    pub annotation: Option<String>,
    /// Set when derivation ran against an incomplete boot cache (or the
    /// real quality profile could not be resolved at revival); terminal
    /// Unknowns carrying it are revived once derivation can complete.
    pub cache_incomplete: bool,
    pub lease_owner: Option<String>,
    pub lease_expires_at: Option<i64>,
    pub first_seen_at: i64,
    pub updated_at: i64,
}

/// Insert payload for `upsert_item`. On conflict by `item_key` only the
/// identity/file/expected/annotation columns refresh; counters, verdict,
/// state, resume steps, and lease of the existing row are preserved
/// (use `save_item` / `apply_new_file_identity` for those transitions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemSeed {
    pub item_key: String,
    pub instance: String,
    pub kind: InstanceKind,
    pub media_id: i64,
    pub title: String,
    pub episode_label: Option<String>,
    pub episode_ids_json: String,
    pub file_id: Option<i64>,
    pub download_id: Option<String>,
    pub history_id: Option<i64>,
    pub path: Option<String>,
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    pub inode: Option<i64>,
    pub ctime_ns: Option<i64>,
    pub file_fingerprint: Option<String>,
    pub expected_json: String,
    pub check_mode: CheckMode,
    pub verdict: Option<Verdict>,
    pub reason: Option<ReasonCode>,
    pub evidence_source: Option<EvidenceSource>,
    pub corroboration_json: Option<String>,
    pub state: ItemState,
    pub next_action_at: Option<i64>,
    pub annotation: Option<String>,
    pub cache_incomplete: bool,
}

/// Complete current-file identity for `apply_new_file_identity`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileIdentity {
    pub file_id: Option<i64>,
    pub download_id: Option<String>,
    pub history_id: Option<i64>,
    pub path: Option<String>,
    pub size: Option<i64>,
    pub mtime_ns: Option<i64>,
    pub inode: Option<i64>,
    pub ctime_ns: Option<i64>,
    pub file_fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCheckRow {
    pub file_fingerprint: String,
    pub item_pk: i64,
    pub verdict: Option<Verdict>,
    pub reason: Option<ReasonCode>,
    pub evidence_source: Option<EvidenceSource>,
    pub corroboration_json: Option<String>,
    pub audio_json: String,
    pub subtitles_json: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRow {
    pub id: i64,
    pub item_pk: i64,
    pub attempt_no: u32,
    pub step: String,
    pub outcome: ActionOutcome,
    pub detail_json: String,
    pub at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiInstanceRow {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub url_base: String,
    pub api_key: String,
    pub default_languages_json: Option<String>,
    pub check_mode: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiInstanceSeed {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub url_base: String,
    pub api_key: String,
    pub default_languages_json: Option<String>,
    pub check_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiInstanceWrite {
    pub name: String,
    pub kind: String,
    pub base_url: String,
    pub url_base: String,
    pub api_key: Option<String>,
    pub default_languages_json: Option<String>,
    pub check_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiOverrideRow {
    pub id: i64,
    pub scope: String,
    pub instance: String,
    pub kind: String,
    pub match_type: String,
    pub match_value: String,
    pub languages_json: Option<String>,
    pub check_mode: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiOverrideWrite {
    pub scope: String,
    pub instance: String,
    pub kind: String,
    pub match_type: String,
    pub match_value: String,
    pub languages_json: Option<String>,
    pub check_mode: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemFilter {
    pub instance: Option<String>,
    pub state: Option<String>,
    pub verdict: Option<String>,
    pub limit: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionWithItem {
    pub action: ActionRow,
    pub item_key: String,
    pub title: String,
    pub kind: String,
    pub instance: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAction {
    pub item_pk: i64,
    pub attempt_no: u32,
    pub step: String,
    pub outcome: ActionOutcome,
    pub detail_json: String,
    pub at: i64,
}

/// Outbound-notify dedup tuple (§14 pinned values; engine passes them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyDedup {
    pub item_key: String,
    pub state: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeCacheRow {
    pub cache_key: String,
    pub result_json: String,
    pub ffprobe_version: String,
    pub probed_at: i64,
}

const ITEM_COLUMNS: &str = "pk, item_key, instance, kind, media_id, title, episode_label, \
    episode_ids_json, file_id, download_id, history_id, path, size, mtime_ns, inode, ctime_ns, \
    file_fingerprint, expected_json, check_mode, verdict, reason, evidence_source, \
    corroboration_json, audio_json, subtitles_json, state, probe_retries, remediation_attempts, \
    guard_stops, next_action_at, current_step, recheck_next_step, arr_command_id, \
    arr_search_issued_at, round_started_at, annotation, cache_incomplete, lease_owner, \
    lease_expires_at, first_seen_at, updated_at";

fn enum_text<T: Serialize>(value: &Option<T>) -> Option<String> {
    value.as_ref().map(|v| {
        serde_json::to_string(v)
            .unwrap_or_default()
            .trim_matches('"')
            .to_string()
    })
}

fn parse_verdict(s: Option<String>) -> Result<Option<Verdict>, StoreError> {
    match s {
        None => Ok(None),
        Some(text) => Ok(Some(
            serde_json::from_str(&format!("\"{text}\""))
                .map_err(|_| invalid(format!("unknown verdict {text:?}")))?,
        )),
    }
}

fn parse_reason(s: Option<String>) -> Result<Option<ReasonCode>, StoreError> {
    match s {
        None => Ok(None),
        Some(text) => Ok(Some(
            serde_json::from_str(&format!("\"{text}\""))
                .map_err(|_| invalid(format!("unknown reason code {text:?}")))?,
        )),
    }
}

fn parse_evidence_source(s: Option<String>) -> Result<Option<EvidenceSource>, StoreError> {
    match s {
        None => Ok(None),
        Some(text) => Ok(Some(
            serde_json::from_str(&format!("\"{text}\""))
                .map_err(|_| invalid(format!("unknown evidence source {text:?}")))?,
        )),
    }
}

fn parse_check_mode(s: String) -> Result<CheckMode, StoreError> {
    serde_json::from_str(&format!("\"{s}\""))
        .map_err(|_| invalid(format!("unknown check mode {s:?}")))
}

fn to_u32(value: i64, column: &str) -> Result<u32, StoreError> {
    u32::try_from(value).map_err(|_| invalid(format!("column {column} out of range: {value}")))
}

const GUI_INSTANCE_COLUMNS: &str = "name, kind, base_url, url_base, api_key, \
    default_languages_json, check_mode, created_at, updated_at";

fn gui_instance_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<GuiInstanceRow, StoreError> {
    Ok(GuiInstanceRow {
        name: row.try_get("name")?,
        kind: row.try_get("kind")?,
        base_url: row.try_get("base_url")?,
        url_base: row.try_get("url_base")?,
        api_key: row.try_get("api_key")?,
        default_languages_json: row.try_get("default_languages_json")?,
        check_mode: row.try_get("check_mode")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn gui_override_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<GuiOverrideRow, StoreError> {
    Ok(GuiOverrideRow {
        id: row.try_get("id")?,
        scope: row.try_get("scope")?,
        instance: row.try_get("instance")?,
        kind: row.try_get("kind")?,
        match_type: row.try_get("match_type")?,
        match_value: row.try_get("match_value")?,
        languages_json: row.try_get("languages_json")?,
        check_mode: row.try_get("check_mode")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn file_check_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<FileCheckRow, StoreError> {
    Ok(FileCheckRow {
        file_fingerprint: row.try_get("file_fingerprint")?,
        item_pk: row.try_get("item_pk")?,
        verdict: parse_verdict(row.try_get("verdict")?)?,
        reason: parse_reason(row.try_get("reason")?)?,
        evidence_source: parse_evidence_source(row.try_get("evidence_source")?)?,
        corroboration_json: row.try_get("corroboration_json")?,
        audio_json: row.try_get("audio_json")?,
        subtitles_json: row.try_get("subtitles_json")?,
        at: row.try_get("at")?,
    })
}

fn item_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ItemRow, StoreError> {
    let get = |name: &str| row.try_get::<Option<String>, _>(name);
    let current_step_text: Option<String> = get("current_step")?;
    let recheck_text: Option<String> = get("recheck_next_step")?;
    Ok(ItemRow {
        pk: row.try_get("pk")?,
        item_key: row.try_get("item_key")?,
        instance: row.try_get("instance")?,
        kind: parse_kind(&row.try_get::<String, _>("kind")?)?,
        media_id: row.try_get("media_id")?,
        title: row.try_get("title")?,
        episode_label: row.try_get("episode_label")?,
        episode_ids_json: row.try_get("episode_ids_json")?,
        file_id: row.try_get("file_id")?,
        download_id: row.try_get("download_id")?,
        history_id: row.try_get("history_id")?,
        path: row.try_get("path")?,
        size: row.try_get("size")?,
        mtime_ns: row.try_get("mtime_ns")?,
        inode: row.try_get("inode")?,
        ctime_ns: row.try_get("ctime_ns")?,
        file_fingerprint: row.try_get("file_fingerprint")?,
        expected_json: row.try_get("expected_json")?,
        check_mode: parse_check_mode(row.try_get("check_mode")?)?,
        verdict: parse_verdict(row.try_get("verdict")?)?,
        reason: parse_reason(row.try_get("reason")?)?,
        evidence_source: parse_evidence_source(row.try_get("evidence_source")?)?,
        corroboration_json: row.try_get("corroboration_json")?,
        audio_json: row.try_get("audio_json")?,
        subtitles_json: row.try_get("subtitles_json")?,
        state: ItemState::from_str(&row.try_get::<String, _>("state")?)?,
        probe_retries: to_u32(row.try_get("probe_retries")?, "probe_retries")?,
        remediation_attempts: to_u32(row.try_get("remediation_attempts")?, "remediation_attempts")?,
        guard_stops: to_u32(row.try_get("guard_stops")?, "guard_stops")?,
        next_action_at: row.try_get("next_action_at")?,
        current_step: match current_step_text {
            None => None,
            Some(text) => Some(RemediationStep::from_str(&text)?),
        },
        recheck_next_step: match recheck_text {
            None => None,
            Some(text) => Some(RecheckNextStep::from_str(&text)?),
        },
        arr_command_id: row.try_get("arr_command_id")?,
        arr_search_issued_at: row.try_get("arr_search_issued_at")?,
        round_started_at: row.try_get("round_started_at")?,
        annotation: row.try_get("annotation")?,
        cache_incomplete: row.try_get::<i64, _>("cache_incomplete")? != 0,
        lease_owner: row.try_get("lease_owner")?,
        lease_expires_at: row.try_get("lease_expires_at")?,
        first_seen_at: row.try_get("first_seen_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Extracts `(table, column)` from one 0005 `ALTER TABLE ... ADD COLUMN` line.
fn migration_0005_column(statement: &str) -> Result<(&str, &str), StoreError> {
    let statement = statement.trim_end_matches(';').trim();
    let (table, column_def) = statement
        .strip_prefix("ALTER TABLE ")
        .and_then(|rest| rest.split_once(" ADD COLUMN "))
        .ok_or_else(|| invalid(format!("unexpected 0005 migration statement: {statement}")))?;
    let (column, _) = column_def
        .trim_start()
        .split_once(' ')
        .ok_or_else(|| invalid(format!("unexpected 0005 migration statement: {statement}")))?;
    Ok((table.trim(), column.trim()))
}

#[derive(Debug, Clone)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    pub async fn open(path: &Path) -> Result<Store, StoreError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5));
        let pool = SqlitePool::connect_with(options).await?;
        // Embedded migration (0001_init); every statement is idempotent
        // (`IF NOT EXISTS`) so re-opening an existing ledger is a no-op.
        sqlx::raw_sql(include_str!("../migrations/0001_init.sql"))
            .execute(&pool)
            .await?;
        // Migration 0002 (cache_incomplete): ALTER TABLE is not repeatable,
        // so apply it only when the column is absent (pre-0002 ledgers).
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('items')")
                .fetch_all(&pool)
                .await?;
        if !columns.iter().any(|name| name == "cache_incomplete") {
            sqlx::raw_sql(include_str!("../migrations/0002_cache_incomplete.sql"))
                .execute(&pool)
                .await?;
        }
        // Migration 0003 (GUI): every statement is idempotent
        // (`CREATE TABLE IF NOT EXISTS`).
        sqlx::raw_sql(include_str!("../migrations/0003_gui.sql"))
            .execute(&pool)
            .await?;
        // Migration 0004 (GUI instances): idempotent `CREATE TABLE IF NOT EXISTS`.
        sqlx::raw_sql(include_str!("../migrations/0004_instances.sql"))
            .execute(&pool)
            .await?;
        // Migration 0005 (language evidence): ALTER TABLE is not repeatable,
        // so check each column independently and add only the missing ones.
        // `BEGIN IMMEDIATE` takes the write lock before the checks, so
        // concurrent opens serialize and re-check inside the same transaction.
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        for statement in include_str!("../migrations/0005_language_evidence.sql")
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            let (table, column) = migration_0005_column(statement)?;
            let columns: Vec<String> =
                sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
                    .fetch_all(&mut *tx)
                    .await?;
            if !columns.iter().any(|name| name == column) {
                sqlx::query(statement).execute(&mut *tx).await?;
            }
        }
        tx.commit().await?;
        Ok(Store { pool })
    }

    pub async fn ping(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// Claim under an explicit `BEGIN IMMEDIATE` transaction (§9.5):
    /// the write lock is taken before the UPDATE so a concurrent claim
    /// waits and then sees 0 rows updated instead of failing with
    /// `SQLITE_BUSY` on a deferred lock upgrade. Exactly one row
    /// updated means the claim succeeded.
    pub async fn claim_item(
        &self,
        item_key: &str,
        lease_owner: &str,
        now_ms: i64,
        lease_secs: i64,
    ) -> Result<bool, StoreError> {
        let expires = now_ms.saturating_add(lease_secs.saturating_mul(1000));
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let result = sqlx::query(
            "UPDATE items SET state='InProgress', lease_owner=?, lease_expires_at=?, updated_at=? \
             WHERE item_key=? AND (state != 'InProgress' OR lease_expires_at < ?)",
        )
        .bind(lease_owner)
        .bind(expires)
        .bind(now_ms)
        .bind(item_key)
        .bind(now_ms)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }

    /// Atomically applies GUI re-derivation output and resets the item for
    /// processing. Updates only the derivation/reset fields so a stale row
    /// cannot overwrite identity, progress, or lease changes. Returns false
    /// when the row is missing, changed since `expected_updated_at`, or busy
    /// (InProgress or an unexpired/indefinite lease), leaving it untouched.
    #[allow(clippy::too_many_arguments)]
    pub async fn gui_apply_derivation_and_reset(
        &self,
        item_key: &str,
        expected_updated_at: i64,
        expected_json: &str,
        check_mode: CheckMode,
        cache_incomplete: bool,
        next_action_at: Option<i64>,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE items SET expected_json=?, check_mode=?, cache_incomplete=?, state='Pending', \
             next_action_at=?, probe_retries=0, current_step=NULL, recheck_next_step=NULL, \
             arr_command_id=NULL, arr_search_issued_at=NULL, round_started_at=NULL, \
             lease_owner=NULL, lease_expires_at=NULL, updated_at=? \
             WHERE item_key=? AND updated_at=? AND state != 'InProgress' AND \
             (lease_owner IS NULL OR (lease_expires_at IS NOT NULL AND lease_expires_at < ?))",
        )
        .bind(expected_json)
        .bind(enum_text(&Some(check_mode)).unwrap_or_default())
        .bind(cache_incomplete as i64)
        .bind(next_action_at)
        .bind(now_ms)
        .bind(item_key)
        .bind(expected_updated_at)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Release the lease before a durable wait (§9.5): an `InProgress`
    /// row moves to `WaitingAction`; terminal/other states keep their
    /// state and only lose the lease fields.
    pub async fn release_lease(&self, item_key: &str, now_ms: i64) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE items SET state=CASE WHEN state='InProgress' THEN 'WaitingAction' ELSE state END, \
             lease_owner=NULL, lease_expires_at=NULL, updated_at=? WHERE item_key=?",
        )
        .bind(now_ms)
        .bind(item_key)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Inserts a seed only when its `item_key` is absent. Returns `true` for
    /// a new row and `false` when another writer already created the key.
    pub async fn insert_item_if_absent(
        &self,
        seed: &ItemSeed,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "INSERT INTO items (item_key, instance, kind, media_id, title, episode_label, \
             episode_ids_json, file_id, download_id, history_id, path, size, mtime_ns, inode, \
             ctime_ns, file_fingerprint, expected_json, check_mode, verdict, reason, \
             evidence_source, corroboration_json, state, next_action_at, annotation, cache_incomplete, \
             first_seen_at, updated_at) \
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(item_key) DO NOTHING",
        )
        .bind(&seed.item_key)
        .bind(&seed.instance)
        .bind(kind_str(seed.kind))
        .bind(seed.media_id)
        .bind(&seed.title)
        .bind(&seed.episode_label)
        .bind(&seed.episode_ids_json)
        .bind(seed.file_id)
        .bind(&seed.download_id)
        .bind(seed.history_id)
        .bind(&seed.path)
        .bind(seed.size)
        .bind(seed.mtime_ns)
        .bind(seed.inode)
        .bind(seed.ctime_ns)
        .bind(&seed.file_fingerprint)
        .bind(&seed.expected_json)
        .bind(enum_text(&Some(seed.check_mode)).unwrap_or_default())
        .bind(enum_text(&seed.verdict))
        .bind(enum_text(&seed.reason))
        .bind(enum_text(&seed.evidence_source))
        .bind(&seed.corroboration_json)
        .bind(seed.state.as_str())
        .bind(seed.next_action_at)
        .bind(&seed.annotation)
        .bind(seed.cache_incomplete as i64)
        .bind(now_ms)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Saves a row only while its `updated_at` matches and it is not busy
    /// (`Pending`, `WaitingAction`, `InProgress`, or an active lease).
    pub async fn update_item_if_not_busy(
        &self,
        item: &ItemRow,
        expected_updated_at: i64,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let available: Option<i64> = sqlx::query_scalar(
            "SELECT pk FROM items WHERE pk=? AND updated_at=? \
             AND state NOT IN ('Pending','InProgress','WaitingAction') \
             AND (lease_owner IS NULL OR lease_expires_at IS NULL OR lease_expires_at < ?)",
        )
        .bind(item.pk)
        .bind(expected_updated_at)
        .bind(now_ms)
        .fetch_optional(&mut *tx)
        .await?;
        if available.is_none() {
            tx.rollback().await?;
            return Ok(false);
        }
        self.update_item_row(&mut tx, item, now_ms).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Refreshes derivation fields for a `Pending` library-scan row.
    /// Preserves state, retry counters, schedules, and lease fields.
    pub async fn update_pending_library_derivation(
        &self,
        item_key: &str,
        expected_updated_at: i64,
        expected_json: &str,
        check_mode: CheckMode,
        cache_incomplete: bool,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE items SET expected_json=?, check_mode=?, cache_incomplete=?, updated_at=? \
             WHERE item_key=? AND updated_at=? AND state='Pending' \
             AND annotation='library_scan'",
        )
        .bind(expected_json)
        .bind(enum_text(&Some(check_mode)).unwrap_or_default())
        .bind(cache_incomplete as i64)
        .bind(now_ms)
        .bind(item_key)
        .bind(expected_updated_at)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn upsert_item(&self, seed: &ItemSeed, now_ms: i64) -> Result<ItemRow, StoreError> {
        sqlx::query(
            "INSERT INTO items (item_key, instance, kind, media_id, title, episode_label, \
             episode_ids_json, file_id, download_id, history_id, path, size, mtime_ns, inode, \
             ctime_ns, file_fingerprint, expected_json, check_mode, verdict, reason, \
             evidence_source, corroboration_json, state, next_action_at, annotation, cache_incomplete, \
             first_seen_at, updated_at) \
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(item_key) DO UPDATE SET \
             instance=excluded.instance, kind=excluded.kind, media_id=excluded.media_id, \
             title=excluded.title, episode_label=excluded.episode_label, \
             episode_ids_json=excluded.episode_ids_json, file_id=excluded.file_id, \
             download_id=excluded.download_id, history_id=excluded.history_id, \
             path=excluded.path, size=excluded.size, mtime_ns=excluded.mtime_ns, \
             inode=excluded.inode, ctime_ns=excluded.ctime_ns, \
             file_fingerprint=excluded.file_fingerprint, expected_json=excluded.expected_json, \
             check_mode=excluded.check_mode, annotation=excluded.annotation, cache_incomplete=excluded.cache_incomplete, \
             updated_at=excluded.updated_at",
        )
        .bind(&seed.item_key)
        .bind(&seed.instance)
        .bind(kind_str(seed.kind))
        .bind(seed.media_id)
        .bind(&seed.title)
        .bind(&seed.episode_label)
        .bind(&seed.episode_ids_json)
        .bind(seed.file_id)
        .bind(&seed.download_id)
        .bind(seed.history_id)
        .bind(&seed.path)
        .bind(seed.size)
        .bind(seed.mtime_ns)
        .bind(seed.inode)
        .bind(seed.ctime_ns)
        .bind(&seed.file_fingerprint)
        .bind(&seed.expected_json)
        .bind(enum_text(&Some(seed.check_mode)).unwrap_or_default())
        .bind(enum_text(&seed.verdict))
        .bind(enum_text(&seed.reason))
        .bind(enum_text(&seed.evidence_source))
        .bind(&seed.corroboration_json)
        .bind(seed.state.as_str())
        .bind(seed.next_action_at)
        .bind(&seed.annotation)
        .bind(seed.cache_incomplete as i64)
        .bind(now_ms)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        self.get_item(&seed.item_key)
            .await?
            .ok_or_else(|| invalid("upserted item missing after insert"))
    }

    pub async fn get_item(&self, item_key: &str) -> Result<Option<ItemRow>, StoreError> {
        let row = sqlx::query(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE item_key=?"
        ))
        .bind(item_key)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => Ok(Some(item_from_row(&row)?)),
            None => Ok(None),
        }
    }

    pub async fn get_item_by_pk(&self, pk: i64) -> Result<Option<ItemRow>, StoreError> {
        let row = sqlx::query(&format!("SELECT {ITEM_COLUMNS} FROM items WHERE pk=?"))
            .bind(pk)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => Ok(Some(item_from_row(&row)?)),
            None => Ok(None),
        }
    }

    fn bind_item<'a>(
        mut query: sqlx::query::Query<'a, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'a>>,
        item: &'a ItemRow,
        now_ms: i64,
    ) -> sqlx::query::Query<'a, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'a>> {
        query = query
            .bind(&item.item_key)
            .bind(&item.instance)
            .bind(kind_str(item.kind))
            .bind(item.media_id)
            .bind(&item.title)
            .bind(&item.episode_label)
            .bind(&item.episode_ids_json)
            .bind(item.file_id)
            .bind(&item.download_id)
            .bind(item.history_id)
            .bind(&item.path)
            .bind(item.size)
            .bind(item.mtime_ns)
            .bind(item.inode)
            .bind(item.ctime_ns)
            .bind(&item.file_fingerprint)
            .bind(&item.expected_json)
            .bind(enum_text(&Some(item.check_mode)).unwrap_or_default())
            .bind(enum_text(&item.verdict))
            .bind(enum_text(&item.reason))
            .bind(enum_text(&item.evidence_source))
            .bind(&item.corroboration_json)
            .bind(&item.audio_json)
            .bind(&item.subtitles_json)
            .bind(item.state.as_str())
            .bind(item.probe_retries as i64)
            .bind(item.remediation_attempts as i64)
            .bind(item.guard_stops as i64)
            .bind(item.next_action_at)
            .bind(item.current_step.map(|s| s.as_str().to_string()))
            .bind(item.recheck_next_step.map(|s| s.as_str().to_string()))
            .bind(item.arr_command_id)
            .bind(item.arr_search_issued_at)
            .bind(item.round_started_at)
            .bind(&item.annotation)
            .bind(item.cache_incomplete as i64)
            .bind(&item.lease_owner)
            .bind(item.lease_expires_at)
            .bind(now_ms)
            .bind(item.pk);
        query
    }

    async fn update_item_row(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
        item: &ItemRow,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        let query = Self::bind_item(
            sqlx::query(
                "UPDATE items SET item_key=?, instance=?, kind=?, media_id=?, title=?, \
                 episode_label=?, episode_ids_json=?, file_id=?, download_id=?, history_id=?, \
                 path=?, size=?, mtime_ns=?, inode=?, ctime_ns=?, file_fingerprint=?, \
                 expected_json=?, check_mode=?, verdict=?, reason=?, evidence_source=?, \
                 corroboration_json=?, audio_json=?, subtitles_json=?, state=?, probe_retries=?, \
                 remediation_attempts=?, guard_stops=?, next_action_at=?, current_step=?, \
                 recheck_next_step=?, \
                 arr_command_id=?, arr_search_issued_at=?, round_started_at=?, annotation=?, \
                 cache_incomplete=?, lease_owner=?, lease_expires_at=?, updated_at=? WHERE pk=?",
            ),
            item,
            now_ms,
        );
        query.execute(&mut **tx).await?;
        Ok(())
    }

    pub async fn save_item(&self, item: &ItemRow, now_ms: i64) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        self.update_item_row(&mut tx, item, now_ms).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Update the item and insert the `notify_log` dedup row in one
    /// transaction. Returns whether the dedup row was new. This is the
    /// only `notify_log` writer. The transaction needs no
    /// `BEGIN IMMEDIATE`: its first statement is the UPDATE, so the
    /// write lock is taken before any read and the dedup insert sees
    /// a committed or current snapshot only.
    pub async fn save_item_and_notify(
        &self,
        item: &ItemRow,
        notify: Option<&NotifyDedup>,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        self.update_item_row(&mut tx, item, now_ms).await?;
        let inserted = match notify {
            None => false,
            Some(dedup) => {
                let result = sqlx::query(
                    "INSERT OR IGNORE INTO notify_log(item_key, state, reason, sent_at) \
                     VALUES (?,?,?,?)",
                )
                .bind(&dedup.item_key)
                .bind(&dedup.state)
                .bind(&dedup.reason)
                .bind(now_ms)
                .execute(&mut *tx)
                .await?;
                result.rows_affected() == 1
            }
        };
        tx.commit().await?;
        Ok(inserted)
    }

    pub async fn list_due_item_keys(&self, now_ms: i64) -> Result<Vec<String>, StoreError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT item_key FROM items \
             WHERE state IN ('Pending', 'InProgress', 'WaitingAction') \
             AND (state = 'Pending' \
                  OR (state = 'WaitingAction' AND next_action_at <= ?) \
                  OR (state = 'InProgress' AND lease_expires_at < ?)) \
             ORDER BY pk",
        )
        .bind(now_ms)
        .bind(now_ms)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn list_reconciliation_item_keys(
        &self,
        now_ms: i64,
    ) -> Result<Vec<String>, StoreError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT item_key FROM items WHERE state != 'DoneManual' \
             AND (annotation IS NULL OR annotation != 'library_scan') \
             AND (lease_owner IS NULL OR lease_expires_at < ?) ORDER BY pk",
        )
        .bind(now_ms)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn is_done_gone_eligible(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM items WHERE item_key=? \
             AND (lease_owner IS NULL OR lease_expires_at < ?) \
             AND current_step IS NULL \
             AND state IN ('Pending','DonePass','DoneUnknown','DoneExhausted','DoneManual','WouldRemediate'))",
        )
        .bind(item_key)
        .bind(now_ms)
        .fetch_one(&self.pool)
        .await?;
        Ok(eligible)
    }

    /// File-identity transition (§9.5): install the new file columns,
    /// clear resume/step/command and lease fields, reset `probe_retries`
    /// and `guard_stops`, keep `remediation_attempts`, state `Pending`.
    pub async fn apply_new_file_identity(
        &self,
        pk: i64,
        identity: &FileIdentity,
        now_ms: i64,
    ) -> Result<ItemRow, StoreError> {
        let result = sqlx::query(
            "UPDATE items SET file_id=?, download_id=?, history_id=?, path=?, size=?, \
             mtime_ns=?, inode=?, ctime_ns=?, file_fingerprint=?, state='Pending', \
             probe_retries=0, guard_stops=0, next_action_at=NULL, current_step=NULL, \
             recheck_next_step=NULL, arr_command_id=NULL, arr_search_issued_at=NULL, \
             lease_owner=NULL, lease_expires_at=NULL, updated_at=? WHERE pk=?",
        )
        .bind(identity.file_id)
        .bind(&identity.download_id)
        .bind(identity.history_id)
        .bind(&identity.path)
        .bind(identity.size)
        .bind(identity.mtime_ns)
        .bind(identity.inode)
        .bind(identity.ctime_ns)
        .bind(&identity.file_fingerprint)
        .bind(now_ms)
        .bind(pk)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(invalid(format!("item pk {pk} not found")));
        }
        self.get_item_by_pk(pk)
            .await?
            .ok_or_else(|| invalid(format!("item pk {pk} missing after update")))
    }

    /// Item keys of terminal `DoneUnknown(no_expected_language)` rows
    /// flagged `cache_incomplete=1` for one instance, in pk order.
    pub async fn list_cache_incomplete_unknown_keys(
        &self,
        instance: &str,
    ) -> Result<Vec<String>, StoreError> {
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT item_key FROM items WHERE instance=? AND state='DoneUnknown' \
             AND reason='no_expected_language' AND cache_incomplete=1 ORDER BY pk",
        )
        .bind(instance)
        .fetch_all(&self.pool)
        .await?;
        Ok(keys)
    }

    /// Revives one flagged terminal Unknown: back to `Pending`, flag
    /// cleared, `probe_retries` reset, resume/step/command and lease
    /// fields cleared, due at `now_ms`; `annotation`,
    /// `remediation_attempts`, and `guard_stops` are kept. Returns
    /// whether the row was flipped.
    pub async fn revive_cache_incomplete_unknown(
        &self,
        item_key: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let result = sqlx::query(
            "UPDATE items SET state='Pending', cache_incomplete=0, probe_retries=0, \
             next_action_at=?, current_step=NULL, recheck_next_step=NULL, \
             arr_command_id=NULL, arr_search_issued_at=NULL, round_started_at=NULL, \
             lease_owner=NULL, lease_expires_at=NULL, updated_at=? \
             WHERE item_key=? AND state='DoneUnknown' \
             AND reason='no_expected_language' AND cache_incomplete=1",
        )
        .bind(now_ms)
        .bind(now_ms)
        .bind(item_key)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn record_file_check(&self, check: &FileCheckRow) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO file_checks(file_fingerprint, item_pk, verdict, reason, \
             evidence_source, corroboration_json, audio_json, subtitles_json, at) \
             VALUES (?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(file_fingerprint) DO UPDATE SET \
             item_pk=excluded.item_pk, verdict=excluded.verdict, reason=excluded.reason, \
             evidence_source=excluded.evidence_source, \
             corroboration_json=excluded.corroboration_json, \
             audio_json=excluded.audio_json, subtitles_json=excluded.subtitles_json, \
             at=excluded.at",
        )
        .bind(&check.file_fingerprint)
        .bind(check.item_pk)
        .bind(enum_text(&check.verdict))
        .bind(enum_text(&check.reason))
        .bind(enum_text(&check.evidence_source))
        .bind(&check.corroboration_json)
        .bind(&check.audio_json)
        .bind(&check.subtitles_json)
        .bind(check.at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn insert_action(&self, action: &NewAction) -> Result<i64, StoreError> {
        let result = sqlx::query(
            "INSERT INTO actions(item_pk, attempt_no, step, outcome, detail_json, at) \
             VALUES (?,?,?,?,?,?)",
        )
        .bind(action.item_pk)
        .bind(action.attempt_no as i64)
        .bind(&action.step)
        .bind(action.outcome.as_str())
        .bind(&action.detail_json)
        .bind(action.at)
        .execute(&self.pool)
        .await?;
        Ok(result.last_insert_rowid())
    }

    pub async fn has_success_action(
        &self,
        item_pk: i64,
        attempt_no: u32,
        step: &str,
    ) -> Result<bool, StoreError> {
        let found: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM actions WHERE item_pk=? AND attempt_no=? \
             AND step=? AND outcome='success')",
        )
        .bind(item_pk)
        .bind(attempt_no as i64)
        .bind(step)
        .fetch_one(&self.pool)
        .await?;
        Ok(found)
    }

    pub async fn list_actions(&self, item_pk: i64) -> Result<Vec<ActionRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, item_pk, attempt_no, step, outcome, detail_json, at FROM actions \
             WHERE item_pk=? ORDER BY id",
        )
        .bind(item_pk)
        .fetch_all(&self.pool)
        .await?;
        let mut actions = Vec::with_capacity(rows.len());
        for row in rows {
            actions.push(ActionRow {
                id: row.try_get("id")?,
                item_pk: row.try_get("item_pk")?,
                attempt_no: to_u32(row.try_get("attempt_no")?, "attempt_no")?,
                step: row.try_get("step")?,
                outcome: ActionOutcome::from_str(&row.try_get::<String, _>("outcome")?)?,
                detail_json: row.try_get("detail_json")?,
                at: row.try_get("at")?,
            });
        }
        Ok(actions)
    }

    pub async fn get_gui_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let value: Option<String> =
            sqlx::query_scalar("SELECT value FROM gui_settings WHERE key=?")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(value)
    }

    pub async fn set_gui_setting(
        &self,
        key: &str,
        value: Option<&str>,
        now_ms: i64,
    ) -> Result<(), StoreError> {
        match value {
            Some(value) => {
                sqlx::query(
                    "INSERT INTO gui_settings(key, value, updated_at) VALUES (?,?,?) \
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value, \
                     updated_at=excluded.updated_at",
                )
                .bind(key)
                .bind(value)
                .bind(now_ms)
                .execute(&self.pool)
                .await?;
            }
            None => {
                sqlx::query("DELETE FROM gui_settings WHERE key=?")
                    .bind(key)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn seed_gui_instances_if_needed(
        &self,
        seeds: &[GuiInstanceSeed],
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let marker: Option<String> =
            sqlx::query_scalar("SELECT value FROM meta WHERE key='instances_seeded'")
                .fetch_optional(&mut *tx)
                .await?;
        if marker.is_some() {
            tx.commit().await?;
            return Ok(false);
        }
        let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM gui_instances")
            .fetch_one(&mut *tx)
            .await?;
        let mut seeded = false;
        if existing == 0 && !seeds.is_empty() {
            for seed in seeds {
                sqlx::query(
                    "INSERT INTO gui_instances (name, kind, base_url, url_base, api_key, \
                     default_languages_json, check_mode, created_at, updated_at) \
                     VALUES (?,?,?,?,?,?,?,?,?)",
                )
                .bind(&seed.name)
                .bind(&seed.kind)
                .bind(&seed.base_url)
                .bind(&seed.url_base)
                .bind(&seed.api_key)
                .bind(&seed.default_languages_json)
                .bind(&seed.check_mode)
                .bind(now_ms)
                .bind(now_ms)
                .execute(&mut *tx)
                .await?;
            }
            seeded = true;
        }
        sqlx::query(
            "INSERT INTO meta(key, value, updated_at) VALUES ('instances_seeded','1',?) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, \
             updated_at=excluded.updated_at",
        )
        .bind(now_ms)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(seeded)
    }

    pub async fn list_gui_instances(&self) -> Result<Vec<GuiInstanceRow>, StoreError> {
        let rows = sqlx::query(&format!(
            "SELECT {GUI_INSTANCE_COLUMNS} FROM gui_instances ORDER BY name"
        ))
        .fetch_all(&self.pool)
        .await?;
        let mut instances = Vec::with_capacity(rows.len());
        for row in rows {
            instances.push(gui_instance_from_row(&row)?);
        }
        Ok(instances)
    }

    pub async fn get_gui_instance(&self, name: &str) -> Result<Option<GuiInstanceRow>, StoreError> {
        let row = sqlx::query(&format!(
            "SELECT {GUI_INSTANCE_COLUMNS} FROM gui_instances WHERE name=?"
        ))
        .bind(name)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => Ok(Some(gui_instance_from_row(&row)?)),
            None => Ok(None),
        }
    }

    pub async fn upsert_gui_instance(
        &self,
        write: &GuiInstanceWrite,
        now_ms: i64,
    ) -> Result<GuiInstanceRow, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let existing_key: Option<String> =
            sqlx::query_scalar("SELECT api_key FROM gui_instances WHERE name=?")
                .bind(&write.name)
                .fetch_optional(&mut *tx)
                .await?;
        match existing_key {
            Some(old_key) => {
                let api_key = match write.api_key.as_deref() {
                    Some(key) if !key.is_empty() => key.to_string(),
                    _ => old_key,
                };
                sqlx::query(
                    "UPDATE gui_instances SET kind=?, base_url=?, url_base=?, api_key=?, \
                     default_languages_json=?, check_mode=?, updated_at=? WHERE name=?",
                )
                .bind(&write.kind)
                .bind(&write.base_url)
                .bind(&write.url_base)
                .bind(&api_key)
                .bind(&write.default_languages_json)
                .bind(&write.check_mode)
                .bind(now_ms)
                .bind(&write.name)
                .execute(&mut *tx)
                .await?;
            }
            None => {
                let Some(api_key) = write.api_key.as_deref().filter(|key| !key.is_empty()) else {
                    return Err(invalid(format!(
                        "api_key required to create instance {:?}",
                        write.name
                    )));
                };
                sqlx::query(
                    "INSERT INTO gui_instances (name, kind, base_url, url_base, api_key, \
                     default_languages_json, check_mode, created_at, updated_at) \
                     VALUES (?,?,?,?,?,?,?,?,?)",
                )
                .bind(&write.name)
                .bind(&write.kind)
                .bind(&write.base_url)
                .bind(&write.url_base)
                .bind(api_key)
                .bind(&write.default_languages_json)
                .bind(&write.check_mode)
                .bind(now_ms)
                .bind(now_ms)
                .execute(&mut *tx)
                .await?;
            }
        }
        let row = sqlx::query(&format!(
            "SELECT {GUI_INSTANCE_COLUMNS} FROM gui_instances WHERE name=?"
        ))
        .bind(&write.name)
        .fetch_one(&mut *tx)
        .await?;
        let result = gui_instance_from_row(&row)?;
        tx.commit().await?;
        Ok(result)
    }

    /// Inserts a new GUI instance only when the name does not exist. Returns
    /// `Ok(None)` when a row with that name already exists (create conflict).
    pub async fn create_gui_instance(
        &self,
        write: &GuiInstanceWrite,
        now_ms: i64,
    ) -> Result<Option<GuiInstanceRow>, StoreError> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let existing: Option<String> =
            sqlx::query_scalar("SELECT api_key FROM gui_instances WHERE name=?")
                .bind(&write.name)
                .fetch_optional(&mut *tx)
                .await?;
        if existing.is_some() {
            tx.commit().await?;
            return Ok(None);
        }
        let Some(api_key) = write.api_key.as_deref().filter(|key| !key.is_empty()) else {
            return Err(invalid(format!(
                "api_key required to create instance {:?}",
                write.name
            )));
        };
        sqlx::query(
            "INSERT INTO gui_instances (name, kind, base_url, url_base, api_key, \
             default_languages_json, check_mode, created_at, updated_at) \
             VALUES (?,?,?,?,?,?,?,?,?)",
        )
        .bind(&write.name)
        .bind(&write.kind)
        .bind(&write.base_url)
        .bind(&write.url_base)
        .bind(api_key)
        .bind(&write.default_languages_json)
        .bind(&write.check_mode)
        .bind(now_ms)
        .bind(now_ms)
        .execute(&mut *tx)
        .await?;
        let row = sqlx::query(&format!(
            "SELECT {GUI_INSTANCE_COLUMNS} FROM gui_instances WHERE name=?"
        ))
        .bind(&write.name)
        .fetch_one(&mut *tx)
        .await?;
        let result = gui_instance_from_row(&row)?;
        tx.commit().await?;
        Ok(Some(result))
    }

    pub async fn delete_gui_instance(&self, name: &str) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM gui_instances WHERE name=?")
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn list_gui_overrides(&self) -> Result<Vec<GuiOverrideRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, scope, instance, kind, match_type, match_value, languages_json, \
             check_mode, updated_at FROM gui_overrides ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut overrides = Vec::with_capacity(rows.len());
        for row in rows {
            overrides.push(gui_override_from_row(&row)?);
        }
        Ok(overrides)
    }

    pub async fn upsert_gui_override(
        &self,
        input: &GuiOverrideWrite,
        now_ms: i64,
    ) -> Result<GuiOverrideRow, StoreError> {
        sqlx::query(
            "INSERT INTO gui_overrides(scope, instance, kind, match_type, match_value, \
             languages_json, check_mode, updated_at) VALUES (?,?,?,?,?,?,?,?) \
             ON CONFLICT(scope, instance, kind, match_type, match_value) DO UPDATE SET \
             languages_json=excluded.languages_json, check_mode=excluded.check_mode, \
             updated_at=excluded.updated_at",
        )
        .bind(&input.scope)
        .bind(&input.instance)
        .bind(&input.kind)
        .bind(&input.match_type)
        .bind(&input.match_value)
        .bind(&input.languages_json)
        .bind(&input.check_mode)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        let row = sqlx::query(
            "SELECT id, scope, instance, kind, match_type, match_value, languages_json, \
             check_mode, updated_at FROM gui_overrides \
             WHERE scope=? AND instance=? AND kind=? AND match_type=? AND match_value=?",
        )
        .bind(&input.scope)
        .bind(&input.instance)
        .bind(&input.kind)
        .bind(&input.match_type)
        .bind(&input.match_value)
        .fetch_one(&self.pool)
        .await?;
        gui_override_from_row(&row)
    }

    pub async fn delete_gui_override(&self, id: i64) -> Result<bool, StoreError> {
        let result = sqlx::query("DELETE FROM gui_overrides WHERE id=?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    pub async fn list_items_filtered(
        &self,
        filter: &ItemFilter,
    ) -> Result<(Vec<ItemRow>, i64), StoreError> {
        let instance = filter.instance.as_deref();
        let state = filter.state.as_deref();
        let verdict = filter.verdict.as_deref();
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM items WHERE (? IS NULL OR instance=?) \
             AND (? IS NULL OR state=?) AND (? IS NULL OR verdict=?)",
        )
        .bind(instance)
        .bind(instance)
        .bind(state)
        .bind(state)
        .bind(verdict)
        .bind(verdict)
        .fetch_one(&self.pool)
        .await?;
        let limit = if filter.limit == 0 {
            100
        } else {
            filter.limit.clamp(1, 500)
        };
        let rows = sqlx::query(&format!(
            "SELECT {ITEM_COLUMNS} FROM items WHERE (? IS NULL OR instance=?) \
             AND (? IS NULL OR state=?) AND (? IS NULL OR verdict=?) \
             ORDER BY pk LIMIT ? OFFSET ?"
        ))
        .bind(instance)
        .bind(instance)
        .bind(state)
        .bind(state)
        .bind(verdict)
        .bind(verdict)
        .bind(limit as i64)
        .bind(filter.offset as i64)
        .fetch_all(&self.pool)
        .await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            items.push(item_from_row(&row)?);
        }
        Ok((items, total))
    }

    pub async fn state_counts(&self) -> Result<BTreeMap<String, i64>, StoreError> {
        let rows = sqlx::query("SELECT state, COUNT(*) AS cnt FROM items GROUP BY state")
            .fetch_all(&self.pool)
            .await?;
        let mut counts = BTreeMap::new();
        for row in rows {
            let state: String = row.try_get("state")?;
            let count: i64 = row.try_get("cnt")?;
            counts.insert(state, count);
        }
        Ok(counts)
    }

    pub async fn list_file_checks(&self, item_pk: i64) -> Result<Vec<FileCheckRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT file_fingerprint, item_pk, verdict, reason, evidence_source, \
             corroboration_json, audio_json, subtitles_json, at FROM file_checks WHERE item_pk=? \
             ORDER BY at, file_fingerprint",
        )
        .bind(item_pk)
        .fetch_all(&self.pool)
        .await?;
        let mut checks = Vec::with_capacity(rows.len());
        for row in rows {
            checks.push(file_check_from_row(&row)?);
        }
        Ok(checks)
    }

    pub async fn list_recent_actions(&self, limit: u32) -> Result<Vec<ActionWithItem>, StoreError> {
        let rows = sqlx::query(
            "SELECT a.id, a.item_pk, a.attempt_no, a.step, a.outcome, a.detail_json, a.at, \
             i.item_key, i.title, i.kind, i.instance FROM actions a \
             JOIN items i ON i.pk=a.item_pk ORDER BY a.at DESC, a.id DESC LIMIT ?",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        let mut actions = Vec::with_capacity(rows.len());
        for row in rows {
            actions.push(ActionWithItem {
                action: ActionRow {
                    id: row.try_get("id")?,
                    item_pk: row.try_get("item_pk")?,
                    attempt_no: to_u32(row.try_get("attempt_no")?, "attempt_no")?,
                    step: row.try_get("step")?,
                    outcome: ActionOutcome::from_str(&row.try_get::<String, _>("outcome")?)?,
                    detail_json: row.try_get("detail_json")?,
                    at: row.try_get("at")?,
                },
                item_key: row.try_get("item_key")?,
                title: row.try_get("title")?,
                kind: row.try_get("kind")?,
                instance: row.try_get("instance")?,
            });
        }
        Ok(actions)
    }

    pub async fn get_meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let value: Option<String> = sqlx::query_scalar("SELECT value FROM meta WHERE key=?")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(value)
    }

    pub async fn set_meta(&self, key: &str, value: &str, now_ms: i64) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO meta(key, value, updated_at) VALUES (?,?,?) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=excluded.updated_at",
        )
        .bind(key)
        .bind(value)
        .bind(now_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn probe_cache_get(&self, key: &str) -> Result<Option<ProbeCacheRow>, StoreError> {
        let row = sqlx::query(
            "SELECT cache_key, result_json, ffprobe_version, probed_at FROM probe_cache \
             WHERE cache_key=?",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(row) => Ok(Some(ProbeCacheRow {
                cache_key: row.try_get("cache_key")?,
                result_json: row.try_get("result_json")?,
                ffprobe_version: row.try_get("ffprobe_version")?,
                probed_at: row.try_get("probed_at")?,
            })),
            None => Ok(None),
        }
    }

    pub async fn probe_cache_put(&self, row: &ProbeCacheRow) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR REPLACE INTO probe_cache(cache_key, result_json, ffprobe_version, probed_at) \
             VALUES (?,?,?,?)",
        )
        .bind(&row.cache_key)
        .bind(&row.result_json)
        .bind(&row.ffprobe_version)
        .bind(row.probed_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// `ProbeCache` port backed by the ledger. `probed_at` is stamped here
/// with `Utc::now().timestamp_millis()` because the trait has no clock.
#[async_trait]
impl ProbeCache for Store {
    async fn probe_cache_get(
        &self,
        key: &ProbeCacheKey,
    ) -> Result<Option<ProbeOutcome>, ProbeError> {
        let row = self
            .probe_cache_get(key.as_str())
            .await
            .map_err(|e| ProbeError::Cache(e.to_string()))?;
        match row {
            None => Ok(None),
            Some(row) => {
                let outcome: ProbeOutcome = serde_json::from_str(&row.result_json)
                    .map_err(|e| ProbeError::Cache(e.to_string()))?;
                Ok(Some(outcome))
            }
        }
    }

    async fn probe_cache_put(
        &self,
        key: &ProbeCacheKey,
        outcome: &ProbeOutcome,
    ) -> Result<(), ProbeError> {
        let result_json =
            serde_json::to_string(outcome).map_err(|e| ProbeError::Cache(e.to_string()))?;
        self.probe_cache_put(&ProbeCacheRow {
            cache_key: key.as_str().to_string(),
            result_json,
            ffprobe_version: key.ffprobe_version.clone(),
            probed_at: Utc::now().timestamp_millis(),
        })
        .await
        .map_err(|e| ProbeError::Cache(e.to_string()))
    }
}
