use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use sonarri18n::arr::{ArrClient, HttpArrClient};
use sonarri18n::cli::{parse_cli, CliCommand};
use sonarri18n::config::{load_config_with_env, Config};
use sonarri18n::engine::Engine;
use sonarri18n::health::{HealthNotifyEvent, HealthRegistry, HealthyArrClient};
use sonarri18n::notify::NotifyService;
use sonarri18n::probe::ProbeService;
use sonarri18n::server::{run_check, run_healthcheck, run_server, AppState, ServerError};
use sonarri18n::store::Store;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

const DEFAULT_DB_PATH: &str = "/data/sonarri18n.db";
const DB_PATH_ENV: &str = "SONARRI18N_DB_PATH";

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
    Server(#[from] ServerError),
    #[error(transparent)]
    Notify(#[from] sonarri18n::notify::NotifyError),
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),
}

fn db_path(env: &HashMap<String, String>) -> PathBuf {
    env.get(DB_PATH_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DB_PATH))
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
    shutdown: CancellationToken,
) -> Result<(), AppError> {
    // 2. Open the store and run embedded migrations.
    let store = Arc::new(Store::open(&db_path(env)).await?);

    // 3. Construct the shared probe service (kept as `state.probe`).
    let probe = Arc::new(ProbeService::from_config(&config)?);

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;

    // 4. On each raw HttpArrClient: api_version (tolerant info log) then
    // status. Neither call ever fails boot.
    let mut raw_clients: HashMap<String, Arc<HttpArrClient>> = HashMap::new();
    let mut boot_outcomes: HashMap<String, Result<(), Option<String>>> = HashMap::new();
    for instance in &config.instances {
        let api_key = env.get(&instance.api_key_env).cloned().unwrap_or_default();
        let raw = Arc::new(HttpArrClient::new(instance, api_key, http.clone()));
        raw_clients.insert(instance.name.clone(), raw.clone());

        match raw.api_version().await {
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
                    error = %err,
                    "arr api version unavailable; using /api/v3"
                );
            }
        }
        let outcome = match raw.status().await {
            Ok(_) => Ok(()),
            Err(err) => Err(Some(err.kind().health_kind().to_string())),
        };
        boot_outcomes.insert(instance.name.clone(), outcome);
    }

    // 5. One shared health registry, one tracker per configured instance,
    // seeded from the boot status outcome (no notify at boot per §14).
    let config = Arc::new(config);
    let health = Arc::new(HealthRegistry::new(&config.instances));
    for instance in &config.instances {
        let tracker = health.register(&instance.name);
        let outcome = boot_outcomes.get(&instance.name).cloned().unwrap_or(Ok(()));
        match outcome {
            Ok(()) => {
                tracker.record_boot(true, None);
            }
            Err(error_kind) => {
                tracker.record_boot(false, error_kind);
            }
        }
    }
    let _ = health.drain_health_events();

    // 6. Wrap each raw client in HealthyArrClient.
    let mut arr_clients: HashMap<String, Arc<dyn sonarri18n::arr::ArrClient>> = HashMap::new();
    for instance in &config.instances {
        if let (Some(raw), Some(tracker)) = (
            raw_clients.remove(&instance.name),
            health.tracker(&instance.name),
        ) {
            arr_clients.insert(
                instance.name.clone(),
                Arc::new(HealthyArrClient {
                    inner: raw,
                    tracker,
                }),
            );
        }
    }

    // 7. Engine -> NotifyService -> AppState. Engine::new probes each
    // instance's derivation metadata through the health-wrapped clients;
    // re-seed boot health after that so boot health state and events reflect
    // ONLY the step-4 status outcome (§14: no boot notify).
    let engine = Arc::new(
        Engine::new(store.clone(), config.clone(), probe.clone(), arr_clients)
            .await?
            .with_health_registry(health.clone()),
    );
    for instance in &config.instances {
        match boot_outcomes.get(&instance.name).cloned().unwrap_or(Ok(())) {
            Ok(()) => {
                health.record_boot(&instance.name, true, None);
            }
            Err(error_kind) => {
                health.record_boot(&instance.name, false, error_kind);
            }
        }
    }
    let boot_health_events: Vec<HealthNotifyEvent> = health.drain_health_events();
    let notify = Arc::new(NotifyService::new(config.clone(), store.clone()));
    for event in boot_health_events {
        if let Err(err) = notify.dispatch_health(&event).await {
            tracing::warn!(
                instance = %event.instance,
                error = %err,
                "boot health notify failed"
            );
        }
    }

    // 8. Serve until shutdown is cancelled (Task 11 wires Poller::run here).
    let state = AppState {
        config,
        store,
        engine,
        probe,
        health,
        notify,
    };
    run_server(state, shutdown).await?;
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
            let _ = tracing_subscriber::fmt()
                .json()
                .with_env_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .try_init();
            spawn_signal_task(shutdown.clone());
            let config = match load_config_with_env(&env) {
                Ok(config) => config,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::from(3);
                }
            };
            match run_service(config, &env, shutdown).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("{err}");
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
                eprintln!("{err}");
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
