# GUI-Managed Runtime Settings Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let the operator manage all runtime settings from the sonarri18n GUI without editing `config.toml`.

**Architecture:** Store one complete `RuntimeSettings` JSON row in SQLite `gui_settings`. Extend `LiveState` with optional settings and an `effective_config` helper. Update runtime consumers to read fresh effective snapshots. Add authenticated `/api/settings` GET/PUT and a Settings tab.

**Tech Stack:** Rust, Tokio, axum, SQLite via sqlx, serde, vanilla embedded GUI assets.

**Spec:** docs/superpowers/specs/2026-12-25-gui-settings-design.md

## Global Constraints

- Config structs and settings input structs use serde `deny_unknown_fields`; API response structs never deny unknown fields.
- Persist settings in `gui_settings` key `runtime_settings`.
- Secrets are write-only in API responses and logs.
- New webhook tokens and Hydra API keys enter the shared `RedactSet`.
- Existing live mode override in `gui_settings.engine_mode` still overrides `engine.mode`.
- Settings validation returns HTTP `400` and makes no store write on failure.
- All `/api/*` routes except login require auth; PUT requires `X-CSRF-Token`.
- GUI JS must use `textContent`/`replaceChildren` and no `innerHTML`.
- No external CDN or URL in GUI assets.
- Bootstrap `server.host`, `server.port`, and GUI env credentials remain file/env only.

## Review Focus

1. Saving settings without typing secrets keeps current webhook token and Hydra key.
2. Changing webhook token takes effect immediately; old token fails and bare path fails.
3. Stored settings with invalid JSON/schema fails boot; invalid PUT does not mutate live state.
4. Probe path map and evidence options use new settings on the next item.
5. Settings GET body never contains webhook token or Hydra API key.

---

### Task 1: RuntimeSettings Model, Persistence, and Validation

**Files:**
- Modify: `src/config.rs`
- Modify: `src/live.rs`
- Test: `tests/live_settings_store.rs`

**Interfaces:**
- Consumes: existing `Config`, config section types, `validate_*` helpers, `Store`, `LiveState`, `load_live_state`.
- Produces in `src/config.rs`:
  - `pub struct RuntimeSettings { pub webhook_token: String, pub path_map: BTreeMap<String,String>, pub language: LanguageConfig, pub engine: EngineConfig, pub probe: ProbeConfig, pub remediation: RemediationConfig, pub polling: PollingConfig, pub notify: NotifyConfig, pub force_import: ForceImportConfig, #[serde(default)] pub hydra: Option<RuntimeHydraConfig> }` deriving `Debug, Clone, PartialEq, Eq, Serialize, Deserialize` with `#[serde(deny_unknown_fields)]`.
  - `pub struct RuntimeHydraConfig { pub base_url: String, pub api_key: String, pub tv_categories: Vec<u32>, pub movie_categories: Vec<u32> }` same derives and `deny_unknown_fields`.
  - `impl RuntimeSettings { pub fn from_config(config: &Config, hydra_api_key: Option<&str>) -> Self; pub fn validate(&mut self) -> Result<(), ConfigError> }`.
- Produces in `src/live.rs`:
  - `LiveState.settings: Option<RuntimeSettings>` (defaults `None`, derives keep working).
  - `impl LiveState { pub fn effective_config(&self, base: &Config) -> Config; pub fn runtime_settings(&self, base: &Config) -> RuntimeSettings }`.
  - `load_live_state` reads `gui_settings` key `"runtime_settings"`; if present parses `RuntimeSettings`, validates, and maps errors to `StoreError::Invalid`.
- Behavior:
  - `from_config` copies all editable sections; copies optional Hydra with passed key or `""`.
  - `validate` enforces exact config rules from spec §4, plus non-empty Hydra key/categories.
  - `effective_config` starts from base clone, replaces editable sections when `settings` is `Some`, replaces `hydra` with mapped `HydraConfig` when enabled, and applies `self.mode` override to `engine.mode`.
  - `runtime_settings` returns stored settings clone or `RuntimeSettings::from_config(base, None)`.
- Tests in `tests/live_settings_store.rs`:
  - `runtime_settings_roundtrip_persists_and_loads_from_store`
  - `invalid_stored_runtime_settings_fails_load`
  - `runtime_settings_validation_matrix` (path map slash, lease, poll intervals, language normalise/default, probe bounds/extensions, polling interval, notify URL/timeout, hydra URL/key/categories, unknown field)
  - `effective_config_overlays_sections_and_mode_override`
  - `runtime_settings_default_from_config_when_absent`

- [ ] **Step 1: Write the failing tests** in `tests/live_settings_store.rs` using a temp `Store`, `Store::set_gui_setting`, `load_live_state`, and direct validation assertions.
- [ ] **Step 2: Run `cargo test --test live_settings_store` and verify failure.**
- [ ] **Step 3: Implement `RuntimeSettings`, `RuntimeHydraConfig`, validation, `LiveState` field/helpers, and boot load.**
- [ ] **Step 4: Run `cargo test --test live_settings_store --test gui_store --test gui_engine`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/config.rs src/live.rs tests/live_settings_store.rs && git commit -m "feat: add runtime settings model and storage"`

---

### Task 2: Apply Live Settings to Runtime Consumers

**Files:**
- Modify: `src/engine.rs`
- Modify: `src/probe.rs`
- Modify: `src/notify.rs`
- Modify: `src/server.rs`
- Modify: `src/poller.rs`
- Modify: `src/hydra.rs`
- Modify: `src/main.rs`
- Test: `tests/live_settings_runtime.rs`

**Interfaces:**
- Consumes: Task 1 `LiveState.settings`, `effective_config`, `runtime_settings`; all existing services.
- Produces:
  - `HydraClient::api_key(&self) -> &str` (public or crate-visible; tests need access).
  - `Engine::effective_config(&self) -> Config` public. `effective_mode()` uses the effective config mode (stored settings + mode override). Replace all `self.config` runtime reads in engine with effective snapshots. Add dynamic Hydra resolution: when `live.settings` is `Some`, use `settings.hydra` only (None = disabled); when `None`, keep static `self.hydra`/`self.config.hydra` fallback. Preserve existing Hydra missing-section vs missing-client markers. Build a dynamic `HydraClient` per push from effective config/key/family with redactor.
  - `ProbeService::with_live_state(mut self, live: Arc<RwLock<LiveState>>) -> Self`. At start of `inspect`, snapshot effective `probe`, `language`, and `path_map`; pass snapshot to helpers. Support dynamic `probe.concurrency` with a `Mutex<(usize, Arc<Semaphore>)>` that replaces the semaphore when concurrency changes. Existing `new` constructors remain.
  - `NotifyService::with_live_state(mut self, live: Arc<RwLock<LiveState>>) -> Self`; `post` reads effective notify URL and timeout per request.
  - Server `handle_webhook` reads effective `webhook_token` from `state.live` + `state.config`.
  - Poller reads effective `force_import.enabled` per sweep and effective `polling.enabled`, `interval_secs`, `initial_lookback_hours`. Recompute polling loop config after each trigger/sleep.
  - `main` adds stored settings secrets (`webhook_token`, `hydra.api_key`) to `RedactSet` at boot; attaches `live` to `ProbeService` and `NotifyService`.
- Tests in `tests/live_settings_runtime.rs`:
  - `live_probe_uses_updated_path_map_and_language_options`
  - `live_notify_uses_updated_url`
  - `live_server_webhook_token_accepts_new_and_rejects_old`
  - `live_engine_remediation_and_mode_override_apply`
  - `live_poller_force_import_and_polling_settings_apply` (can exercise effective config + force import path or poller getter)
  - `live_hydra_settings_disable_config_hydra_and_enable_gui_hydra` (or focused client construction test)

- [ ] **Step 1: Write failing tests** in `tests/live_settings_runtime.rs` (reuse common fake clients/ffprobe helpers/new local small helpers).
- [ ] **Step 2: Run `cargo test --test live_settings_runtime` and verify failure.**
- [ ] **Step 3: Implement live reads and attachments exactly as listed. Keep existing tests green (`cargo test --no-run`).**
- [ ] **Step 4: Run `cargo test --test live_settings_runtime --test live_settings_store --test server_webhook --test poller --test notify_contract --test hydra_fallback`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/engine.rs src/probe.rs src/notify.rs src/server.rs src/poller.rs src/hydra.rs src/main.rs tests/live_settings_runtime.rs && git commit -m "feat: apply live GUI settings across runtime"`

---

### Task 3: Settings API

**Files:**
- Modify: `src/gui/mod.rs`
- Test: `tests/gui_settings.rs`

**Interfaces:**
- Consumes: Task 1/2 live settings, `AppState`, static Hydra key access on `Engine`, GUI auth/CSRF helpers, `RedactSet::add_secret`.
- Produces:
  - Routes `GET /api/settings` and `PUT /api/settings`.
  - GET response exact shape from spec §6. `server.webhook_token_set`, `server.webhook_path_template`, and `server.webhook_paths` from runtime instances. `hydra.api_key_set` true when effective Hydra has a key. Never include secret values.
  - PUT body fields from spec §6 with `deny_unknown_fields`; secret preserve/clear rules; validation; store key `runtime_settings`; reload live state; add new secrets to redactor; return GET response.
  - Update GUI override validation family lookups to effective language `chinese_family`.
  - Add `Engine::static_hydra_api_key(&self) -> Option<String>` (or equivalent) to preserve config/env Hydra key when UI saves without typing it.
- Tests in `tests/gui_settings.rs`:
  - `settings_get_requires_auth_and_has_no_secret_values`
  - `settings_put_requires_csrf_and_validates`
  - `settings_put_persists_and_get_roundtrips_all_sections`
  - `webhook_token_is_write_only_live_and_clearable` (token set, webhook accepts token, rejects wrong, update token, clear token; GET bodies never contain secret)
  - `hydra_key_is_write_only_preserved_and_requires_value_when_enabling`
  - `settings_put_rejects_invalid_values_without_mutation` (bad path map, lease, probe extensions, notify URL, hydra enabled without key, unknown JSON key)
  - `settings_get_lists_webhook_paths_for_instances`

- [ ] **Step 1: Write failing tests** in `tests/gui_settings.rs` with a local test server helper returning `base_url`/state as needed.
- [ ] **Step 2: Run `cargo test --test gui_settings` and verify failure.**
- [ ] **Step 3: Implement handlers, routes, view serializer, validation/error mapping, redactor updates, and effective family helper.**
- [ ] **Step 4: Run `cargo test --test gui_settings --test gui_auth --test gui_controls --test gui_engine --test live_settings_runtime --test live_settings_store`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/gui/mod.rs tests/gui_settings.rs && git commit -m "feat: add GUI runtime settings API"`

---

### Task 4: Settings Tab UI and Documentation

**Files:**
- Modify: `src/gui/assets/index.html`
- Modify: `src/gui/assets/gui.css`
- Modify: `src/gui/assets/gui.js`
- Modify: `README.md`
- Modify: `tests/gui_assets.rs`
- Modify: `tests/docs_contract.rs`
- Modify: `tests/docker_assets.rs` if example comments change
- Test: `tests/gui_settings_ui.rs` if needed or extend `tests/gui_assets.rs`

**Interfaces:**
- Consumes: `/api/settings` GET/PUT and `/api/instances`.
- Produces:
  - Sixth tab button `data-tab="settings"` label `Settings`, panel `id="tab-settings" data-panel="settings"` with form `id="settings-form"` and fields/IDs from spec §7:
    `settings-webhook-token`, `settings-webhook-clear`, `settings-webhook-paths`, `settings-path-map`, `settings-language-default`, `settings-language-original`, `settings-language-forced`, `settings-language-hi`, `settings-language-default-stream`, `settings-language-chinese`, `settings-engine-mode`, `settings-engine-check-mode`, `settings-engine-unknown-retries`, `settings-engine-probe-retry-delay`, `settings-engine-max-attempts`, `settings-engine-attempt-cooldown`, `settings-engine-post-failure-delay`, `settings-engine-search-grab-delay`, `settings-engine-command-poll-interval`, `settings-engine-command-poll-max`, `settings-engine-lease`, `settings-probe-enabled`, `settings-probe-timeout`, `settings-probe-concurrency`, `settings-probe-extensions`, `settings-probe-mediainfo`, `settings-probe-filename`, `settings-remediation-mark-failed`, `settings-remediation-delete`, `settings-remediation-arr-search`, `settings-remediation-hydra`, `settings-polling-enabled`, `settings-polling-interval`, `settings-polling-lookback`, `settings-force-import-enabled`, `settings-notify-url`, `settings-notify-timeout`, `settings-hydra-enabled`, `settings-hydra-base-url`, `settings-hydra-api-key`, `settings-hydra-tv-categories`, `settings-hydra-movie-categories`, `settings-save-btn`, `settings-status`, `settings-error`.
  - JS `loadSettings`, `renderSettings`, submit handler; parse path map lines `src = dst`; comma language lists; comma integer categories; send `webhook_token: null` unless typed; clear checkbox; hydra `api_key: null` unless typed; show status/errors; tab switch loads settings.
  - CSS for settings sections/textarea as needed, no external URLs.
  - README docs: Settings tab; runtime settings stored in SQLite; config.toml only bootstrap; update five-tabs phrases and old "stay in config files" text; document secret write-only, clear token, Hydra.
  - Update docs_contract/gui_assets/docker_assets assertions accordingly, preserving existing required content not intentionally changed.
- Tests:
  - `tests/gui_assets.rs`: `index_has_settings_tab_and_fields`; `js_requests_settings_route_and_handles_secrets` (no innerHTML still passes; checks `/api/settings`, `settings-save-btn`, null secret handling); CSS no external.
  - `tests/docs_contract.rs`: README settings contract and updated tab count; config example still GUI-only.
  - Update README existing tests exact phrases if changed (e.g. five tabs).

- [ ] **Step 1: Write/update failing asset and docs tests.**
- [ ] **Step 2: Run `cargo test --test gui_assets --test docs_contract --test docker_assets` and verify failure.**
- [ ] **Step 3: Implement HTML/CSS/JS and README updates.**
- [ ] **Step 4: Run `cargo test --test gui_assets --test gui_auth --test gui_settings --test docs_contract --test docker_assets`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/gui/assets/index.html src/gui/assets/gui.css src/gui/assets/gui.js README.md tests/gui_assets.rs tests/docs_contract.rs tests/docker_assets.rs && git commit -m "feat: add GUI settings tab and documentation"`

---

### Task 5: Full Verification Gate

**Files:** verify only; fix regressions in owned files if any.

- [ ] **Step 1: Run `cargo fmt --check`; fix with `cargo fmt`.**
- [ ] **Step 2: Run `cargo clippy --all-targets -- -D warnings`; fix warnings.**
- [ ] **Step 3: Run `cargo test -- --skip healthcheck_uses_config_port_env_override_and_fallback`; all remaining tests pass. Document the skipped test only if host port 8080 is occupied.**
- [ ] **Step 4: Commit any fixes and report.**
