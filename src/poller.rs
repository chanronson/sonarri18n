//! Poller: history sweep, cursor, reconciliation, and due work (§13.1).

use crate::arr::{
    ArrClient, ArrError, ArrErrorKind, EpisodeFile, HistoryQuery, HistoryRecord, MovieFile,
};
use crate::config::{Config, EngineMode, InstanceConfig, InstanceKind};
use crate::engine::{format_episode_label, DownloadPayload, Engine, ProcessResult};
use crate::force_import::ForceImporter;
use crate::health::{HealthNotifyKind, HealthRegistry};
use crate::notify::{NotifyError, NotifyService};
use crate::store::{make_item_key, FileIdentity, ItemRow, ItemState, Store, StoreError};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub type ProcessResultQueue = Arc<tokio::sync::Mutex<Vec<ProcessResult>>>;

#[derive(Debug, Error)]
pub enum PollerError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Engine(#[from] crate::engine::EngineError),
    #[error(transparent)]
    Notify(#[from] NotifyError),
    #[error(transparent)]
    Arr(#[from] ArrError),
    #[error("poller invalid value: {0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepReport {
    pub ingested: usize,
    pub reconciled: usize,
    pub processed: usize,
    /// Instances whose sweep failed this round; their cursors did not
    /// advance and no items were ingested from them by the failed call.
    pub failed_instances: Vec<String>,
    /// `"<instance>: <error>"` strings parallel to `failed_instances`.
    pub errors: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct Cursor {
    date: String,
    id: i64,
}

#[derive(Default)]
struct OneOutcome {
    ingested: bool,
    processed: bool,
    failed: bool,
}

#[derive(Clone)]
struct FileInfo {
    id: i64,
    path: String,
    size: Option<i64>,
    mtime: Option<i64>,
}

impl From<&EpisodeFile> for FileInfo {
    fn from(file: &EpisodeFile) -> Self {
        FileInfo {
            id: file.id,
            path: file.path.clone(),
            size: file.size,
            mtime: file.mtime,
        }
    }
}

impl From<&MovieFile> for FileInfo {
    fn from(file: &MovieFile) -> Self {
        FileInfo {
            id: file.id,
            path: file.path.clone(),
            size: file.size,
            mtime: file.mtime,
        }
    }
}

pub struct Poller {
    store: Arc<Store>,
    engine: Arc<Engine>,
    config: Arc<Config>,
    health: Arc<HealthRegistry>,
    notify: Arc<NotifyService>,
    force_import: ForceImporter,
    queue: ProcessResultQueue,
    trigger: Arc<Notify>,
}

impl Poller {
    pub fn new(
        store: Arc<Store>,
        engine: Arc<Engine>,
        config: Arc<Config>,
        _arr_clients: HashMap<String, Arc<dyn ArrClient>>,
        health: Arc<HealthRegistry>,
        notify: Arc<NotifyService>,
    ) -> Self {
        Poller {
            store,
            engine,
            config,
            health,
            notify,
            force_import: ForceImporter::new(),
            queue: Arc::new(tokio::sync::Mutex::new(Vec::new())),
            trigger: Arc::new(Notify::new()),
        }
    }

    pub fn process_result_queue(&self) -> ProcessResultQueue {
        self.queue.clone()
    }

    pub fn effective_config(&self) -> Config {
        let live = self.engine.live_state();
        let guard = live.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.effective_config(&self.config)
    }

    /// Shared handle used by `POST /api/poll/now` to wake the poller loop.
    pub fn trigger_handle(&self) -> Arc<Notify> {
        self.trigger.clone()
    }

    async fn enqueue(&self, result: ProcessResult) {
        self.queue.lock().await.push(result);
    }

    /// One full sweep: force import, history ingest (oldest-first, cursor
    /// last), per-item reconciliation, then due-work processing, per instance.
    /// Per-instance failures (including the history pagination cap) are
    /// isolated: they are logged, listed in the report, and never abort
    /// the sweep for the remaining instances.
    pub async fn sweep_once(&self, now_ms: i64) -> Result<SweepReport, PollerError> {
        let mut report = SweepReport::default();
        let mut any_swept = false;
        let effective = self.effective_config();
        let manager = self.engine.instance_manager();
        for instance in manager.configs() {
            if !self.health.is_backoff_due(&instance.name, now_ms) {
                tracing::debug!(instance = %instance.name, "poll sweep skipped: health backoff not due");
                continue;
            }
            let Some(client) = manager.client(&instance.name) else {
                continue;
            };
            any_swept = true;
            // Silent degraded recovery: when the cache is incomplete but
            // health is Healthy (no notified recovery may ever fire),
            // retry the refresh at sweep start. No-op when complete.
            if !self.engine.cache_complete(&instance.name)
                && self
                    .health
                    .snapshot(&instance.name)
                    .is_some_and(|snapshot| {
                        snapshot.state == crate::health::InstanceHealthState::Healthy
                    })
            {
                self.engine
                    .refresh_instance_cache_at(&instance.name, now_ms)
                    .await;
            }
            if effective.force_import.enabled {
                let enforce = self.engine.effective_mode() == EngineMode::Enforce
                    || effective.force_import.enforce;
                if let Err(error) = self
                    .force_import
                    .process_instance(&instance, &client, enforce)
                    .await
                {
                    tracing::warn!(
                        instance = %instance.name,
                        error = %error,
                        "force import failed for instance; continuing"
                    );
                }
            }
            // Staged phases: counts from a completed phase are merged into
            // the report immediately, so a later-phase failure retains the
            // instance's ingest counts while still recording the error.
            let record_failure = |report: &mut SweepReport, error: &PollerError| {
                tracing::warn!(instance = %instance.name, error = %error, "poll sweep failed for instance; continuing");
                report.errors.push(format!("{}: {error}", instance.name));
                report.failed_instances.push(instance.name.clone());
            };
            match self.ingest_instance(&instance, &client, now_ms).await {
                Ok((ingested, processed_ingest)) => {
                    report.ingested += ingested;
                    report.processed += processed_ingest;
                }
                Err(error) => {
                    record_failure(&mut report, &error);
                    continue;
                }
            }
            match self.reconcile_instance(&instance, &client, now_ms).await {
                Ok(reconciled) => report.reconciled += reconciled,
                Err(error) => {
                    record_failure(&mut report, &error);
                    continue;
                }
            }
            match self.process_due(&instance.name, now_ms).await {
                Ok(processed_due) => report.processed += processed_due,
                Err(error) => {
                    record_failure(&mut report, &error);
                    continue;
                }
            }
        }
        if any_swept {
            self.flush_health().await;
        }
        Ok(report)
    }

    /// Pops every queued `ProcessResult` and dispatches each trigger once.
    pub async fn drain_notifications(&self) -> Result<(), PollerError> {
        let queued = std::mem::take(&mut *self.queue.lock().await);
        let mut first_error: Option<NotifyError> = None;
        for result in queued {
            for trigger in &result.notifications {
                if let Err(err) = self.notify.dispatch(trigger).await {
                    tracing::warn!(item = %trigger.item_key, error = %err, "notify dispatch failed");
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        match first_error {
            Some(err) => Err(PollerError::Notify(err)),
            None => Ok(()),
        }
    }

    async fn flush_health(&self) {
        for event in self.health.drain_health_events() {
            if event.kind == HealthNotifyKind::InstanceRecovered
                && !self.engine.refresh_instance_cache(&event.instance).await
            {
                tracing::warn!(instance = %event.instance, "cache refresh after recovery incomplete");
            }
            if let Err(err) = self.notify.dispatch_health(&event).await {
                tracing::warn!(instance = %event.instance, error = %err, "health notify failed");
            }
        }
    }

    /// Periodic sweep loop until `shutdown` is cancelled. When polling is
    /// disabled, only explicit triggers run a sweep+drain+flush cycle.
    /// Polling settings are recomputed after each trigger or sleep.
    pub async fn run(self, shutdown: CancellationToken) {
        let mut sweep_now = self.effective_config().polling.enabled;
        loop {
            if shutdown.is_cancelled() {
                return;
            }
            if sweep_now {
                let now_ms = Utc::now().timestamp_millis();
                if let Err(err) = self.sweep_once(now_ms).await {
                    tracing::warn!(error = %err, "poll sweep failed");
                }
                if let Err(err) = self.drain_notifications().await {
                    tracing::warn!(error = %err, "notification drain failed");
                }
                self.flush_health().await;
            }
            let polling = self.effective_config().polling;
            let triggered = if polling.enabled {
                let interval = Duration::from_secs(polling.interval_secs.max(1));
                tokio::select! {
                    _ = shutdown.cancelled() => return,
                    _ = self.trigger.notified() => true,
                    _ = tokio::time::sleep(interval) => false,
                }
            } else {
                tokio::select! {
                    _ = shutdown.cancelled() => return,
                    _ = self.trigger.notified() => true,
                }
            };
            sweep_now = triggered || self.effective_config().polling.enabled;
        }
    }

    async fn ingest_instance(
        &self,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        now_ms: i64,
    ) -> Result<(usize, usize), PollerError> {
        let cursor_key = format!("last_poll_cursor.{}", instance.name);
        let cursor: Option<Cursor> = match self.store.get_meta(&cursor_key).await? {
            Some(raw) => serde_json::from_str(&raw).ok(),
            None => None,
        };
        let initial = cursor.is_none();
        let lookback_hours = self.effective_config().polling.initial_lookback_hours;
        let since = match &cursor {
            Some(cursor) => cursor.date.clone(),
            None => {
                let lookback_ms = (lookback_hours as i64).saturating_mul(3_600_000);
                iso_from_ms(now_ms.saturating_sub(lookback_ms))
            }
        };

        // Paginate until a short/empty page or totalRecords is reached.
        // A page-ignoring server always returns a full page; cap pages
        // and fail with a typed error without advancing the cursor.
        const PAGE_SIZE: u32 = 100;
        const MAX_PAGES: u32 = 1000;
        let at_or_before_cutoff = |record: &HistoryRecord| match &cursor {
            Some(cursor) => {
                record.date.as_str() < cursor.date.as_str()
                    || (record.date.as_str() == cursor.date.as_str() && record.id <= cursor.id)
            }
            None => record.date.as_str() < since.as_str(),
        };
        let mut records: Vec<HistoryRecord> = Vec::new();
        let mut cumulative: usize = 0;
        let mut page: u32 = 1;
        loop {
            let query = HistoryQuery {
                since: Some(since.clone()),
                page,
                page_size: PAGE_SIZE,
                download_id: None,
            };
            match client.history(&query).await {
                Ok(found) => {
                    let count = found.records.len();
                    cumulative += count;
                    let total = found.total_records as usize;
                    let crossed_cutoff = found.records.last().is_some_and(at_or_before_cutoff);
                    records.extend(found.records);
                    if count < PAGE_SIZE as usize || crossed_cutoff {
                        break;
                    }
                    if total > 0 && total != u32::MAX as usize && cumulative >= total {
                        break;
                    }
                    if page >= MAX_PAGES {
                        return Err(PollerError::Invalid(format!(
                            "history pagination exceeded {MAX_PAGES} pages for instance {}",
                            instance.name
                        )));
                    }
                    page = page.saturating_add(1);
                }
                Err(err) => {
                    tracing::warn!(instance = %instance.name, error = %err, "history fetch failed; cursor not advanced");
                    return Ok((0, 0));
                }
            }
        }

        records.sort_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)));
        let batch: Vec<HistoryRecord> = match &cursor {
            Some(cursor) => records
                .into_iter()
                .filter(|r| {
                    r.date.as_str() > cursor.date.as_str()
                        || (r.date.as_str() == cursor.date.as_str() && r.id > cursor.id)
                })
                .collect(),
            None => records
                .into_iter()
                .filter(|r| r.date.as_str() >= since.as_str())
                .collect(),
        };

        let mut ingested = 0usize;
        let mut processed = 0usize;
        let mut failed = false;
        for record in &batch {
            if !record.event_type.eq_ignore_ascii_case("download") {
                continue;
            }
            let outcome = self.ingest_record(instance, client, record, now_ms).await?;
            if outcome.failed {
                failed = true;
            }
            if outcome.ingested {
                ingested += 1;
            }
            if outcome.processed {
                processed += 1;
            }
        }

        // Advance the cursor only after the whole batch is ingested.
        if !failed {
            if let Some(last) = batch.last() {
                let value = serde_json::json!({"date": last.date, "id": last.id}).to_string();
                self.store.set_meta(&cursor_key, &value, now_ms).await?;
            }
            if initial {
                self.store
                    .set_meta("first_run_done", "true", now_ms)
                    .await?;
            }
        }
        Ok((ingested, processed))
    }

    async fn ingest_record(
        &self,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        record: &HistoryRecord,
        now_ms: i64,
    ) -> Result<OneOutcome, PollerError> {
        match instance.kind {
            InstanceKind::Sonarr => self.ingest_sonarr(instance, client, record, now_ms).await,
            InstanceKind::Radarr => self.ingest_radarr(instance, client, record, now_ms).await,
        }
    }

    async fn ingest_sonarr(
        &self,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        record: &HistoryRecord,
        now_ms: i64,
    ) -> Result<OneOutcome, PollerError> {
        let Some(media_id) = record.series_id else {
            return Ok(OneOutcome::default());
        };
        let mut annotation_failed = false;
        let mut fetched: Option<EpisodeFile> = None;
        let mut fetch_not_found = false;
        let episode_ids: Vec<i64> = if let Some(file_id) = record.episode_file_id {
            match client.episode_file(file_id).await {
                Ok(file) => {
                    let ids: Vec<i64> = file.episodes.iter().map(|ep| ep.id).collect();
                    fetched = Some(file);
                    if ids.is_empty() {
                        annotation_failed = true;
                        record.episode_id.map(|id| vec![id]).unwrap_or_default()
                    } else {
                        ids
                    }
                }
                Err(err) if err.kind() == ArrErrorKind::NotFound => {
                    annotation_failed = true;
                    fetch_not_found = true;
                    record.episode_id.map(|id| vec![id]).unwrap_or_default()
                }
                Err(err) => {
                    tracing::warn!(instance = %instance.name, error = %err, "episodefile lookup failed");
                    return Ok(OneOutcome {
                        failed: true,
                        ..Default::default()
                    });
                }
            }
        } else if let Some(episode_id) = record.episode_id {
            annotation_failed = true;
            vec![episode_id]
        } else {
            return Ok(OneOutcome::default());
        };

        let item_key = make_item_key(&instance.name, InstanceKind::Sonarr, media_id, &episode_ids);
        if fetch_not_found && self.try_mark_done_gone(&item_key, now_ms).await? {
            return Ok(OneOutcome {
                ingested: true,
                ..Default::default()
            });
        }

        // Episode label: episodefile episodes[] numbers, else GET /episode/{id}.
        let mut pairs: Vec<(i64, i64)> = Vec::new();
        for episode_id in &episode_ids {
            let from_file = fetched.as_ref().and_then(|file| {
                file.episodes
                    .iter()
                    .find(|ep| ep.id == *episode_id)
                    .and_then(|ep| match (ep.season_number, ep.episode_number) {
                        (Some(s), Some(n)) => Some((s as i64, n as i64)),
                        _ => None,
                    })
            });
            match from_file {
                Some(pair) => pairs.push(pair),
                None => {
                    if let Ok(episode) = client.episode(*episode_id).await {
                        if let (Some(s), Some(n)) = (episode.season_number, episode.episode_number)
                        {
                            pairs.push((s as i64, n as i64));
                        }
                    }
                }
            }
        }
        let episode_label = format_episode_label(&pairs);

        let (title, quality_profile_id, original_language) = match client.series(media_id).await {
            Ok(series) => (
                if series.title.is_empty() {
                    record.source_title.clone()
                } else {
                    series.title
                },
                series.quality_profile_id,
                series.original_language,
            ),
            Err(_) => (record.source_title.clone(), None, None),
        };

        let payload = DownloadPayload {
            kind: InstanceKind::Sonarr,
            instance: instance.name.clone(),
            item_key: item_key.clone(),
            media_id,
            title,
            episode_label,
            episode_ids,
            download_id: record.download_id.clone(),
            file_id: record.episode_file_id,
            path: fetched
                .as_ref()
                .map(|f| f.path.clone())
                .filter(|p| !p.is_empty()),
            size: fetched.as_ref().and_then(|f| f.size),
            mtime: fetched.as_ref().and_then(|f| f.mtime),
            languages: fetched
                .as_ref()
                .map(|f| f.languages.clone())
                .unwrap_or_default(),
            media_info: fetched.as_ref().and_then(|f| f.media_info.clone()),
            quality_profile_id,
            original_language,
        };
        let result = self.engine.accept_download(&payload, now_ms).await?;
        self.enqueue(result).await;
        self.fix_annotation(&item_key, record.id, annotation_failed, now_ms)
            .await?;
        Ok(OneOutcome {
            ingested: true,
            processed: true,
            ..Default::default()
        })
    }

    async fn ingest_radarr(
        &self,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        record: &HistoryRecord,
        now_ms: i64,
    ) -> Result<OneOutcome, PollerError> {
        let Some(media_id) = record.movie_id else {
            return Ok(OneOutcome::default());
        };
        let mut fetched: Option<MovieFile> = None;
        let mut fetch_not_found = false;
        if let Some(file_id) = record.movie_file_id {
            match client.movie_file(file_id).await {
                Ok(file) => fetched = Some(file),
                Err(err) if err.kind() == ArrErrorKind::NotFound => fetch_not_found = true,
                Err(err) => {
                    tracing::warn!(instance = %instance.name, error = %err, "moviefile lookup failed");
                    return Ok(OneOutcome {
                        failed: true,
                        ..Default::default()
                    });
                }
            }
        }
        let item_key = make_item_key(&instance.name, InstanceKind::Radarr, media_id, &[]);
        if fetch_not_found && self.try_mark_done_gone(&item_key, now_ms).await? {
            return Ok(OneOutcome {
                ingested: true,
                ..Default::default()
            });
        }
        let (title, quality_profile_id, original_language) = match client.movie(media_id).await {
            Ok(movie) => (
                if movie.title.is_empty() {
                    record.source_title.clone()
                } else {
                    movie.title
                },
                movie.quality_profile_id,
                movie.original_language,
            ),
            Err(_) => (record.source_title.clone(), None, None),
        };
        let payload = DownloadPayload {
            kind: InstanceKind::Radarr,
            instance: instance.name.clone(),
            item_key: item_key.clone(),
            media_id,
            title,
            episode_label: None,
            episode_ids: Vec::new(),
            download_id: record.download_id.clone(),
            file_id: record.movie_file_id,
            path: fetched
                .as_ref()
                .map(|f| f.path.clone())
                .filter(|p| !p.is_empty()),
            size: fetched.as_ref().and_then(|f| f.size),
            mtime: fetched.as_ref().and_then(|f| f.mtime),
            languages: fetched
                .as_ref()
                .map(|f| f.languages.clone())
                .unwrap_or_default(),
            media_info: fetched.as_ref().and_then(|f| f.media_info.clone()),
            quality_profile_id,
            original_language,
        };
        let result = self.engine.accept_download(&payload, now_ms).await?;
        self.enqueue(result).await;
        self.fix_annotation(&item_key, record.id, false, now_ms)
            .await?;
        Ok(OneOutcome {
            ingested: true,
            processed: true,
            ..Default::default()
        })
    }

    async fn fix_annotation(
        &self,
        item_key: &str,
        history_id: i64,
        lookup_failed: bool,
        now_ms: i64,
    ) -> Result<(), PollerError> {
        let Some(mut row) = self.store.get_item(item_key).await? else {
            return Ok(());
        };
        let desired = lookup_failed.then_some("episodefile_lookup_failed".to_string());
        let mut changed = false;
        if row.annotation != desired {
            row.annotation = desired;
            changed = true;
        }
        if row.history_id != Some(history_id) {
            row.history_id = Some(history_id);
            changed = true;
        }
        if changed {
            self.store.save_item(&row, now_ms).await?;
        }
        Ok(())
    }

    async fn try_mark_done_gone(&self, item_key: &str, now_ms: i64) -> Result<bool, PollerError> {
        if !self.store.is_done_gone_eligible(item_key, now_ms).await? {
            return Ok(false);
        }
        let Some(mut row) = self.store.get_item(item_key).await? else {
            return Ok(false);
        };
        self.mark_done_gone(&mut row, now_ms).await?;
        Ok(true)
    }

    async fn mark_done_gone(&self, row: &mut ItemRow, now_ms: i64) -> Result<(), PollerError> {
        row.state = ItemState::DoneGone;
        row.next_action_at = None;
        row.current_step = None;
        row.recheck_next_step = None;
        row.lease_owner = None;
        row.lease_expires_at = None;
        tracing::debug!(instance = %row.instance, item = %row.item_key, "stored file gone; marked DoneGone");
        self.store.save_item(row, now_ms).await?;
        Ok(())
    }

    async fn fetch_file(
        &self,
        kind: InstanceKind,
        client: &Arc<dyn ArrClient>,
        file_id: i64,
    ) -> Result<FileInfo, ArrError> {
        match kind {
            InstanceKind::Sonarr => Ok(FileInfo::from(&client.episode_file(file_id).await?)),
            InstanceKind::Radarr => Ok(FileInfo::from(&client.movie_file(file_id).await?)),
        }
    }

    async fn reconcile_instance(
        &self,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        now_ms: i64,
    ) -> Result<usize, PollerError> {
        let keys = self.store.list_reconciliation_item_keys(now_ms).await?;
        let mut count = 0usize;
        for key in keys {
            let Some(row) = self.store.get_item(&key).await? else {
                continue;
            };
            if row.instance != instance.name || row.state == ItemState::DoneManual {
                continue;
            }
            // Leased rows are skipped: never reset, compared, or marked gone.
            if row.lease_owner.is_some()
                && row
                    .lease_expires_at
                    .is_some_and(|expires| expires >= now_ms)
            {
                continue;
            }
            if self.reconcile_one(&row, instance, client, now_ms).await? {
                count += 1;
            }
        }
        Ok(count)
    }

    async fn reconcile_one(
        &self,
        row: &ItemRow,
        instance: &InstanceConfig,
        client: &Arc<dyn ArrClient>,
        now_ms: i64,
    ) -> Result<bool, PollerError> {
        let Some(stored_id) = row.file_id else {
            return Ok(false);
        };
        // Stored-file lookup: 404 is the only classified outcome; every
        // other error kind is an error and never DoneGone or a reset.
        let stored: Option<FileInfo> = match self.fetch_file(instance.kind, client, stored_id).await
        {
            Ok(info) => Some(info),
            Err(err) if err.kind() == ArrErrorKind::NotFound => None,
            Err(err) => {
                tracing::warn!(instance = %instance.name, item = %row.item_key, error = %err, "stored file lookup failed");
                return Ok(false);
            }
        };

        // Current file for the item: Sonarr episode list, or the Radarr
        // movie payload's movieFile.id. Absent means no current file is
        // known, so the stored lookup decides (404 context below).
        let mut current_id: Option<i64> = None;
        if instance.kind == InstanceKind::Radarr {
            match client.movie(row.media_id).await {
                Ok(movie) => {
                    current_id = movie.movie_file_id.filter(|id| *id > 0);
                }
                Err(err) => {
                    tracing::warn!(instance = %instance.name, item = %row.item_key, error = %err, "current file lookup failed");
                }
            }
        }
        if instance.kind == InstanceKind::Sonarr {
            match client.episodes_for_series(row.media_id).await {
                Ok(episodes) => {
                    let wanted: Vec<i64> =
                        serde_json::from_str(&row.episode_ids_json).unwrap_or_default();
                    let mut matching: Vec<&crate::arr::Episode> = episodes
                        .iter()
                        .filter(|ep| wanted.contains(&ep.id) && ep.episode_file_id.unwrap_or(0) > 0)
                        .collect();
                    matching.sort_by_key(|ep| ep.id);
                    current_id = matching.first().and_then(|ep| ep.episode_file_id);
                }
                Err(err) => {
                    tracing::warn!(instance = %instance.name, item = %row.item_key, error = %err, "current file lookup failed");
                }
            }
        }

        // Replacement: current file id differs from the stored id.
        if let Some(cid) = current_id {
            if cid != stored_id {
                return match self.fetch_file(instance.kind, client, cid).await {
                    Ok(info) => {
                        let identity = self.identity_for(row, instance, &info).await;
                        self.store
                            .apply_new_file_identity(row.pk, &identity, now_ms)
                            .await?;
                        Ok(true)
                    }
                    Err(err) if err.kind() == ArrErrorKind::NotFound => {
                        self.apply_404_context(row, now_ms).await
                    }
                    Err(err) => {
                        tracing::warn!(instance = %instance.name, item = %row.item_key, error = %err, "replacement file lookup failed");
                        Ok(false)
                    }
                };
            }
        }

        let Some(info) = stored else {
            return self.apply_404_context(row, now_ms).await;
        };
        if row.file_fingerprint.is_none() {
            return Ok(false);
        }
        let identity = self.identity_for(row, instance, &info).await;
        if identity.file_fingerprint != row.file_fingerprint {
            self.store
                .apply_new_file_identity(row.pk, &identity, now_ms)
                .await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn apply_404_context(&self, row: &ItemRow, now_ms: i64) -> Result<bool, PollerError> {
        if !self
            .store
            .is_done_gone_eligible(&row.item_key, now_ms)
            .await?
        {
            // Expected absence: do not mark DoneGone and do not reset.
            return Ok(false);
        }
        let mut fresh = row.clone();
        self.mark_done_gone(&mut fresh, now_ms).await?;
        Ok(true)
    }

    async fn identity_for(
        &self,
        row: &ItemRow,
        instance: &InstanceConfig,
        info: &FileInfo,
    ) -> FileIdentity {
        let path = if info.path.is_empty() {
            None
        } else {
            Some(info.path.as_str())
        };
        self.engine
            .file_identity_from_arr(
                &instance.name,
                instance.kind,
                Some(info.id),
                path,
                info.size,
                info.mtime,
                row.download_id.clone(),
                row.history_id,
            )
            .await
    }

    async fn process_due(&self, instance_name: &str, now_ms: i64) -> Result<usize, PollerError> {
        let keys = self.store.list_due_item_keys(now_ms).await?;
        let mut count = 0usize;
        for key in keys {
            let Some(row) = self.store.get_item(&key).await? else {
                continue;
            };
            if row.instance != instance_name {
                continue;
            }
            let result = self.engine.process_item(&key, now_ms).await?;
            self.enqueue(result).await;
            count += 1;
        }
        Ok(count)
    }
}

fn iso_from_ms(ms: i64) -> String {
    match DateTime::<Utc>::from_timestamp_millis(ms) {
        Some(dt) => dt.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        None => String::new(),
    }
}
