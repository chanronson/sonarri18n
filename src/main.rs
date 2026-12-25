use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, RwLock};

use sonarri18n::cli::{parse_cli, CliCommand};
use sonarri18n::config::{load_config_with_env, Config, ConfigError, EngineMode, InstanceKind};
use sonarri18n::engine::Engine;
use sonarri18n::evidence::CheckMode;
use sonarri18n::gui::{instance_config_from_row, runtime_from_config};
use sonarri18n::health::HealthRegistry;
use sonarri18n::instances::InstanceManager;
use sonarri18n::live::load_live_state;
use sonarri18n::notify::NotifyService;
use sonarri18n::poller::Poller;
use sonarri18n::probe::ProbeService;
use sonarri18n::redact::{
    install_panic_hook, new_redact_set, redact, secret_values_from_config_text, RedactSet,
};
use sonarri18n::server::{
    run_check, run_healthcheck, run_server_with_redactor, AppState, ServerError,
};
use sonarri18n::store::{GuiInstanceSeed, Store, StoreError};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

const DB_PATH: &str = "/data/sonarri18n.db";

/// Emergency redact set for config-load errors, built BEFORE any config
/// loads: every env value of at least 4 chars, plus every non-empty value
/// of an env var whose name contains `TOKEN` regardless of length, plus
/// secret literals extracted from the raw config file text (the
/// file-sourced `server.webhook_token` is not env-covered).
fn emergency_redact_set(env: &HashMap<String, String>) -> RedactSet {
    let mut values: Vec<String> = env
        .iter()
        .filter(|(key, value)| {
            value.chars().count() >= 4 || key.to_ascii_uppercase().contains("TOKEN")
        })
        .map(|(_, value)| value.clone())
        .collect();
    let config_path = sonarri18n::config::config_file_path(env);
    if let Ok(text) = std::fs::read_to_string(&config_path) {
        values.extend(secret_values_from_config_text(&text));
    }
    RedactSet::from_values(values)
}

fn format_config_error(error: &str, set: &RedactSet) -> String {
    redact(error, set)
}

/// Enforce-mode all-off warning (§10.2.1): no mutating remediation step can
/// ever run. In `dry_run`, Fail becomes `WouldRemediate` instead (no warning).
fn all_mutating_steps_disabled(config: &Config) -> bool {
    config.engine.mode == EngineMode::Enforce
        && !config.remediation.mark_failed
        && !config.remediation.delete_wrong_file
        && !config.remediation.arr_search
        && !(config.hydra.is_some() && config.remediation.hydra_fallback)
}

#[derive(Debug, thiserror::Error)]
enum AppError {
    #[error(transparent)]
    Config(#[from] sonarri18n::config::ConfigError),
    #[error(transparent)]
    Store(#[from] sonarri18n::store::StoreError),
    #[error(transparent)]
    Probe(#[from] sonarri18n::probe::ProbeError),
    #[error(transparent)]
    Engine(#[from] sonarri18n::engine::EngineError),
    #[error(transparent)]
    Hydra(#[from] sonarri18n::hydra::HydraError),
    #[error(transparent)]
    Server(#[from] ServerError),
    #[error(transparent)]
    Notify(#[from] sonarri18n::notify::NotifyError),
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),
}

/// Single cancel site shared by the HTTP server (and the Task 11 poller).
fn spawn_signal_task(shutdown: CancellationToken) {
    tokio::spawn(async move {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("install SIGTERM handler");
            tokio::select! {
                _ = ctrl_c => {}
                _ = sigterm.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = ctrl_c.await;
        }
        shutdown.cancel();
    });
}

/// Exact T10 `run` startup sequence (steps 2-8). Step 1 (env map, shutdown
/// token, signal task, and config load) happens in `main`.
async fn run_service(
    config: Config,
    env: &HashMap<String, String>,
    redact_set: Arc<RedactSet>,
    shutdown: CancellationToken,
) -> Result<(), AppError> {
    if all_mutating_steps_disabled(&config) {
        tracing::warn!(
            warning = "no_remediation_steps_enabled",
            "no_remediation_steps_enabled: enforce mode has no mutating remediation steps enabled"
        );
    }

    // 2. Open the store and run embedded migrations.
    let store = Arc::new(Store::open(Path::new(DB_PATH)).await?);
    // Invalid stored live state (bad mode, override row, or languages JSON)
    // must fail boot rather than silently fall back.
    let live_state = load_live_state(&store).await?;
    if let Some(settings) = &live_state.settings {
        if !settings.webhook_token.is_empty() {
            redact_set.add_secret(settings.webhook_token.clone());
        }
        if let Some(hydra) = &settings.hydra {
            if !hydra.api_key.is_empty() {
                redact_set.add_secret(hydra.api_key.clone());
            }
        }
    }
    let live = Arc::new(RwLock::new(live_state));

    // 2b. Seed SQLite from config instances (once; marker owned by store).
    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut seeds = Vec::with_capacity(config.instances.len());
    for instance in &config.instances {
        let api_key = config
            .instance_api_key(&instance.name, env)?
            .unwrap_or_default();
        let kind = match instance.kind {
            InstanceKind::Sonarr => "sonarr",
            InstanceKind::Radarr => "radarr",
        };
        let default_languages_json = match &instance.default_languages {
            Some(languages) => Some(serde_json::to_string(languages).map_err(|error| {
                AppError::Config(ConfigError::Validation(format!(
                    "serialize default_languages for {}: {error}",
                    instance.name
                )))
            })?),
            None => None,
        };
        let check_mode = instance.check_mode.map(|mode| {
            match mode {
                CheckMode::Audio => "audio",
                CheckMode::Subtitles => "subtitles",
                CheckMode::Any => "any",
                CheckMode::All => "all",
            }
            .to_string()
        });
        seeds.push(GuiInstanceSeed {
            name: instance.name.clone(),
            kind: kind.to_string(),
            base_url: instance.base_url.clone(),
            url_base: instance.url_base.clone(),
            api_key,
            default_languages_json,
            check_mode,
        });
    }
    store.seed_gui_instances_if_needed(&seeds, now_ms).await?;

    // 3. Construct the shared probe service (kept as `state.probe`).
    let probe = Arc::new(
        ProbeService::from_config(&config)?
            .with_redactor(redact_set.clone())
            .with_live_state(live.clone()),
    );

    // 4. Build the shared health registry and runtime instance manager from
    // the DB rows (DB is source of truth after seeding).
    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health.clone(), redact_set.clone());
    for row in &store.list_gui_instances().await? {
        let instance_config = instance_config_from_row(row)
            .map_err(|message| AppError::Store(StoreError::Invalid(message)))?;
        manager.upsert_config(instance_config, row.api_key.clone());
    }
    let managed_configs = manager.configs();

    // 5. On each manager client: api_version (tolerant info log) then status.
    // Neither call ever fails boot.
    let mut boot_outcomes: HashMap<String, Result<(), Option<String>>> = HashMap::new();
    for instance in &managed_configs {
        let Some(client) = manager.client(&instance.name) else {
            continue;
        };
        match client.api_version().await {
            Ok(info) => {
                tracing::info!(
                    instance = %instance.name,
                    version = %info.current,
                    deprecated = ?info.deprecated,
                    "arr api version detected"
                );
            }
            Err(err) => {
                tracing::info!(
                    instance = %instance.name,
                    error = %redact(&err.to_string(), &redact_set),
                    "arr api version unavailable; using /api/v3"
                );
            }
        }
        let outcome = match client.status().await {
            Ok(_) => Ok(()),
            Err(err) => Err(Some(err.kind().health_kind().to_string())),
        };
        boot_outcomes.insert(instance.name.clone(), outcome);
    }

    // Seed each tracker from the boot status outcome (no notify at boot per §14).
    for instance in &managed_configs {
        match boot_outcomes.get(&instance.name).cloned().unwrap_or(Ok(())) {
            Ok(()) => {
                health.record_boot(&instance.name, true, None);
            }
            Err(error_kind) => {
                health.record_boot(&instance.name, false, error_kind);
            }
        }
    }
    let _ = health.drain_health_events();

    // 6. Engine -> with_hydra -> NotifyService -> AppState. Engine::new probes
    // each instance's derivation metadata through the health-wrapped clients,
    // which now queue edge transitions into the shared registry. Drain and
    // DROP those boot-era events before re-seeding health from the step-5
    // status outcome, so no boot notify is ever dispatched (§14).
    let config = Arc::new(config);
    let engine = Engine::new(
        store.clone(),
        config.clone(),
        probe.clone(),
        manager.clients_snapshot(),
    )
    .await?
    .with_instance_manager(manager.clone())
    .with_health_registry(health.clone())
    .with_redactor(redact_set.clone())
    .with_live_state(live.clone());
    // Instances present only in SQLite were not part of Engine::new's default
    // config loop; load their derivation caches through the runtime manager.
    for instance in manager.configs() {
        if config.instance_by_name(&instance.name).is_none() {
            engine.reload_instance_cache(&instance.name, now_ms).await;
        }
    }
    let hydra = sonarri18n::hydra::hydra_client_from_config(&config, env)?
        .map(|client| Arc::new((*client).clone().with_redactor(redact_set.clone())));
    let engine = Arc::new(engine.with_hydra(hydra));
    let _ = health.drain_health_events();
    for instance in manager.configs() {
        match boot_outcomes.get(&instance.name).cloned().unwrap_or(Ok(())) {
            Ok(()) => {
                health.record_boot(&instance.name, true, None);
            }
            Err(error_kind) => {
                health.record_boot(&instance.name, false, error_kind);
            }
        }
    }
    let boot_health_events = health.drain_health_events();
    let notify = Arc::new(
        NotifyService::new(config.clone(), store.clone())
            .with_redactor(redact_set.clone())
            .with_live_state(live.clone()),
    );
    for event in boot_health_events {
        if let Err(err) = notify.dispatch_health(&event).await {
            tracing::warn!(
                instance = %event.instance,
                error = %err,
                "boot health notify failed"
            );
        }
    }

    // 7. Build the poller first so its trigger handle is shared with the
    // GUI runtime and AppState, then serve until shutdown is cancelled.
    let poller = Poller::new(
        store.clone(),
        engine.clone(),
        config.clone(),
        manager.clients_snapshot(),
        health.clone(),
        notify.clone(),
    );
    let poll_trigger = poller.trigger_handle();
    let gui = runtime_from_config(
        &config,
        env,
        live.clone(),
        poll_trigger.clone(),
        redact_set.clone(),
    )?;
    let state = AppState {
        config: config.clone(),
        store: store.clone(),
        engine: engine.clone(),
        probe,
        health: health.clone(),
        instances: manager.clone(),
        notify: notify.clone(),
        live,
        poll_trigger,
        gui,
    };
    tokio::spawn(poller.run(shutdown.clone()));
    run_server_with_redactor(state, redact_set, shutdown).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    // 1. Build the env map once, create the shutdown token and signal task.
    let env: HashMap<String, String> = std::env::vars().collect();
    let shutdown = CancellationToken::new();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse_cli(&args) {
        Ok(command) => command,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(3);
        }
    };

    match command {
        CliCommand::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliCommand::Run => {
            spawn_signal_task(shutdown.clone());
            let emergency_set = emergency_redact_set(&env);
            let config = match load_config_with_env(&env) {
                Ok(config) => config,
                Err(err) => {
                    eprintln!("{}", format_config_error(&err.to_string(), &emergency_set));
                    return ExitCode::from(3);
                }
            };
            // One env map, one redact set, one redacting formatter + panic hook.
            let redact_set = Arc::new(new_redact_set(&config, &env));
            install_panic_hook(redact_set.clone());
            let _ = tracing_subscriber::fmt()
                .json()
                .with_env_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .with_writer(sonarri18n::redact::RedactingMakeWriter::new(
                    std::io::stdout,
                    redact_set.clone(),
                ))
                .try_init();
            match run_service(config, &env, redact_set.clone(), shutdown).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("{}", redact(&err.to_string(), &redact_set));
                    ExitCode::from(3)
                }
            }
        }
        CliCommand::Check {
            path,
            expected,
            mode,
        } => match run_check(&env, &path, &expected, mode.as_deref()).await {
            Ok((output, code)) => {
                match serde_json::to_string(&output) {
                    Ok(json) => println!("{json}"),
                    Err(err) => {
                        eprintln!("{err}");
                        return ExitCode::from(3);
                    }
                }
                ExitCode::from(code)
            }
            Err(err) => {
                eprintln!(
                    "{}",
                    format_config_error(&err.to_string(), &emergency_redact_set(&env))
                );
                ExitCode::from(3)
            }
        },
        CliCommand::Healthcheck => match run_healthcheck(&env).await {
            Ok(code) => ExitCode::from(code),
            Err(err) => {
                eprintln!("{err}");
                ExitCode::from(1)
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sonarri18n::config::HydraConfig;

    fn all_off(mode: EngineMode) -> Config {
        let mut config = Config::default();
        config.engine.mode = mode;
        config.remediation.mark_failed = false;
        config.remediation.delete_wrong_file = false;
        config.remediation.arr_search = false;
        config.remediation.hydra_fallback = false;
        config
    }

    #[test]
    fn all_off_enforce_warns_but_dry_run_does_not() {
        assert!(all_mutating_steps_disabled(&all_off(EngineMode::Enforce)));
        assert!(!all_mutating_steps_disabled(&all_off(EngineMode::DryRun)));

        let mut config = all_off(EngineMode::Enforce);
        config.remediation.mark_failed = true;
        assert!(!all_mutating_steps_disabled(&config));

        let mut config = all_off(EngineMode::Enforce);
        config.hydra = Some(HydraConfig::default());
        config.remediation.hydra_fallback = true;
        assert!(!all_mutating_steps_disabled(&config));

        let mut config = all_off(EngineMode::Enforce);
        config.hydra = Some(HydraConfig::default());
        assert!(all_mutating_steps_disabled(&config));
    }

    #[test]
    fn config_error_format_redacts_env_secrets() {
        let token = "super-secret-webhook-token-value";
        let mut env: HashMap<String, String> = HashMap::new();
        env.insert("WEBHOOK_TOKEN".to_string(), token.to_string());
        env.insert("SONARR_API_KEY".to_string(), "arr-secret-value".to_string());
        env.insert("SHORT".to_string(), "ab".to_string());
        let set = emergency_redact_set(&env);
        let rendered = format_config_error(
            &format!("TOML parse error near webhook_token = \"{token}\" key arr-secret-value"),
            &set,
        );
        assert!(!rendered.contains(token), "leaked token: {rendered}");
        assert!(
            !rendered.contains("arr-secret-value"),
            "leaked key: {rendered}"
        );
        assert!(rendered.contains("REDACTED"));
        // Short non-TOKEN values are excluded by the >=4-char rule.
        assert!(!set.secrets().iter().any(|secret| secret == "ab"));
    }

    #[test]
    fn config_error_format_redacts_file_sourced_webhook_token() {
        let file_token = "FILESECRET-webhook-token-value";
        let dir =
            std::env::temp_dir().join(format!("sonarri18n-redact-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let content =
            format!("[server]\nwebhook_token = \"{file_token}\" # keep out of logs\n[broken\n");
        std::fs::write(&path, &content).unwrap();

        let mut env: HashMap<String, String> = HashMap::new();
        env.insert(
            "SONARRI18N_CONFIG".to_string(),
            path.to_string_lossy().into_owned(),
        );
        env.insert("SONARR_API_KEY".to_string(), "env-secret-value".to_string());
        let set = emergency_redact_set(&env);
        // Deliberate TOML-ish error snippet echoing the token line.
        let snippet = format!(
            "TOML parse error at line 2: webhook_token = \"{file_token}\" env-secret-value"
        );
        let rendered = format_config_error(&snippet, &set);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !rendered.contains(file_token),
            "leaked file token: {rendered}"
        );
        assert!(
            !rendered.contains("env-secret-value"),
            "leaked env secret: {rendered}"
        );
        assert!(rendered.contains("REDACTED"));
    }
}
