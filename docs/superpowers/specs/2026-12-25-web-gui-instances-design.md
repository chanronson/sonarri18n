# sonarri18n — GUI-Managed Instances Design

- Status: APPROVED (2026-12-25).
- Extends `2026-12-25-web-gui-design.md` (NG3 instance editing lifted).
- Existing spec remains authoritative elsewhere.

## 1. Intent

Let the operator add, edit, test, and delete Sonarr/Radarr connection
instances in the web GUI, like a connection list in Resolvarr. Changes
apply live without restart. API keys are write-only.

## 2. Decisions (user-approved)

- **DB is source of truth.** First boot copies `config.toml` `[[instances]]`
  into SQLite if no instances exist and the seed marker is absent.
  After that, `config.toml` `[[instances]]` is ignored.
- **API keys are write-only in SQLite.** API returns only `api_key_set`.
  Update with omitted/empty key keeps the old key. New keys enter the
  live redaction set immediately. DB file stays in `/data` with container
  permissions (documented limit: no encryption at rest).

## 3. Data model

`migrations/0004_instances.sql` (idempotent `IF NOT EXISTS`):

```sql
CREATE TABLE IF NOT EXISTS gui_instances (
  name TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  base_url TEXT NOT NULL,
  url_base TEXT NOT NULL DEFAULT '',
  api_key TEXT NOT NULL,
  default_languages_json TEXT,
  check_mode TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
```

- `meta` key `instances_seeded = "1"` marks seeding done.
- `Store` methods:
  - `seed_gui_instances_if_needed(&self, seeds: &[GuiInstanceSeed], now_ms: i64) -> Result<bool, StoreError>`:
    inside `BEGIN IMMEDIATE`, if `meta.instances_seeded` absent: insert seeds
    only when `gui_instances` is empty; set `instances_seeded=1`. Returns
    true when it performed seeding.
  - `list_gui_instances(&self) -> Result<Vec<GuiInstanceRow>, StoreError>`
  - `get_gui_instance(&self, name: &str) -> Result<Option<GuiInstanceRow>, StoreError>`
  - `upsert_gui_instance(&self, write: &GuiInstanceWrite, now_ms: i64) -> Result<GuiInstanceRow, StoreError>`
  - `delete_gui_instance(&self, name: &str) -> Result<bool, StoreError>`
- `GuiInstanceRow { name, kind, base_url, url_base, api_key, default_languages_json, check_mode, created_at, updated_at }`.
- `GuiInstanceWrite { name, kind, base_url, url_base, api_key: Option<String>, default_languages_json: Option<String>, check_mode: Option<String> }`:
  create requires `Some(non-empty)` key; update with `None` keeps stored key.
- Config change: `[[instances]]` may be empty (GUI-only deployments). Config
  validation of each present instance stays. `Config::instance_api_key(&self, name: &str, env: &HashMap<String,String>) -> Result<Option<String>, ConfigError>`
  resolves the seed key from env for seeding.
- Seed rows: from `config.instances` until seeded; key resolved from env.

## 4. Runtime instance manager

`src/instances.rs`:

```rust
pub struct InstanceEntry {
    pub config: InstanceConfig,
    pub api_key: String, // secret; custom Debug shows REDACTED
    pub client: Arc<dyn ArrClient>,
}
pub struct InstanceManager {
    entries: RwLock<BTreeMap<String, Arc<InstanceEntry>>>,
    health: Arc<HealthRegistry>,
    redactor: Arc<RedactSet>,
    http_timeout: Duration,
}
```

- `InstanceManager::new(health: Arc<HealthRegistry>, redactor: Arc<RedactSet>) -> Arc<Self>`.
- `upsert_config(&self, config: InstanceConfig, api_key: String) -> Result<Arc<InstanceEntry>, ArrError-like string/InstanceError>`:
  - Adds `api_key` to `redactor` live secrets.
  - Ensures health tracker (`health.register(name)`).
  - Builds `HttpArrClient::new(&config, api_key, http)` with redactor,
    wraps with `HealthyArrClient` using tracker; stores entry.
- `remove(&self, name: &str) -> Option<Arc<InstanceEntry>>`: removes entry and
  calls `health.unregister(name)` (new method removes tracker + queued events).
- `configs(&self) -> Vec<InstanceConfig>`, `get(&self, name) -> Option<Arc<InstanceEntry>>`,
  `client(&self, name) -> Option<Arc<dyn ArrClient>>`, `clients_snapshot() -> HashMap<String, Arc<dyn ArrClient>>`.
- `test_connection(&self, config: &InstanceConfig, api_key: String) -> Result<TestConnectionResult, String>`:
  build temporary `HttpArrClient` (NOT health-wrapped) with 10 s timeout;
  call `api_version()` then `status()`; return `TestConnectionResult { ok, version, app_name, error: Option<String> }`
  with `error` redacted. Never logs or stores the key.

Health registry additions:
- `pub fn unregister(&self, instance: &str)` removes tracker and drops queued
  events for that instance.
- `pub fn instance_names(&self) -> Vec<String>` (not required if GUI uses manager).

Redaction additions:
- `RedactSet` becomes internally shared and mutable: `secrets: Arc<RwLock<Vec<String>>>`;
  `pub fn add_secret(&self, secret: String)` (ignores empty/duplicates);
  `pub fn secrets(&self) -> Vec<String>` (returns clone). Keep Clone shares
  the same inner set; PartialEq compares values; Debug prints values.
  `from_values`, `empty`, `redact`, `new_redact_set` behavior unchanged.

## 5. Engine and poller integration

- `Engine` replaces `arr_clients: HashMap` with `instances: Arc<InstanceManager>`
  (constructed in `Engine::new` from `config.instances` + passed client map
  when no manager is attached, preserving existing tests).
- `Engine::with_instance_manager(mut self, manager: Arc<InstanceManager>) -> Self`.
- `Engine::instance_manager(&self) -> Arc<InstanceManager>`.
- Replace `self.config.instance_by_name(name)` and `self.arr_clients.get(name)`
  with manager lookups (`config(name)`, `client(name)`, `configs()`).
- `Engine::new` cache load and `refresh_instance_cache_at` iterate
  manager configs/clients.
- New public methods:
  - `pub async fn reload_instance_cache(&self, name: &str, now_ms: i64)`:
    clear that instance's cache entry and load languages/profiles/formats
    through manager client; complete only when all succeed; log failures.
  - `pub fn forget_instance_cache(&self, name: &str)`: remove caches.
- Poller: `sweep_once` and `ingest_instance` read instances and clients from
  `self.engine.instance_manager()`; health backoff from existing registry.
  Existing `Poller::new` signature unchanged.
- GUI overview instances come from manager configs + health snapshots.
- GUI override validation checks manager config kind for instance scope.
- Engine accept/process use manager instance config/client; unknown instance
  behaves as before (`UnknownInstance` / no client).

## 6. GUI instance API

All routes require session; POST/PUT/DELETE require CSRF header. Errors use
existing `{error,message}` shape; validation errors 400 `bad_request`;
missing instance 404 `not_found`; duplicate create 409 `conflict`.

- `GET /api/instances` → `{"instances":[InstanceView...]}` ordered by name.
- `POST /api/instances` body `InstanceInput`:
  ```json
  {"name":"sonarr-main","kind":"sonarr","base_url":"http://sonarr:8989",
   "url_base":"","api_key":"...","default_languages":["en"],"check_mode":"any"}
  ```
  `default_languages`/`check_mode` optional/nullable. 200 `{"instance": InstanceView}`.
- `PUT /api/instances/{name}` same body (name in path; body name optional
  must match if present). `api_key` omitted/null/empty keeps stored key.
  200 `{"instance": InstanceView}`; 404 unknown.
- `DELETE /api/instances/{name}` → 200 `{"deleted":true}` or 404. Removes
  DB row, manager entry, health tracker, engine cache. Does not remove
  existing ledger items/actions.
- `POST /api/instances/test` body `InstanceInput` with `name` optional;
  `api_key` optional: when empty and `name` matches stored instance, use
  stored key; else require non-empty. Validation of URL/kind/name rules
  applies (default_languages/check_mode validated too). Always 200:
  `{"ok":true,"version":"...","app_name":"..."}` or
  `{"ok":false,"error":"<redacted>"}`.
- `InstanceView { name, kind, base_url, url_base, default_languages:
  Option<Vec<String>>, check_mode: Option<String>, api_key_set: bool,
  health: "ok"|"unreachable", consecutive_failures, next_poll_at_ms:
  Option<i64> }` — api_key never included.
- Validation: name matches existing instance name regex and is not the
  reserved literal `test`; unique on create;
  kind sonarr|radarr; base_url http/https; url_base empty or starts `/`
  (trim trailing slash; reuse config validation helper); languages
  non-empty if present, normalise via `normalise_config_language`;
  check_mode valid; api_key non-empty on create.
- On create/update: write DB; update manager; run `api_version/status`
  on new client to set health boot outcome (`record_boot`); on create call
  `engine.reload_instance_cache(name, now_ms)`; on update also reload;
  on delete `manager.remove`, `engine.forget_instance_cache`.
  Notifications for health transitions flow through existing drain paths.

## 7. Frontend

Add `Instances` tab to the SPA (between Overview and Items):
- Table: name, kind, base URL, health, API key set (`yes`/`no`), actions.
- Add/Edit form (`instance-form`) with fields ids: `instance-name`,
  `instance-kind`, `instance-base-url`, `instance-url-base`,
  `instance-api-key` (password, blank on edit keeps key),
  `instance-default-languages` (comma list), `instance-check-mode`;
  buttons `instance-test-btn`, `instance-save-btn`.
- Test connection shows success version/app name or redacted error.
- Delete button opens confirm dialog requiring typing `DELETE` or simple
  confirm; plan uses confirm button `instance-delete-confirm-btn` in dialog.
- All server data rendered with `createElement`/`textContent`.

## 8. Tests and acceptance

- Store: migration idempotent, seeding only once, empty table + marker,
  upsert keeps key when None, delete; config empty instances allowed.
- Redaction: adding secret dynamically redacts in existing RedactSet clones;
  health unregister removes tracker/events.
- Manager: upsert creates wrapped client/tracker, remove cleans, test
  connection success/failure redacted, API key absent from Debug.
- Engine/poller: manager lookup used after add; reload cache loads new
  instance; forget clears; poller sweeps newly added instance from manager;
  existing tests updated for manager default.
- GUI API: auth/CSRF required; CRUD + validation + masked key; test endpoint
  with stored/new key; create/update/delete changes runtime manager and
  overview; delete removes from list/health; no key in any response.
- Frontend assets: Instances tab ids/strings; no innerHTML.
- Docs contract: README GUI instances section, compose comment, config
  empty instances note.
- Full suite green; fmt/clippy clean.
