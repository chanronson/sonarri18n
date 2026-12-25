//! Outbound generic webhook notifications with the exact §14 payload schema.
//!
//! [`NotifyService`] ONLY sends HTTP POSTs. All `notify_log` dedup rows are
//! written by `Store::save_item_and_notify` inside the engine transaction.

use crate::config::{Config, InstanceKind};
use crate::engine::NotifyTrigger;
use crate::health::HealthNotifyEvent;
use crate::live::LiveState;
use crate::redact::{redact, RedactSet};
use crate::store::{Store, StoreError};
use chrono::{SecondsFormat, Utc};
use serde::Serialize;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NotifyError {
    #[error("notify store error: {0}")]
    Store(#[from] StoreError),
    #[error("notify item not found: {0}")]
    ItemNotFound(String),
    #[error("notify HTTP error: {0}")]
    Http(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotifyItem {
    pub kind: InstanceKind,
    pub instance: String,
    pub item_key: String,
    pub title: String,
    pub episode_label: Option<String>,
    pub file_id: Option<i64>,
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotifyHealth {
    pub consecutive_failures: u32,
    pub last_error_kind: Option<String>,
}

/// Exact §14 payload: every key is always present, `null` when not applicable.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NotifyPayload {
    pub event: String,
    pub item: Option<NotifyItem>,
    pub instance: String,
    pub verdict: Option<String>,
    pub reason: Option<String>,
    pub evidence_source: Option<String>,
    pub corroboration: Option<serde_json::Value>,
    pub expected: Option<Vec<String>>,
    pub state: Option<String>,
    pub remediation_attempts: Option<u32>,
    pub health: Option<NotifyHealth>,
    pub actions: Vec<String>,
    pub at: String,
}

fn enum_text<T: Serialize>(value: Option<T>) -> Option<String> {
    value.and_then(|value| {
        serde_json::to_value(value)
            .ok()
            .and_then(|json| json.as_str().map(str::to_string))
    })
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub struct NotifyService {
    config: Arc<Config>,
    store: Arc<Store>,
    http: reqwest::Client,
    redactor: Arc<RedactSet>,
    live: Option<Arc<RwLock<LiveState>>>,
}

impl NotifyService {
    pub fn new(config: Arc<Config>, store: Arc<Store>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.notify.timeout_secs.max(1)))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        NotifyService {
            config,
            store,
            http,
            redactor: Arc::new(RedactSet::empty()),
            live: None,
        }
    }

    /// Attaches the shared redaction set for payloads and error text (§14).
    pub fn with_redactor(mut self, set: Arc<RedactSet>) -> Self {
        self.redactor = set;
        self
    }

    pub fn with_live_state(mut self, live: Arc<RwLock<LiveState>>) -> Self {
        self.live = Some(live);
        self
    }

    fn effective_notify(&self) -> crate::config::NotifyConfig {
        match &self.live {
            Some(live) => {
                let live = live.read().unwrap_or_else(|poisoned| poisoned.into_inner());
                live.effective_config(&self.config).notify
            }
            None => self.config.notify.clone(),
        }
    }

    async fn post(&self, payload: &NotifyPayload) -> Result<(), NotifyError> {
        let notify = self.effective_notify();
        let url = notify.url.trim();
        if url.is_empty() {
            return Ok(());
        }
        let timeout = Duration::from_secs(notify.timeout_secs.max(1));
        // Redact the FULL serialized payload before it is sent or converted
        // into any error message (AG4).
        let body = redact(
            &serde_json::to_string(payload).unwrap_or_default(),
            &self.redactor,
        );
        let response = self
            .http
            .post(url)
            .timeout(timeout)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|err| NotifyError::Http(redact(&err.to_string(), &self.redactor)))?;
        if !response.status().is_success() {
            return Err(NotifyError::Http(format!(
                "HTTP {}",
                response.status().as_u16()
            )));
        }
        Ok(())
    }

    /// Sends one verdict notification built from the stored item row and the
    /// trigger's pinned §14 `state`, `reason`, and `actions` fields.
    pub async fn dispatch(&self, trigger: &NotifyTrigger) -> Result<(), NotifyError> {
        let item = self
            .store
            .get_item(&trigger.item_key)
            .await?
            .ok_or_else(|| NotifyError::ItemNotFound(trigger.item_key.clone()))?;
        let expected: Option<Vec<String>> = serde_json::from_str(&item.expected_json).ok();
        let corroboration: Option<serde_json::Value> = item
            .corroboration_json
            .as_deref()
            .filter(|json| !json.is_empty())
            .and_then(|json| serde_json::from_str(json).ok());

        let payload = NotifyPayload {
            event: trigger.event.as_str().to_string(),
            item: Some(NotifyItem {
                kind: item.kind,
                instance: item.instance.clone(),
                item_key: item.item_key.clone(),
                title: item.title.clone(),
                episode_label: item.episode_label.clone(),
                file_id: item.file_id,
                path: item
                    .path
                    .as_deref()
                    .map(|path| redact(path, &self.redactor)),
            }),
            instance: item.instance,
            verdict: enum_text(item.verdict),
            reason: Some(trigger.reason.clone()),
            evidence_source: enum_text(item.evidence_source),
            corroboration,
            expected,
            state: Some(trigger.state.clone()),
            remediation_attempts: Some(item.remediation_attempts),
            health: None,
            actions: trigger.actions.clone(),
            at: now_iso(),
        };
        self.post(&payload).await
    }

    /// Sends one edge-transition instance health notification.
    pub async fn dispatch_health(&self, event: &HealthNotifyEvent) -> Result<(), NotifyError> {
        let payload = NotifyPayload {
            event: event.kind.as_str().to_string(),
            item: None,
            instance: event.instance.clone(),
            verdict: Some("instance_health".to_string()),
            reason: None,
            evidence_source: None,
            corroboration: None,
            expected: None,
            state: None,
            remediation_attempts: None,
            health: Some(NotifyHealth {
                consecutive_failures: event.consecutive_failures,
                last_error_kind: event.last_error_kind.clone(),
            }),
            actions: Vec::new(),
            at: now_iso(),
        };
        self.post(&payload).await
    }
}
