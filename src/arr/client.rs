//! `ArrClient` trait and HTTP implementation for *arr `/api/v3` (§12).

use super::types::{
    ApiVersionInfo, ArrError, ArrErrorKind, ArrLanguage, CommandStatus, CustomFormat,
    DeleteOutcome, Episode, EpisodeFile, HistoryPage, HistoryQuery, ManualImportCandidate,
    ManualImportFile, Movie, MovieFile, QualityProfile, QueueItem, ReleasePush, SearchCommand,
    Series, SystemStatus,
};
use crate::config::{InstanceConfig, InstanceKind};
use crate::redact::{redact, RedactSet};
use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

const MAX_READ_ATTEMPTS: usize = 3;
const READ_RETRY_BACKOFF: Duration = Duration::from_millis(10);

#[async_trait]
pub trait ArrClient: Send + Sync {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError>;
    async fn status(&self) -> Result<SystemStatus, ArrError>;
    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError>;
    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError>;
    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError>;
    async fn series(&self, id: i64) -> Result<Series, ArrError>;
    async fn movie(&self, id: i64) -> Result<Movie, ArrError>;
    async fn episode(&self, id: i64) -> Result<Episode, ArrError>;
    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError>;
    async fn episode_file(&self, id: i64) -> Result<EpisodeFile, ArrError>;
    async fn movie_file(&self, id: i64) -> Result<MovieFile, ArrError>;
    async fn all_series(&self) -> Result<Vec<Series>, ArrError> {
        Err(ArrError::unsupported("all_series"))
    }
    async fn all_movies(&self) -> Result<Vec<Movie>, ArrError> {
        Err(ArrError::unsupported("all_movies"))
    }
    async fn episode_files(&self, _series_id: i64) -> Result<Vec<EpisodeFile>, ArrError> {
        Err(ArrError::unsupported("episode_files"))
    }
    async fn movie_files(&self, _movie_id: i64) -> Result<Vec<MovieFile>, ArrError> {
        Err(ArrError::unsupported("movie_files"))
    }
    async fn history(&self, query: &HistoryQuery) -> Result<HistoryPage, ArrError>;
    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError>;
    async fn mark_failed(&self, history_id: i64) -> Result<(), ArrError>;
    async fn delete_file(
        &self,
        kind: InstanceKind,
        file_id: i64,
    ) -> Result<DeleteOutcome, ArrError>;
    async fn search_episodes(&self, episode_ids: &[i64]) -> Result<SearchCommand, ArrError>;
    async fn search_movies(&self, movie_ids: &[i64]) -> Result<SearchCommand, ArrError>;
    async fn command_status(&self, command_id: i64) -> Result<CommandStatus, ArrError>;
    async fn release_push(&self, push: &ReleasePush) -> Result<(), ArrError>;

    async fn delete_queue_item(
        &self,
        _queue_id: i64,
        _remove_from_client: bool,
        _blocklist: bool,
    ) -> Result<(), ArrError> {
        Err(ArrError::unsupported("delete_queue_item"))
    }

    async fn scan_downloaded(
        &self,
        _kind: InstanceKind,
        _path: &str,
        _download_client_id: Option<&str>,
        _import_mode: &str,
    ) -> Result<(), ArrError> {
        Err(ArrError::unsupported("scan_downloaded"))
    }

    async fn manual_import_candidates(
        &self,
        _folder: &str,
    ) -> Result<Vec<ManualImportCandidate>, ArrError> {
        Err(ArrError::unsupported("manual_import_candidates"))
    }

    async fn manual_import(&self, _files: &[ManualImportFile]) -> Result<(), ArrError> {
        Err(ArrError::unsupported("manual_import"))
    }
}

struct ReadResponse {
    bytes: Vec<u8>,
    content_type: Option<String>,
}

#[derive(Clone)]
pub struct HttpArrClient {
    root: String,
    v3_base: String,
    api_key: String,
    http: reqwest::Client,
    redactor: Arc<RedactSet>,
}

impl std::fmt::Debug for HttpArrClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpArrClient")
            .field("v3_base", &self.v3_base)
            .field("api_key", &"REDACTED")
            .finish()
    }
}

impl HttpArrClient {
    pub fn new(instance: &InstanceConfig, api_key: String, http: reqwest::Client) -> Self {
        let base = instance.base_url.trim_end_matches('/');
        let url_base = instance.url_base.trim_end_matches('/');
        let root = format!("{base}{url_base}");
        let v3_base = format!("{root}/api/v3");
        HttpArrClient {
            root,
            v3_base,
            api_key,
            http,
            redactor: Arc::new(RedactSet::empty()),
        }
    }

    /// Attaches the shared redaction set so every HTTP error is sanitized
    /// before any truncation (§14, AG4).
    pub fn with_redactor(mut self, set: Arc<RedactSet>) -> Self {
        self.redactor = set;
        self
    }

    fn sanitize(&self, message: String) -> String {
        let message = redact(&message, &self.redactor);
        if self.api_key.is_empty() {
            message
        } else {
            message.replace(&self.api_key, "REDACTED")
        }
    }

    fn map_reqwest_error(&self, error: reqwest::Error, operation: &str) -> ArrError {
        let kind = if error.is_timeout() {
            ArrErrorKind::Timeout
        } else {
            ArrErrorKind::Connection
        };
        ArrError::new(kind, None, self.sanitize(format!("{operation}: {error}")))
    }

    fn status_message(&self, status: u16, body: &str) -> String {
        // Sanitize the FULL body before truncation so no secret fragment
        // survives if a secret straddles the 200-character boundary.
        let safe_body = self.sanitize(body.to_string());
        let snippet: String = safe_body.chars().take(200).collect();
        if snippet.is_empty() {
            format!("HTTP {status}")
        } else {
            format!("HTTP {status}: {snippet}")
        }
    }

    fn map_status_error(&self, status: u16, body: &str) -> ArrError {
        let kind = match status {
            401 | 403 => ArrErrorKind::Unauthorized,
            404 => ArrErrorKind::NotFound,
            500..=599 => ArrErrorKind::Http5xx,
            _ => ArrErrorKind::Rejected,
        };
        ArrError::new(kind, Some(status), self.status_message(status, body))
    }

    fn bad_payload(&self, operation: &str, error: impl std::fmt::Display) -> ArrError {
        ArrError::new(
            ArrErrorKind::BadPayload,
            None,
            self.sanitize(format!("invalid payload from {operation}: {error}")),
        )
    }

    fn invalid_json_error(
        &self,
        operation: &str,
        content_type: Option<&str>,
        bytes: &[u8],
        error: impl std::fmt::Display,
    ) -> ArrError {
        // Sanitize the FULL body before truncation so no secret fragment
        // survives at the preview boundary.
        let safe_body = self.sanitize(String::from_utf8_lossy(bytes).into_owned());
        let preview: String = safe_body.trim().chars().take(120).collect();
        let safe_content_type = content_type.map(|value| self.sanitize(value.to_string()));
        let is_html = safe_content_type.as_deref().is_some_and(|value| {
            value
                .to_ascii_lowercase()
                .split(';')
                .next()
                .is_some_and(|media| media.trim() == "text/html")
        }) || safe_body.trim_start().starts_with('<');
        let mut message = format!("invalid payload from {operation}: {error}");
        if let Some(value) = &safe_content_type {
            message.push_str(&format!("; content-type: {value}"));
        }
        if !preview.is_empty() {
            message.push_str(&format!("; body preview: {preview:?}"));
        }
        if is_html {
            message.push_str(
                "; non-JSON HTML response (reverse proxy or login page?): configure proxy bypass for /api/* or use a direct *arr URL",
            );
        }
        ArrError::new(ArrErrorKind::BadPayload, None, self.sanitize(message))
    }

    async fn read_bytes_url(&self, url: &str, operation: &str) -> Result<ReadResponse, ArrError> {
        let mut last_error: Option<ArrError> = None;
        for attempt in 1..=MAX_READ_ATTEMPTS {
            let error = match self
                .http
                .get(url)
                .header("X-Api-Key", &self.api_key)
                .send()
                .await
            {
                Ok(response) => {
                    let status = response.status();
                    let content_type = response
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    if status.is_success() {
                        match response.bytes().await {
                            Ok(bytes) => {
                                return Ok(ReadResponse {
                                    bytes: bytes.to_vec(),
                                    content_type,
                                });
                            }
                            Err(err) => self.map_reqwest_error(err, operation),
                        }
                    } else if status.is_redirection() {
                        let code = status.as_u16();
                        let location = response
                            .headers()
                            .get(reqwest::header::LOCATION)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or("(no location)")
                            .to_string();
                        let location = self.sanitize(location);
                        ArrError::new(
                            ArrErrorKind::Rejected,
                            Some(code),
                            self.sanitize(format!(
                                "HTTP {code} redirect to {location}: redirects are not followed; check the instance URL or configure your auth proxy to bypass /api/* for sonarri18n"
                            )),
                        )
                    } else {
                        let body = response.text().await.unwrap_or_default();
                        self.map_status_error(status.as_u16(), &body)
                    }
                }
                Err(err) => self.map_reqwest_error(err, operation),
            };
            let retryable = matches!(
                error.kind,
                ArrErrorKind::Http5xx | ArrErrorKind::Timeout | ArrErrorKind::Connection
            );
            if retryable && attempt < MAX_READ_ATTEMPTS {
                last_error = Some(error);
                tokio::time::sleep(READ_RETRY_BACKOFF).await;
            } else {
                return Err(error);
            }
        }
        Err(last_error.unwrap_or_else(|| {
            ArrError::new(
                ArrErrorKind::Connection,
                None,
                format!("{operation}: read failed"),
            )
        }))
    }

    async fn read_v3_response(
        &self,
        path: &str,
        operation: &str,
    ) -> Result<ReadResponse, ArrError> {
        let url = format!("{}{}", self.v3_base, path);
        self.read_bytes_url(&url, operation).await
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        path: &str,
        operation: &str,
    ) -> Result<T, ArrError> {
        let response = self.read_v3_response(path, operation).await?;
        serde_json::from_slice(&response.bytes).map_err(|err| {
            self.invalid_json_error(
                operation,
                response.content_type.as_deref(),
                &response.bytes,
                err,
            )
        })
    }

    async fn get_list_or_single<T: DeserializeOwned>(
        &self,
        path: &str,
        operation: &str,
    ) -> Result<Vec<T>, ArrError> {
        let response = self.read_v3_response(path, operation).await?;
        let value: Value = serde_json::from_slice(&response.bytes).map_err(|err| {
            self.invalid_json_error(
                operation,
                response.content_type.as_deref(),
                &response.bytes,
                err,
            )
        })?;
        let items = match value {
            Value::Array(items) => Value::Array(items),
            Value::Null => Value::Array(Vec::new()),
            Value::Object(map) => match map.get("records").or_else(|| map.get("items")) {
                Some(Value::Array(_)) => map
                    .get("records")
                    .or_else(|| map.get("items"))
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new())),
                Some(Value::Object(_)) => {
                    let item = map
                        .get("records")
                        .or_else(|| map.get("items"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    Value::Array(vec![item])
                }
                Some(Value::Null) => Value::Array(Vec::new()),
                _ => Value::Array(vec![Value::Object(map)]),
            },
            _ => return Err(self.bad_payload(operation, "expected array or object")),
        };
        serde_json::from_value(items).map_err(|err| self.bad_payload(operation, err))
    }

    async fn get_vec_or_single<T: DeserializeOwned>(
        &self,
        path: &str,
        operation: &str,
    ) -> Result<Vec<T>, ArrError> {
        let response = self.read_v3_response(path, operation).await?;
        let value: Value = serde_json::from_slice(&response.bytes).map_err(|err| {
            self.invalid_json_error(
                operation,
                response.content_type.as_deref(),
                &response.bytes,
                err,
            )
        })?;
        match value {
            Value::Array(_) => {
                serde_json::from_value(value).map_err(|err| self.bad_payload(operation, err))
            }
            Value::Object(_) => serde_json::from_value::<T>(value)
                .map(|item| vec![item])
                .map_err(|err| self.bad_payload(operation, err)),
            Value::Null => Ok(Vec::new()),
            _ => Err(self.bad_payload(operation, "expected array or object")),
        }
    }

    async fn post_no_body(&self, path: &str, operation: &str) -> Result<(), ArrError> {
        let url = format!("{}{}", self.v3_base, path);
        let response = self
            .http
            .post(url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(err, operation))?;
        let status = response.status();
        if status.is_success() {
            let _ = response.bytes().await;
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(self.map_status_error(status.as_u16(), &body))
    }

    async fn post_json_mutation<T: DeserializeOwned>(
        &self,
        path: &str,
        operation: &str,
        body: &Value,
    ) -> Result<T, ArrError> {
        let url = format!("{}{}", self.v3_base, path);
        let response = self
            .http
            .post(url)
            .header("X-Api-Key", &self.api_key)
            .json(body)
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(err, operation))?;
        let status = response.status();
        if status.is_success() {
            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            let bytes = response
                .bytes()
                .await
                .map_err(|err| self.map_reqwest_error(err, operation))?;
            serde_json::from_slice(&bytes).map_err(|err| {
                self.invalid_json_error(operation, content_type.as_deref(), &bytes, err)
            })
        } else {
            let body = response.text().await.unwrap_or_default();
            Err(self.map_status_error(status.as_u16(), &body))
        }
    }

    async fn post_command_any_success(&self, body: &Value) -> Result<(), ArrError> {
        let url = format!("{}/command", self.v3_base);
        let response = self
            .http
            .post(url)
            .header("X-Api-Key", &self.api_key)
            .json(body)
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(err, "POST /command"))?;
        let status = response.status();
        if status.is_success() {
            let _ = response.bytes().await;
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(self.map_status_error(status.as_u16(), &body))
    }
}

#[async_trait]
impl ArrClient for HttpArrClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        let url = format!("{}/api", self.root);
        let response = self.read_bytes_url(&url, "GET /api").await?;
        match serde_json::from_slice::<ApiVersionInfo>(&response.bytes) {
            Ok(info) => {
                tracing::info!(
                    operation = "api_version",
                    current = %info.current,
                    deprecated = ?info.deprecated,
                    "arr api version response"
                );
                Ok(info)
            }
            Err(err) => {
                tracing::info!(
                    operation = "api_version",
                    error = %err,
                    "malformed arr api version response; continuing with /api/v3"
                );
                Ok(ApiVersionInfo::default())
            }
        }
    }

    async fn status(&self) -> Result<SystemStatus, ArrError> {
        self.get_json("/system/status", "GET /system/status").await
    }

    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        self.get_json("/language", "GET /language").await
    }

    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        self.get_json("/qualityprofile", "GET /qualityprofile")
            .await
    }

    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        self.get_json("/customformat", "GET /customformat").await
    }

    async fn series(&self, id: i64) -> Result<Series, ArrError> {
        self.get_json(&format!("/series/{id}"), "GET /series/{id}")
            .await
    }

    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        self.get_json(&format!("/movie/{id}"), "GET /movie/{id}")
            .await
    }

    async fn episode(&self, id: i64) -> Result<Episode, ArrError> {
        self.get_json(&format!("/episode/{id}"), "GET /episode/{id}")
            .await
    }

    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError> {
        self.get_vec_or_single(
            &format!("/episode?seriesId={series_id}&includeEpisodeFile=true"),
            "GET /episode?seriesId=&includeEpisodeFile=true",
        )
        .await
    }

    async fn episode_file(&self, id: i64) -> Result<EpisodeFile, ArrError> {
        self.get_json(&format!("/episodefile/{id}"), "GET /episodefile/{id}")
            .await
    }

    async fn movie_file(&self, id: i64) -> Result<MovieFile, ArrError> {
        self.get_json(&format!("/moviefile/{id}"), "GET /moviefile/{id}")
            .await
    }

    async fn all_series(&self) -> Result<Vec<Series>, ArrError> {
        self.get_list_or_single("/series", "GET /series").await
    }

    async fn all_movies(&self) -> Result<Vec<Movie>, ArrError> {
        self.get_list_or_single("/movie", "GET /movie").await
    }

    async fn episode_files(&self, series_id: i64) -> Result<Vec<EpisodeFile>, ArrError> {
        self.get_list_or_single(
            &format!("/episodefile?seriesId={series_id}"),
            "GET /episodefile?seriesId=",
        )
        .await
    }

    async fn movie_files(&self, movie_id: i64) -> Result<Vec<MovieFile>, ArrError> {
        self.get_list_or_single(
            &format!("/moviefile?movieId={movie_id}"),
            "GET /moviefile?movieId=",
        )
        .await
    }

    async fn history(&self, query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        let since = query.since.as_deref().filter(|s| !s.is_empty());
        let download_id = query.download_id.as_deref().filter(|s| !s.is_empty());
        let mut params = Vec::new();
        if let Some(since) = since {
            params.push(format!("since={since}"));
        }
        // Exact lookup shape from §12 when no pagination cursor is set.
        if let (Some(download_id), None) = (download_id, since) {
            params.push(format!("downloadId={download_id}"));
        } else {
            params.push(format!("page={}", query.page));
            params.push(format!("pageSize={}", query.page_size));
            if let Some(download_id) = download_id {
                params.push(format!("downloadId={download_id}"));
            }
        }
        let path = format!("/history?{}", params.join("&"));
        self.get_json(&path, "GET /history").await
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        let response = self.read_v3_response("/queue", "GET /queue").await?;
        let value: Value = serde_json::from_slice(&response.bytes).map_err(|err| {
            self.invalid_json_error(
                "GET /queue",
                response.content_type.as_deref(),
                &response.bytes,
                err,
            )
        })?;
        let items = match value {
            Value::Array(items) => Value::Array(items),
            Value::Null => Value::Array(Vec::new()),
            Value::Object(map) => {
                if let Some(Value::Array(_)) = map.get("records").or_else(|| map.get("items")) {
                    map.get("records")
                        .or_else(|| map.get("items"))
                        .cloned()
                        .unwrap_or_else(|| Value::Array(Vec::new()))
                } else {
                    Value::Array(vec![Value::Object(map)])
                }
            }
            _ => return Err(self.bad_payload("GET /queue", "expected array or object")),
        };
        serde_json::from_value(items).map_err(|err| self.bad_payload("GET /queue", err))
    }

    // Task 12 implements the enforce mutations.
    async fn mark_failed(&self, history_id: i64) -> Result<(), ArrError> {
        self.post_no_body(
            &format!("/history/failed/{history_id}"),
            "POST /history/failed/{id}",
        )
        .await
    }

    async fn delete_file(
        &self,
        kind: InstanceKind,
        file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        let (path, operation) = match kind {
            InstanceKind::Sonarr => (
                format!("/episodefile/{file_id}"),
                "DELETE /episodefile/{id}",
            ),
            InstanceKind::Radarr => (format!("/moviefile/{file_id}"), "DELETE /moviefile/{id}"),
        };
        let url = format!("{}{}", self.v3_base, path);
        let response = self
            .http
            .delete(url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(err, operation))?;
        let status = response.status().as_u16();
        if response.status().is_success() {
            let _ = response.bytes().await;
            return Ok(DeleteOutcome::Deleted);
        }
        let body = response.text().await.unwrap_or_default();
        match status {
            404 => Ok(DeleteOutcome::AlreadyGone),
            401 | 403 => Err(self.map_status_error(status, &body)),
            400..=499 => Ok(DeleteOutcome::Rejected {
                status,
                message: self.status_message(status, &body),
            }),
            _ => Err(self.map_status_error(status, &body)),
        }
    }

    async fn search_episodes(&self, episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        let body = serde_json::json!({
            "name": "EpisodeSearch",
            "episodeIds": episode_ids,
        });
        self.post_json_mutation("/command", "POST /command", &body)
            .await
    }

    async fn search_movies(&self, movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        let body = serde_json::json!({
            "name": "MoviesSearch",
            "movieIds": movie_ids,
        });
        self.post_json_mutation("/command", "POST /command", &body)
            .await
    }

    async fn command_status(&self, command_id: i64) -> Result<CommandStatus, ArrError> {
        self.get_json(&format!("/command/{command_id}"), "GET /command/{id}")
            .await
    }

    async fn release_push(&self, push: &ReleasePush) -> Result<(), ArrError> {
        let url = format!("{}/release/push", self.v3_base);
        let response = self
            .http
            .post(url)
            .header("X-Api-Key", &self.api_key)
            .json(push)
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(err, "POST /release/push"))?;
        let status = response.status();
        if status.is_success() {
            let _ = response.bytes().await;
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        let code = status.as_u16();
        let push_sanitize = |text: &str| -> String {
            let text = redact_download_url_text(text, &push.download_url);
            let text = redact(&text, &self.redactor);
            self.sanitize(text)
        };
        if (400..500).contains(&code) {
            let validations = parse_push_validation(&body);
            for (field, message) in &validations {
                let label = map_push_field_label(field);
                tracing::warn!(
                    operation = "POST /release/push",
                    status = code,
                    field = %label,
                    message = %push_sanitize(message),
                    "arr validation error"
                );
            }
            if !validations.is_empty() {
                let summary = validations
                    .iter()
                    .map(|(field, message)| format!("{}: {}", map_push_field_label(field), message))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(ArrError::new(
                    ArrErrorKind::Rejected,
                    Some(code),
                    push_sanitize(&format!("HTTP {code}: {summary}")),
                ));
            }
        }
        // Sanitize the full body BEFORE map_status_error truncates it to 200
        // chars, so a truncated URL cannot leak the download URL or apikey.
        let safe_body = push_sanitize(&body);
        Err(self.map_status_error(code, &safe_body))
    }

    async fn delete_queue_item(
        &self,
        queue_id: i64,
        remove_from_client: bool,
        blocklist: bool,
    ) -> Result<(), ArrError> {
        let url = format!(
            "{}/queue/{}?removeFromClient={}&blocklist={}",
            self.v3_base, queue_id, remove_from_client, blocklist
        );
        let operation = "DELETE /queue/{id}";
        let response = self
            .http
            .delete(url)
            .header("X-Api-Key", &self.api_key)
            .send()
            .await
            .map_err(|err| self.map_reqwest_error(err, operation))?;
        let status = response.status();
        if status.is_success() {
            let _ = response.bytes().await;
            return Ok(());
        }
        let body = response.text().await.unwrap_or_default();
        Err(self.map_status_error(status.as_u16(), &body))
    }

    async fn scan_downloaded(
        &self,
        kind: InstanceKind,
        path: &str,
        download_client_id: Option<&str>,
        import_mode: &str,
    ) -> Result<(), ArrError> {
        let name = match kind {
            InstanceKind::Sonarr => "DownloadedEpisodesScan",
            InstanceKind::Radarr => "DownloadedMoviesScan",
        };
        let body = serde_json::json!({
            "name": name,
            "path": path,
            "downloadClientId": download_client_id,
            "importMode": import_mode,
        });
        self.post_command_any_success(&body).await
    }

    async fn manual_import_candidates(
        &self,
        folder: &str,
    ) -> Result<Vec<ManualImportCandidate>, ArrError> {
        let folder = encode_query_value(folder);
        let path = format!("/manualimport?folder={folder}&filterExistingFiles=false");
        let response = self.read_v3_response(&path, "GET /manualimport").await?;
        let value: Value = serde_json::from_slice(&response.bytes).map_err(|err| {
            self.invalid_json_error(
                "GET /manualimport",
                response.content_type.as_deref(),
                &response.bytes,
                err,
            )
        })?;
        let items = match value {
            Value::Array(items) => Value::Array(items),
            Value::Null => Value::Array(Vec::new()),
            Value::Object(map) => match map.get("records").or_else(|| map.get("items")) {
                Some(Value::Array(items)) => Value::Array(items.clone()),
                Some(Value::Object(_)) => Value::Array(vec![map
                    .get("records")
                    .or_else(|| map.get("items"))
                    .cloned()
                    .unwrap_or(Value::Null)]),
                Some(Value::Null) => Value::Array(Vec::new()),
                _ => Value::Array(vec![Value::Object(map)]),
            },
            _ => return Err(self.bad_payload("GET /manualimport", "expected array or object")),
        };
        serde_json::from_value(items).map_err(|err| self.bad_payload("GET /manualimport", err))
    }

    async fn manual_import(&self, files: &[ManualImportFile]) -> Result<(), ArrError> {
        let body = serde_json::json!({
            "name": "ManualImport",
            "files": files,
        });
        self.post_command_any_success(&body).await
    }
}

fn encode_query_value(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn redact_query_key(input: &str, key: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    while let Some(relative) = lower[search..].find(key) {
        let start = search + relative;
        if start < cursor {
            search = start + key.len();
            continue;
        }
        result.push_str(&input[cursor..start]);
        let value_start = start + key.len();
        let mut end = value_start;
        for (offset, ch) in input[value_start..].char_indices() {
            if ch.is_whitespace() || matches!(ch, '&' | '"' | '\'' | '<' | '>' | ')' | ']' | '}') {
                break;
            }
            end = value_start + offset + ch.len_utf8();
        }
        result.push_str("REDACTED");
        cursor = end;
        search = end;
    }
    result.push_str(&input[cursor..]);
    result
}

/// Defense-in-depth redaction for release-push error text: replaces the full
/// live download URL and removes any query credential parameter/value pair.
pub(crate) fn redact_download_url_text(input: &str, download_url: &str) -> String {
    let download_url = download_url.trim();
    let mut out = if download_url.is_empty() {
        input.to_string()
    } else {
        input.replace(download_url, "REDACTED")
    };
    for key in ["apikey=", "api_key=", "token=", "key="] {
        out = redact_query_key(&out, key);
    }
    out
}

fn map_push_field_label(field: &str) -> String {
    match field.trim() {
        "Title" => "title".to_string(),
        "DownloadUrl" => "downloadUrl".to_string(),
        "Protocol" => "protocol".to_string(),
        "PublishDate" => "publishDate".to_string(),
        "Size" => "size".to_string(),
        "Indexer" => "indexer".to_string(),
        other => other.to_string(),
    }
}

fn push_validation_pair(object: &serde_json::Map<String, Value>) -> Option<(String, String)> {
    let field = [
        "propertyName",
        "PropertyName",
        "field",
        "Field",
        "name",
        "Name",
    ]
    .iter()
    .find_map(|key| object.get(*key).and_then(Value::as_str))
    .map(str::trim)
    .filter(|s| !s.is_empty())?;
    let message = [
        "errorMessage",
        "ErrorMessage",
        "message",
        "Message",
        "error",
        "Error",
    ]
    .iter()
    .find_map(|key| object.get(*key).and_then(Value::as_str))
    .unwrap_or("");
    Some((field.to_string(), message.to_string()))
}

fn collect_push_validation(value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_push_validation(item, out);
            }
        }
        Value::Object(object) => {
            if let Some(pair) = push_validation_pair(object) {
                out.push(pair);
                return;
            }
            // Tolerant shape: `{ "Title": "message", ... }`.
            let mut scalar_entries = Vec::new();
            for (key, value) in object {
                if let Value::String(message) = value {
                    scalar_entries.push((key.clone(), message.clone()));
                }
            }
            if !scalar_entries.is_empty() {
                out.extend(scalar_entries);
                return;
            }
            for value in object.values() {
                collect_push_validation(value, out);
            }
        }
        _ => {}
    }
}

fn parse_push_validation(body: &str) -> Vec<(String, String)> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_push_validation(&value, &mut out);
    out
}
