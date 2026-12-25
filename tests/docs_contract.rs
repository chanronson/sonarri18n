//! Docs contract test (AC9): the README must document quickstart, the
//! canonical §11 configuration, per-instance webhook setup, port
//! reachability, the Hydra topology, safety defaults, known limits, and
//! the web GUI.

use std::fs;
use std::path::Path;

fn readme() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md");
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

#[test]
fn readme_documents_ac9_operations() {
    let text = readme();
    let required: &[&str] = &[
        // Quickstart (AC1 flow: no [hydra], empty NZBHYDRA_API_KEY).
        "## Quickstart",
        "docker compose",
        "IMAGE_TAG=<local-tag> docker compose up",
        "config.toml.example",
        "cp config.toml.example config.toml",
        "cp .env.example .env",
        "SONARR_API_KEY",
        "RADARR_API_KEY",
        "NZBHYDRA_API_KEY",
        "without a `[hydra]` section",
        "## Configuration reference",
        // Canonical §11 defaults (implemented in src/config.rs).
        "probe.timeout_secs` defaults to `15`",
        "probe.concurrency` defaults to `2`",
        "engine.lease_secs` defaults to `120`",
        "10..=3600",
        "engine.command_poll_interval_secs` defaults to `2`",
        "engine.command_poll_max_attempts` defaults to `30`",
        "engine.probe_retry_delay_secs` defaults to `300`",
        "engine.post_failure_search_delay_secs` defaults to `60`",
        "engine.search_grab_delay_secs` defaults to `300`",
        "engine.attempt_cooldown_secs` defaults to `1800`",
        "engine.unknown_retries` defaults to `3`",
        "engine.max_attempts` defaults to `3`",
        "polling.enabled` defaults to `true`",
        "polling.interval_secs` defaults to `300`",
        "polling.initial_lookback_hours` defaults to `24`",
        "notify.timeout_secs` defaults to `10`",
        "notify.url` defaults to `\"\"`",
        "language.accept_forced_subtitles` defaults to `false`",
        "language.accept_hearing_impaired` defaults to `true`",
        "language.require_default_stream_match` defaults to `false`",
        "language.use_original_language_fallback` defaults to `false`",
        "language.derivation_strategy = \"profile_or_config\"` is the only v1 value",
        "QUEUE_GUARD_MAX_STOPS = 3`",
        "deny_unknown_fields",
        "SONARRI18N_PORT",
        "SONARRI18N_CONFIG",
        "[path_map]",
        "longest matching prefix",
        "[overrides]",
        // Webhook setup: one notification per [[instances]].name.
        "## Sonarr and Radarr webhook setup",
        "one webhook notification per `[[instances]].name`",
        "/webhook/<instance-name>[/<token>]",
        "/webhook/<name>[/<token>]",
        "`POST /webhook/{instance_name}`",
        "`POST /webhook/{instance_name}/{token}`",
        "exact `[[instances]].name`",
        "Download",
        "server.webhook_token",
        "trusted network",
        "reverse proxy with TLS",
        // Port reachability: service names vs host localhost.
        "8080:8080",
        "127.0.0.1:8080:8080",
        "service-name",
        "## Hydra topology",
        "Hydra-as-indexer",
        "Newznab indexer",
        "sonarri18n` direct Hydra fallback",
        "Usenet `/api` only",
        "Torznab is deferred to v1.1",
        "## Safety defaults",
        "`engine.mode = \"dry_run\"` is the shipped default",
        "\"enforce\" requires explicit opt-in",
        "recycle bin",
        "without one, deletion is permanent",
        "read-only",
        "never unlinks media files itself",
        "Unknown` never remediates",
        "secrets from environment variables only",
        "api_key_env",
        "REDACTED",
        // Health endpoints and check CLI.
        "/healthz",
        "/readyz",
        "healthcheck` subcommand",
        "check --path",
        "--expected",
        // Known limits.
        "## Known limits",
        "tags are claims",
        "wrong tag passes",
        "und` / missing tag = unknown",
        "never a failure",
        "Burned-in subtitles",
        "no speech ID",
        "torrent-caused mismatch cannot be fixed",
        "no automatic purge",
        "shared filesystem",
        // Releases and build note.
        "ghcr.io/chanronson/sonarri18n",
        "apt ffmpeg fallback",
        "static ffprobe",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
    // The scaffold placeholder must be gone.
    assert!(
        !text.contains("Repository scaffold placeholder"),
        "README.md still contains the scaffold placeholder"
    );
}

#[test]
fn readme_documents_web_gui() {
    let text = readme();
    let required: &[&str] = &[
        // Web GUI section and config reference.
        "## Web GUI",
        "### GUI",
        "gui.enabled` defaults to `false`",
        "gui.username_env` defaults to `\"SONARRI18N_GUI_USERNAME\"`",
        "gui.password_env` defaults to `\"SONARRI18N_GUI_PASSWORD\"`",
        "gui.session_ttl_secs` defaults to `86400`",
        "SONARRI18N_GUI_USERNAME",
        "SONARRI18N_GUI_PASSWORD",
        // Login, session cookie, CSRF, and logout.
        "login form takes the username and password",
        "sonarri18n_gui_session",
        "HttpOnly",
        "SameSite=Strict",
        "X-CSRF-Token",
        "CSRF token",
        "no lockout",
        "Logout removes the server session",
        // Pages and controls.
        "Overview",
        "Items",
        "Overrides",
        "Actions",
        "Re-check now",
        "Force remediation",
        "Delete file via *arr",
        "typing `DELETE`",
        "never unlinks local files",
        // Live overrides and warnings.
        "Live overrides are stored in the SQLite database.",
        "apply immediately and survive a restart",
        "instance ID (live, then config)",
        "global title (live, then config)",
        "Enforce mode will automatically remediate media.",
        "Enable the *arr recycle bin before you use the delete control.",
        "Without a recycle bin, deletion is permanent.",
        // Poll trigger and security notes.
        "/api/poll/now",
        "immediate sweep",
        "reverse proxy with TLS",
        "The GUI password is redacted",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
}
