# sonarri18n — Web GUI Design (Full Controls)

- Status: APPROVED (2026-12-25).
- Supersedes spec NG4 (no web UI) for this feature only.
- Existing spec remains authoritative elsewhere:
  `docs/superpowers/specs/2026-12-22-sonarri18n-design.md`.

## 1. Intent

Give the operator a browser view of ledger items, health, actions, and
live overrides. Give full controls with explicit confirmation: enable
enforce mode, re-check an item, force a remediation round, poll now,
delete a file through *arr, and edit live overrides. No Node toolchain.
One Rust binary and image.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. Login form with username and password from env vars.
- G2. Embedded HTML/CSS/JS served by axum; no separate frontend build.
- G3. Overview: mode, instances, health, counts, recent items/actions.
- G4. Items: filters, detail (verdict, reason, evidence, expected,
  actions, file checks), and controls (re-check, force remediation,
  delete file through *arr).
- G5. Live overrides stored in SQLite: engine mode (`dry_run`/`enforce`/
  inherit), per-title languages and check modes by ID or title, global
  or instance scope. Apply immediately; survive restart.
- G6. All controls require auth and CSRF header; destructive calls need
  explicit confirm; secrets never reach browser JSON or logs.

### Non-goals

- NG1. No raw config.toml editor; config stays read-only.
- NG2. No logs viewer in v1; show the `actions` audit table and item state.
- NG3. No edits to polling intervals, Hydra, notify, path_map, or probe
  settings from the GUI; those stay in config files. See
  `docs/superpowers/specs/2026-12-25-web-gui-instances-design.md`; that
  spec lifts NG3 for instance editing only.
- NG4. No multi-user accounts, roles, or password reset flows.

### Anti-goals

- AG1. A browser request causes mutation without valid session + CSRF.
- AG2. Secrets (API keys, webhook token, GUI password) appear in any
  GUI response, action detail, or log.
- AG3. A control bypasses engine guards, attempt caps, or recycle-bin
  warnings.
- AG4. GUI data can inject HTML or script (XSS).

## 3. Approaches

- **Chosen: embedded vanilla HTML/CSS/JS assets in the Rust binary.**
  axum serves `include_str!` assets. No Node build. Direct access to
  AppState, store, engine, health.
- Rejected: server-rendered templates (poor live updates, more route
  code for controls).
- Rejected: separate React/Vite SPA (extra build chain, no gain).

## 4. Configuration

Add optional section to config (`deny_unknown_fields`):

```toml
[gui]
enabled = false                       # default false; example config true
username_env = "SONARRI18N_GUI_USERNAME"
password_env = "SONARRI18N_GUI_PASSWORD"
session_ttl_secs = 86400              # > 0; default 86400
```

Validation:

- When `enabled = true`, both named env vars exist in the env map and
  are non-empty; else boot fails fast (`ConfigError::Validation`).
- `session_ttl_secs` must be > 0.
- GUI password env value enters `Config::secret_values`, `new_redact_set`,
  and the shared redaction set (AG2). Username is not a secret.
- `gui::routes()` is always merged in `router_with_redactor`; every GUI
  handler (static `/`, assets, all `/api/*`) returns 404 when the GUI
  runtime is absent (`enabled = false`). Effective behavior matches v1:
  `/` → 404 and `/api/*` → 404.
- Example config and compose enable the GUI and pass both env vars from
  `.env`. `.env.example` documents them.

## 5. Authentication and session

- All GUI handlers return 404 when the runtime is absent
  (`gui.enabled = false`); the router always merges `gui::routes()`.
- Credentials: env values resolved at boot into memory. Compare with a
  constant-time byte comparison (existing pattern). Failed login waits
  300 ms before replying. No lockout in v1 (documented limit).
- `POST /api/auth/login` body `{"username":"...","password":"..."}`.
  - 200: create 256-bit random session token; set cookie
    `sonarri18n_gui_session=<token>; HttpOnly; SameSite=Strict; Path=/`
    (no `Secure` flag; TLS is a reverse-proxy concern, documented).
    Response `{"authenticated":true,"username":"...","csrf_token":"..."}`.
  - 401 bad credentials.
- Sessions live in server memory (`Mutex<HashMap<token, Session>>`),
  expire after `session_ttl_secs` (checked on access, expired pruned).
  Restart logs users out. Each session carries a random 256-bit
  `csrf_token`.
- `GET /api/auth/session` → 200 `{"authenticated":true,"username":"...",
  "csrf_token":"..."}` or 401.
- `POST /api/auth/logout` → removes session; clears cookie; 200.
- All `/api/*` routes except login require a valid session cookie →
  else 401. All mutating methods (POST/PUT/DELETE) except login require
  header `X-CSRF-Token` equal to the session's `csrf_token` → else 403.
- Random tokens: use OS randomness via `getrandom = "0.4"` (existing
  lock/cache version 0.4.4) and `getrandom::fill(&mut bytes)` for token
  and CSRF bytes; hex-encoded. RNG error returns internal 500.
- Auth helper signatures:
  - `pub fn session_from_headers(rt: &GuiRuntime, headers: &axum::http::HeaderMap, now_ms: i64) -> Result<Session, ApiError>`
  - `pub fn require_auth(state: &AppState, headers: &axum::http::HeaderMap, now_ms: i64) -> Result<(Session, Arc<GuiRuntime>), ApiError>`
  - `pub fn require_csrf(rt: &GuiRuntime, headers: &axum::http::HeaderMap, session: &Session) -> Result<(), ApiError>`
  - `SessionStore::create(&self, username: &str, ttl_secs: u64, now_ms: i64) -> Result<Session, ApiError>`
  - `SessionStore::get_valid(&self, token: &str, now_ms: i64) -> Option<Session>`
  - `SessionStore::remove(&self, token: &str)`; `SessionStore::prune(&self, now_ms: i64)`

## 6. Live overrides and mode

### Storage (`migrations/0003_gui.sql`, idempotent `IF NOT EXISTS`)

```sql
CREATE TABLE IF NOT EXISTS gui_settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS gui_overrides (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope TEXT NOT NULL,            -- 'global' | 'instance'
  instance TEXT NOT NULL DEFAULT '',  -- '' for global; configured name for instance
  kind TEXT NOT NULL,             -- 'sonarr' | 'radarr'
  match_type TEXT NOT NULL,       -- 'id' | 'title'
  match_value TEXT NOT NULL,      -- digit id for 'id'; title for 'title'
  languages_json TEXT,            -- JSON array of normalised codes, or NULL
  check_mode TEXT,                -- 'audio'|'subtitles'|'any'|'all' or NULL
  updated_at INTEGER NOT NULL,
  UNIQUE(scope, instance, kind, match_type, match_value)
);
```

- `gui_settings` key `engine_mode` stores `dry_run` or `enforce`. Absent
  means inherit `config.engine.mode`.
- Validation on write: scope/kind/match_type enums; instance scope needs
  an existing configured instance of that kind; id match_value digits;
  title non-empty; languages (if present) non-empty and normalise via
  `normalise_config_language` (invalid → 400); check_mode valid; at least
  one of languages/check_mode present.
- Runtime state lives in `Arc<RwLock<LiveState>>` shared by Engine and
  GUI server. Boot loads it from `gui_settings` + `gui_overrides`.
  Every GUI write updates SQLite and the shared state in the same
  handler before returning 200.
- Concrete live types (all maps are kind-specific; the `kind` column
  separates `sonarr` and `radarr` maps and never cross-matches):
  ```rust
  pub struct LiveState {
      pub mode: Option<EngineMode>,
      pub overrides: LiveOverrides,
  }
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
  ```
  `load_live_state` fills global and instance maps per kind/match_type;
  `languages_json = null` rows only affect kind-specific check_mode
  maps and do not consume a language rank. `GET /api/overrides` rows
  include `kind` so the UI knows which kind map owns each override.

### Precedence (highest first)

- Mode: live `engine_mode` if set, else `config.engine.mode`. Effective
  mode is read at each engine entry and round decision.
- Language and check_mode overrides: same §7 total order as config,
  with live consulted before config at each rank:
  1. instance ID (live, then config)
  2. global ID (live, then config)
  3. instance title (live, then config)
  4. global title (live, then config)
  5. profile
  6. original language (if enabled)
  7. instance default
  8. global default
  9. none → `Unknown(no_expected_language)`
- Check mode follows the same ranks using kind-specific
  `sonarr_check_mode_ids`/`radarr_check_mode_ids` and
  `sonarr_check_mode_titles`/`radarr_check_mode_titles`, then instance
  default, then engine check_mode.
- Title match is case-insensitive exact title (same as config). ID and
  title lookups for both languages and check_mode use only the
  kind-specific maps for `input.kind`; `sonarr` and `radarr` maps never
  cross-match.
- `derive_languages` existing signature stays for compatibility; add
  `derive_languages_with_live(..., live: &LiveOverrides)` and have the
  old function call it with empty live. Engine uses the live version.
- Add `pub fn resolve_check_mode_with_live(input: &DerivationInput, config: &Config, instance: &InstanceConfig, live: &LiveOverrides) -> CheckMode`;
  `resolve_check_mode` is a wrapper calling it with empty live. Engine
  uses `resolve_check_mode_with_live` on BOTH the normal derive path
  (via `derive_languages_with_live`) and the incomplete-cache path.

## 7. Engine controls

Add public Engine methods (all take `now_ms`):

- `gui_recheck(item_key, now_ms) -> Result<ProcessResult, EngineError>`:
  refuse when item is leased/`InProgress` (409 at API). Otherwise reset
  `state=Pending`, `next_action_at=None`, clear lease/step fields, keep
  `remediation_attempts`, set `probe_retries=0`, then run normal
  `process_item`. Does not bypass guards. Works in either mode.
- `gui_force_remediate(item_key, now_ms)`: effective mode must be
  `Enforce` (else API 409 `dry_run_active`). Refuse when leased/
  `InProgress`. Clear lease/step fields, set `state=Pending`,
  `next_action_at=now_ms`, keep `remediation_attempts`; run
  `process_item`. Existing round-start guard, cap, and cooldown rules
  still apply (cap reached → normal `DoneExhausted`).
- `pub struct GuiDeleteResult { pub outcome: String, pub message: String }`
  (outcome exactly `"deleted" | "already_gone" | "rejected" | "error"`).
- `gui_delete_file(item_key, now_ms) -> Result<GuiDeleteResult, EngineError>`:
  missing item → `EngineError::ItemNotFound`; no `file_id` →
  `Conflict("no_file_id")` before any *arr call or action row; otherwise
  calls the instance *arr client `delete_file`. Mapping:
  - `DeleteOutcome::Deleted` → outcome `"deleted"`, action outcome
    `Success`, message `""`, detail `{"source":"gui"}`.
  - `DeleteOutcome::AlreadyGone` → outcome `"already_gone"`, action
    outcome `NoOp`, message `""`, detail `{"source":"gui"}`.
  - `DeleteOutcome::Rejected { status, message }` → outcome `"rejected"`,
    action outcome `Rejected`, message redacted, detail
    `{"source":"gui","status":status,"message":<redacted>}`.
  - `Err(ArrError)` with kind `ArrErrorKind::NotFound` → outcome
    `"already_gone"`, action outcome `NoOp`, message `""`, detail
    `{"source":"gui"}`.
  - Other `Err(ArrError)` → outcome `"error"`, action outcome `Error`,
    message redacted, detail `{"source":"gui"}` plus optional `"status"`
    when `error.status` is `Some` plus `"message":<redacted>`.
  Records an `actions` row step `delete_file`; does not change item
  state. Allowed in either mode because it is an explicit operator
  action, but API requires `confirm: "DELETE"`. Never unlinks files
  locally. HTTP delete handler returns 200 for all four outcome strings
  (guards return 404/409/400 as defined in §8).
- `POST /api/poll/now`: shared `Arc<tokio::sync::Notify>` trigger wakes
  the poller loop for an immediate sweep; 202 `{"triggered":true}`.
  Poller `run` selects on shutdown token, notify, and interval sleep.

## 8. HTTP API

All JSON. All `/api/*` require session (except login) and mutations
require CSRF header. Every GUI handler returns 404 `not_found` when
`state.gui` is `None`. Errors:
`{"error":"<code>","message":"<text>"}` with codes `unauthorized` 401,
`forbidden` 403, `not_found` 404, `bad_request` 400, `confirm_required`
400 (delete confirm missing/wrong), `conflict` 409, `item_busy` 409,
`dry_run_active` 409, `no_file_id` 409, `internal` 500. Messages
redacted.

### Static

- `GET /` → `index.html` (login form or app shell; auth checked by JS).
- `GET /assets/gui.css`, `GET /assets/gui.js` → embedded assets.
- All static handlers return 404 when GUI runtime is absent.

### Auth

- `POST /api/auth/login`, `GET /api/auth/session`,
  `POST /api/auth/logout` per §5.

### Views

Exact serializable view fields:

- `ItemView`: `item_key, instance, kind, media_id, title,
  episode_label, path, state, verdict, reason, evidence_source,
  expected (array), check_mode, probe_retries, remediation_attempts,
  guard_stops, next_action_at, cache_incomplete, annotation,
  updated_at`.
- `FileCheckView`: `file_fingerprint, verdict, reason, evidence_source,
  corroboration_json, at`.
- `ActionView`: `id, attempt_no, step, outcome, detail_json (redacted),
  at`.
- `OverrideView`: `id, scope, instance, kind, match_type, match_value,
  languages: Option<Vec<String>>, check_mode: Option<String>,
  updated_at`.
- `NotifyView`: `event` (stored event string), `state`, `reason`,
  `actions: Vec<String>`; serialized ProcessResult notifications use this
  shape (all strings redacted).

### Read

- `GET /api/overview` →
  ```json
  {
    "mode": "dry_run"|"enforce",
    "mode_source": "live"|"config",
    "config_mode": "dry_run"|"enforce",
    "gui": {"enabled": true, "session_ttl_secs": 86400},
    "instances": [{"name":"sonarr-main","kind":"sonarr",
      "base_url":"http://...","health":"ok"|"unreachable",
      "consecutive_failures":0,"next_poll_at_ms":null}],
    "counts": {"DonePass":12,"DoneUnknown":2,"WouldRemediate":1},
    "recent_actions": [ActionView...]
  }
  ```
  `counts` groups all ledger items by exact stored `items.state` strings
  (`Pending`, `InProgress`, `WaitingAction`, `DonePass`, `DoneUnknown`,
  `DoneExhausted`, `DoneManual`, `DoneGone`, `WouldRemediate`); the UI
  maps display labels. `health` uses `HealthRegistry::snapshot` (`Healthy`
  ok; others unreachable). `next_poll_at_ms` is `null` when
  `HealthSnapshot.next_poll_at_ms == 0`, else that exact value.
- `GET /api/items?instance=&state=&verdict=&limit=&offset=` →
  `{"items":[ItemView...],"total":N}`. Default limit 100, max 500.
- `GET /api/items/{item_key}` →
  `{"item": ItemView, "files":[FileCheckView...],
  "actions":[ActionView...]}`.
- `GET /api/actions?limit=` → recent actions across items:
  `{"actions":[{...,"item_key","title","kind","instance"}]}`.
- `GET /api/overrides` →
  `{"mode_override":"dry_run"|"enforce"|null,
  "overrides":[OverrideView...]}`; rows include `kind` so the UI knows
  which kind map owns each override.
- Config summary comes inside `/api/overview` only (`config_mode`,
  instances). No API keys or env secrets ever serialized.

### Mutations

- `POST /api/overrides/mode` body `{"mode":"dry_run"|"enforce"|"inherit"}`
  → set/delete `engine_mode` in DB + LiveState; 200
  `{"mode_override":"dry_run"|"enforce"|null,
  "overrides":[OverrideView...]}`.
- `POST /api/overrides` body `{scope,instance?,kind,match_type,
  match_value,languages?,check_mode?}` → upsert; 200
  `{"override": OverrideView}`.
- `DELETE /api/overrides/{id}` → 200 `{"deleted":true}` or 404.
- `POST /api/items/{item_key}/recheck` → 200 `{"item": ItemView,
  "notifications":[NotifyView...]}`; 409 `item_busy` if
  leased/InProgress; 404 unknown item.
- `POST /api/items/{item_key}/force-remediate` → 200 same shape; 409
  `dry_run_active` or `item_busy`, 404 unknown item.
- `POST /api/items/{item_key}/delete-file` body `{"confirm":"DELETE"}`
  → 200 `{"outcome":"deleted"|"already_gone"|"rejected"|"error",
  "message":"..."}` for every outcome (message redacted; guards: 400
  `confirm_required` if confirm missing/wrong, 409 `no_file_id`, 404
  unknown item).
- `POST /api/poll/now` → 202 `{"triggered":true}`.

## 9. GUI pages and behavior

Single-page app, vanilla JS, no external CDN (offline friendly).

- **Login view:** username, password, submit; error text; CSRF not needed
  for login.
- **Shell:** header `sonarri18n`, tabs Overview, Items, Overrides,
  Actions; logout button (`logout-btn`), poll-now button
  (`poll-now-btn`).
- **Overview:** mode banner (`ENFORCE` highlighted, shows live vs
  config); instance cards with health; state count tiles; recent actions.
- **Items:** filter inputs (instance, state, verdict); table of title,
  episode, instance, state, verdict, reason, attempts, updated; click
  opens detail panel; detail shows all ItemView fields, expected vs
  audio/subtitles not stored separately (show evidence_source,
  corroboration in detail if present), actions list, buttons: Re-check
  now, Force remediation, Delete file via *arr. Delete opens confirm
  dialog requiring typing `DELETE`. Buttons disabled while request runs.
- **Overrides:** effective mode selector (`mode-select`,
  `inherit`/`dry_run`/`enforce`) with warning text on enforce; override
  table with delete; add form (`override-form`): scope, instance (when
  instance), kind, match type, match value, languages comma list, check
  mode. Errors shown inline.
- **Actions:** recent actions table with detail_json pretty text.
- Delete dialog uses `delete-confirm-input` and `delete-confirm-btn`.
- Refresh active view every 5 seconds; use `textContent`/`replaceChildren()`
  only for data; never use `innerHTML`. Route substrings in gui.js cover
  all API routes in §8.

## 10. Safety, redaction, and tests

- Reuse `redact()` on all action detail/error messages before output.
  Never serialize config secrets. Never log session tokens, CSRF tokens,
  or passwords. RedactingMakeWriter covers logs.
- Session cookie HttpOnly, SameSite=Strict. CSRF double check on all
  mutations. Logout invalidates server session.
- GUI delete requires confirm string and records audit action; effective
  mode unrelated. README documents recycle-bin prerequisite.
- Tests:
  - Config `[gui]` defaults, validation failures, `secret_values` and
    `new_redact_set` include password env value; docker assets env map
    includes GUI credentials.
  - Store migration + live override CRUD + item list/filter/actions view
    queries; overview counts use raw state keys.
  - Auth: login ok/bad, 401/403 matrix (no cookie, bad cookie, missing
    CSRF, wrong CSRF), logout invalidation, expiry; disabled GUI 404s.
  - Overview/items/actions/overrides JSON contracts with temp store and
    mock clients; `next_poll_at_ms` null when 0; wrappers and view fields
    exact; secrets absent.
  - Engine live override precedence (instance ID > global ID > instance
    title > global title above config), kind-specific check_mode
    override on normal and incomplete-cache paths, mode override
    dry_run↔enforce; recheck/force/delete controls incl caps, 409
    dry_run_active, and `GuiDeleteResult` action/detail outcomes; poll
    trigger wakes poller.
  - Frontend asset content test: required tab labels, pinned ids, route
    substrings, confirm `DELETE`, `replaceChildren` present, no
    `innerHTML` usage.
  - Redaction test: password and arr keys never in GUI JSON or actions.

## 11. Deployment and docs

- `config.toml.example`: add `[gui] enabled = true` with default env
  names.
- `.env.example`: add `SONARRI18N_GUI_USERNAME=` and
  `SONARRI18N_GUI_PASSWORD=`.
- `docker-compose.yml`: pass both env vars with `${VAR:?...}` required
  when GUI is enabled in example config.
- README: new "Web GUI" section with login, pages, live overrides,
  controls, security notes (TLS proxy, no lockout), and warning that GUI
  delete needs *arr recycle bin.
