//! NZBHydra2 Usenet-only search over `/api`: query construction, tolerant
//! Newznab JSON parsing, and deterministic candidate ranking (§10.3, §12).
//!
//! v1 is Usenet-only and uses `/api` only: [`HydraEndpoint::UsenetOnly`] is
//! the sole endpoint value; there is no `/internalapi` or Torznab code path.
//! Link-to-`downloadUrl` resolution (enclosure fallback, both-missing skip,
//! non-http(s) rejection) is applied here for the parsed candidate and again
//! usable at push-mapping time (Task 15) from the retained raw fields:
//! [`HydraCandidate::link`] and [`HydraCandidate::enclosure_url`] are kept
//! verbatim, so the push step can recompute the fallback.

use crate::arr::ReleasePush;
use crate::config::{Config, HydraConfig, InstanceKind};
use crate::evidence::ExpectedLanguages;
use crate::lang::{
    language_matches, normalise_language, ChineseFamily, LangCode, LanguageMap, MatchClass,
};
use crate::probe::title_language_tokens;
use crate::redact::{redact, RedactSet};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// Hydra HTTP request timeout (§11 defines no Hydra timeout key; pinned choice).
pub const HYDRA_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum HydraError {
    #[error("hydra HTTP error {status}: {message}")]
    Http { status: u16, message: String },
    #[error("hydra request error: {0}")]
    Transport(String),
    #[error("hydra bad payload: {0}")]
    BadPayload(String),
    #[error("hydra config error: {0}")]
    Config(String),
}

/// The only v1 Hydra endpoint: the Usenet Newznab `/api`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HydraEndpoint {
    UsenetOnly,
}

/// One Hydra search request. `imdb_id` holds digits only (leading `tt`
/// stripped); `text` holds the pre-built `q=` text fallback
/// (`"<trimmed title> SxxExx"` or `"<trimmed title> <year>"`), `None` for
/// ID queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HydraQuery {
    pub kind: InstanceKind,
    pub title: String,
    pub year: Option<u32>,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub text: Option<String>,
    pub categories: Vec<u32>,
    pub endpoint: HydraEndpoint,
}

/// Engine-owned candidate exclusion set, built from `actions` rows (Task 15)
/// and passed by reference to [`select_candidate`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExcludedCandidates {
    pub guids: BTreeSet<String>,
    pub normalized_titles: BTreeSet<String>,
}

/// One parsed Hydra/Newznab result item.
///
/// `pub_date` is the parsed date converted to UTC ISO 8601
/// (`YYYY-MM-DDTHH:MM:SSZ`); items with unparseable dates are skipped at
/// parse time. `link`/`enclosure_url` keep the raw values; `download_url`
/// is the resolved absolute http(s) URL (link, else enclosure) or `None`
/// when neither yields a usable URL — the push-mapping step in Task 15
/// applies the enclosure fallback and both-missing skip from these fields.
#[derive(Clone, PartialEq)]
pub struct HydraCandidate {
    pub title: String,
    pub normalized_title: String,
    pub title_tokens: Vec<LangCode>,
    pub size: i64,
    pub pub_date: String,
    pub link: Option<String>,
    pub enclosure_url: Option<String>,
    pub guid: String,
    pub indexer: String,
    pub language_attr: Option<LangCode>,
    pub score: f64,
    pub download_url: Option<String>,
}

impl std::fmt::Debug for HydraCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never let `{:?}` leak a raw Hydra downloadUrl / API key (AG4).
        f.debug_struct("HydraCandidate")
            .field("title", &self.title)
            .field("normalized_title", &self.normalized_title)
            .field("title_tokens", &self.title_tokens)
            .field("size", &self.size)
            .field("pub_date", &self.pub_date)
            .field("link", &self.link.as_ref().map(|_| "[REDACTED]"))
            .field(
                "enclosure_url",
                &self.enclosure_url.as_ref().map(|_| "[REDACTED]"),
            )
            .field("guid", &self.guid)
            .field("indexer", &self.indexer)
            .field("language_attr", &self.language_attr)
            .field("score", &self.score)
            .field(
                "download_url",
                &self.download_url.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalized_title(title: &str) -> String {
    collapse_whitespace(title).to_lowercase()
}

fn strip_tt(imdb_id: &str) -> String {
    let trimmed = imdb_id.trim();
    // Field contract is digits only; strip a leading "tt" defensively too.
    match trimmed
        .strip_prefix("tt")
        .or_else(|| trimmed.strip_prefix("TT"))
    {
        Some(rest) => rest.to_string(),
        None => trimmed.to_string(),
    }
}

fn categories_for(query: &HydraQuery, config: &HydraConfig) -> Vec<u32> {
    if !query.categories.is_empty() {
        return query.categories.clone();
    }
    match query.kind {
        InstanceKind::Sonarr => config.tv_categories.clone(),
        InstanceKind::Radarr => config.movie_categories.clone(),
    }
}

fn categories_param(query: &HydraQuery, config: &HydraConfig) -> String {
    categories_for(query, config)
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn episode_label(season: u32, episode: u32) -> String {
    format!("S{season:02}E{episode:02}")
}

/// Builds the exact `/api` query parameters for `query` (§10.3).
///
/// Returns `None` for a Sonarr query without known season/episode numbers:
/// the text fallback without numbers is never attempted. Values are raw;
/// URL encoding happens when the request URL is built.
pub fn query_params(query: &HydraQuery, config: &HydraConfig) -> Option<Vec<(String, String)>> {
    let cat = categories_param(query, config);
    let mut params: Vec<(String, String)> = Vec::new();
    let push = |params: &mut Vec<(String, String)>, key: &str, value: String| {
        params.push((key.to_string(), value));
    };

    match query.kind {
        InstanceKind::Sonarr => {
            let (season, episode) = match (query.season, query.episode) {
                (Some(season), Some(episode)) => (season, episode),
                _ => return None,
            };
            if let Some(tvdb_id) = query.tvdb_id {
                push(&mut params, "t", "tvsearch".to_string());
                push(&mut params, "tvdbid", tvdb_id.to_string());
                push(&mut params, "season", season.to_string());
                push(&mut params, "ep", episode.to_string());
            } else {
                let text = match query
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    Some(text) => text.to_string(),
                    None => {
                        let title = collapse_whitespace(&query.title);
                        if title.is_empty() {
                            return None;
                        }
                        format!("{} {}", title, episode_label(season, episode))
                    }
                };
                push(&mut params, "t", "search".to_string());
                push(&mut params, "q", text);
            }
        }
        InstanceKind::Radarr => {
            let imdb = query
                .imdb_id
                .as_deref()
                .map(strip_tt)
                .filter(|v| !v.is_empty());
            if imdb.is_some() || query.tmdb_id.is_some() {
                push(&mut params, "t", "movie".to_string());
                if let Some(imdb) = imdb {
                    push(&mut params, "imdbid", imdb);
                }
                if let Some(tmdb_id) = query.tmdb_id {
                    push(&mut params, "tmdbid", tmdb_id.to_string());
                }
            } else {
                let text = match query
                    .text
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    Some(text) => text.to_string(),
                    None => {
                        let title = collapse_whitespace(&query.title);
                        if title.is_empty() {
                            return None;
                        }
                        match query.year {
                            Some(year) => format!("{title} {year}"),
                            None => title,
                        }
                    }
                };
                push(&mut params, "t", "search".to_string());
                push(&mut params, "q", text);
            }
        }
    }
    push(&mut params, "cat", cat);
    push(&mut params, "o", "json".to_string());
    Some(params)
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct HydraClient {
    config: HydraConfig,
    api_key: String,
    family: ChineseFamily,
    http: reqwest::Client,
    redactor: Arc<RedactSet>,
}

impl std::fmt::Debug for HydraClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HydraClient")
            .field("base_url", &self.config.base_url)
            .field("api_key", &"REDACTED")
            .field("family", &self.family)
            .finish()
    }
}

impl HydraClient {
    pub fn new(
        cfg: &HydraConfig,
        api_key: String,
        family: ChineseFamily,
        timeout: Duration,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        HydraClient {
            config: cfg.clone(),
            api_key,
            family,
            http,
            redactor: Arc::new(RedactSet::empty()),
        }
    }

    /// Attaches the shared redaction set for all Hydra errors (§14, AG4).
    pub fn with_redactor(mut self, set: Arc<RedactSet>) -> Self {
        self.redactor = set;
        self
    }

    pub fn api_key(&self) -> &str {
        &self.api_key
    }

    fn sanitize(&self, message: String) -> String {
        let message = redact(&message, &self.redactor);
        if self.api_key.is_empty() {
            message
        } else {
            message.replace(&self.api_key, "REDACTED")
        }
    }

    /// Searches Hydra once for `query`. A query without parameters
    /// ([`query_params`] returns `None`, e.g. Sonarr without episode
    /// numbers) performs no HTTP call and yields no candidates.
    pub async fn search(
        &self,
        query: &HydraQuery,
        map: Option<&LanguageMap>,
    ) -> Result<Vec<HydraCandidate>, HydraError> {
        // v1 endpoint is fixed: Usenet `/api` only.
        let _ = query.endpoint;
        let Some(params) = query_params(query, &self.config) else {
            return Ok(Vec::new());
        };
        let base = self.config.base_url.trim_end_matches('/');
        let mut url = reqwest::Url::parse(&format!("{base}/api")).map_err(|err| {
            HydraError::Transport(self.sanitize(format!("invalid hydra base_url: {err}")))
        })?;
        {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in &params {
                pairs.append_pair(key, value);
            }
            pairs.append_pair("apikey", &self.api_key);
        }

        let response = self.http.get(url).send().await.map_err(|err| {
            HydraError::Transport(self.sanitize(format!("hydra search request failed: {err}")))
        })?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            // Redact the full body before truncating to 200 chars.
            let safe_body = self.sanitize(body);
            let snippet: String = safe_body.chars().take(200).collect();
            let message = if snippet.is_empty() {
                format!("HTTP {}", status.as_u16())
            } else {
                format!("HTTP {}: {}", status.as_u16(), snippet)
            };
            return Err(HydraError::Http {
                status: status.as_u16(),
                message,
            });
        }
        let json: Value = response.json().await.map_err(|err| {
            HydraError::BadPayload(self.sanitize(format!("invalid hydra JSON: {err}")))
        })?;
        Ok(parse_hydra_results(
            &json,
            &self.config.base_url,
            self.family,
            map,
        ))
    }

    /// Performs one search per supplied query (e.g. one per episode in a
    /// multi-episode Sonarr item) and returns all candidates for global
    /// selection.
    pub async fn search_many(
        &self,
        queries: &[HydraQuery],
        map: Option<&LanguageMap>,
    ) -> Result<Vec<HydraCandidate>, HydraError> {
        let mut all = Vec::new();
        let mut first_error: Option<HydraError> = None;
        let mut succeeded = false;
        for query in queries {
            match self.search(query, map).await {
                Ok(candidates) => {
                    succeeded = true;
                    all.extend(candidates);
                }
                Err(error) => {
                    tracing::warn!(error = %error, "hydra search_many query failed; continuing");
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        match first_error {
            Some(error) if !succeeded => Err(error),
            _ => Ok(all),
        }
    }
}

/// Builds the configured Hydra client at `run` startup (§10.3, §11).
///
/// An absent `[hydra]` section returns `Ok(None)` and ignores any
/// `NZBHYDRA_API_KEY` value. A present section resolves `api_key_env` from
/// the single `env` map and fails with [`HydraError::Config`] when the value
/// is missing or empty.
pub fn hydra_client_from_config(
    config: &Config,
    env: &HashMap<String, String>,
) -> Result<Option<Arc<HydraClient>>, HydraError> {
    let Some(cfg) = config.hydra.as_ref() else {
        return Ok(None);
    };
    let Some(api_key) = env.get(&cfg.api_key_env).filter(|value| !value.is_empty()) else {
        return Err(HydraError::Config(format!(
            "missing or empty environment variable {} for Hydra API key",
            cfg.api_key_env
        )));
    };
    Ok(Some(Arc::new(HydraClient::new(
        cfg,
        api_key.clone(),
        config.language.chinese_family,
        HYDRA_HTTP_TIMEOUT,
    ))))
}

/// Maps a selected candidate to the exact camelCase `/api/v3/release/push`
/// body (§10.3, §12). `downloadUrl` is absolute http(s); stored/logged
/// fields never include it (the engine keeps the live URL in memory only).
pub fn release_push_for(candidate: &HydraCandidate) -> ReleasePush {
    let download_url = candidate
        .download_url
        .as_deref()
        .map(str::trim)
        .filter(|url| is_absolute_http(url))
        .map(str::to_string)
        .or_else(|| {
            candidate
                .link
                .as_deref()
                .map(str::trim)
                .filter(|url| is_absolute_http(url))
                .map(str::to_string)
        })
        .or_else(|| {
            candidate
                .enclosure_url
                .as_deref()
                .map(str::trim)
                .filter(|url| is_absolute_http(url))
                .map(str::to_string)
        })
        .unwrap_or_default();
    let publish_date = parse_pub_date(&candidate.pub_date)
        .map(|date| format_utc(&date))
        .unwrap_or_else(|| candidate.pub_date.clone());
    let indexer = candidate.indexer.trim();
    let indexer = if indexer.is_empty() {
        "NZBHydra2".to_string()
    } else {
        indexer.to_string()
    };
    ReleasePush::new(
        candidate.title.clone(),
        download_url,
        publish_date,
        candidate.size,
        indexer,
    )
}

// ---------------------------------------------------------------------------
// Tolerant parsing (§12, §20)
// ---------------------------------------------------------------------------

fn get_ci<'a>(object: &'a serde_json::Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    for (key, value) in object {
        if names.iter().any(|name| key.eq_ignore_ascii_case(name)) {
            return Some(value);
        }
    }
    None
}

fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn string_field(object: &serde_json::Map<String, Value>, names: &[&str]) -> Option<String> {
    get_ci(object, names)
        .and_then(value_to_string)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_i64(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .or_else(|_| s.trim().parse::<f64>().map(|f| f as i64))
            .unwrap_or(0),
        _ => 0,
    }
}

fn parse_f64(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Extracts `(lowercased name, value)` pairs from a `newznab:attr` value in
/// any of its tolerant shapes: array of `{name, value}` (optionally wrapped
/// in `@attributes`), a map of name → value, or a single such object.
fn collect_attrs(value: &Value, out: &mut Vec<(String, Value)>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_attrs(item, out);
            }
        }
        Value::Object(object) => {
            if let Some(attrs) = get_ci(object, &["@attributes", "attributes"]) {
                collect_attrs(attrs, out);
                return;
            }
            let name = get_ci(object, &["name"]).and_then(value_to_string);
            if let Some(raw_value) = get_ci(object, &["value"]) {
                if let Some(name) = name {
                    let key = name.trim().to_lowercase();
                    if !key.is_empty() {
                        out.push((key, raw_value.clone()));
                    }
                }
                return;
            }
            // Map form: every remaining key is an attribute name.
            for (key, val) in object {
                if key.starts_with('@') {
                    continue;
                }
                out.push((key.trim().to_lowercase(), val.clone()));
            }
        }
        _ => {}
    }
}

fn attr_value<'a>(attrs: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    attrs.iter().find(|(key, _)| key == name).map(|(_, v)| v)
}

/// Parses a pubDate string (RFC 2822 or ISO 8601) to a UTC `DateTime`.
fn parse_pub_date(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(parsed.with_timezone(&Utc));
    }
    if let Ok(parsed) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(parsed.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%d %H:%M:%S %z",
        "%a, %d %b %Y %H:%M:%S %z",
    ] {
        if let Ok(parsed) = DateTime::parse_from_str(trimmed, fmt) {
            return Some(parsed.with_timezone(&Utc));
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(parsed.and_utc());
        }
    }
    None
}

fn format_utc(dt: &DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// Extracts the enclosure URL from an `enclosure` value given as a string,
/// `{"@attributes": {"url": ...}}`, or `{"url": ...}`.
fn enclosure_url_of(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) => {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        }
        Some(Value::Object(object)) => {
            if let Some(Value::Object(attrs)) = get_ci(object, &["@attributes", "attributes"]) {
                if let Some(url) = string_field(attrs, &["url"]) {
                    return Some(url);
                }
            }
            string_field(object, &["url"])
        }
        _ => None,
    }
}

fn is_absolute_http(url: &str) -> bool {
    match reqwest::Url::parse(url) {
        Ok(parsed) => matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some(),
        Err(_) => false,
    }
}

/// Resolves `raw` against `base_url` and returns the absolute http(s) URL,
/// or `None` when the result is not absolute http(s).
fn resolve_http_url(raw: &str, base_url: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
            return Some(parsed.to_string());
        }
        return None;
    }
    // Relative URL: resolve against the Hydra base.
    let base = reqwest::Url::parse(base_url.trim()).ok()?;
    let joined = base.join(trimmed).ok()?;
    if matches!(joined.scheme(), "http" | "https") && joined.host_str().is_some() {
        Some(joined.to_string())
    } else {
        None
    }
}

fn download_url_for(
    link: Option<&str>,
    enclosure_url: Option<&str>,
    base_url: &str,
) -> Option<String> {
    if let Some(link) = link {
        if let Some(resolved) = resolve_http_url(link, base_url) {
            return Some(resolved);
        }
    }
    enclosure_url.and_then(|url| resolve_http_url(url, base_url))
}

/// Locates the result item array in a Hydra response value, tolerating the
/// plausible shapes: a top-level array, `channel.item`, `items`, `results`,
/// or a single item object.
fn item_values(json: &Value) -> Vec<Value> {
    match json {
        Value::Array(items) => items.clone(),
        Value::Object(object) => {
            if let Some(channel) = get_ci(object, &["channel"]) {
                if let Value::Object(channel) = channel {
                    if let Some(items) = get_ci(channel, &["item", "items", "results"]) {
                        return item_values(items);
                    }
                } else {
                    return item_values(channel);
                }
            }
            if let Some(items) = get_ci(object, &["item", "items", "results"]) {
                return item_values(items);
            }
            // A single result object.
            vec![json.clone()]
        }
        _ => Vec::new(),
    }
}

/// Parses Hydra/Newznab search JSON into candidates.
///
/// Tolerates attrs as an array or a map, `@attributes` wrappers, and
/// case-insensitive field/attr names; `score` defaults to `0`. The
/// `language` attr is normalised via [`normalise_language`] with `family`
/// and `map` into [`HydraCandidate::language_attr`]. `title_tokens` uses the
/// family-independent canonical token table (Strict decoding: `mandarin`
/// → `cmn`, `cantonese` → `yue`, `chinese` → `zh`); parse never filters by
/// family or by the expected set — that happens in [`select_candidate`].
/// Items whose `pubDate` cannot be parsed are skipped. Both raw link fields
/// are kept; `download_url` carries the resolved fallback (or `None`).
pub fn parse_hydra_results(
    json: &Value,
    base_url: &str,
    family: ChineseFamily,
    map: Option<&LanguageMap>,
) -> Vec<HydraCandidate> {
    let mut candidates = Vec::new();
    for item in item_values(json) {
        let Value::Object(object) = &item else {
            continue;
        };
        let Some(title) = string_field(object, &["title"]) else {
            continue;
        };
        let pub_date_raw = string_field(object, &["pubdate", "pub_date", "pubDate"]);
        let Some(parsed_date) = pub_date_raw.as_deref().and_then(parse_pub_date) else {
            continue;
        };

        let mut attrs: Vec<(String, Value)> = Vec::new();
        if let Some(attr_value) = get_ci(object, &["newznab:attr", "newznab:attrs", "attr"]) {
            collect_attrs(attr_value, &mut attrs);
        }

        let language_attr = attr_value(&attrs, "language")
            .and_then(value_to_string)
            .and_then(|raw| normalise_language(&raw, family, map));
        let score = attr_value(&attrs, "hydraindexerscore")
            .map(parse_f64)
            .unwrap_or(0.0);
        let indexer = attr_value(&attrs, "hydraindexername")
            .and_then(value_to_string)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "NZBHydra2".to_string());

        let link = string_field(object, &["link"]);
        let enclosure_url = enclosure_url_of(get_ci(object, &["enclosure"]));
        let download_url = download_url_for(link.as_deref(), enclosure_url.as_deref(), base_url);

        // Family-independent canonical tokens: Strict decoding never folds
        // cmn/yue to zh, so the stored tokens are family-independent.
        let title_tokens: Vec<LangCode> = title_language_tokens(&title, ChineseFamily::Strict)
            .into_iter()
            .collect();

        candidates.push(HydraCandidate {
            normalized_title: normalized_title(&title),
            title,
            title_tokens,
            size: parse_i64(get_ci(object, &["size"])),
            pub_date: format_utc(&parsed_date),
            link,
            enclosure_url,
            guid: string_field(object, &["guid"]).unwrap_or_default(),
            indexer,
            language_attr,
            score,
            download_url,
        });
    }
    candidates
}

// ---------------------------------------------------------------------------
// Selection and ranking (§10.3)
// ---------------------------------------------------------------------------

const fn match_tier(class: MatchClass) -> u8 {
    match class {
        MatchClass::Match => 0,
        MatchClass::Unknown => 1,
        MatchClass::NoMatch => 2,
    }
}

fn attr_match_tier(
    candidate: &HydraCandidate,
    expected: &ExpectedLanguages,
    family: ChineseFamily,
) -> u8 {
    let mut best = 2u8;
    for code in &expected.codes {
        let tier = match_tier(language_matches(
            code,
            candidate.language_attr.as_ref(),
            family,
        ));
        if tier < best {
            best = tier;
        }
        if best == 0 {
            break;
        }
    }
    if expected.codes.is_empty() {
        // No expected languages: an absent attr is unknown, a present one
        // matches nothing.
        return if candidate.language_attr.is_none() {
            1
        } else {
            2
        };
    }
    best
}

fn base_expected_code(code: &str) -> String {
    // Title-token comparison uses the script-stripped primary subtag (§10.3):
    // zh-Hans -> zh.
    code.trim()
        .to_lowercase()
        .replace('_', "-")
        .split('-')
        .next()
        .unwrap_or("")
        .to_string()
}

fn has_usable_url(candidate: &HydraCandidate) -> bool {
    if let Some(url) = candidate
        .download_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        if is_absolute_http(url) {
            return true;
        }
    }
    // Candidates built by hand (or by a future parser change) may carry only
    // the raw absolute fields.
    for raw in [
        candidate.link.as_deref(),
        candidate.enclosure_url.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if is_absolute_http(raw.trim()) {
            return true;
        }
    }
    false
}

/// Selects the single best candidate for `expected` (§10.3):
///
/// 1. drops excluded guids / normalized titles and deduplicates by guid or
///    normalized title (first seen wins);
/// 2. drops candidates with no usable absolute http(s) download URL and
///    candidates whose `pub_date` does not parse;
/// 3. for a single-language `E`, drops candidates whose title tokens
///    positively indicate a language outside `E` (script-stripped expected
///    base compared with `language_matches` under `family`); unknown-token
///    candidates are kept;
/// 4. ranks by attr-language match, then higher score, then newer pubDate,
///    then larger size, then ascending guid/title.
pub fn select_candidate(
    candidates: Vec<HydraCandidate>,
    expected: &ExpectedLanguages,
    family: ChineseFamily,
    excluded: &ExcludedCandidates,
) -> Option<HydraCandidate> {
    let single_expected: Option<LangCode> = if expected.codes.len() == 1 {
        expected
            .codes
            .iter()
            .next()
            .map(|code| base_expected_code(code))
    } else {
        None
    };

    let mut seen_guids: HashSet<String> = HashSet::new();
    let mut seen_titles: HashSet<String> = HashSet::new();
    let mut kept: Vec<HydraCandidate> = Vec::new();

    for candidate in candidates {
        if !candidate.guid.is_empty() && excluded.guids.contains(&candidate.guid) {
            continue;
        }
        if excluded
            .normalized_titles
            .contains(&candidate.normalized_title)
        {
            continue;
        }
        if !candidate.guid.is_empty() && !seen_guids.insert(candidate.guid.clone()) {
            continue;
        }
        if !seen_titles.insert(candidate.normalized_title.clone()) {
            continue;
        }
        if !has_usable_url(&candidate) {
            continue;
        }
        if parse_pub_date(&candidate.pub_date).is_none() {
            continue;
        }
        if let Some(base) = &single_expected {
            let outside = candidate
                .title_tokens
                .iter()
                .any(|token| language_matches(base, Some(token), family) == MatchClass::NoMatch);
            if outside {
                continue;
            }
        }
        kept.push(candidate);
    }

    kept.sort_by(|a, b| {
        let tier = attr_match_tier(a, expected, family).cmp(&attr_match_tier(b, expected, family));
        if tier != std::cmp::Ordering::Equal {
            return tier;
        }
        let score = b.score.total_cmp(&a.score);
        if score != std::cmp::Ordering::Equal {
            return score;
        }
        let date_a = parse_pub_date(&a.pub_date).map(|d| d.timestamp());
        let date_b = parse_pub_date(&b.pub_date).map(|d| d.timestamp());
        let date = date_b.cmp(&date_a);
        if date != std::cmp::Ordering::Equal {
            return date;
        }
        let size = b.size.cmp(&a.size);
        if size != std::cmp::Ordering::Equal {
            return size;
        }
        a.guid
            .cmp(&b.guid)
            .then_with(|| a.normalized_title.cmp(&b.normalized_title))
            .then_with(|| a.title.cmp(&b.title))
    });

    kept.into_iter().next()
}
