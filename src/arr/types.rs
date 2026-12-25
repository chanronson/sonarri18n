//! Tolerant *arr v3 API response types, error kinds, and request types.
//!
//! API response shapes are unverified (§12, §20), so every response struct
//! uses serde defaults/aliases and tolerant custom deserializers, and never
//! attaches `deny_unknown_fields`.

use crate::evidence::RawMediaInfo;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrErrorKind {
    Unauthorized,
    NotFound,
    #[serde(rename = "http_5xx")]
    Http5xx,
    Rejected,
    BadPayload,
    Timeout,
    Connection,
    Unsupported,
}

impl std::fmt::Display for ArrErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            ArrErrorKind::Unauthorized => "unauthorized",
            ArrErrorKind::NotFound => "not_found",
            ArrErrorKind::Http5xx => "http_5xx",
            ArrErrorKind::Rejected => "rejected",
            ArrErrorKind::BadPayload => "bad_payload",
            ArrErrorKind::Timeout => "timeout",
            ArrErrorKind::Connection => "connection",
            ArrErrorKind::Unsupported => "unsupported",
        };
        f.write_str(s)
    }
}

impl ArrErrorKind {
    /// Short typed error kind used by the health tracker (§14).
    pub fn health_kind(self) -> &'static str {
        match self {
            ArrErrorKind::Unauthorized => "http_401",
            ArrErrorKind::NotFound => "http_404",
            ArrErrorKind::Http5xx => "http_5xx",
            ArrErrorKind::Rejected => "rejected",
            ArrErrorKind::BadPayload => "bad_payload",
            ArrErrorKind::Timeout => "timeout",
            ArrErrorKind::Connection => "connection",
            ArrErrorKind::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{kind}: {message}")]
pub struct ArrError {
    pub kind: ArrErrorKind,
    pub status: Option<u16>,
    pub message: String,
}

impl ArrError {
    pub fn new(kind: ArrErrorKind, status: Option<u16>, message: impl Into<String>) -> Self {
        ArrError {
            kind,
            status,
            message: message.into(),
        }
    }

    pub fn kind(&self) -> ArrErrorKind {
        self.kind
    }

    pub fn unsupported(operation: &str) -> Self {
        ArrError::new(
            ArrErrorKind::Unsupported,
            None,
            format!("{operation} is not supported yet"),
        )
    }
}

/// Tolerant `GET /api` response. Malformed shapes default to empty values.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ApiVersionInfo {
    #[serde(default)]
    pub current: String,
    #[serde(default)]
    pub deprecated: Vec<String>,
}

impl<'de> Deserialize<'de> for ApiVersionInfo {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(api_version_from_value(&value))
    }
}

fn api_version_from_value(value: &Value) -> ApiVersionInfo {
    match value {
        Value::String(current) => ApiVersionInfo {
            current: current.clone(),
            deprecated: Vec::new(),
        },
        Value::Object(map) => {
            let current = match map.get("current") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            };
            let deprecated = match map.get("deprecated") {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        Value::String(s) => Some(s.clone()),
                        Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                    .collect(),
                Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
                _ => Vec::new(),
            };
            ApiVersionInfo {
                current,
                deprecated,
            }
        }
        _ => ApiVersionInfo::default(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemStatus {
    #[serde(default, rename = "appName", alias = "app_name")]
    pub app_name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default, rename = "instanceName", alias = "instance_name")]
    pub instance_name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrLanguage {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
}

/// Tolerant language reference: `{id, name}` object, bare string name, or
/// numeric id (§7 originalLanguage / queue languages / custom-format specs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LanguageRef {
    Object {
        #[serde(default)]
        id: Option<i64>,
        #[serde(default)]
        name: Option<String>,
    },
    Name(String),
    Id(i64),
}

impl LanguageRef {
    pub fn id(&self) -> Option<i64> {
        match self {
            LanguageRef::Object { id, .. } => *id,
            LanguageRef::Id(id) => Some(*id),
            LanguageRef::Name(_) => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            LanguageRef::Object { name, .. } => name.as_deref(),
            LanguageRef::Name(name) => Some(name.as_str()),
            LanguageRef::Id(_) => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormatItem {
    #[serde(default, rename = "formatId", alias = "format_id")]
    pub format_id: i64,
    #[serde(default)]
    pub score: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityProfile {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_language_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub language: Option<LanguageRef>,
    #[serde(
        default,
        rename = "formatItems",
        alias = "format_items",
        deserialize_with = "deserialize_format_items"
    )]
    pub format_items: Vec<FormatItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomFormatSpec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub implementation: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub negate: bool,
    #[serde(default, rename = "exceptLanguage", alias = "except_language")]
    pub except_language: bool,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_language_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub language: Option<LanguageRef>,
    #[serde(
        default,
        deserialize_with = "deserialize_opt_language_ref",
        skip_serializing_if = "Option::is_none"
    )]
    pub value: Option<LanguageRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomFormat {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default, alias = "specifications")]
    pub specs: Vec<CustomFormatSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Series {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(
        default,
        rename = "tvdbId",
        alias = "tvdb_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub tvdb_id: Option<i64>,
    #[serde(default, rename = "imdbId", alias = "imdb_id")]
    pub imdb_id: Option<String>,
    #[serde(
        default,
        rename = "qualityProfileId",
        alias = "quality_profile_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub quality_profile_id: Option<i64>,
    #[serde(
        default,
        rename = "originalLanguage",
        alias = "original_language",
        deserialize_with = "deserialize_opt_language_ref"
    )]
    pub original_language: Option<LanguageRef>,
    #[serde(default, deserialize_with = "deserialize_opt_i32")]
    pub year: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Movie {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "tmdbId", alias = "tmdb_id")]
    pub tmdb_id: Option<i64>,
    #[serde(default, rename = "imdbId", alias = "imdb_id")]
    pub imdb_id: Option<String>,
    #[serde(default, rename = "qualityProfileId", alias = "quality_profile_id")]
    pub quality_profile_id: Option<i64>,
    #[serde(default, rename = "originalLanguage", alias = "original_language")]
    pub original_language: Option<LanguageRef>,
    #[serde(default)]
    pub year: Option<i32>,
    #[serde(default, rename = "movieFile", alias = "movieFileId")]
    pub movie_file_id: Option<i64>,
}

impl<'de> Deserialize<'de> for Movie {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let Some(map) = value.as_object() else {
            return Ok(Movie::default());
        };
        let original_language = map
            .get("originalLanguage")
            .or_else(|| map.get("original_language"))
            .filter(|value| !value.is_null())
            .and_then(|value| serde_json::from_value::<LanguageRef>(value.clone()).ok());
        let movie_file_id = get_nested_id(map, &["movieFile", "movie_file"])
            .or_else(|| get_i64(map, &["movieFileId", "movie_file_id"]));
        Ok(Movie {
            id: get_i64(map, &["id"]).unwrap_or(0),
            title: get_scalar_string(map, &["title"]).unwrap_or_default(),
            tmdb_id: get_i64(map, &["tmdbId", "tmdb_id"]),
            imdb_id: get_scalar_string(map, &["imdbId", "imdb_id"]),
            quality_profile_id: get_i64(map, &["qualityProfileId", "quality_profile_id"]),
            original_language,
            year: get_i64(map, &["year"]).map(|year| year as i32),
            movie_file_id,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpisodeRef {
    #[serde(default)]
    pub id: i64,
    #[serde(
        default,
        rename = "seasonNumber",
        alias = "season_number",
        deserialize_with = "deserialize_opt_i32"
    )]
    pub season_number: Option<i32>,
    #[serde(
        default,
        rename = "episodeNumber",
        alias = "episode_number",
        deserialize_with = "deserialize_opt_i32"
    )]
    pub episode_number: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Episode {
    #[serde(default)]
    pub id: i64,
    #[serde(default, rename = "seriesId", alias = "series_id")]
    pub series_id: Option<i64>,
    #[serde(default, rename = "seasonNumber", alias = "season_number")]
    pub season_number: Option<i32>,
    #[serde(default, rename = "episodeNumber", alias = "episode_number")]
    pub episode_number: Option<i32>,
    #[serde(default, rename = "episodeFileId", alias = "episode_file_id")]
    pub episode_file_id: Option<i64>,
    #[serde(default, rename = "hasFile", alias = "has_file")]
    pub has_file: bool,
}

impl<'de> Deserialize<'de> for Episode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let Some(map) = value.as_object() else {
            return Ok(Episode::default());
        };
        let series_id =
            get_i64(map, &["seriesId", "series_id"]).or_else(|| get_nested_id(map, &["series"]));
        let episode_file_id = get_nested_id(map, &["episodeFile", "episode_file"])
            .or_else(|| get_i64(map, &["episodeFileId", "episode_file_id"]));
        Ok(Episode {
            id: get_i64(map, &["id"]).unwrap_or(0),
            series_id,
            season_number: get_i64(map, &["seasonNumber", "season_number"]).map(|v| v as i32),
            episode_number: get_i64(map, &["episodeNumber", "episode_number"]).map(|v| v as i32),
            episode_file_id,
            has_file: map
                .get("hasFile")
                .or_else(|| map.get("has_file"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EpisodeFile {
    #[serde(default)]
    pub id: i64,
    #[serde(
        default,
        rename = "seriesId",
        alias = "series_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub series_id: Option<i64>,
    #[serde(
        default,
        rename = "seasonNumber",
        alias = "season_number",
        deserialize_with = "deserialize_opt_i32"
    )]
    pub season_number: Option<i32>,
    #[serde(
        default,
        rename = "episodeNumber",
        alias = "episode_number",
        deserialize_with = "deserialize_opt_i32"
    )]
    pub episode_number: Option<i32>,
    #[serde(default)]
    pub path: String,
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub size: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub mtime: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_language_ref_list")]
    pub languages: Vec<LanguageRef>,
    #[serde(
        default,
        rename = "mediaInfo",
        alias = "media_info",
        skip_serializing_if = "Option::is_none"
    )]
    pub media_info: Option<RawMediaInfo>,
    #[serde(default)]
    pub episodes: Vec<EpisodeRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MovieFile {
    #[serde(default)]
    pub id: i64,
    #[serde(
        default,
        rename = "movieId",
        alias = "movie_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub movie_id: Option<i64>,
    #[serde(default)]
    pub path: String,
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub size: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub mtime: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_language_ref_list")]
    pub languages: Vec<LanguageRef>,
    #[serde(
        default,
        rename = "mediaInfo",
        alias = "media_info",
        skip_serializing_if = "Option::is_none"
    )]
    pub media_info: Option<RawMediaInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    pub since: Option<String>,
    #[serde(default = "default_page")]
    pub page: u32,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    #[serde(default)]
    pub download_id: Option<String>,
}

fn default_page() -> u32 {
    1
}

fn default_page_size() -> u32 {
    100
}

impl Default for HistoryQuery {
    fn default() -> Self {
        HistoryQuery {
            since: None,
            page: default_page(),
            page_size: default_page_size(),
            download_id: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HistoryRecord {
    #[serde(default)]
    pub id: i64,
    #[serde(default, rename = "downloadId", alias = "download_id")]
    pub download_id: Option<String>,
    #[serde(default)]
    pub date: String,
    #[serde(default, rename = "eventType", alias = "event_type")]
    pub event_type: String,
    #[serde(default, rename = "sourceTitle", alias = "source_title")]
    pub source_title: String,
    #[serde(default, rename = "seriesId", alias = "series_id")]
    pub series_id: Option<i64>,
    #[serde(default, rename = "episodeId", alias = "episode_id")]
    pub episode_id: Option<i64>,
    #[serde(default, rename = "episodeFileId", alias = "episode_file_id")]
    pub episode_file_id: Option<i64>,
    #[serde(default, rename = "movieId", alias = "movie_id")]
    pub movie_id: Option<i64>,
    #[serde(default, rename = "movieFileId", alias = "movie_file_id")]
    pub movie_file_id: Option<i64>,
}

impl<'de> Deserialize<'de> for HistoryRecord {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(history_record_from_value(&value))
    }
}

fn history_record_from_value(value: &Value) -> HistoryRecord {
    let Some(map) = value.as_object() else {
        return HistoryRecord::default();
    };
    let id = get_i64(map, &["id"]).unwrap_or(0);
    let download_id = get_scalar_string(map, &["downloadId", "download_id"]);
    let date = get_scalar_string(map, &["date"]).unwrap_or_default();
    let event_type = get_scalar_string(map, &["eventType", "event_type"]).unwrap_or_default();
    let source_title = get_scalar_string(map, &["sourceTitle", "source_title"]).unwrap_or_default();
    let series_id =
        get_i64(map, &["seriesId", "series_id"]).or_else(|| get_nested_id(map, &["series"]));
    let episode_id =
        get_i64(map, &["episodeId", "episode_id"]).or_else(|| get_nested_id(map, &["episode"]));
    let episode_file_id = get_i64(map, &["episodeFileId", "episode_file_id"])
        .or_else(|| get_nested_id(map, &["episodeFile", "episode_file"]));
    let movie_id =
        get_i64(map, &["movieId", "movie_id"]).or_else(|| get_nested_id(map, &["movie"]));
    let movie_file_id = get_i64(map, &["movieFileId", "movie_file_id"])
        .or_else(|| get_nested_id(map, &["movieFile", "movie_file"]));
    HistoryRecord {
        id,
        download_id,
        date,
        event_type,
        source_title,
        series_id,
        episode_id,
        episode_file_id,
        movie_id,
        movie_file_id,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct HistoryPage {
    #[serde(default)]
    pub page: u32,
    #[serde(default, rename = "pageSize")]
    pub page_size: u32,
    #[serde(default, rename = "totalRecords")]
    pub total_records: u32,
    #[serde(default)]
    pub records: Vec<HistoryRecord>,
}

impl<'de> Deserialize<'de> for HistoryPage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(history_page_from_value(&value))
    }
}

fn history_page_from_value(value: &Value) -> HistoryPage {
    match value {
        Value::Array(items) => HistoryPage {
            page: default_page(),
            page_size: default_page_size(),
            total_records: items.len() as u32,
            records: items.iter().map(history_record_from_value).collect(),
        },
        Value::Object(map) => {
            let page = get_i64(map, &["page"]).unwrap_or(1) as u32;
            let page_size = get_i64(map, &["pageSize", "page_size"])
                .unwrap_or(default_page_size() as i64) as u32;
            let records_value = map.get("records").or_else(|| map.get("items"));
            let records = match records_value {
                Some(Value::Array(items)) => items.iter().map(history_record_from_value).collect(),
                Some(Value::Object(_)) => {
                    vec![history_record_from_value(records_value.unwrap())]
                }
                _ => Vec::new(),
            };
            // Missing total must not truncate full pages: sentinel MAX
            // means unknown; callers break on short/empty pages.
            let total_records = get_i64(map, &["totalRecords", "total_records"])
                .unwrap_or(i64::from(u32::MAX)) as u32;
            HistoryPage {
                page,
                page_size,
                total_records,
                records,
            }
        }
        _ => HistoryPage::default(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct QueueStatusMessage {
    pub title: String,
    pub messages: Vec<String>,
}

impl<'de> Deserialize<'de> for QueueStatusMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(queue_status_message_from_value(&value))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueItem {
    #[serde(default)]
    pub id: i64,
    #[serde(
        default,
        rename = "downloadId",
        alias = "download_id",
        deserialize_with = "deserialize_opt_string"
    )]
    pub download_id: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "deserialize_language_ref_list")]
    pub languages: Vec<LanguageRef>,
    #[serde(
        default,
        rename = "trackedDownloadState",
        alias = "tracked_download_state",
        deserialize_with = "deserialize_opt_string"
    )]
    pub tracked_download_state: Option<String>,
    #[serde(
        default,
        rename = "outputPath",
        alias = "output_path",
        deserialize_with = "deserialize_opt_string"
    )]
    pub output_path: Option<String>,
    #[serde(
        default,
        rename = "seriesId",
        alias = "series_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub series_id: Option<i64>,
    #[serde(
        default,
        rename = "episodeId",
        alias = "episode_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub episode_id: Option<i64>,
    #[serde(
        default,
        rename = "movieId",
        alias = "movie_id",
        deserialize_with = "deserialize_opt_i64"
    )]
    pub movie_id: Option<i64>,
    #[serde(
        default,
        rename = "statusMessages",
        alias = "status_messages",
        deserialize_with = "deserialize_status_messages"
    )]
    pub status_messages: Vec<QueueStatusMessage>,
}

/// Tolerant id reference used by manual import candidate nested objects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IdRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
}

impl<'de> Deserialize<'de> for IdRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(id_ref_from_value(&value))
    }
}

/// Tolerant `GET /manualimport` candidate entry.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualImportCandidate {
    pub path: String,
    pub folder_path: Option<String>,
    pub download_id: Option<String>,
    pub series_id: Option<i64>,
    pub movie_id: Option<i64>,
    pub episode_ids: Vec<i64>,
    pub series: Option<IdRef>,
    pub movie: Option<IdRef>,
    pub episodes: Vec<IdRef>,
    pub quality: Option<Value>,
    pub languages: Option<Value>,
    pub release_group: Option<String>,
}

impl<'de> Deserialize<'de> for ManualImportCandidate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Ok(manual_import_candidate_from_value(&value))
    }
}

/// `ManualImport` command file entry (camelCase JSON).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualImportFile {
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
    #[serde(default)]
    pub import_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub episode_ids: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub movie_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub languages: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandState {
    #[default]
    Queued,
    Started,
    Completed,
    Failed,
    Aborted,
    Cancelled,
    Orphaned,
    Unknown,
}

impl<'de> Deserialize<'de> for CommandState {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => CommandState::Queued,
            "started" | "inprogress" | "in_progress" | "running" => CommandState::Started,
            "completed" | "complete" => CommandState::Completed,
            "failed" => CommandState::Failed,
            "aborted" => CommandState::Aborted,
            "cancelled" | "canceled" => CommandState::Cancelled,
            "orphaned" => CommandState::Orphaned,
            _ => CommandState::Unknown,
        })
    }
}

impl CommandState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            CommandState::Completed
                | CommandState::Failed
                | CommandState::Aborted
                | CommandState::Cancelled
                | CommandState::Orphaned
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchCommand {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_opt_command_state")]
    pub status: Option<CommandState>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandStatus {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_command_state")]
    pub status: CommandState,
    #[serde(default)]
    pub result: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeleteOutcome {
    Deleted,
    AlreadyGone,
    Rejected { status: u16, message: String },
}

/// `POST /api/v3/release/push` body (camelCase JSON, §10.3/§12).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePush {
    pub title: String,
    pub download_url: String,
    pub protocol: String,
    pub publish_date: String,
    pub size: i64,
    pub indexer: String,
}

impl ReleasePush {
    pub fn new(
        title: impl Into<String>,
        download_url: impl Into<String>,
        publish_date: impl Into<String>,
        size: i64,
        indexer: impl Into<String>,
    ) -> Self {
        ReleasePush {
            title: title.into(),
            download_url: download_url.into(),
            protocol: "usenet".to_string(),
            publish_date: publish_date.into(),
            size,
            indexer: indexer.into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Tolerant deserialization helpers
// ---------------------------------------------------------------------------

fn value_to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|v| v as i64))
            .or_else(|| n.as_f64().map(|v| v as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn get_i64(map: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .filter_map(|key| map.get(*key))
        .find_map(value_to_i64)
}

fn get_scalar_string(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| map.get(*key))
        .find_map(value_to_string)
}

fn get_nested_id(map: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter()
        .filter_map(|key| map.get(*key))
        .find_map(|value| match value {
            Value::Object(inner) => inner
                .get("id")
                .and_then(value_to_i64)
                .or_else(|| inner.get("value").and_then(value_to_i64)),
            _ => value_to_i64(value),
        })
}

fn deserialize_opt_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match &value {
        Value::Object(map) => map
            .get("id")
            .and_then(value_to_i64)
            .or_else(|| map.get("value").and_then(value_to_i64)),
        _ => value_to_i64(&value),
    }))
}

fn deserialize_opt_i32<'de, D>(deserializer: D) -> Result<Option<i32>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(deserialize_opt_i64(deserializer)?.map(|value| value as i32))
}

fn deserialize_opt_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| value_to_string(&value)))
}

fn deserialize_opt_language_ref<'de, D>(deserializer: D) -> Result<Option<LanguageRef>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match serde_json::from_value::<LanguageRef>(value) {
            Ok(language) => Ok(Some(language)),
            Err(_) => Ok(None),
        },
    }
}

fn deserialize_language_ref_list<'de, D>(deserializer: D) -> Result<Vec<LanguageRef>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => Ok(items
            .into_iter()
            .filter_map(|item| serde_json::from_value::<LanguageRef>(item).ok())
            .collect()),
        Some(other) => Ok(serde_json::from_value::<LanguageRef>(other)
            .ok()
            .into_iter()
            .collect()),
    }
}

fn format_item_from_value(value: &Value, key_id: Option<i64>) -> Option<FormatItem> {
    match value {
        Value::Number(_) | Value::String(_) => {
            let format_id = key_id?;
            let score = value_to_i64(value)? as i32;
            Some(FormatItem { format_id, score })
        }
        Value::Object(map) => {
            let explicit_id =
                get_i64(map, &["format", "id", "formatId", "format_id"]).or_else(|| {
                    map.get("format").and_then(|v| match v {
                        Value::Object(inner) => inner.get("id").and_then(value_to_i64),
                        _ => None,
                    })
                });
            let format_id = explicit_id.or(key_id)?;
            let score = get_i64(map, &["score"]).unwrap_or(0) as i32;
            Some(FormatItem { format_id, score })
        }
        _ => None,
    }
}

fn deserialize_format_items<'de, D>(deserializer: D) -> Result<Vec<FormatItem>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| format_item_from_value(item, None))
            .collect(),
        Some(Value::Object(map)) => map
            .iter()
            .filter_map(|(key, value)| {
                let key_id = key.trim().parse::<i64>().ok();
                format_item_from_value(value, key_id)
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn queue_status_message_from_value(value: &Value) -> QueueStatusMessage {
    match value {
        Value::String(message) => QueueStatusMessage {
            title: String::new(),
            messages: vec![message.clone()],
        },
        Value::Object(map) => {
            let title = get_scalar_string(map, &["title", "Title"]).unwrap_or_default();
            let messages_value = map.get("messages").or_else(|| map.get("Messages"));
            let messages = match messages_value {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|item| match item {
                        Value::String(message) => Some(message.clone()),
                        Value::Object(entry) => get_scalar_string(
                            entry,
                            &["message", "Message", "text", "Text", "title", "Title"],
                        ),
                        other => value_to_string(other),
                    })
                    .collect(),
                Some(Value::String(message)) if !message.is_empty() => vec![message.clone()],
                None | Some(Value::Null) => Vec::new(),
                Some(other) => value_to_string(other).into_iter().collect(),
            };
            QueueStatusMessage { title, messages }
        }
        _ => QueueStatusMessage::default(),
    }
}

fn deserialize_status_messages<'de, D>(deserializer: D) -> Result<Vec<QueueStatusMessage>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.iter().map(queue_status_message_from_value).collect(),
        Some(other) => vec![queue_status_message_from_value(&other)],
    })
}

fn id_ref_from_value(value: &Value) -> IdRef {
    match value {
        Value::Object(map) => IdRef {
            id: get_nested_id(map, &["id", "Id", "value", "Value"]),
        },
        _ => IdRef {
            id: value_to_i64(value),
        },
    }
}

fn candidate_id_list(map: &Map<String, Value>, keys: &[&str]) -> Vec<i64> {
    let value = keys
        .iter()
        .filter_map(|key| map.get(*key))
        .find(|v| !v.is_null());
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(value_to_i64).collect(),
        Some(other) => value_to_i64(other).into_iter().collect(),
        None => Vec::new(),
    }
}

fn candidate_id_ref_list(map: &Map<String, Value>, keys: &[&str]) -> Vec<IdRef> {
    let value = keys
        .iter()
        .filter_map(|key| map.get(*key))
        .find(|v| !v.is_null());
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .filter(|item| !item.is_null())
            .map(id_ref_from_value)
            .collect(),
        Some(other) => vec![id_ref_from_value(other)],
        None => Vec::new(),
    }
}

fn candidate_opt_id_ref(map: &Map<String, Value>, keys: &[&str]) -> Option<IdRef> {
    keys.iter()
        .filter_map(|key| map.get(*key))
        .find(|value| !value.is_null())
        .map(id_ref_from_value)
}

fn manual_import_candidate_from_value(value: &Value) -> ManualImportCandidate {
    let Some(map) = value.as_object() else {
        return ManualImportCandidate::default();
    };
    ManualImportCandidate {
        path: get_scalar_string(map, &["path", "Path"]).unwrap_or_default(),
        folder_path: get_scalar_string(map, &["folderPath", "folder_path"]),
        download_id: get_scalar_string(map, &["downloadId", "download_id"]),
        series_id: get_i64(map, &["seriesId", "series_id"])
            .or_else(|| get_nested_id(map, &["series"])),
        movie_id: get_i64(map, &["movieId", "movie_id"]).or_else(|| get_nested_id(map, &["movie"])),
        episode_ids: candidate_id_list(map, &["episodeIds", "episode_ids"]),
        series: candidate_opt_id_ref(map, &["series"]),
        movie: candidate_opt_id_ref(map, &["movie"]),
        episodes: candidate_id_ref_list(map, &["episodes"]),
        quality: map.get("quality").filter(|v| !v.is_null()).cloned(),
        languages: map.get("languages").filter(|v| !v.is_null()).cloned(),
        release_group: get_scalar_string(map, &["releaseGroup", "release_group"]),
    }
}

fn deserialize_command_state<'de, D>(deserializer: D) -> Result<CommandState, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(CommandState::Unknown),
        Some(value) => serde_json::from_value::<CommandState>(value)
            .map_err(|e| D::Error::custom(format!("invalid command state: {e}"))),
    }
}

fn deserialize_opt_command_state<'de, D>(deserializer: D) -> Result<Option<CommandState>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value::<CommandState>(value)
            .map(Some)
            .map_err(|e| D::Error::custom(format!("invalid command state: {e}"))),
    }
}
