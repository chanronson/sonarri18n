//! Shared runtime instance manager, dynamic API-key redaction integration,
//! and non-mutating connection testing (§4).

use crate::arr::{ArrClient, ArrError, HttpArrClient};
use crate::config::InstanceConfig;
use crate::health::{HealthRegistry, HealthyArrClient};
use crate::redact::{redact, RedactSet, REDACTED};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestConnectionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct InstanceEntry {
    pub config: InstanceConfig,
    pub api_key: String,
    pub client: Arc<dyn ArrClient>,
}

impl fmt::Debug for InstanceEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceEntry")
            .field("config", &self.config)
            .field("api_key", &REDACTED)
            .finish_non_exhaustive()
    }
}

pub struct InstanceManager {
    entries: RwLock<BTreeMap<String, Arc<InstanceEntry>>>,
    health: Arc<HealthRegistry>,
    redactor: Arc<RedactSet>,
    http_timeout: Duration,
}

impl fmt::Debug for InstanceManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries = self
            .entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f.debug_struct("InstanceManager")
            .field("entries", &*entries)
            .field("health", &self.health)
            .field("http_timeout", &self.http_timeout)
            .finish_non_exhaustive()
    }
}

impl InstanceManager {
    pub fn new(health: Arc<HealthRegistry>, redactor: Arc<RedactSet>) -> Arc<Self> {
        Arc::new(InstanceManager {
            entries: RwLock::new(BTreeMap::new()),
            health,
            redactor,
            http_timeout: DEFAULT_HTTP_TIMEOUT,
        })
    }

    pub fn upsert_config(&self, config: InstanceConfig, api_key: String) -> Arc<InstanceEntry> {
        self.redactor.add_secret(api_key.clone());
        let tracker = self.health.register(&config.name);
        let http = build_http_client(self.http_timeout);
        let raw = Arc::new(
            HttpArrClient::new(&config, api_key.clone(), http).with_redactor(self.redactor.clone()),
        );
        let client: Arc<dyn ArrClient> = Arc::new(HealthyArrClient {
            inner: raw,
            tracker,
        });
        let entry = Arc::new(InstanceEntry {
            config: config.clone(),
            api_key,
            client,
        });
        self.entries
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(config.name, entry.clone());
        entry
    }

    pub fn remove(&self, name: &str) -> Option<Arc<InstanceEntry>> {
        let removed = self
            .entries
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(name);
        self.health.unregister(name);
        removed
    }

    pub fn configs(&self) -> Vec<InstanceConfig> {
        self.entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .map(|entry| entry.config.clone())
            .collect()
    }

    pub fn config(&self, name: &str) -> Option<InstanceConfig> {
        self.get(name).map(|entry| entry.config.clone())
    }

    /// Inserts an entry backed by an already-constructed client. Used by
    /// `Engine::new` to preserve test-supplied or pre-wrapped clients.
    pub(crate) fn insert_existing_client(
        &self,
        config: InstanceConfig,
        client: Arc<dyn ArrClient>,
    ) -> Arc<InstanceEntry> {
        let entry = Arc::new(InstanceEntry {
            config: config.clone(),
            api_key: String::new(),
            client,
        });
        self.entries
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(config.name, entry.clone());
        entry
    }

    pub fn get(&self, name: &str) -> Option<Arc<InstanceEntry>> {
        self.entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .cloned()
    }

    pub fn client(&self, name: &str) -> Option<Arc<dyn ArrClient>> {
        self.get(name).map(|entry| entry.client.clone())
    }

    pub fn clients_snapshot(&self) -> HashMap<String, Arc<dyn ArrClient>> {
        self.entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(name, entry)| (name.clone(), entry.client.clone()))
            .collect()
    }

    pub async fn test_connection(
        &self,
        config: &InstanceConfig,
        api_key: String,
    ) -> TestConnectionResult {
        // Build a temporary redactor for this probe so the one-off key is
        // sanitized from status fields and errors without entering the
        // shared redaction set.
        let probe_redactor = RedactSet::from_values(
            self.redactor
                .secrets()
                .into_iter()
                .chain(std::iter::once(api_key.clone())),
        );
        let http = build_http_client(self.http_timeout);
        let client = HttpArrClient::new(config, api_key, http)
            .with_redactor(Arc::new(probe_redactor.clone()));
        let api_version = match client.api_version().await {
            Ok(info) => info,
            Err(error) => return failed_connection(error, &probe_redactor),
        };
        match client.status().await {
            Ok(status) => {
                let version = if !status.version.is_empty() {
                    Some(status.version)
                } else if !api_version.current.is_empty() {
                    Some(api_version.current)
                } else {
                    None
                };
                let app_name = if status.app_name.is_empty() {
                    None
                } else {
                    Some(status.app_name)
                };
                TestConnectionResult {
                    ok: true,
                    version: version.map(|value| redact(&value, &probe_redactor)),
                    app_name: app_name.map(|value| redact(&value, &probe_redactor)),
                    error: None,
                }
            }
            Err(error) => failed_connection(error, &probe_redactor),
        }
    }
}

fn failed_connection(error: ArrError, redactor: &RedactSet) -> TestConnectionResult {
    TestConnectionResult {
        ok: false,
        version: None,
        app_name: None,
        error: Some(redact(&error.to_string(), redactor)),
    }
}

fn build_http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}
