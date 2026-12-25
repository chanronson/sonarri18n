# Library Scan Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add on-demand scanning of existing Sonarr and Radarr library files into the normal language probe and verdict flow.

**Architecture:** Add *arr list reads for episode files and movie files. Map each file to a payload, create or revive a ledger row through an engine queue method, and let the normal poller process due rows under the live engine mode. Add a generic authenticated GUI endpoint and a header control.

**Tech Stack:** Rust, Tokio, reqwest, serde, axum, SQLite/sqlx, wiremock, vanilla JS.

**Spec:** docs/superpowers/specs/2026-12-25-library-scan-design.md

## Global Constraints

- Config structs use serde `deny_unknown_fields`; API response structs never deny unknown fields.
- Mutating *arr and Hydra calls run only when the effective mode is `enforce`; `dry_run` makes zero mutating calls.
- Scan uses only `GET /api/v3/episodefile` and `GET /api/v3/moviefile` plus existing read APIs.
- Scan endpoint requires session cookie auth and `X-CSRF-Token`; disabled GUI returns 404.
- Keep API keys, passwords, webhook tokens, and Hydra keys out of responses and logs.
- Preserve `remediation_attempts`, `download_id`, and `history_id` during scan revival.
- `DonePass` with the same file fingerprint is never reset.
- Active leases, `InProgress`, and `WaitingAction` rows are not reset.
- New and revived no-`downloadId` rows use annotation `library_scan` so probe is not skipped as manual import.
- Never use `innerHTML` in GUI JS; data uses `textContent` and `replaceChildren`.

## Review Focus

1. A scanned file with no `downloadId` must probe, not become `DoneManual`.
2. An existing row with `download_id`, `history_id`, or remediation attempts must keep them across scan revival.
3. `dry_run` must make no mutation during scan or the following probe verdict.
4. A file-list error on one instance must not stop scans or queueing for other instances.
5. A malformed file entry (missing path, parent ID, or episode IDs) must count as failed and not create a partial row.

---

### Task 1: *arr Library List Reads

**Files:**
- Modify: `src/arr/types.rs`
- Modify: `src/arr/client.rs`
- Modify: `src/health.rs`
- Modify: `tests/arr_reads_files.rs`
- Create: `tests/fixtures/arr/episodefiles.json`
- Create: `tests/fixtures/arr/moviefiles.json`

**Interfaces:**
- Add to `EpisodeFile`: `pub series_id: Option<i64>`, `pub season_number: Option<i32>`, `pub episode_number: Option<i32>` with defaulted camelCase/snake_case aliases and tolerant numeric deserializers.
- Add to `MovieFile`: `pub movie_id: Option<i64>` with defaulted camelCase/snake_case alias and tolerant numeric deserializer.
- Add defaulted trait methods on `ArrClient`:
  - `async fn episode_files(&self) -> Result<Vec<EpisodeFile>, ArrError>`
  - `async fn movie_files(&self) -> Result<Vec<MovieFile>, ArrError>`
  Defaults return `Err(ArrError::unsupported(...))`.
- `HttpArrClient` implements both with `GET /episodefile` and `GET /moviefile`, using a tolerant list reader accepting array, single object, `null`, or envelope `{records|items: [...]}`.
- `HealthyArrClient` delegates both and calls `self.record` on each result.

- [ ] **Step 1: Write failing tests** in `tests/arr_reads_files.rs`:
  - `library_list_reads_tolerate_array_envelope_and_single` mounts `/api/v3/episodefile` returning `episodefiles.json`, plus a second server returning `{"records":[fixture]}` and a single object; assert IDs, `series_id`, `season_number`, `episode_number`.
  - Mount `/api/v3/moviefile` with array and envelope; assert `movie_id`.
  - Assert exact GET paths and `X-Api-Key` with `assert_v3_request`.
- [ ] **Step 2: Run `cargo test --test arr_reads_files`; expect compile/test failure.**
- [ ] **Step 3: Implement fields, trait defaults, HTTP list reader, and health delegation.**
- [ ] **Step 4: Run `cargo test --test arr_reads_files --test health_notify --test force_import_client`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/arr src/health.rs tests/arr_reads_files.rs tests/fixtures/arr/episodefiles.json tests/fixtures/arr/moviefiles.json && git commit -m "feat: add arr library file list reads"`

---

### Task 2: Engine Library Queue and Probe Guard

**Files:**
- Modify: `src/engine.rs`
- Create: `src/library.rs`
- Modify: `src/lib.rs`
- Create: `tests/library_queue.rs`

**Interfaces:**
- `pub enum LibraryQueueOutcome { Created, Revived, Unchanged }` in `src/library.rs`.
- Refactor shared payload derivation from `accept_download` into a private engine helper returning `(expected_json, check_mode, cache_incomplete, FileIdentity)`.
- Add `pub async fn queue_library_file(&self, payload: &DownloadPayload, now_ms: i64) -> Result<LibraryQueueOutcome, EngineError>` on `Engine`.
  - New row: insert `Pending` with `annotation = Some("library_scan")`, `download_id` and `history_id` from payload (normally `None`).
  - Existing row: get by `payload.item_key`; active/future `InProgress` lease, any `InProgress`, `WaitingAction`, or `Pending` returns `Unchanged`.
  - Existing `DonePass` with equal fingerprint returns `Unchanged`.
  - Other existing rows with equal fingerprint revive to `Pending`.
  - Any non-busy existing row with a different fingerprint installs the new identity and revives to `Pending`.
  - Revival keeps `remediation_attempts`, `download_id`, `history_id`; resets `probe_retries`; clears verdict/reason/evidence/corroboration, lease, step, resume, command, search, round, and `next_action_at`; changed fingerprint also resets `guard_stops`.
  - Set `annotation = Some("library_scan")` if the resulting row has no non-empty `download_id`, else keep the row's existing annotation.
- In `process_claimed`, the manual-import guard marks `DoneManual` when `download_id` is absent/blank only when `annotation != Some("library_scan")`.

- [ ] **Step 1: Write failing tests** in `tests/library_queue.rs` with a scripted `ArrClient`:
  - `queue_creates_pending_library_row_with_annotation_and_expected_languages` uses language/profile cache data to assert expected JSON, `Pending`, file fields, and `annotation == Some("library_scan")`.
  - `queued_library_row_probes_without_download_id` uses a fake ffprobe returning expected audio and asserts `DonePass`, not `DoneManual`.
  - `queue_preserves_links_and_attempts_when_reviving_done_manual` seeds `DoneManual` with `download_id = Some("dl-old")`, `history_id = Some(7)`, `remediation_attempts = 2`, same fingerprint; assert revived `Pending`, preserved values, `probe_retries = 0`, cleared verdict.
  - `queue_keeps_done_pass_same_fingerprint_and_pending_rows` asserts `Unchanged` and unchanged state.
  - `queue_revives_changed_fingerprint_and_resets_guard_stops` seeds `DonePass` with different fingerprint and `guard_stops = 2`; assert `Revived`, `Pending`, `guard_stops = 0`, old links preserved.
  - `queue_leaves_busy_in_progress_and_waiting_rows` seeds expired/future leases and `WaitingAction`; assert `Unchanged`.
  - `queue_rechecks_busy_state_at_write_time` covers a row that becomes busy before revival write; assert no reset of lease/state.
  - `queue_with_download_id_keeps_existing_annotation`.
- [ ] **Step 2: Run `cargo test --test library_queue`; expect failure.**
- [ ] **Step 3: Implement helper refactor, queue method, module export, and manual guard exception.**
- [ ] **Step 4: Run `cargo test --test library_queue --test engine_dry_run --test remediation_resume`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/engine.rs src/library.rs src/lib.rs tests/library_queue.rs && git commit -m "feat: queue scanned library files through engine"`

---

### Task 3: Library Scanner and Mode Tests

**Files:**
- Modify: `src/library.rs`
- Create: `tests/library_scan.rs`

**Interfaces:**
- Public report types in `src/library.rs`:
  - `LibraryInstanceReport { pub instance: String, pub kind: String, pub scanned: usize, pub created: usize, pub revived: usize, pub unchanged: usize, pub failed: usize, pub error: Option<String> }`
  - `LibraryScanReport { pub scanned: usize, pub created: usize, pub revived: usize, pub unchanged: usize, pub failed: usize, pub instances: Vec<LibraryInstanceReport> }` with `Default, Debug, Clone, PartialEq, Eq, Serialize`.
- `pub async fn scan_library(engine: &Engine, redactor: &RedactSet, now_ms: i64) -> LibraryScanReport`.
  - Loop `engine.instance_manager().configs()` in deterministic order (manager map is ordered); skip no client with instance `error`.
  - Sonarr: `episode_files()`; map with series ID fallback (`episode(id)`), episode IDs fallback (`episodes_for_series(series_id)` cached), season/episode label, and `series(series_id)` cached.
  - Radarr: `movie_files()`; map with `movie_id` and `movie(movie_id)` cached.
  - Skip and count failed for empty path, missing parent ID, unresolved episode IDs, or metadata read error; log warning.
  - Call `engine.queue_library_file`; count `Created`, `Revived`, `Unchanged`; increment failed and redact error text on queue error.
  - List read error sets `error` (redacted), leaves counters zero, and continues other instances.
- Add pure helpers `sonarr_payload` and `radarr_payload` if useful for direct unit assertions; keep file mapping testable without HTTP.

- [ ] **Step 1: Write failing tests** in `tests/library_scan.rs`:
  - `scan_sonarr_maps_episode_files_and_creates_items` sets series metadata, two episode files including one using `episodes_for_series` fallback; asserts report counts, keys, labels, expected, `Pending`, and annotation.
  - `scan_radarr_maps_movie_files_and_creates_items` asserts movie key, no episode IDs, title, expected.
  - `scan_counts_malformed_files_as_failed_without_rows` covers missing path, missing parent ID, missing episode IDs, and metadata error.
  - `scan_isolates_instance_list_errors_and_continues` gives one instance a list error and another files; asserts error text redacted and other counts queued.
  - `scan_is_idempotent_for_done_pass_and_revives_done_manual` calls scan twice; second scan shows unchanged for processed/pass or pending; a seeded `DoneManual` row revives.
  - `scanned_mismatch_respects_dry_run_and_enforce` with fake ffprobe Japanese audio and expected English:
    - dry-run `process_item` reaches `WouldRemediate` and scripted fake has zero mutating calls.
    - enforce `process_item` starts normal remediation (use remediation flags with fake mutating methods recording calls; assert at least one mutation happens under enforce).
- [ ] **Step 2: Run `cargo test --test library_scan --test library_queue`; expect failure.**
- [ ] **Step 3: Implement scanner, caches, mapping, redaction, and report aggregation.**
- [ ] **Step 4: Run `cargo test --test library_scan`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/library.rs tests/library_scan.rs && git commit -m "feat: scan arr libraries into ledger"`

---

### Task 4: GUI Scan Control and HTTP Route

**Files:**
- Modify: `src/gui/mod.rs`
- Modify: `src/gui/assets/index.html`
- Modify: `src/gui/assets/gui.js`
- Modify: `README.md`
- Create: `tests/gui_library_scan.rs`
- Modify: `tests/gui_assets.rs`
- Modify: `tests/docs_contract.rs`

**Interfaces:**
- Route `POST /api/library/scan`:
  - `require_auth`, `require_csrf`, disabled GUI 404 via `require_gui`.
  - Call `library::scan_library(&state.engine, &rt.redactor, now_ms()).await`.
  - `state.poll_trigger.notify_one()`.
  - Return `202` JSON with `triggered: true`, top-level counts, and `instances` rows with redacted `error` (all errors already redacted through scanner; redact again before response).
- GUI HTML header adds `<button type="button" id="scan-library-btn">Scan library</button>` and `<span id="library-scan-status" class="muted"></span>`.
- GUI JS:
  - Add dom refs and `libraryScanBusy` state; disable `scan-library-btn` during request.
  - Add click handler calling `POST /api/library/scan`; show `Library scan: N scanned, N created, N revived, N unchanged, N failed.` plus instance error count or messages; call `refreshActiveView(false)`; show API errors through `showError`.
  - `showLogin` clears `library-scan-status` and resets busy/button state.
- README:
  - Add `### Library scan` under Web GUI or main features and `## Library scan` section: button, *arr list reads, create/revive rules, poller trigger, mode behavior, no scheduled scan, no *arr mutation from scan, missing metadata failures, annotation/manual-import note.
  - Update known limits if useful.
- Tests:
  - `tests/gui_library_scan.rs` starts server with scripted clients (like `gui_controls`), logs in:
    - unauthenticated → 401; missing CSRF → 403; disabled GUI → 404; valid request → 202 shape with counts and `triggered: true`; ledger rows exist; poller trigger notified (start poller or observe via a listener? Use `poll_trigger.notified()` timeout or spawned poller; assert rows processed/trigger).
    - instance error response redacts secret strings (scripted error contains API key).
  - `tests/gui_assets.rs`: require `scan-library-btn`, `library-scan-status`, `/api/library/scan` route.
  - `tests/docs_contract.rs`: require README library scan section/phrases.

- [ ] **Step 1: Write failing tests** in `tests/gui_library_scan.rs`, `tests/gui_assets.rs`, and `tests/docs_contract.rs`.
- [ ] **Step 2: Run `cargo test --test gui_library_scan --test gui_assets --test docs_contract`; expect failure.**
- [ ] **Step 3: Implement route, assets, JS, README, and contract updates.**
- [ ] **Step 4: Run `cargo test --test gui_library_scan --test gui_assets --test docs_contract --test gui_auth --test gui_controls`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/gui tests/gui_library_scan.rs tests/gui_assets.rs tests/docs_contract.rs README.md && git commit -m "feat: add GUI library scan control"`

---

### Task 5: Full Verification Gate

**Files:**
- Test/verify only; fix regressions in owned files if any.

- [ ] **Step 1: Run `cargo fmt --check`; fix with `cargo fmt` if needed.**
- [ ] **Step 2: Run `cargo clippy --all-targets -- -D warnings`; fix warnings.**
- [ ] **Step 3: Run `cargo test`; all tests pass.**
- [ ] **Step 4: Update spec status/notes if implementation differs; commit any fixes.**
