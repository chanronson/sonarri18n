//! Force import logic for stuck Sonarr and Radarr queue items.
//!
//! No notification feature exists here: tracing logs only.

use crate::arr::{ArrClient, ArrError, ManualImportCandidate, ManualImportFile, QueueItem};
use crate::config::{InstanceConfig, InstanceKind};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForceImportReport {
    pub scanned: usize,
    pub handled: usize,
    pub manual_imports: usize,
    pub deleted: usize,
    pub planned: usize,
    pub failures: usize,
}

#[derive(Default)]
pub struct ForceImporter {
    handled: Mutex<HashMap<String, HashSet<(i64, bool)>>>,
}

impl ForceImporter {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn process_instance(
        &self,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        enforce: bool,
    ) -> Result<ForceImportReport, ArrError> {
        let queue = client.queue().await?;

        let present: HashSet<i64> = queue.iter().map(|item| item.id).collect();
        {
            let mut guard = self
                .handled
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let empty = {
                let handled = guard.entry(instance.name.clone()).or_default();
                handled.retain(|(queue_id, _)| present.contains(queue_id));
                handled.is_empty()
            };
            if empty {
                guard.remove(&instance.name);
            }
        }

        let mut report = ForceImportReport::default();
        for item in queue {
            if !is_stuck(&item) {
                continue;
            }

            let key = (item.id, enforce);
            {
                let mut guard = self
                    .handled
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let handled = guard.entry(instance.name.clone()).or_default();
                if !handled.insert(key) {
                    continue;
                }
            }

            report.scanned += 1;
            report.handled += 1;

            if is_no_files_error(&item) {
                delete_or_plan(instance, client, &item, enforce, &mut report).await;
                continue;
            }

            let Some(output_path) = item
                .output_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
            else {
                report.failures += 1;
                tracing::warn!(
                    instance = %instance.name,
                    queue_id = item.id,
                    action = "missing_output_path",
                    "force import skipped queue item without outputPath"
                );
                continue;
            };

            if enforce {
                tracing::info!(
                    instance = %instance.name,
                    queue_id = item.id,
                    path = %output_path,
                    action = "scan",
                    "force import issuing downloaded scan command"
                );
                if let Err(error) = client
                    .scan_downloaded(
                        instance.kind,
                        output_path,
                        item.download_id.as_deref(),
                        "move",
                    )
                    .await
                {
                    report.failures += 1;
                    tracing::warn!(
                        instance = %instance.name,
                        queue_id = item.id,
                        path = %output_path,
                        action = "scan",
                        error = %error,
                        "force import scan command failed; continuing to manual import lookup"
                    );
                }
            } else {
                report.planned += 1;
                tracing::info!(
                    instance = %instance.name,
                    queue_id = item.id,
                    path = %output_path,
                    action = "scan_planned",
                    "force import dry-run planned downloaded scan command"
                );
            }

            let queue_episode_ids: Vec<i64> = item.episode_id.into_iter().collect();
            let mut files: Vec<ManualImportFile> = Vec::new();
            let mut found_any = false;
            let mut read_failed = false;

            for path in scan_paths(output_path) {
                match client.manual_import_candidates(&path).await {
                    Ok(candidates) => {
                        if !candidates.is_empty() {
                            found_any = true;
                        }
                        let mapped: Vec<ManualImportFile> = candidates
                            .iter()
                            .filter(|candidate| {
                                candidate_matches(
                                    candidate,
                                    output_path,
                                    item.download_id.as_deref(),
                                )
                            })
                            .filter_map(|candidate| {
                                candidate_to_file(
                                    candidate,
                                    instance.kind,
                                    item.series_id,
                                    item.movie_id,
                                    &queue_episode_ids,
                                    item.download_id.as_deref(),
                                )
                            })
                            .collect();
                        if !mapped.is_empty() {
                            files = mapped;
                            break;
                        }
                    }
                    Err(error) => {
                        read_failed = true;
                        report.failures += 1;
                        tracing::warn!(
                            instance = %instance.name,
                            queue_id = item.id,
                            path = %path,
                            action = "manual_import_candidates",
                            error = %error,
                            "force import manual import lookup failed"
                        );
                    }
                }
            }

            if !files.is_empty() {
                if enforce {
                    tracing::info!(
                        instance = %instance.name,
                        queue_id = item.id,
                        path = %output_path,
                        action = "manual_import",
                        files = files.len(),
                        "force import issuing manual import command"
                    );
                    match client.manual_import(&files).await {
                        Ok(()) => {
                            report.manual_imports += 1;
                            tracing::info!(
                                instance = %instance.name,
                                queue_id = item.id,
                                path = %output_path,
                                action = "manual_import_issued",
                                files = files.len(),
                                "force import issued manual import command"
                            );
                        }
                        Err(error) => {
                            report.failures += 1;
                            tracing::warn!(
                                instance = %instance.name,
                                queue_id = item.id,
                                path = %output_path,
                                action = "manual_import",
                                error = %error,
                                "force import manual import command failed"
                            );
                        }
                    }
                } else {
                    report.planned += 1;
                    tracing::info!(
                        instance = %instance.name,
                        queue_id = item.id,
                        path = %output_path,
                        action = "manual_import_planned",
                        files = files.len(),
                        "force import dry-run planned manual import command"
                    );
                }
                continue;
            }

            if read_failed {
                tracing::warn!(
                    instance = %instance.name,
                    queue_id = item.id,
                    path = %output_path,
                    action = "lookup_failed",
                    "force import skipped queue delete after manual import lookup failure"
                );
                continue;
            }

            if found_any {
                tracing::info!(
                    instance = %instance.name,
                    queue_id = item.id,
                    path = %output_path,
                    action = "scan_issued",
                    "force import found candidates without mapped manual import files; keeping queue item"
                );
                continue;
            }

            delete_or_plan(instance, client, &item, enforce, &mut report).await;
        }

        Ok(report)
    }
}

async fn delete_or_plan(
    instance: &InstanceConfig,
    client: &Arc<dyn ArrClient>,
    item: &QueueItem,
    enforce: bool,
    report: &mut ForceImportReport,
) {
    if enforce {
        tracing::info!(
            instance = %instance.name,
            queue_id = item.id,
            action = "delete",
            "force import deleting queue item"
        );
        match client.delete_queue_item(item.id, true, false).await {
            Ok(()) => {
                report.deleted += 1;
                tracing::info!(
                    instance = %instance.name,
                    queue_id = item.id,
                    action = "deleted",
                    "force import deleted queue item"
                );
            }
            Err(error) => {
                report.failures += 1;
                tracing::warn!(
                    instance = %instance.name,
                    queue_id = item.id,
                    action = "delete",
                    error = %error,
                    "force import queue delete failed"
                );
            }
        }
    } else {
        report.planned += 1;
        tracing::info!(
            instance = %instance.name,
            queue_id = item.id,
            action = "delete_planned",
            "force import dry-run planned queue delete"
        );
    }
}

pub fn is_stuck(item: &QueueItem) -> bool {
    let tracked_stuck = item.tracked_download_state.as_deref().is_some_and(|state| {
        matches!(
            state.trim().to_ascii_lowercase().as_str(),
            "warning" | "error" | "importpending" | "importblocked"
        )
    });
    let completed = item
        .status
        .as_deref()
        .is_some_and(|status| status.trim().eq_ignore_ascii_case("completed"));
    tracked_stuck || completed
}

pub fn is_no_files_error(item: &QueueItem) -> bool {
    item.status_messages.iter().any(|status_message| {
        status_message.messages.iter().any(|message| {
            let lower = message.to_lowercase();
            lower.contains("no files") || lower.contains("eligible for import")
        })
    })
}

pub fn scan_paths(folder_path: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut push = |path: &str| {
        if !path.is_empty() && path != "/" && !paths.iter().any(|existing| existing == path) {
            paths.push(path.to_string());
        }
    };
    push(folder_path);
    if let Some(parent) = Path::new(folder_path)
        .parent()
        .and_then(|path| path.to_str())
    {
        push(parent);
    }
    paths
}

pub fn candidate_matches(
    candidate: &ManualImportCandidate,
    folder_path: &str,
    download_client_id: Option<&str>,
) -> bool {
    let path_match = !folder_path.is_empty() && candidate.path.contains(folder_path);
    let download_match = match (candidate.download_id.as_deref(), download_client_id) {
        (Some(candidate_id), Some(queue_id)) => {
            !candidate_id.is_empty() && !queue_id.is_empty() && candidate_id == queue_id
        }
        _ => false,
    };
    path_match || download_match
}

pub fn candidate_to_file(
    candidate: &ManualImportCandidate,
    kind: InstanceKind,
    queue_series_id: Option<i64>,
    queue_movie_id: Option<i64>,
    queue_episode_ids: &[i64],
    queue_download_id: Option<&str>,
) -> Option<ManualImportFile> {
    if candidate.path.is_empty() {
        return None;
    }

    let download_id = candidate
        .download_id
        .clone()
        .filter(|id| !id.is_empty())
        .or_else(|| {
            queue_download_id
                .filter(|id| !id.is_empty())
                .map(str::to_string)
        });

    match kind {
        InstanceKind::Sonarr => {
            let series_id = candidate
                .series_id
                .or_else(|| candidate.series.as_ref().and_then(|series| series.id))
                .or(queue_series_id)?;
            let mut episode_ids = Vec::new();
            for episode in &candidate.episodes {
                if let Some(id) = episode.id {
                    if !episode_ids.contains(&id) {
                        episode_ids.push(id);
                    }
                }
            }
            for id in &candidate.episode_ids {
                if !episode_ids.contains(id) {
                    episode_ids.push(*id);
                }
            }
            if episode_ids.is_empty() {
                for id in queue_episode_ids {
                    if !episode_ids.contains(id) {
                        episode_ids.push(*id);
                    }
                }
            }
            if episode_ids.is_empty() {
                return None;
            }
            Some(ManualImportFile {
                path: candidate.path.clone(),
                folder_path: candidate.folder_path.clone(),
                import_mode: "move".to_string(),
                series_id: Some(series_id),
                episode_ids: Some(episode_ids),
                movie_id: None,
                quality: candidate.quality.clone(),
                languages: candidate.languages.clone(),
                release_group: candidate.release_group.clone(),
                download_id,
            })
        }
        InstanceKind::Radarr => {
            let movie_id = candidate
                .movie_id
                .or_else(|| candidate.movie.as_ref().and_then(|movie| movie.id))
                .or(queue_movie_id)?;
            Some(ManualImportFile {
                path: candidate.path.clone(),
                folder_path: candidate.folder_path.clone(),
                import_mode: "move".to_string(),
                series_id: None,
                episode_ids: None,
                movie_id: Some(movie_id),
                quality: candidate.quality.clone(),
                languages: candidate.languages.clone(),
                release_group: candidate.release_group.clone(),
                download_id,
            })
        }
    }
}
