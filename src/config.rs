//! Canonical TOML configuration schema, defaults, validation (§11, §11.1),
//! environment-only secrets, and path mapping.

use crate::evidence::{CheckMode, EvidenceOptions};
use crate::lang::{normalise_config_language, ChineseFamily, LangCode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use thiserror::Error;

const DEFAULT_CONFIG_PATH: &str = "/config/config.toml";
const PORT_ENV: &str = "SONARRI18N_PORT";
const CONFIG_PATH_ENV: &str = "SONARRI18N_CONFIG";

const DEFAULT_EXTENSIONS: &[&str] = &[
    "mkv", "mka", "mp4", "m4v", "mov", "avi", "webm", "ts", "m2ts", "m4a", "mp3", "flac", "aac",
    "opus", "ogg", "wav",
];

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("config IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config TOML parse error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("config validation error: {0}")]
    Validation(String),
}

fn invalid(field: impl Into<String>) -> ConfigError {
    ConfigError::Validation(format!("invalid {}", field.into()))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineMode {
    #[default]
    DryRun,
    Enforce,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceKind {
    Sonarr,
    Radarr,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DerivationStrategy {
    #[default]
    ProfileOrConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    pub server: ServerConfig,
    pub engine: EngineConfig,
    pub language: LanguageConfig,
    pub probe: ProbeConfig,
    pub remediation: RemediationConfig,
    pub polling: PollingConfig,
    pub notify: NotifyConfig,
    pub force_import: ForceImportConfig,
    pub gui: GuiConfig,
    pub instances: Vec<InstanceConfig>,
    pub hydra: Option<HydraConfig>,
    pub path_map: BTreeMap<String, String>,
    pub overrides: OverridesConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub webhook_token: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        ServerConfig {
            host: "0.0.0.0".to_string(),
            port: 8080,
            webhook_token: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EngineConfig {
    pub mode: EngineMode,
    pub check_mode: CheckMode,
    pub unknown_retries: u32,
    pub probe_retry_delay_secs: u64,
    pub max_attempts: u32,
    pub attempt_cooldown_secs: u64,
    pub post_failure_search_delay_secs: u64,
    pub search_grab_delay_secs: u64,
    pub command_poll_interval_secs: u64,
    pub command_poll_max_attempts: u32,
    pub lease_secs: u64,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig {
            mode: EngineMode::DryRun,
            check_mode: CheckMode::Any,
            unknown_retries: 3,
            probe_retry_delay_secs: 300,
            max_attempts: 3,
            attempt_cooldown_secs: 1800,
            post_failure_search_delay_secs: 60,
            search_grab_delay_secs: 300,
            command_poll_interval_secs: 2,
            command_poll_max_attempts: 30,
            lease_secs: 120,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LanguageConfig {
    pub derivation_strategy: DerivationStrategy,
    pub default_languages: Vec<LangCode>,
    pub use_original_language_fallback: bool,
    pub accept_forced_subtitles: bool,
    pub accept_hearing_impaired: bool,
    pub require_default_stream_match: bool,
    pub chinese_family: ChineseFamily,
}

impl Default for LanguageConfig {
    fn default() -> Self {
        LanguageConfig {
            derivation_strategy: DerivationStrategy::ProfileOrConfig,
            default_languages: vec!["en".to_string()],
            use_original_language_fallback: false,
            accept_forced_subtitles: false,
            accept_hearing_impaired: true,
            require_default_stream_match: false,
            chinese_family: ChineseFamily::Macrolanguage,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ProbeConfig {
    pub enabled: bool,
    pub timeout_secs: u64,
    pub concurrency: usize,
    pub extensions: Vec<String>,
    pub allow_mediainfo_fallback: bool,
    pub allow_filename_fallback: bool,
}

impl Default for ProbeConfig {
    fn default() -> Self {
        ProbeConfig {
            enabled: true,
            timeout_secs: 15,
            concurrency: 2,
            extensions: DEFAULT_EXTENSIONS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            allow_mediainfo_fallback: true,
            allow_filename_fallback: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RemediationConfig {
    pub mark_failed: bool,
    pub delete_wrong_file: bool,
    pub arr_search: bool,
    pub hydra_fallback: bool,
}

impl Default for RemediationConfig {
    fn default() -> Self {
        RemediationConfig {
            mark_failed: true,
            delete_wrong_file: true,
            arr_search: true,
            hydra_fallback: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PollingConfig {
    pub enabled: bool,
    pub interval_secs: u64,
    pub initial_lookback_hours: u64,
}

impl Default for PollingConfig {
    fn default() -> Self {
        PollingConfig {
            enabled: true,
            interval_secs: 300,
            initial_lookback_hours: 24,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotifyConfig {
    pub url: String,
    pub timeout_secs: u64,
}

impl Default for NotifyConfig {
    fn default() -> Self {
        NotifyConfig {
            url: String::new(),
            timeout_secs: 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ForceImportConfig {
    pub enabled: bool,
    pub enforce: bool,
}

impl Default for ForceImportConfig {
    fn default() -> Self {
        ForceImportConfig {
            enabled: true,
            enforce: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GuiConfig {
    pub enabled: bool,
    pub username_env: String,
    pub password_env: String,
    pub session_ttl_secs: u64,
}

impl Default for GuiConfig {
    fn default() -> Self {
        GuiConfig {
            enabled: false,
            username_env: "SONARRI18N_GUI_USERNAME".to_string(),
            password_env: "SONARRI18N_GUI_PASSWORD".to_string(),
            session_ttl_secs: 86400,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceConfig {
    pub kind: InstanceKind,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub url_base: String,
    pub api_key_env: String,
    #[serde(default)]
    pub default_languages: Option<Vec<LangCode>>,
    #[serde(default)]
    pub check_mode: Option<CheckMode>,
}

impl InstanceConfig {
    /// *arr v3 API base: `{base_url}{url_base}/api/v3` with trailing slashes
    /// trimmed so no duplicated slash occurs (§11).
    pub fn api_v3_base(&self) -> String {
        format!(
            "{}{}/api/v3",
            self.base_url.trim_end_matches('/'),
            self.url_base.trim_end_matches('/')
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HydraConfig {
    pub base_url: String,
    pub api_key_env: String,
    pub tv_categories: Vec<u32>,
    pub movie_categories: Vec<u32>,
}

impl Default for HydraConfig {
    fn default() -> Self {
        HydraConfig {
            base_url: String::new(),
            api_key_env: String::new(),
            tv_categories: vec![5030, 5040],
            movie_categories: vec![2000],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeHydraConfig {
    pub base_url: String,
    pub api_key: String,
    pub tv_categories: Vec<u32>,
    pub movie_categories: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimeSettings {
    pub webhook_token: String,
    pub path_map: BTreeMap<String, String>,
    pub language: LanguageConfig,
    pub engine: EngineConfig,
    pub probe: ProbeConfig,
    pub remediation: RemediationConfig,
    pub polling: PollingConfig,
    pub notify: NotifyConfig,
    pub force_import: ForceImportConfig,
    #[serde(default)]
    pub hydra: Option<RuntimeHydraConfig>,
}

impl RuntimeSettings {
    pub fn from_config(config: &Config, hydra_api_key: Option<&str>) -> Self {
        RuntimeSettings {
            webhook_token: config.server.webhook_token.clone(),
            path_map: config.path_map.clone(),
            language: config.language.clone(),
            engine: config.engine.clone(),
            probe: config.probe.clone(),
            remediation: config.remediation,
            polling: config.polling.clone(),
            notify: config.notify.clone(),
            force_import: config.force_import.clone(),
            hydra: config.hydra.as_ref().map(|hydra| RuntimeHydraConfig {
                base_url: hydra.base_url.clone(),
                api_key: hydra_api_key.unwrap_or("").to_string(),
                tv_categories: hydra.tv_categories.clone(),
                movie_categories: hydra.movie_categories.clone(),
            }),
        }
    }

    pub fn validate(&mut self) -> Result<(), ConfigError> {
        validate_engine(&self.engine)?;
        validate_language(&mut self.language)?;
        validate_probe(&mut self.probe)?;
        validate_polling(&self.polling)?;
        validate_notify(&self.notify)?;
        if let Some(hydra) = &self.hydra {
            validate_http_url("hydra.base_url", &hydra.base_url)?;
            if hydra.api_key.trim().is_empty() {
                return Err(invalid("hydra.api_key (must be non-empty)"));
            }
            if hydra.tv_categories.is_empty() {
                return Err(invalid("hydra.tv_categories (must be non-empty)"));
            }
            if hydra.movie_categories.is_empty() {
                return Err(invalid("hydra.movie_categories (must be non-empty)"));
            }
        }
        validate_path_map(&self.path_map)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct OverridesConfig {
    pub sonarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub radarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub sonarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub radarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub check_mode_ids: BTreeMap<String, CheckMode>,
    pub check_mode_titles: BTreeMap<String, CheckMode>,
    pub instance: BTreeMap<String, InstanceOverrides>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InstanceOverrides {
    pub sonarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub radarr_ids: BTreeMap<String, Vec<LangCode>>,
    pub sonarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub radarr_titles: BTreeMap<String, Vec<LangCode>>,
    pub check_mode_ids: BTreeMap<String, CheckMode>,
    pub check_mode_titles: BTreeMap<String, CheckMode>,
}

/// Subset of the config used by `check` (§14): only `[probe]`,
/// `[language].*`, and `[engine].check_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckConfig {
    pub probe: ProbeConfig,
    pub language: LanguageConfig,
    pub check_mode: CheckMode,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CheckDoc {
    probe: Option<ProbeConfig>,
    language: Option<LanguageConfig>,
    engine: Option<toml::Value>,
}

/// The config file path `load_config_with_env` will read for `env`
/// (`SONARRI18N_CONFIG` override, else `/config/config.toml`).
pub fn config_file_path(env: &HashMap<String, String>) -> String {
    config_path(env).to_string()
}

fn config_path(env: &HashMap<String, String>) -> &str {
    env.get(CONFIG_PATH_ENV)
        .filter(|value| !value.is_empty())
        .map(String::as_str)
        .unwrap_or(DEFAULT_CONFIG_PATH)
}

/// Returns the parsed `SONARRI18N_PORT` when it is a valid 1..=65535 port,
/// else `config_port`.
pub fn effective_port(env: &HashMap<String, String>, config_port: u16) -> u16 {
    match env
        .get(PORT_ENV)
        .and_then(|value| value.parse::<u16>().ok())
    {
        Some(port) if port >= 1 => port,
        _ => config_port,
    }
}

/// Validates a webhook instance name against `^[a-z0-9][a-z0-9_-]{0,63}$`.
/// The literal name `test` is reserved for the GUI test-connection route.
pub fn validate_instance_name(name: &str) -> Result<(), ConfigError> {
    let bytes = name.as_bytes();
    if name == "test" {
        return Err(invalid("instance name \"test\" (reserved instance name)"));
    }
    if bytes.is_empty() || bytes.len() > 64 {
        return Err(invalid(format!(
            "instance name {:?} (length must be 1..=64)",
            name
        )));
    }
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err(invalid(format!(
            "instance name {:?} (must start with lowercase ASCII letter or digit)",
            name
        )));
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
    {
        return Err(invalid(format!(
            "instance name {:?} (allowed characters: a-z, 0-9, '_', '-')",
            name
        )));
    }
    Ok(())
}

fn validate_http_url(field: &str, value: &str) -> Result<(), ConfigError> {
    let parsed = reqwest::Url::parse(value)
        .map_err(|e| ConfigError::Validation(format!("invalid {}: {}", field, e)))?;
    // Reject an empty authority such as `http:///path`, which WHATWG URL
    // parsing otherwise promotes to a hostname.
    let empty_authority = value
        .split_once("://")
        .is_none_or(|(_, rest)| rest.starts_with('/'));
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || empty_authority
    {
        return Err(invalid(format!(
            "{} (must be absolute http or https URL)",
            field
        )));
    }
    Ok(())
}

fn validate_extension(ext: &str) -> Result<(), ConfigError> {
    if ext.is_empty()
        || !ext
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err(invalid(format!(
            "probe.extensions entry {:?} (must match ^[a-z0-9]+$)",
            ext
        )));
    }
    Ok(())
}

fn validate_id_key(field: &str, key: &str) -> Result<(), ConfigError> {
    if key.is_empty() || !key.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(format!(
            "{} key {:?} (must be digit string)",
            field, key
        )));
    }
    Ok(())
}

fn normalise_language_list(
    field: &str,
    values: &[LangCode],
    family: ChineseFamily,
    allow_empty: bool,
) -> Result<Vec<LangCode>, ConfigError> {
    if values.is_empty() && !allow_empty {
        return Err(invalid(format!("{} (must be non-empty)", field)));
    }
    let mut normalised = Vec::with_capacity(values.len());
    for value in values {
        match normalise_config_language(value, family) {
            Some(code) => {
                if !normalised.contains(&code) {
                    normalised.push(code);
                }
            }
            None => {
                return Err(invalid(format!(
                    "{} entry {:?} (unknown or unnormalisable language code)",
                    field, value
                )))
            }
        }
    }
    Ok(normalised)
}

fn validate_probe(probe: &mut ProbeConfig) -> Result<(), ConfigError> {
    if probe.timeout_secs < 1 {
        return Err(invalid("probe.timeout_secs (must be >= 1)"));
    }
    if probe.concurrency < 1 {
        return Err(invalid("probe.concurrency (must be >= 1)"));
    }
    if probe.extensions.is_empty() {
        return Err(invalid("probe.extensions (must be non-empty)"));
    }
    for ext in &probe.extensions {
        validate_extension(ext)?;
    }
    Ok(())
}

fn validate_language(language: &mut LanguageConfig) -> Result<(), ConfigError> {
    language.default_languages = normalise_language_list(
        "language.default_languages",
        &language.default_languages,
        language.chinese_family,
        true,
    )?;
    Ok(())
}

fn validate_override_language_maps(
    field: &str,
    map: &mut BTreeMap<String, Vec<LangCode>>,
    id_keyed: bool,
    family: ChineseFamily,
) -> Result<(), ConfigError> {
    for (key, values) in map.iter_mut() {
        if id_keyed {
            validate_id_key(field, key)?;
        }
        let label = format!("{}[{:?}]", field, key);
        *values = normalise_language_list(&label, values, family, false)?;
    }
    Ok(())
}

fn validate_check_mode_maps(
    field: &str,
    map: &BTreeMap<String, CheckMode>,
    id_keyed: bool,
) -> Result<(), ConfigError> {
    for key in map.keys() {
        if id_keyed {
            validate_id_key(field, key)?;
        }
    }
    Ok(())
}

fn validate_instance_overrides(
    name: &str,
    overrides: &mut InstanceOverrides,
    family: ChineseFamily,
) -> Result<(), ConfigError> {
    let prefix = format!("overrides.instance.{:?}", name);
    validate_override_language_maps(
        &format!("{}.sonarr_ids", prefix),
        &mut overrides.sonarr_ids,
        true,
        family,
    )?;
    validate_override_language_maps(
        &format!("{}.radarr_ids", prefix),
        &mut overrides.radarr_ids,
        true,
        family,
    )?;
    validate_override_language_maps(
        &format!("{}.sonarr_titles", prefix),
        &mut overrides.sonarr_titles,
        false,
        family,
    )?;
    validate_override_language_maps(
        &format!("{}.radarr_titles", prefix),
        &mut overrides.radarr_titles,
        false,
        family,
    )?;
    validate_check_mode_maps(
        &format!("{}.check_mode_ids", prefix),
        &overrides.check_mode_ids,
        true,
    )?;
    validate_check_mode_maps(
        &format!("{}.check_mode_titles", prefix),
        &overrides.check_mode_titles,
        false,
    )?;
    Ok(())
}

fn resolve_secret(api_key_env: &str, env: &HashMap<String, String>) -> Result<String, ConfigError> {
    if api_key_env.trim().is_empty() {
        return Err(invalid("api_key_env (must be non-empty)"));
    }
    match env.get(api_key_env).filter(|value| !value.is_empty()) {
        Some(value) => Ok(value.clone()),
        None => Err(ConfigError::Validation(format!(
            "missing or empty environment variable {} for API key",
            api_key_env
        ))),
    }
}

fn resolve_gui_env(
    env_name: &str,
    field: &str,
    env: &HashMap<String, String>,
) -> Result<String, ConfigError> {
    if env_name.trim().is_empty() {
        return Err(invalid(format!("gui.{} (must be non-empty)", field)));
    }
    match env.get(env_name).filter(|value| !value.is_empty()) {
        Some(value) => Ok(value.clone()),
        None => Err(ConfigError::Validation(format!(
            "missing or empty environment variable {} for GUI {}",
            env_name, field
        ))),
    }
}

fn validate_engine(engine: &EngineConfig) -> Result<(), ConfigError> {
    if !(10..=3600).contains(&engine.lease_secs) {
        return Err(invalid("engine.lease_secs (must be 10..=3600)"));
    }
    if engine.command_poll_interval_secs < 1 {
        return Err(invalid("engine.command_poll_interval_secs (must be >= 1)"));
    }
    if engine.command_poll_max_attempts < 1 {
        return Err(invalid("engine.command_poll_max_attempts (must be >= 1)"));
    }
    Ok(())
}

fn validate_polling(polling: &PollingConfig) -> Result<(), ConfigError> {
    if polling.interval_secs < 1 {
        return Err(invalid("polling.interval_secs (must be >= 1)"));
    }
    Ok(())
}

fn validate_notify(notify: &NotifyConfig) -> Result<(), ConfigError> {
    if !notify.url.is_empty() {
        validate_http_url("notify.url", &notify.url)?;
    }
    if notify.timeout_secs < 1 {
        return Err(invalid("notify.timeout_secs (must be >= 1)"));
    }
    Ok(())
}

fn validate_path_map(path_map: &BTreeMap<String, String>) -> Result<(), ConfigError> {
    for (key, value) in path_map {
        if !key.starts_with('/') {
            return Err(invalid(format!(
                "path_map key {:?} (must start with '/')",
                key
            )));
        }
        if !value.starts_with('/') {
            return Err(invalid(format!(
                "path_map value {:?} for {:?} (must start with '/')",
                value, key
            )));
        }
    }
    Ok(())
}

fn validate_config(cfg: &mut Config, env: &HashMap<String, String>) -> Result<(), ConfigError> {
    if cfg.server.port == 0 {
        return Err(invalid("server.port (must be 1..=65535)"));
    }

    validate_engine(&cfg.engine)?;
    validate_language(&mut cfg.language)?;
    validate_probe(&mut cfg.probe)?;
    validate_polling(&cfg.polling)?;
    validate_notify(&cfg.notify)?;
    if cfg.gui.session_ttl_secs == 0 {
        return Err(invalid("gui.session_ttl_secs (must be >= 1)"));
    }
    cfg.gui_credentials(env)?;

    let mut names = HashSet::new();
    for instance in &mut cfg.instances {
        validate_instance_name(&instance.name)?;
        if !names.insert(instance.name.clone()) {
            return Err(invalid(format!(
                "instances (duplicate instance name {:?})",
                instance.name
            )));
        }
        resolve_secret(&instance.api_key_env, env)?;
        validate_http_url(
            &format!("instances[{}].base_url", instance.name),
            &instance.base_url,
        )?;
        if !instance.url_base.is_empty() && !instance.url_base.starts_with('/') {
            return Err(invalid(format!(
                "instances[{}].url_base (must be empty or start with '/')",
                instance.name
            )));
        }
        if let Some(values) = instance.default_languages.take() {
            let label = format!("instances[{}].default_languages", instance.name);
            instance.default_languages = Some(normalise_language_list(
                &label,
                &values,
                cfg.language.chinese_family,
                true,
            )?);
        }
    }

    if let Some(hydra) = &mut cfg.hydra {
        validate_http_url("hydra.base_url", &hydra.base_url)?;
        resolve_secret(&hydra.api_key_env, env)?;
        if hydra.tv_categories.is_empty() {
            return Err(invalid("hydra.tv_categories (must be non-empty)"));
        }
        if hydra.movie_categories.is_empty() {
            return Err(invalid("hydra.movie_categories (must be non-empty)"));
        }
    }

    validate_path_map(&cfg.path_map)?;

    let family = cfg.language.chinese_family;
    let overrides = &mut cfg.overrides;
    validate_override_language_maps(
        "overrides.sonarr_ids",
        &mut overrides.sonarr_ids,
        true,
        family,
    )?;
    validate_override_language_maps(
        "overrides.radarr_ids",
        &mut overrides.radarr_ids,
        true,
        family,
    )?;
    validate_override_language_maps(
        "overrides.sonarr_titles",
        &mut overrides.sonarr_titles,
        false,
        family,
    )?;
    validate_override_language_maps(
        "overrides.radarr_titles",
        &mut overrides.radarr_titles,
        false,
        family,
    )?;
    validate_check_mode_maps("overrides.check_mode_ids", &overrides.check_mode_ids, true)?;
    validate_check_mode_maps(
        "overrides.check_mode_titles",
        &overrides.check_mode_titles,
        false,
    )?;
    for (name, instance_overrides) in overrides.instance.iter_mut() {
        if !names.contains(name) {
            return Err(invalid(format!(
                "overrides.instance.{:?} (not a configured instance name)",
                name
            )));
        }
        validate_instance_overrides(name, instance_overrides, family)?;
    }

    cfg.server.port = effective_port(env, cfg.server.port);
    Ok(())
}

/// Loads and validates the canonical `run` config (§11) using only the env
/// entries in `env` for `SONARRI18N_CONFIG`, `SONARRI18N_PORT`, and secrets.
pub fn load_config_with_env(env: &HashMap<String, String>) -> Result<Config, ConfigError> {
    let content = std::fs::read_to_string(config_path(env))?;
    let mut cfg: Config = toml::from_str(&content)?;
    validate_config(&mut cfg, env)?;
    Ok(cfg)
}

/// Loads only the fields used by `check` (§14). A missing config file yields
/// built-in defaults; no instances or secret env vars are required.
pub fn load_check_config(env: &HashMap<String, String>) -> Result<CheckConfig, ConfigError> {
    let content = match std::fs::read_to_string(config_path(env)) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CheckConfig {
                probe: ProbeConfig::default(),
                language: LanguageConfig::default(),
                check_mode: CheckMode::default(),
            })
        }
        Err(err) => return Err(ConfigError::Io(err)),
    };
    let doc: CheckDoc = toml::from_str(&content)?;
    let mut probe = doc.probe.unwrap_or_default();
    validate_probe(&mut probe)?;
    let mut language = doc.language.unwrap_or_default();
    validate_language(&mut language)?;
    let check_mode = match doc.engine {
        Some(engine) => {
            if !engine.is_table() {
                return Err(invalid("engine (must be a table)"));
            }
            match engine.get("check_mode") {
                Some(value) => value.clone().try_into::<CheckMode>()?,
                None => CheckMode::default(),
            }
        }
        None => CheckMode::default(),
    };
    Ok(CheckConfig {
        probe,
        language,
        check_mode,
    })
}

fn collapse_slashes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_slash = false;
    for ch in input.chars() {
        if ch == '/' {
            if !prev_slash {
                out.push('/');
            }
            prev_slash = true;
        } else {
            out.push(ch);
            prev_slash = false;
        }
    }
    out
}

/// Maps an *arr absolute media path through `path_map` (§11.1): duplicate
/// slashes are normalised, keys match only on segment boundaries, and the
/// longest matching key (most segments, then longest prefix) wins.
pub fn map_media_path(path_map: &BTreeMap<String, String>, path: &str) -> Option<String> {
    let normalised_path = collapse_slashes(path);
    let mut best: Option<((usize, usize), String, String)> = None;
    for (key, value) in path_map {
        let normalised_key = collapse_slashes(key);
        let normalised_value = collapse_slashes(value);
        let remainder = if normalised_key == "/" {
            normalised_path.strip_prefix('/')?
        } else if normalised_path == normalised_key {
            ""
        } else if let Some(rest) = normalised_path.strip_prefix(&normalised_key) {
            if !rest.starts_with('/') {
                continue;
            }
            rest
        } else {
            continue;
        };
        let segments = normalised_key
            .split('/')
            .filter(|segment| !segment.is_empty())
            .count();
        let score = (segments, normalised_key.len());
        if best
            .as_ref()
            .is_none_or(|(best_score, _, _)| score > *best_score)
        {
            best = Some((score, remainder.to_string(), normalised_value));
        }
    }
    let (_score, remainder, normalised_value) = best?;
    let prefix = normalised_value.trim_end_matches('/');
    if remainder.is_empty() {
        Some(if prefix.is_empty() {
            "/".to_string()
        } else {
            prefix.to_string()
        })
    } else if remainder.starts_with('/') {
        Some(format!("{}{}", prefix, remainder))
    } else {
        Some(format!("{}/{}", prefix, remainder))
    }
}

impl Config {
    pub fn instance_by_name(&self, name: &str) -> Option<&InstanceConfig> {
        self.instances.iter().find(|instance| instance.name == name)
    }

    /// Resolves the configured API key for `name` from `env`. Returns
    /// `Ok(None)` when no config instance has that name.
    pub fn instance_api_key(
        &self,
        name: &str,
        env: &HashMap<String, String>,
    ) -> Result<Option<String>, ConfigError> {
        match self.instance_by_name(name) {
            None => Ok(None),
            Some(instance) => resolve_secret(&instance.api_key_env, env).map(Some),
        }
    }

    /// Resolves the GUI credentials from `env` when `[gui].enabled` is true.
    /// Returns `Ok(None)` when disabled, and requires both values non-empty
    /// when enabled.
    pub fn gui_credentials(
        &self,
        env: &HashMap<String, String>,
    ) -> Result<Option<(String, String)>, ConfigError> {
        if !self.gui.enabled {
            return Ok(None);
        }
        let username = resolve_gui_env(&self.gui.username_env, "username", env)?;
        let password = resolve_gui_env(&self.gui.password_env, "password", env)?;
        Ok(Some((username, password)))
    }

    pub fn evidence_options(&self) -> EvidenceOptions {
        EvidenceOptions {
            accept_forced_subtitles: self.language.accept_forced_subtitles,
            accept_hearing_impaired: self.language.accept_hearing_impaired,
            require_default_stream_match: self.language.require_default_stream_match,
            chinese_family: self.language.chinese_family,
        }
    }

    /// Collects every configured secret value (§14 redaction): instance API
    /// keys, `server.webhook_token`, `[hydra]` API key when present, and the
    /// GUI password env value when `[gui].enabled` is true.
    pub fn secret_values(&self, env: &HashMap<String, String>) -> Result<Vec<String>, ConfigError> {
        let mut values: Vec<String> = Vec::new();
        let mut push = |value: String| {
            if !values.contains(&value) {
                values.push(value);
            }
        };
        for instance in &self.instances {
            push(resolve_secret(&instance.api_key_env, env)?);
        }
        if !self.server.webhook_token.is_empty() {
            push(self.server.webhook_token.clone());
        }
        if let Some(hydra) = &self.hydra {
            push(resolve_secret(&hydra.api_key_env, env)?);
        }
        if let Some((_username, password)) = self.gui_credentials(env)? {
            push(password);
        }
        Ok(values)
    }
}
