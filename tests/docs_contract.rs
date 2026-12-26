//! Docs contract test (AC9): the README must document quickstart, the
//! canonical §11 configuration, per-instance webhook setup, port
//! reachability, the Hydra topology, safety defaults, known limits, and
//! the web GUI. The compose example, config example, and web GUI spec
//! must document GUI-managed instances.

use std::fs;
use std::path::Path;

fn repo_file(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(relative);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn readme() -> String {
    repo_file("README.md")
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
        "force_import.enabled` defaults to `true`",
        "force_import.enforce` defaults to `false`",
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
fn readme_documents_force_import() {
    let text = readme();
    let required: &[&str] = &[
        "## Force import",
        "`DownloadedEpisodesScan`",
        "`DownloadedMoviesScan`",
        "`ManualImport`",
        "`importMode = \"move\"`",
        "`seriesId` and `episodeIds`",
        "`movieId`",
        "`removeFromClient=true` and `blocklist=false`",
        "`dry_run` makes no delete, scan command, or manual import call",
        "Force import sends no notification",
        "keeps the language engine in `dry_run`",
        "once per poll sweep per instance",
        "handled queue items in memory",
        "missing or empty `outputPath`",
        "does not delete the queue item",
        "`no files` or `eligible for import`",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
}

#[test]
fn readme_documents_library_scan() {
    let text = readme();
    let required: &[&str] = &[
        "## Library scan",
        "Scan library",
        "`POST /api/library/scan`",
        "`GET /api/library/scan/status`",
        "`GET /api/v3/series`",
        "`GET /api/v3/episodefile?seriesId=<id>`",
        "`GET /api/v3/movie`",
        "`GET /api/v3/moviefile?movieId=<id>`",
        "`library_scan`",
        "skips per-sweep file reconciliation for `library_scan` rows",
        "refreshes expected languages and check mode for `Pending` `library_scan` rows",
        "`DonePass`",
        "`dry_run` makes no mutating",
        "`enforce` runs the normal remediation",
        "does not scan automatically",
        "missing path",
        "missing parent ID",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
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

#[test]
fn readme_documents_gui_instances() {
    let text = readme();
    let required: &[&str] = &[
        // Dedicated Instances section in the Web GUI docs.
        "### GUI instances",
        "The header has six tabs: Overview, Instances, Items, Overrides, Actions, and Settings.",
        "The Instances tab sits between Overview and Items.",
        "Create, update, and delete changes apply live without a restart.",
        // DB source of truth and first-boot seeding.
        "The SQLite database is the source of truth for instances.",
        "First boot seeds the database from `[[instances]]` in `config.toml` when no instances exist.",
        "After seeding, the app ignores `config.toml` `[[instances]]`.",
        "`[[instances]]` may be empty for a GUI-only deployment.",
        "Each `[[instances]]` entry must still pass config validation.",
        // GUI-only default requires no *arr API keys.
        "The example config starts in GUI-only mode.",
        "Add Sonarr and Radarr instances in the GUI.",
        "You do not need `SONARR_API_KEY` or `RADARR_API_KEY` for the example config.",
        // API key write-only and masked behavior.
        "API keys are write-only in the GUI.",
        "The API returns only `api_key_set` and never the key value.",
        "The edit form leaves the API key blank to keep the stored key.",
        // Test connection.
        "Test connection",
        "Test connection checks `api_version` then `status` on a temporary client without storing the key.",
        // Delete behavior and confirmation.
        "Typing `DELETE` confirms instance deletion.",
        "Deleting an instance removes its configuration, health state, and engine cache.",
        "Deleting an instance keeps existing ledger items and actions.",
        // Backup and at-rest limitation.
        "Instance API keys stay in the SQLite database under `/data`.",
        "The database is not encrypted at rest.",
        "Back up `/data` to keep instance API keys across redeployments.",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
}

#[test]
fn readme_documents_gui_settings() {
    let text = readme();
    let required: &[&str] = &[
        // Settings tab placement and SQLite storage.
        "### Settings",
        "The header has six tabs: Overview, Instances, Items, Overrides, Actions, and Settings.",
        "The Settings tab sits after Actions.",
        "Runtime settings are stored in the SQLite database.",
        "The app stores them in `gui_settings` key `runtime_settings`.",
        "Settings apply immediately and survive a restart.",
        "`config.toml` still supplies bootstrap settings after the first save.",
        "The Settings tab never edits `server.host`, `server.port`, or GUI credentials.",
        // Refresh behavior.
        "The active view refreshes every 5 seconds for Overview, Instances, Items, Overrides, and Actions.",
        "The Settings tab loads on tab entry and after a save. It does not auto-refresh.",
        // Form sections.
        "**Webhook:** sets the token, clears the token, and shows webhook path patterns.",
        "maps one `source = target` entry per line.",
        "**Language:** sets default languages, fallback flags, stream match, and Chinese family.",
        "**Engine:** sets mode, check mode, retries, delays, caps, and lease.",
        "**Probe:** sets enabled, timeout, concurrency, extensions, and fallback flags.",
        "**Remediation:** sets mark failed, delete file, *arr search, and Hydra fallback.",
        "**Polling:** sets enabled, interval, and initial lookback.",
        "**Force import:** sets the force import enabled flag.",
        "**Notify:** sets the notify URL and timeout.",
        "**Hydra:** sets enabled, base URL, API key, and TV and movie categories.",
        // Webhook path list.
        "The webhook path list shows one path pattern for each configured instance.",
        "The browser never receives the webhook token.",
        "With a token set, each path ends with the literal `<token>` placeholder.",
        "The token path template is `/webhook/{instance_name}/<token>`.",
        "Replace `<token>` with the saved webhook token before you save the notification.",
        "A copied placeholder path without the real token returns `403`.",
        // Mode baseline and override precedence.
        "The effective baseline mode comes from stored runtime settings or `config.toml`.",
        "`inherit` removes the override and uses the effective baseline mode.",
        "A set live mode overrides the effective baseline mode.",
        "\"enforce\" requires explicit opt-in in `config.toml`, the Settings tab, or the Overrides tab.",
        "Stored runtime settings override `config.toml` engine defaults.",
        "A live mode override in the Overrides tab still wins over stored runtime settings.",
        // Secret write-only, preserve, and clear rules.
        "Secrets are write-only in the GUI.",
        "The GET response shows `webhook_token_set` and `api_key_set`, never the secret values.",
        "The browser never receives existing secret values.",
        "A blank webhook token field keeps the current token.",
        "The clear webhook token checkbox removes the current token.",
        "A non-empty webhook token field replaces the current token.",
        "A saved webhook token takes effect immediately.",
        "A blank Hydra API key field keeps the existing key when one exists.",
        "Enabling Hydra with no existing or new key returns `400`.",
        "Disabling Hydra removes the stored Hydra configuration.",
        "New secrets enter the redaction set immediately.",
        "The API returns `400` on validation failure and makes no change.",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
    assert!(
        !text.contains(
            "Polling intervals, Hydra, notify, path_map, and probe settings stay in config files."
        ),
        "README.md must not claim runtime settings stay in config files"
    );
    assert!(
        !text.contains("five tabs"),
        "README.md must not claim the GUI has five tabs"
    );
    assert!(
        !text.contains("only supplies bootstrap settings"),
        "README.md must not claim config.toml stops supplying bootstrap settings"
    );
}

#[test]
fn compose_documents_instance_database_source() {
    let text = repo_file("docker-compose.yml");
    let required: &[&str] = &[
        "SQLite database",
        "source of truth",
        "config.toml [[instances]] seeds",
        "/data",
        "Back up /data",
    ];
    for needle in required {
        assert!(
            text.contains(needle),
            "docker-compose.yml must contain {needle:?}"
        );
    }
}

#[test]
fn config_example_documents_seed_only_instances() {
    let text = repo_file("config.toml.example");
    let required: &[&str] = &[
        "[[instances]] seeds the SQLite database on first boot only",
        "GUI is the source of truth after seeding",
        "Remove all [[instances]] entries for a GUI-only deployment",
        "The example starts in GUI-only mode",
    ];
    for needle in required {
        assert!(
            text.contains(needle),
            "config.toml.example must contain {needle:?}"
        );
    }
}

#[test]
fn config_example_documents_gui_runtime_settings() {
    let text = repo_file("config.toml.example");
    let required: &[&str] = &[
        "Runtime settings can be managed from the GUI Settings tab and stored in SQLite.",
        "config.toml provides initial/bootstrap values.",
    ];
    for needle in required {
        assert!(
            text.contains(needle),
            "config.toml.example must contain {needle:?}"
        );
    }
}

#[test]
fn web_gui_spec_points_to_instances_spec() {
    let text = repo_file("docs/superpowers/specs/2026-12-25-web-gui-design.md");
    let required: &[&str] = &[
        "docs/superpowers/specs/2026-12-25-web-gui-instances-design.md",
        "lifts NG3 for instance editing only",
    ];
    for needle in required {
        assert!(
            text.contains(needle),
            "web GUI design spec must contain {needle:?}"
        );
    }
}

#[test]
fn readme_documents_gui_item_bulk_actions() {
    let text = readme();
    let required: &[&str] = &[
        // Dropdown filters on the Items tab.
        "dropdown filters",
        "All instances",
        "All states",
        "All verdicts",
        // Current-page selection.
        "current page",
        "selected count",
        // Bulk actions and their mode rules.
        "Bulk Re-check now",
        "Bulk Force remediation",
        "enforce mode only",
        "explicit confirmation",
        "per-item results",
        // Busy items, request limit, and no bulk delete.
        "409 item_busy",
        "100 item keys",
        "No bulk delete",
        // Bulk API routes and response fields.
        "POST /api/items/bulk/recheck",
        "POST /api/items/bulk/force-remediate",
        "results",
        "notifications",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
}

#[test]
fn readme_documents_gui_language_evidence() {
    let text = readme();
    let required: &[&str] = &[
        // Language check card and item detail layout.
        "Language check",
        "Expected",
        "Audio",
        "Subtitles",
        "Check mode",
        "Technical details",
        // Actual probed language evidence and old-row behavior.
        "actual probed audio and subtitle languages",
        "old ledger rows",
        "Re-check now",
        // Items tab cleanups.
        "friendly state labels",
        "thousands separators",
        // API fields.
        "file_checks",
        "audio",
        "subtitles",
        "ItemView",
        "FileCheckView",
    ];
    for needle in required {
        assert!(text.contains(needle), "README.md must contain {needle:?}");
    }
}
