//! Live GUI overrides and engine mode loaded from SQLite (spec §6).

use crate::config::{Config, EngineMode, HydraConfig, RuntimeSettings};
use crate::evidence::CheckMode;
use crate::lang::LangCode;
use crate::store::{Store, StoreError};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveInstanceOverrides {
    pub sonarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub radarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub sonarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub radarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub sonarr_check_mode_ids: BTreeMap<String, CheckMode>,
    pub radarr_check_mode_ids: BTreeMap<String, CheckMode>,
    pub sonarr_check_mode_titles: BTreeMap<String, CheckMode>,
    pub radarr_check_mode_titles: BTreeMap<String, CheckMode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveOverrides {
    pub sonarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub radarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub sonarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub radarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub sonarr_check_mode_ids: BTreeMap<String, CheckMode>,
    pub radarr_check_mode_ids: BTreeMap<String, CheckMode>,
    pub sonarr_check_mode_titles: BTreeMap<String, CheckMode>,
    pub radarr_check_mode_titles: BTreeMap<String, CheckMode>,
    pub instance: BTreeMap<String, LiveInstanceOverrides>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveState {
    pub mode: Option<EngineMode>,
    pub overrides: LiveOverrides,
    pub settings: Option<RuntimeSettings>,
}

impl LiveState {
    pub fn effective_config(&self, base: &Config) -> Config {
        let mut config = base.clone();
        if let Some(settings) = &self.settings {
            config.server.webhook_token = settings.webhook_token.clone();
            config.path_map = settings.path_map.clone();
            config.language = settings.language.clone();
            config.engine = settings.engine.clone();
            config.probe = settings.probe.clone();
            config.remediation = settings.remediation;
            config.polling = settings.polling.clone();
            config.notify = settings.notify.clone();
            config.force_import = settings.force_import.clone();
            config.hydra = settings.hydra.as_ref().map(|hydra| HydraConfig {
                base_url: hydra.base_url.clone(),
                api_key_env: String::new(),
                tv_categories: hydra.tv_categories.clone(),
                movie_categories: hydra.movie_categories.clone(),
            });
        }
        if let Some(mode) = self.mode {
            config.engine.mode = mode;
        }
        config
    }

    pub fn runtime_settings(&self, base: &Config) -> RuntimeSettings {
        match &self.settings {
            Some(settings) => settings.clone(),
            None => RuntimeSettings::from_config(base, None),
        }
    }
}

fn parse_mode(raw: &str) -> Result<EngineMode, StoreError> {
    match raw {
        "dry_run" => Ok(EngineMode::DryRun),
        "enforce" => Ok(EngineMode::Enforce),
        other => Err(StoreError::Invalid(format!(
            "invalid engine_mode value {other:?}"
        ))),
    }
}

fn parse_check_mode(raw: &str) -> Result<CheckMode, StoreError> {
    serde_json::from_value::<CheckMode>(serde_json::Value::String(raw.to_string()))
        .map_err(|_| StoreError::Invalid(format!("invalid check_mode value {raw:?}")))
}

/// Loads live mode and overrides from the ledger. Global and instance maps
/// stay separated per kind and match type; rows without languages and
/// check_mode are rejected.
pub async fn load_live_state(store: &Store) -> Result<LiveState, StoreError> {
    let mode = match store.get_gui_setting("engine_mode").await? {
        Some(value) => Some(parse_mode(&value)?),
        None => None,
    };
    let settings = match store.get_gui_setting("runtime_settings").await? {
        Some(raw) => {
            let mut settings: RuntimeSettings = serde_json::from_str(&raw).map_err(|error| {
                StoreError::Invalid(format!("invalid runtime_settings JSON: {error}"))
            })?;
            settings.validate().map_err(|error| {
                StoreError::Invalid(format!("invalid runtime_settings: {error}"))
            })?;
            Some(settings)
        }
        None => None,
    };
    let mut overrides = LiveOverrides::default();
    for row in store.list_gui_overrides().await? {
        if row.languages_json.is_none() && row.check_mode.is_none() {
            return Err(StoreError::Invalid(format!(
                "override {} has neither languages nor check_mode",
                row.id
            )));
        }
        let is_sonarr = match row.kind.as_str() {
            "sonarr" => true,
            "radarr" => false,
            other => {
                return Err(StoreError::Invalid(format!(
                    "invalid override kind {other:?}"
                )))
            }
        };
        let is_id = match row.match_type.as_str() {
            "id" => true,
            "title" => false,
            other => {
                return Err(StoreError::Invalid(format!(
                    "invalid override match_type {other:?}"
                )))
            }
        };
        let languages = match &row.languages_json {
            Some(json) => Some(
                serde_json::from_str::<Vec<LangCode>>(json).map_err(|error| {
                    StoreError::Invalid(format!(
                        "override {} field languages_json is invalid: {error}",
                        row.id
                    ))
                })?,
            ),
            None => None,
        };
        let check_mode = match &row.check_mode {
            Some(raw) => Some(parse_check_mode(raw)?),
            None => None,
        };
        let match_value = row.match_value;
        match row.scope.as_str() {
            "global" => {
                if let Some(codes) = languages {
                    match (is_sonarr, is_id) {
                        (true, true) => {
                            overrides.sonarr_ids.insert(match_value.clone(), codes);
                        }
                        (true, false) => {
                            overrides.sonarr_titles.insert(match_value.clone(), codes);
                        }
                        (false, true) => {
                            overrides.radarr_ids.insert(match_value.clone(), codes);
                        }
                        (false, false) => {
                            overrides.radarr_titles.insert(match_value.clone(), codes);
                        }
                    }
                }
                if let Some(mode) = check_mode {
                    match (is_sonarr, is_id) {
                        (true, true) => {
                            overrides
                                .sonarr_check_mode_ids
                                .insert(match_value.clone(), mode);
                        }
                        (true, false) => {
                            overrides
                                .sonarr_check_mode_titles
                                .insert(match_value.clone(), mode);
                        }
                        (false, true) => {
                            overrides
                                .radarr_check_mode_ids
                                .insert(match_value.clone(), mode);
                        }
                        (false, false) => {
                            overrides
                                .radarr_check_mode_titles
                                .insert(match_value.clone(), mode);
                        }
                    }
                }
            }
            "instance" => {
                let target = overrides.instance.entry(row.instance.clone()).or_default();
                if let Some(codes) = languages {
                    match (is_sonarr, is_id) {
                        (true, true) => {
                            target.sonarr_ids.insert(match_value.clone(), codes);
                        }
                        (true, false) => {
                            target.sonarr_titles.insert(match_value.clone(), codes);
                        }
                        (false, true) => {
                            target.radarr_ids.insert(match_value.clone(), codes);
                        }
                        (false, false) => {
                            target.radarr_titles.insert(match_value.clone(), codes);
                        }
                    }
                }
                if let Some(mode) = check_mode {
                    match (is_sonarr, is_id) {
                        (true, true) => {
                            target
                                .sonarr_check_mode_ids
                                .insert(match_value.clone(), mode);
                        }
                        (true, false) => {
                            target
                                .sonarr_check_mode_titles
                                .insert(match_value.clone(), mode);
                        }
                        (false, true) => {
                            target
                                .radarr_check_mode_ids
                                .insert(match_value.clone(), mode);
                        }
                        (false, false) => {
                            target
                                .radarr_check_mode_titles
                                .insert(match_value.clone(), mode);
                        }
                    }
                }
            }
            other => {
                return Err(StoreError::Invalid(format!(
                    "invalid override scope {other:?}"
                )))
            }
        }
    }
    Ok(LiveState {
        mode,
        overrides,
        settings,
    })
}
