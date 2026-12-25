//! Per-instance *arr health state machine, backoff, and health-wrapped client (§14).

use crate::arr::{
    ApiVersionInfo, ArrClient, ArrError, ArrLanguage, CommandStatus, CustomFormat, DeleteOutcome,
    Episode, EpisodeFile, HistoryPage, HistoryQuery, ManualImportCandidate, ManualImportFile,
    Movie, MovieFile, QualityProfile, QueueItem, ReleasePush, SearchCommand, Series, SystemStatus,
};
use crate::config::{InstanceConfig, InstanceKind};
use async_trait::async_trait;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

const UNHEALTHY_THRESHOLD: u32 = 3;
const BACKOFF_SECS: [i64; 3] = [60, 120, 300];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceHealthState {
    Healthy,
    UnhealthyDegraded,
    Unhealthy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthSnapshot {
    pub state: InstanceHealthState,
    pub consecutive_failures: u32,
    pub last_error_kind: Option<String>,
    pub next_poll_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthNotifyKind {
    InstanceUnhealthy,
    InstanceRecovered,
}

impl HealthNotifyKind {
    pub fn as_str(self) -> &'static str {
        match self {
            HealthNotifyKind::InstanceUnhealthy => "instance_unhealthy",
            HealthNotifyKind::InstanceRecovered => "instance_recovered",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthNotifyEvent {
    pub kind: HealthNotifyKind,
    pub instance: String,
    pub consecutive_failures: u32,
    pub last_error_kind: Option<String>,
}

#[derive(Debug)]
struct TrackerState {
    state: InstanceHealthState,
    consecutive_failures: u32,
    last_error_kind: Option<String>,
    next_poll_at_ms: i64,
    unhealthy_notified: bool,
    backoff_index: usize,
}

impl Default for TrackerState {
    fn default() -> Self {
        TrackerState {
            state: InstanceHealthState::Healthy,
            consecutive_failures: 0,
            last_error_kind: None,
            next_poll_at_ms: 0,
            unhealthy_notified: false,
            backoff_index: 0,
        }
    }
}

impl TrackerState {
    fn snapshot(&self) -> HealthSnapshot {
        HealthSnapshot {
            state: self.state,
            consecutive_failures: self.consecutive_failures,
            last_error_kind: self.last_error_kind.clone(),
            next_poll_at_ms: self.next_poll_at_ms,
        }
    }

    fn event(&self, kind: HealthNotifyKind, instance: &str) -> HealthNotifyEvent {
        HealthNotifyEvent {
            kind,
            instance: instance.to_string(),
            consecutive_failures: self.consecutive_failures,
            last_error_kind: self.last_error_kind.clone(),
        }
    }

    fn record_boot(&mut self, ok: bool, error_kind: Option<String>) {
        if ok {
            *self = TrackerState::default();
        } else {
            self.state = InstanceHealthState::UnhealthyDegraded;
            self.consecutive_failures = 1;
            self.last_error_kind = error_kind;
            self.next_poll_at_ms = 0;
            self.unhealthy_notified = false;
            self.backoff_index = 0;
        }
    }

    fn record_success(&mut self) -> Option<HealthNotifyKind> {
        let recovered = self.unhealthy_notified;
        *self = TrackerState::default();
        recovered.then_some(HealthNotifyKind::InstanceRecovered)
    }

    fn record_failure(&mut self, error_kind: String, now_ms: i64) -> Option<HealthNotifyKind> {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.last_error_kind = Some(error_kind);
        if self.consecutive_failures >= UNHEALTHY_THRESHOLD {
            let was_unhealthy = self.state == InstanceHealthState::Unhealthy;
            self.state = InstanceHealthState::Unhealthy;
            if was_unhealthy {
                self.backoff_index = (self.backoff_index + 1).min(BACKOFF_SECS.len() - 1);
            } else {
                self.backoff_index = 0;
            }
            let backoff_ms = BACKOFF_SECS[self.backoff_index].saturating_mul(1000);
            self.next_poll_at_ms = now_ms.saturating_add(backoff_ms);
            if !self.unhealthy_notified {
                self.unhealthy_notified = true;
                return Some(HealthNotifyKind::InstanceUnhealthy);
            }
        } else {
            self.state = InstanceHealthState::UnhealthyDegraded;
        }
        None
    }
}

/// Shared per-instance health state with interior mutability. All edge
/// transitions are pushed into the owning [`HealthRegistry`] event queue so
/// that direct tracker calls (including [`HealthyArrClient`] outcomes) and
/// registry calls share one event path.
#[derive(Debug)]
pub struct HealthTracker {
    instance: String,
    state: Mutex<TrackerState>,
    registry: Weak<Mutex<RegistryInner>>,
}

impl HealthTracker {
    fn new(instance: &str, registry: &Arc<Mutex<RegistryInner>>) -> Self {
        HealthTracker {
            instance: instance.to_string(),
            state: Mutex::new(TrackerState::default()),
            registry: Arc::downgrade(registry),
        }
    }

    /// Pushes an edge-transition event into `RegistryInner.events` under the
    /// same lock as [`HealthRegistry::drain_health_events`].
    fn queue(&self, event: Option<HealthNotifyEvent>) -> Option<HealthNotifyEvent> {
        if let Some(event) = event {
            if let Some(inner) = self.registry.upgrade() {
                inner.lock().unwrap().events.push(event.clone());
            }
            Some(event)
        } else {
            None
        }
    }

    pub fn snapshot(&self) -> HealthSnapshot {
        self.state.lock().unwrap().snapshot()
    }

    /// Exact semantics: `now_ms >= next_poll_at_ms` (always true when no
    /// backoff is active, i.e. `next_poll_at_ms == 0`).
    pub fn is_backoff_due(&self, now_ms: i64) -> bool {
        let next = self.state.lock().unwrap().next_poll_at_ms;
        now_ms >= next
    }

    pub fn record_boot(&self, ok: bool, error_kind: Option<String>) -> Option<HealthNotifyEvent> {
        let mut state = self.state.lock().unwrap();
        state.record_boot(ok, error_kind);
        None
    }

    pub fn record_success(&self) -> Option<HealthNotifyEvent> {
        let mut state = self.state.lock().unwrap();
        let event = state
            .record_success()
            .map(|kind| state.event(kind, &self.instance));
        drop(state);
        self.queue(event)
    }

    pub fn record_failure(&self, error_kind: String, now_ms: i64) -> Option<HealthNotifyEvent> {
        let mut state = self.state.lock().unwrap();
        let event = state
            .record_failure(error_kind, now_ms)
            .map(|kind| state.event(kind, &self.instance));
        drop(state);
        self.queue(event)
    }
}

#[derive(Debug, Default)]
struct RegistryInner {
    trackers: HashMap<String, Arc<HealthTracker>>,
    events: Vec<HealthNotifyEvent>,
}

/// Registry of one [`HealthTracker`] per configured instance plus the queue
/// of edge-transition events drained at boot and after each poller sweep.
#[derive(Debug, Default)]
pub struct HealthRegistry {
    inner: Arc<Mutex<RegistryInner>>,
}

impl HealthRegistry {
    pub fn new(instances: &[InstanceConfig]) -> Self {
        let inner = Arc::new(Mutex::new(RegistryInner {
            trackers: HashMap::with_capacity(instances.len()),
            events: Vec::new(),
        }));
        {
            let mut guard = inner.lock().unwrap();
            for instance in instances {
                guard.trackers.insert(
                    instance.name.clone(),
                    Arc::new(HealthTracker::new(&instance.name, &inner)),
                );
            }
        }
        HealthRegistry { inner }
    }

    pub fn register(&self, instance: &str) -> Arc<HealthTracker> {
        let mut inner = self.inner.lock().unwrap();
        let registry = Arc::clone(&self.inner);
        inner
            .trackers
            .entry(instance.to_string())
            .or_insert_with(|| Arc::new(HealthTracker::new(instance, &registry)))
            .clone()
    }

    pub fn unregister(&self, instance: &str) {
        let mut inner = self.inner.lock().unwrap();
        inner.trackers.remove(instance);
        inner.events.retain(|event| event.instance != instance);
    }

    pub fn tracker(&self, instance: &str) -> Option<Arc<HealthTracker>> {
        self.inner.lock().unwrap().trackers.get(instance).cloned()
    }

    pub fn is_backoff_due(&self, instance: &str, now_ms: i64) -> bool {
        self.tracker(instance)
            .map(|tracker| tracker.is_backoff_due(now_ms))
            .unwrap_or(true)
    }

    pub fn record_boot(
        &self,
        instance: &str,
        ok: bool,
        error_kind: Option<String>,
    ) -> Option<HealthNotifyEvent> {
        self.register(instance).record_boot(ok, error_kind)
    }

    pub fn record_success(&self, instance: &str) -> Option<HealthNotifyEvent> {
        self.register(instance).record_success()
    }

    pub fn record_failure(
        &self,
        instance: &str,
        error_kind: String,
        now_ms: i64,
    ) -> Option<HealthNotifyEvent> {
        self.register(instance).record_failure(error_kind, now_ms)
    }

    pub fn snapshot(&self, instance: &str) -> Option<HealthSnapshot> {
        self.tracker(instance).map(|tracker| tracker.snapshot())
    }

    pub fn drain_health_events(&self) -> Vec<HealthNotifyEvent> {
        std::mem::take(&mut self.inner.lock().unwrap().events)
    }

    /// Drops queued health events for one instance without touching events
    /// queued for other instances.
    pub fn discard_events_for(&self, instance: &str) {
        self.inner
            .lock()
            .unwrap()
            .events
            .retain(|event| event.instance != instance);
    }
}

/// Delegating [`ArrClient`] that records every call outcome into the shared
/// per-instance [`HealthTracker`] (and hence the registry event queue).
pub struct HealthyArrClient {
    pub inner: Arc<dyn ArrClient>,
    pub tracker: Arc<HealthTracker>,
}

impl HealthyArrClient {
    fn record<T>(&self, result: &Result<T, ArrError>) {
        match result {
            Ok(_) => {
                self.tracker.record_success();
            }
            Err(error) => {
                let now_ms = Utc::now().timestamp_millis();
                self.tracker
                    .record_failure(error.kind().health_kind().to_string(), now_ms);
            }
        }
    }
}

#[async_trait]
impl ArrClient for HealthyArrClient {
    async fn api_version(&self) -> Result<ApiVersionInfo, ArrError> {
        let result = self.inner.api_version().await;
        self.record(&result);
        result
    }

    async fn status(&self) -> Result<SystemStatus, ArrError> {
        let result = self.inner.status().await;
        self.record(&result);
        result
    }

    async fn languages(&self) -> Result<Vec<ArrLanguage>, ArrError> {
        let result = self.inner.languages().await;
        self.record(&result);
        result
    }

    async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, ArrError> {
        let result = self.inner.quality_profiles().await;
        self.record(&result);
        result
    }

    async fn custom_formats(&self) -> Result<Vec<CustomFormat>, ArrError> {
        let result = self.inner.custom_formats().await;
        self.record(&result);
        result
    }

    async fn series(&self, id: i64) -> Result<Series, ArrError> {
        let result = self.inner.series(id).await;
        self.record(&result);
        result
    }

    async fn movie(&self, id: i64) -> Result<Movie, ArrError> {
        let result = self.inner.movie(id).await;
        self.record(&result);
        result
    }

    async fn episode(&self, id: i64) -> Result<Episode, ArrError> {
        let result = self.inner.episode(id).await;
        self.record(&result);
        result
    }

    async fn episodes_for_series(&self, series_id: i64) -> Result<Vec<Episode>, ArrError> {
        let result = self.inner.episodes_for_series(series_id).await;
        self.record(&result);
        result
    }

    async fn episode_file(&self, id: i64) -> Result<EpisodeFile, ArrError> {
        let result = self.inner.episode_file(id).await;
        self.record(&result);
        result
    }

    async fn movie_file(&self, id: i64) -> Result<MovieFile, ArrError> {
        let result = self.inner.movie_file(id).await;
        self.record(&result);
        result
    }

    async fn all_series(&self) -> Result<Vec<Series>, ArrError> {
        let result = self.inner.all_series().await;
        self.record(&result);
        result
    }

    async fn all_movies(&self) -> Result<Vec<Movie>, ArrError> {
        let result = self.inner.all_movies().await;
        self.record(&result);
        result
    }

    async fn episode_files(&self, series_id: i64) -> Result<Vec<EpisodeFile>, ArrError> {
        let result = self.inner.episode_files(series_id).await;
        self.record(&result);
        result
    }

    async fn movie_files(&self, movie_id: i64) -> Result<Vec<MovieFile>, ArrError> {
        let result = self.inner.movie_files(movie_id).await;
        self.record(&result);
        result
    }

    async fn history(&self, query: &HistoryQuery) -> Result<HistoryPage, ArrError> {
        let result = self.inner.history(query).await;
        self.record(&result);
        result
    }

    async fn queue(&self) -> Result<Vec<QueueItem>, ArrError> {
        let result = self.inner.queue().await;
        self.record(&result);
        result
    }

    async fn mark_failed(&self, history_id: i64) -> Result<(), ArrError> {
        let result = self.inner.mark_failed(history_id).await;
        self.record(&result);
        result
    }

    async fn delete_file(
        &self,
        kind: InstanceKind,
        file_id: i64,
    ) -> Result<DeleteOutcome, ArrError> {
        let result = self.inner.delete_file(kind, file_id).await;
        self.record(&result);
        result
    }

    async fn search_episodes(&self, episode_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        let result = self.inner.search_episodes(episode_ids).await;
        self.record(&result);
        result
    }

    async fn search_movies(&self, movie_ids: &[i64]) -> Result<SearchCommand, ArrError> {
        let result = self.inner.search_movies(movie_ids).await;
        self.record(&result);
        result
    }

    async fn command_status(&self, command_id: i64) -> Result<CommandStatus, ArrError> {
        let result = self.inner.command_status(command_id).await;
        self.record(&result);
        result
    }

    async fn release_push(&self, push: &ReleasePush) -> Result<(), ArrError> {
        let result = self.inner.release_push(push).await;
        self.record(&result);
        result
    }

    async fn delete_queue_item(
        &self,
        queue_id: i64,
        remove_from_client: bool,
        blocklist: bool,
    ) -> Result<(), ArrError> {
        let result = self
            .inner
            .delete_queue_item(queue_id, remove_from_client, blocklist)
            .await;
        self.record(&result);
        result
    }

    async fn scan_downloaded(
        &self,
        kind: InstanceKind,
        path: &str,
        download_client_id: Option<&str>,
        import_mode: &str,
    ) -> Result<(), ArrError> {
        let result = self
            .inner
            .scan_downloaded(kind, path, download_client_id, import_mode)
            .await;
        self.record(&result);
        result
    }

    async fn manual_import_candidates(
        &self,
        folder: &str,
    ) -> Result<Vec<ManualImportCandidate>, ArrError> {
        let result = self.inner.manual_import_candidates(folder).await;
        self.record(&result);
        result
    }

    async fn manual_import(&self, files: &[ManualImportFile]) -> Result<(), ArrError> {
        let result = self.inner.manual_import(files).await;
        self.record(&result);
        result
    }
}
