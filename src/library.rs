//! On-demand Sonarr and Radarr library scanning.

use crate::arr::{ArrClient, ArrError, Episode, EpisodeFile, Movie, MovieFile, Series};
use crate::config::{InstanceConfig, InstanceKind};
use crate::engine::{format_episode_label, DownloadPayload, Engine};
use crate::redact::{redact, RedactSet};
use crate::store::make_item_key;
use serde::Serialize;
use std::collections::HashMap;

/// Row annotation used for files discovered by a library scan.
pub const LIBRARY_SCAN_ANNOTATION: &str = "library_scan";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryQueueOutcome {
    Created,
    Revived,
    Unchanged,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LibraryInstanceReport {
    pub instance: String,
    pub kind: String,
    pub scanned: usize,
    pub created: usize,
    pub revived: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LibraryScanReport {
    pub scanned: usize,
    pub created: usize,
    pub revived: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub instances: Vec<LibraryInstanceReport>,
}

fn kind_text(kind: InstanceKind) -> &'static str {
    match kind {
        InstanceKind::Sonarr => "sonarr",
        InstanceKind::Radarr => "radarr",
    }
}

#[derive(Default)]
struct SonarrCache {
    episodes_by_series: HashMap<i64, Result<Vec<Episode>, ArrError>>,
}

impl SonarrCache {
    async fn episodes_for_series(
        &mut self,
        client: &dyn ArrClient,
        id: i64,
    ) -> Result<Vec<Episode>, ArrError> {
        if let Some(result) = self.episodes_by_series.get(&id) {
            return result.clone();
        }
        let result = client.episodes_for_series(id).await;
        self.episodes_by_series.insert(id, result.clone());
        result
    }
}

async fn map_sonarr_file(
    instance: &InstanceConfig,
    client: &dyn ArrClient,
    series: &Series,
    file: &EpisodeFile,
    cache: &mut SonarrCache,
) -> Result<DownloadPayload, String> {
    if file.path.trim().is_empty() {
        return Err("empty path".to_string());
    }
    if file.id <= 0 {
        return Err("missing file id".to_string());
    }
    if series.id <= 0 {
        return Err("missing series id".to_string());
    }
    if file.series_id.is_some_and(|id| id <= 0) {
        return Err("invalid series id".to_string());
    }
    let series_id = series.id;

    let mut episode_ids: Vec<i64> = file
        .episodes
        .iter()
        .map(|episode| episode.id)
        .filter(|id| *id > 0)
        .collect();
    let mut pairs: Vec<(i64, i64)> = file
        .episodes
        .iter()
        .filter_map(
            |episode| match (episode.season_number, episode.episode_number) {
                (Some(season), Some(number)) => Some((season as i64, number as i64)),
                _ => None,
            },
        )
        .collect();
    if episode_ids.is_empty() || pairs.is_empty() {
        let series_episodes = cache
            .episodes_for_series(client, series_id)
            .await
            .map_err(|error| format!("episode lookup failed: {error}"))?;
        let matching: Vec<&Episode> = if episode_ids.is_empty() {
            let by_file: Vec<&Episode> = series_episodes
                .iter()
                .filter(|episode| episode.episode_file_id == Some(file.id))
                .collect();
            if by_file.is_empty() {
                match (file.season_number, file.episode_number) {
                    (Some(season), Some(number)) => series_episodes
                        .iter()
                        .filter(|episode| {
                            episode.season_number == Some(season)
                                && episode.episode_number == Some(number)
                        })
                        .collect(),
                    _ => Vec::new(),
                }
            } else {
                by_file
            }
        } else {
            series_episodes
                .iter()
                .filter(|episode| episode_ids.contains(&episode.id))
                .collect()
        };
        if episode_ids.is_empty() {
            episode_ids = matching
                .iter()
                .map(|episode| episode.id)
                .filter(|id| *id > 0)
                .collect();
        }
        if pairs.is_empty() {
            pairs = matching
                .iter()
                .filter_map(
                    |episode| match (episode.season_number, episode.episode_number) {
                        (Some(season), Some(number)) => Some((season as i64, number as i64)),
                        _ => None,
                    },
                )
                .collect();
        }
    }
    if episode_ids.is_empty() {
        return Err("missing episode ids".to_string());
    }

    Ok(DownloadPayload {
        kind: InstanceKind::Sonarr,
        instance: instance.name.clone(),
        item_key: make_item_key(
            &instance.name,
            InstanceKind::Sonarr,
            series_id,
            &episode_ids,
        ),
        media_id: series_id,
        title: series.title.clone(),
        episode_label: format_episode_label(&pairs),
        episode_ids,
        download_id: None,
        file_id: Some(file.id),
        path: Some(file.path.clone()),
        size: file.size,
        mtime: file.mtime,
        languages: file.languages.clone(),
        media_info: file.media_info.clone(),
        quality_profile_id: series.quality_profile_id,
        original_language: series.original_language.clone(),
    })
}

fn map_radarr_file(
    instance: &InstanceConfig,
    movie: &Movie,
    file: &MovieFile,
) -> Result<DownloadPayload, String> {
    if file.path.trim().is_empty() {
        return Err("empty path".to_string());
    }
    if file.id <= 0 {
        return Err("missing file id".to_string());
    }
    if movie.id <= 0 {
        return Err("missing movie id".to_string());
    }
    if file.movie_id.is_some_and(|id| id <= 0) {
        return Err("invalid movie id".to_string());
    }
    let movie_id = movie.id;
    Ok(DownloadPayload {
        kind: InstanceKind::Radarr,
        instance: instance.name.clone(),
        item_key: make_item_key(&instance.name, InstanceKind::Radarr, movie_id, &[]),
        media_id: movie_id,
        title: movie.title.clone(),
        episode_label: None,
        episode_ids: Vec::new(),
        download_id: None,
        file_id: Some(file.id),
        path: Some(file.path.clone()),
        size: file.size,
        mtime: file.mtime,
        languages: file.languages.clone(),
        media_info: file.media_info.clone(),
        quality_profile_id: movie.quality_profile_id,
        original_language: movie.original_language.clone(),
    })
}

async fn queue_payload(
    engine: &Engine,
    redactor: &RedactSet,
    instance: &InstanceConfig,
    payload: &DownloadPayload,
    now_ms: i64,
    report: &mut LibraryInstanceReport,
) {
    match engine.queue_library_file(payload, now_ms).await {
        Ok(LibraryQueueOutcome::Created) => report.created += 1,
        Ok(LibraryQueueOutcome::Revived) => report.revived += 1,
        Ok(LibraryQueueOutcome::Unchanged) => report.unchanged += 1,
        Err(error) => {
            report.failed += 1;
            let message = redact(&error.to_string(), redactor);
            tracing::warn!(
                instance = %instance.name,
                path = %payload.path.as_deref().unwrap_or(""),
                error = %message,
                "library scan queue failed"
            );
        }
    }
}

fn record_read_error(
    report: &mut LibraryInstanceReport,
    instance: &InstanceConfig,
    redactor: &RedactSet,
    context: &str,
    error: &ArrError,
) {
    let message = redact(&format!("{context}: {error}"), redactor);
    tracing::warn!(
        instance = %instance.name,
        error = %message,
        "library scan read failed"
    );
    if report.error.is_none() {
        report.error = Some(message);
    }
}

async fn scan_sonarr_instance(
    engine: &Engine,
    redactor: &RedactSet,
    instance: &InstanceConfig,
    client: &dyn ArrClient,
    now_ms: i64,
    report: &mut LibraryInstanceReport,
) -> Result<(), ArrError> {
    let series_list = client.all_series().await?;
    let mut cache = SonarrCache::default();
    for series in series_list {
        if series.id <= 0 {
            report.failed += 1;
            tracing::warn!(
                instance = %instance.name,
                "library scan skipped series with invalid id"
            );
            continue;
        }
        let files = match client.episode_files(series.id).await {
            Ok(files) => files,
            Err(error) => {
                record_read_error(
                    report,
                    instance,
                    redactor,
                    &format!("episode file list failed for series {}", series.id),
                    &error,
                );
                continue;
            }
        };
        for file in files {
            report.scanned += 1;
            match map_sonarr_file(instance, client, &series, &file, &mut cache).await {
                Ok(payload) => {
                    queue_payload(engine, redactor, instance, &payload, now_ms, report).await
                }
                Err(message) => {
                    report.failed += 1;
                    let message = redact(&message, redactor);
                    tracing::warn!(
                        instance = %instance.name,
                        file_id = file.id,
                        error = %message,
                        "library scan skipped malformed file"
                    );
                }
            }
        }
    }
    Ok(())
}

async fn scan_radarr_instance(
    engine: &Engine,
    redactor: &RedactSet,
    instance: &InstanceConfig,
    client: &dyn ArrClient,
    now_ms: i64,
    report: &mut LibraryInstanceReport,
) -> Result<(), ArrError> {
    let movies = client.all_movies().await?;
    for movie in movies {
        if movie.id <= 0 {
            report.failed += 1;
            tracing::warn!(
                instance = %instance.name,
                "library scan skipped movie with invalid id"
            );
            continue;
        }
        if movie.movie_file_id.filter(|id| *id > 0).is_none() {
            continue;
        }
        let files = match client.movie_files(movie.id).await {
            Ok(files) => files,
            Err(error) => {
                record_read_error(
                    report,
                    instance,
                    redactor,
                    &format!("movie file list failed for movie {}", movie.id),
                    &error,
                );
                continue;
            }
        };
        for file in files {
            report.scanned += 1;
            match map_radarr_file(instance, &movie, &file) {
                Ok(payload) => {
                    queue_payload(engine, redactor, instance, &payload, now_ms, report).await
                }
                Err(message) => {
                    report.failed += 1;
                    let message = redact(&message, redactor);
                    tracing::warn!(
                        instance = %instance.name,
                        file_id = file.id,
                        error = %message,
                        "library scan skipped malformed file"
                    );
                }
            }
        }
    }
    Ok(())
}

/// Scans every configured instance and queues its library files. Instance
/// and file failures are isolated and reported; the function never returns
/// an error.
pub async fn scan_library(engine: &Engine, redactor: &RedactSet, now_ms: i64) -> LibraryScanReport {
    let mut report = LibraryScanReport::default();
    let manager = engine.instance_manager();
    for instance in manager.configs() {
        let mut entry = LibraryInstanceReport {
            instance: instance.name.clone(),
            kind: kind_text(instance.kind).to_string(),
            ..Default::default()
        };
        let Some(client) = manager.client(&instance.name) else {
            entry.error = Some(redact("no arr client configured", redactor));
            report.instances.push(entry);
            continue;
        };
        if !engine.cache_complete(&instance.name) {
            engine
                .refresh_instance_cache_at(&instance.name, now_ms)
                .await;
        }
        let result = match instance.kind {
            InstanceKind::Sonarr => {
                scan_sonarr_instance(
                    engine,
                    redactor,
                    &instance,
                    client.as_ref(),
                    now_ms,
                    &mut entry,
                )
                .await
            }
            InstanceKind::Radarr => {
                scan_radarr_instance(
                    engine,
                    redactor,
                    &instance,
                    client.as_ref(),
                    now_ms,
                    &mut entry,
                )
                .await
            }
        };
        if let Err(error) = result {
            let message = redact(&error.to_string(), redactor);
            tracing::warn!(
                instance = %instance.name,
                error = %message,
                "library scan failed for instance"
            );
            entry.error = Some(message);
        }
        report.scanned += entry.scanned;
        report.created += entry.created;
        report.revived += entry.revived;
        report.unchanged += entry.unchanged;
        report.failed += entry.failed;
        report.instances.push(entry);
    }
    report
}
