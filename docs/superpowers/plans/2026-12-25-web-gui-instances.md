# sonarri18n GUI-Managed Instances Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Manage Sonarr/Radarr instances live from the web GUI with SQLite as source of truth and write-only API keys.

**Architecture:** SQLite `gui_instances` seeds from `config.toml` once. A shared `InstanceManager` holds clients, health trackers, and keys for Engine, Poller, and GUI. Dynamic `RedactSet` learns new keys. GUI CRUD/test APIs and an Instances tab drive the manager live.

**Tech Stack:** existing Rust/axum/sqlx/reqwest/vanilla JS stack.

**Spec:** docs/superpowers/specs/2026-12-25-web-gui-instances-design.md

## Global Constraints

- Existing specs (`2026-12-22-sonarri18n-design.md`, `2026-12-25-web-gui-design.md`) remain binding: auth/CSRF, no secret in responses/logs/actions, dry_run/guards, redaction before truncation.
- DB is source of truth after first seed. `config.toml` `[[instances]]` may be empty; present instances validate as before and seed once with env-resolved keys.
- API keys are write-only: responses expose only `api_key_set`; update with omitted/empty key keeps stored key; create requires non-empty key; key added to live redaction immediately.
- No restart needed for instance add/edit/delete/test. Runtime manager is shared by Engine, Poller, GUI, health.
- Instance name regex `^[a-z0-9][a-z0-9_-]{0,63}$`, unique. kind `sonarr|radarr`. base_url absolute http/https. url_base empty or starts `/` (trailing slashes trimmed). default_languages non-empty if present and normalise via `normalise_config_language`. check_mode `audio|subtitles|any|all`.
- All `/api/instances*` require session; POST/PUT/DELETE require CSRF header. Network test timeout 10 s. Test connection never mutates health, DB, or logs secrets.
- All subagents use `vercel/deepseek/deepseek-v4.1-flash#high`. No new Cargo dependencies.
- Epoch-ms timestamps. Existing AppState/test patterns stay. No `innerHTML` with server data.

## Review Focus

1. Duplicate/normalized instance names and path-name mismatch on update: reject 409/400 without DB or runtime change. Pinned by T4 `instance_validation_duplicate_and_name_mismatch`.
2. API key update with empty/omitted key keeps old key, non-empty replaces it, and old key stops being required for auth while new key works; no key in JSON. Pinned by T4 `instance_key_write_only_and_update_semantics`.
3. Delete instance while ledger items/overrides reference it: runtime client/health/cache removed, list/overview no longer shows it, existing ledger rows stay; operations on old items fail closed without panic. Pinned by T3 `delete_instance_keeps_ledger_and_fails_closed` and T4 `delete_instance_runtime_and_api`.
4. Seeding runs exactly once: second boot with modified config or new config instances does not overwrite DB; deleting all DB instances does not reseed. Pinned by T1 `seeding_runs_once_even_after_delete`.
5. Test connection failure and success both redact/omit API key from response and logs; stored-key lookup by name works on edit form test. Pinned by T4 `test_connection_success_failure_and_stored_key`.

---

### Task 1: Config Empty Instances, Instance Store Migration, CRUD, and Seeding

**Files:**
- Modify: `src/config.rs` (allow empty `instances`; add `instance_api_key`)
- Create: `migrations/0004_instances.sql`
- Modify: `src/store.rs` (structs, seed + CRUD methods, apply migration in `Store::open`)
- Modify: `tests/config_validation.rs` (empty instances now valid)
- Test: `tests/gui_instances_store.rs`

**Interfaces:**
- Consumes: `Config`, `InstanceConfig`, `resolve_secret`, `Store::open`, `sqlx`.
- Produces:
  - `impl Config { pub fn instance_api_key(&self, name: &str, env: &HashMap<String,String>) -> Result<Option<String>, ConfigError> }` — finds config instance by name; `Ok(None)` when absent; resolves `api_key_env` via `resolve_secret` otherwise.
  - Migration `0004_instances.sql` exact table per design §3; embedded in `Store::open` after 0003.
  - `pub struct GuiInstanceRow { pub name: String, pub kind: String, pub base_url: String, pub url_base: String, pub api_key: String, pub default_languages_json: Option<String>, pub check_mode: Option<String>, pub created_at: i64, pub updated_at: i64 }`
  - `pub struct GuiInstanceSeed { pub name: String, pub kind: String, pub base_url: String, pub url_base: String, pub api_key: String, pub default_languages_json: Option<String>, pub check_mode: Option<String> }`
  - `pub struct GuiInstanceWrite { pub name: String, pub kind: String, pub base_url: String, pub url_base: String, pub api_key: Option<String>, pub default_languages_json: Option<String>, pub check_mode: Option<String> }`
  - Store methods: `seed_gui_instances_if_needed(&self, seeds: &[GuiInstanceSeed], now_ms: i64) -> Result<bool, StoreError>`; `list_gui_instances(&self) -> Result<Vec<GuiInstanceRow>, StoreError>`; `get_gui_instance(&self, name: &str) -> Result<Option<GuiInstanceRow>, StoreError>`; `upsert_gui_instance(&self, write: &GuiInstanceWrite, now_ms: i64) -> Result<GuiInstanceRow, StoreError>`; `delete_gui_instance(&self, name: &str) -> Result<bool, StoreError>`.
  - Seeding logic exact: `BEGIN IMMEDIATE`; if `meta.instances_seeded` absent: insert seeds only when `gui_instances` empty; set meta `instances_seeded="1"`; return whether seeded. Upsert: insert requires `Some(non-empty)` key (`StoreError::Invalid` otherwise); update keeps old key when `None`/empty; updates all config fields and `updated_at`; preserves `created_at`.
- [ ] **Step 1: Write failing tests:** `tests/config_validation.rs` update empty-instances test to expect valid `cfg.instances.is_empty()` and add `instance_api_key_resolves_env_and_missing`; `tests/gui_instances_store.rs`: `migration_0004_idempotent`, `seed_inserts_once_then_ignores_changes`, `seeding_runs_once_even_after_delete`, `upsert_create_update_keeps_key_and_delete`, `upsert_create_requires_key`.
- [ ] **Step 2: Run `cargo test --test config_validation --test gui_instances_store`; verify FAIL.**
- [ ] **Step 3: Implement config change, migration, structs, methods, embed migration.**
- [ ] **Step 4: Run `cargo test --test config_validation --test gui_instances_store --test docker_assets`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/config.rs src/store.rs migrations/0004_instances.sql tests/config_validation.rs tests/gui_instances_store.rs && git commit -m "feat: add GUI instance storage, seeding, and empty config instances"`

### Task 2: Dynamic Redaction, Health Unregister, and Instance Manager

**Files:**
- Modify: `src/redact.rs` (shared mutable `RedactSet`, `add_secret`, `secrets()->Vec<String>`, custom Clone/Eq/Debug)
- Modify: `src/health.rs` (`unregister`)
- Create: `src/instances.rs` (InstanceEntry, InstanceManager, TestConnectionResult)
- Modify: `src/lib.rs` (`pub mod instances;`)
- Modify affected tests calling `set.secrets()` if return type changes
- Test: `tests/instances_runtime.rs`, `tests/redaction.rs`

**Interfaces:**
- Consumes: `HttpArrClient`, `HealthyArrClient`, `HealthRegistry`, `RedactSet`, `InstanceConfig`, `ArrClient::api_version/status`, `reqwest`.
- Produces:
  - `RedactSet` inner `Arc<RwLock<Vec<String>>>`; `pub fn add_secret(&self, secret: String)` ignores empty/duplicates; `pub fn secrets(&self) -> Vec<String>`; Clone shares inner; `PartialEq/Eq` compare values; `Debug` prints values; existing `from_values`, `empty`, `redact` behavior unchanged.
  - `HealthRegistry::unregister(&self, instance: &str)`: removes tracker from map and drops queued events with that `instance`.
  - `pub struct TestConnectionResult { pub ok: bool, pub version: Option<String>, pub app_name: Option<String>, pub error: Option<String> }` (Serialize).
  - `pub struct InstanceEntry { pub config: InstanceConfig, pub api_key: String, pub client: Arc<dyn ArrClient> }` with manual Debug redacting `api_key`.
  - `pub struct InstanceManager { entries: RwLock<BTreeMap<String, Arc<InstanceEntry>>>, health: Arc<HealthRegistry>, redactor: Arc<RedactSet>, http_timeout: Duration }` with `Debug`.
  - `InstanceManager::new(health: Arc<HealthRegistry>, redactor: Arc<RedactSet>) -> Arc<Self>`; `upsert_config(&self, config: InstanceConfig, api_key: String) -> Arc<InstanceEntry>` (adds secret to redactor, registers tracker, builds HttpArrClient with reqwest client + redactor, wraps HealthyArrClient, stores); `remove(&self, name: &str) -> Option<Arc<InstanceEntry>>` (removes + health.unregister); `configs(&self) -> Vec<InstanceConfig>`; `get(&self, name: &str) -> Option<Arc<InstanceEntry>>`; `client(&self, name: &str) -> Option<Arc<dyn ArrClient>>`; `clients_snapshot(&self) -> HashMap<String, Arc<dyn ArrClient>>`; `test_connection(&self, config: &InstanceConfig, api_key: String) -> TestConnectionResult` (temporary raw HttpArrClient 10 s timeout, no health wrap; api_version then status; error redacted with self.redactor; never logs key).
- [ ] **Step 1: Write failing tests:** `tests/redaction.rs` add `add_secret_redacts_across_clones`; `tests/instances_runtime.rs`: `health_unregister_removes_tracker_and_events`, `manager_upsert_adds_secret_and_wrapped_client`, `manager_remove_cleans_tracker`, `manager_debug_and_test_connection_redact_key`, `test_connection_success_and_failure` (wiremock: `/api` + `/system/status`; failed 500 redacted).
- [ ] **Step 2: Run `cargo test --test redaction --test instances_runtime`; verify FAIL.**
- [ ] **Step 3: Implement redaction/health/instances modules.**
- [ ] **Step 4: Run `cargo test --test redaction --test instances_runtime --test health_notify`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/redact.rs src/health.rs src/instances.rs src/lib.rs tests/redaction.rs tests/instances_runtime.rs <updated test files> && git commit -m "feat: add dynamic redaction and shared instance manager"`

### Task 3: Engine and Poller Instance Manager Integration

**Files:**
- Modify: `src/engine.rs` (manager field, with_instance_manager, instance_manager, manager lookups, reload/forget cache)
- Modify: `src/poller.rs` (iterate manager configs/clients)
- Modify affected tests (`tests/gui_engine.rs`, `tests/poller.rs`, etc. where Engine construction/behavior changes)
- Test: `tests/instances_engine.rs`

**Interfaces:**
- Consumes: `InstanceManager` (Task 2), existing Engine caches/clients, Poller.
- Produces:
  - `Engine` holds `instances: Arc<InstanceManager>`; `Engine::new(store, config, probe, arr_clients)` builds default manager from `config.instances` and passed clients (empty health? use `Arc::new(HealthRegistry::new(&[]))` / redactor empty; construct entries with provided clients preserving behavior); `Engine::with_instance_manager(mut self, manager: Arc<InstanceManager>) -> Self`; `Engine::instance_manager(&self) -> Arc<InstanceManager>`.
  - Replace `self.arr_clients` and `self.config.instance_by_name` uses with manager `config(name)`/`client(name)`/`configs()`; derivation uses manager instance config; incomplete cache/refresh loops use manager configs/clients.
  - `pub async fn Engine::reload_instance_cache(&self, name: &str, now_ms: i64)`: drop cache entry for name, fetch languages/profiles/custom formats through manager client, mark complete only if all succeed, log failures.
  - `pub fn Engine::forget_instance_cache(&self, name: &str)`.
  - Poller `sweep_once`/`ingest_instance` use `self.engine.instance_manager().configs()` and `.client(name)`; Poller::new signature unchanged.
- [ ] **Step 1: Write failing tests in `tests/instances_engine.rs`:** `engine_uses_runtime_manager_instances_and_clients`, `reload_instance_cache_populates_new_instance`, `forget_instance_cache_removes`, `poller_sweeps_newly_added_instance`, `delete_instance_keeps_ledger_and_fails_closed`.
- [ ] **Step 2: Run `cargo test --test instances_engine`; verify FAIL.**
- [ ] **Step 3: Implement engine/poller integration with helper `instance_config(name)`/`arr_client(name)` replacing direct lookups. Keep default manager in `Engine::new` so existing tests with passed clients still work; when test passes fake clients in map with config instances, default manager entries must use those exact clients (construct entries directly, not rebuild HttpArrClient).**
- [ ] **Step 4: Run `cargo test --test instances_engine --test gui_engine --test poller --test remediation_resume --test remediation_matrix --test hydra_fallback`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/engine.rs src/poller.rs tests/instances_engine.rs <updated test files> && git commit -m "feat: route engine and poller through runtime instance manager"`

### Task 4: Instance API, Test Connection Endpoint, and Main Wiring

**Files:**
- Modify: `src/gui/mod.rs` (routes/handlers/views/validation)
- Modify: `src/gui/auth.rs` if helper needed
- Modify: `src/main.rs` (seed DB, build health/manager, boot checks, AppState runtime wiring)
- Modify: `src/server.rs` only if AppState/router changes
- Modify affected tests constructing AppState/main expectations
- Test: `tests/gui_instances_api.rs`

**Interfaces:**
- Consumes: Store Task 1 methods, InstanceManager Task 2, Engine Task 3, HealthRegistry, existing GUI auth/CSRF/helper patterns, `NotifyService`.
- Produces routes: `GET /api/instances`, `POST /api/instances`, `PUT /api/instances/{name}`, `DELETE /api/instances/{name}`, `POST /api/instances/test` exact shapes per design §6; `InstanceInput`, `InstanceView` serializable; validation per Global Constraints; key write-only; test endpoint stored-key fallback; create/update/delete mutate manager+health+engine cache; overview uses manager configs and health snapshots; override validation resolves instance config from manager.
- Main boot order exact: load config/redact set → open store → seed DB from config instances using `instance_api_key` env resolution → build `HealthRegistry` (empty/new or seed names via manager upsert) → build `InstanceManager::new(health.clone(), redact_set.clone())` → for each DB row `manager.upsert_config(row.config, row.api_key)` (adds secrets/trackers) → per instance call `api_version`/`status` on manager client and `record_boot` (never fail boot) → drain-drop events as existing boot rule → build `Engine::new(..., manager.clients_snapshot())` + `.with_instance_manager(manager.clone())` + hydra/redactor → Poller/AppState/runtime; AppState gains `instances: Arc<InstanceManager>` (or access via engine; use explicit field for GUI handlers) → `GuiRuntime` uses same manager via AppState. `gui_controls`/`server` tests update AppState literals.
- On create/update/delete handlers: validate; DB write; `manager.upsert_config`/remove; probe health status (record_boot); `engine.reload_instance_cache`/forget; trigger? no; return redacted JSON; no API key in any response or log.
- [ ] **Step 1: Write failing tests in `tests/gui_instances_api.rs`:** `instances_crud_requires_auth_and_csrf`, `instance_validation_duplicate_and_name_mismatch`, `instance_key_write_only_and_update_semantics`, `delete_instance_runtime_and_api`, `test_connection_success_failure_and_stored_key`, `overview_and_overrides_use_runtime_manager`. Update existing AppState literals for new field.
- [ ] **Step 2: Run `cargo test --test gui_instances_api`; verify FAIL.**
- [ ] **Step 3: Implement handlers + main wiring + AppState field; keep boot tests/fakes working.**
- [ ] **Step 4: Run `cargo test --test gui_instances_api --test gui_controls --test gui_auth --test server_webhook --test cli`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/gui/mod.rs src/main.rs src/server.rs tests/gui_instances_api.rs <updated test files> && git commit -m "feat: add live GUI instance API and runtime wiring"`

### Task 5: Instances Tab Frontend

**Files:**
- Modify: `src/gui/assets/index.html`, `src/gui/assets/gui.css`, `src/gui/assets/gui.js`
- Test: `tests/gui_assets.rs`

**Interfaces:**
- Consumes: `/api/instances*` Task 4 shapes, auth/CSRF wrapper.
- Produces: Instances tab UI per design §7.

- [ ] **Step 1: Extend `tests/gui_assets.rs` failing assertions:** tab label `Instances`, ids `instances-view`, `instance-form`, `instance-name`, `instance-kind`, `instance-base-url`, `instance-url-base`, `instance-api-key`, `instance-default-languages`, `instance-check-mode`, `instance-test-btn`, `instance-save-btn`, `instance-delete-confirm-btn`; route substrings `/api/instances`, `/test`; no innerHTML.
- [ ] **Step 2: Run `cargo test --test gui_assets`; verify FAIL.**
- [ ] **Step 3: Implement Instances tab:** table (name, kind, base URL, health, key set, Edit/Delete), add/edit form (password input; placeholder "leave blank to keep key" on edit), test connection result banner, save create/update, delete confirm dialog, refresh on view; all server data textContent/createElement.
- [ ] **Step 4: Run `cargo test --test gui_assets --test gui_instances_api`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/gui/assets tests/gui_assets.rs && git commit -m "feat: add instances management tab to web GUI"`

### Task 6: Docs, Compose Notes, and Final Verification

**Files:**
- Modify: `README.md`, `tests/docs_contract.rs`, `config.toml.example` (comment: instances are seed only), `docker-compose.yml` comments (GUI exposure already there; add DB source note), `docs/superpowers/specs/2026-12-25-web-gui-design.md` (NG3 pointer)
- Test: `tests/docs_contract.rs`

**Interfaces:** docs only.

- [ ] **Step 1: Add failing docs contract checks:** README contains `Instances` GUI section, DB source of truth/seed note, API key write-only/masked note, test connection, live apply without restart, empty `[[instances]]` allowed, backup `/data` note for keys.
- [ ] **Step 2: Run `cargo test --test docs_contract`; verify FAIL.**
- [ ] **Step 3: Update README/docs/example comments accurately.**
- [ ] **Step 4: Run `cargo fmt --check && cargo clippy -- -D warnings && cargo test`; expect PASS.**
- [ ] **Step 5: Commit** `git add README.md tests/docs_contract.rs config.toml.example docker-compose.yml docs/superpowers/specs/2026-12-25-web-gui-design.md && git commit -m "docs: document GUI-managed instances and finalize verification"`

## Self-Review Coverage

| Spec section | Task |
|---|---|
| §2 decisions | T1, T4 |
| §3 data model/seeding/config | T1 |
| §4 manager/redaction/health | T2 |
| §5 engine/poller | T3 |
| §6 GUI API/wiring | T4 |
| §7 frontend | T5 |
| §8 tests/docs | T1-T6 |
