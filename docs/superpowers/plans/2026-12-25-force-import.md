# Force Import Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add headless force import for stuck Sonarr and Radarr queue items, with no notification feature.

**Architecture:** Extend the tolerant *arr v3 client with queue status fields plus queue delete, downloaded-scan, manual-import lookup, and manual-import command methods. Add a `force_import` module with pure mapping logic and a per-instance runner. Call the runner from each poll sweep under the live effective engine mode.

**Tech Stack:** Rust, Tokio, reqwest, serde, wiremock.

**Spec:** docs/superpowers/specs/2026-12-25-force-import-design.md

## Global Constraints

- Config structs use serde `deny_unknown_fields`; API response structs never deny unknown fields.
- Mutating calls run only when effective mode is `enforce`; `dry_run` makes zero mutating calls.
- No notification feature: logs only, no notify dispatch.
- Supports both `InstanceKind::Sonarr` and `InstanceKind::Radarr`.
- Scan command names: `DownloadedEpisodesScan` (Sonarr), `DownloadedMoviesScan` (Radarr), `ManualImport` (both).
- Queue delete query: `removeFromClient=true` and `blocklist=false` on stuck delete paths.
- Manual import scan paths: `outputPath`, then its parent, skipping empty and `/`.
- Candidate match: `candidate.path.contains(outputPath)` OR `candidate.download_id == queue.download_id`.
- `force_import.enabled` defaults to `true`.

## Review Focus

1. Radarr queue and manual-import candidates use `movieId` / `movie.id`, not Sonarr fields.
2. A failed manual-import lookup must not delete the queue item as an empty folder.
3. Dry-run must call no delete, scan command, or manual-import command.
4. A handled queue item is not reprocessed on the next sweep in the same mode.
5. Secrets stay out of errors through the existing HTTP sanitization.

---

### Task 1: *arr Force Import Client Contract

**Files:**
- Modify: `src/arr/types.rs`
- Modify: `src/arr/client.rs`
- Modify: `src/arr/mod.rs`
- Modify: `src/health.rs`
- Modify: `tests/arr_reads_files.rs`
- Modify: existing test queue literals in `tests/remediation_matrix.rs`, `tests/hydra_fallback.rs`, `tests/engine_dry_run.rs`, `tests/remediation_resume.rs`
- Create: `tests/fixtures/arr/queue_sonarr_force.json`, `tests/fixtures/arr/queue_radarr_force.json`, `tests/fixtures/arr/manualimport_sonarr.json`, `tests/fixtures/arr/manualimport_radarr.json`
- Test: `tests/force_import_client.rs`

**Interfaces:**
- Consumes: existing `ArrClient`, `HttpArrClient`, `HealthyArrClient`, `ArrError`, `InstanceKind`, `LanguageRef`.
- Produces in `src/arr/types.rs`:
  - `QueueStatusMessage { pub title: String, pub messages: Vec<String> }` with tolerant deserialization of `messages` array and string entries.
  - Extend `QueueItem` with defaulted fields: `tracked_download_state: Option<String>` (`trackedDownloadState`/`tracked_download_state`), `output_path: Option<String>` (`outputPath`/`output_path`), `series_id: Option<i64>` (`seriesId`/`series_id`), `episode_id: Option<i64>` (`episodeId`/`episode_id`), `movie_id: Option<i64>` (`movieId`/`movie_id`), `status_messages: Vec<QueueStatusMessage>` (`statusMessages`/`status_messages`). Keep existing fields unchanged.
  - `IdRef { pub id: Option<i64> }` with tolerant object/number/string/id deserialization.
  - `ManualImportCandidate { pub path: String, pub folder_path: Option<String>, pub download_id: Option<String>, pub series_id: Option<i64>, pub movie_id: Option<i64>, pub episode_ids: Vec<i64>, pub series: Option<IdRef>, pub movie: Option<IdRef>, pub episodes: Vec<IdRef>, pub quality: Option<serde_json::Value>, pub languages: Option<serde_json::Value>, pub release_group: Option<String> }` all fields defaulted and tolerant; camelCase aliases and snake_case aliases.
  - `ManualImportFile { pub path: String, pub folder_path: Option<String>, pub import_mode: String, pub series_id: Option<i64>, pub episode_ids: Option<Vec<i64>>, pub movie_id: Option<i64>, pub quality: Option<serde_json::Value>, pub languages: Option<serde_json::Value>, pub release_group: Option<String>, pub download_id: Option<String> }` with `#[serde(rename_all = "camelCase")]` and `skip_serializing_if = "Option::is_none"` on optional fields.
- Produces on `ArrClient` with default `Err(ArrError::unsupported(...))` implementations:
  - `async fn delete_queue_item(&self, queue_id: i64, remove_from_client: bool, blocklist: bool) -> Result<(), ArrError>`
  - `async fn scan_downloaded(&self, kind: InstanceKind, path: &str, download_client_id: Option<&str>, import_mode: &str) -> Result<(), ArrError>`
  - `async fn manual_import_candidates(&self, folder: &str) -> Result<Vec<ManualImportCandidate>, ArrError>`
  - `async fn manual_import(&self, files: &[ManualImportFile]) -> Result<(), ArrError>`
- Re-export all new public types from `src/arr/mod.rs`.
- `HealthyArrClient` delegates all four new methods through `self.inner` and calls `self.record` on each result.
- `HttpArrClient`:
  - `delete_queue_item`: `DELETE {v3_base}/queue/{id}?removeFromClient=<true|false>&blocklist=<true|false>` with `X-Api-Key`.
  - `scan_downloaded`: `POST {v3_base}/command` with `{"name": <kind scan name>, "path": path, "downloadClientId": download_client_id, "importMode": import_mode}`; accept any 2xx body.
  - `manual_import_candidates`: `GET {v3_base}/manualimport?folder=<encoded>&filterExistingFiles=false`; parse array, null, `{records|items:[...]}`, or single object tolerantly; use `invalid_json_error` on bad JSON.
  - `manual_import`: `POST {v3_base}/command` with `{"name":"ManualImport","files":files}`; accept any 2xx body.

- [ ] **Step 1: Write failing wiremock tests** in `tests/force_import_client.rs`:
  - `queue_reads_sonarr_and_radarr_force_fields` using the two queue fixtures; assert outputPath, trackedDownloadState, statusMessages messages, seriesId/episodeId and movieId parse.
  - `delete_queue_item_sends_remove_and_blocklist_flags` with wiremock DELETE `/api/v3/queue/77` and query params; assert 200 is Ok and 500 is Err with sanitized body.
  - `scan_downloaded_uses_kind_command_name` for Sonarr and Radarr; inspect JSON body for `name`, `path`, `downloadClientId`, `importMode`. Assert null `downloadClientId` is sent when None.
  - `manual_import_candidates_encodes_folder_and_parses_variants` using both fixtures and asserting query params `folder` and `filterExistingFiles=false`.
  - `manual_import_posts_files_payload` for Sonarr and Radarr file maps; assert body `{"name":"ManualImport","files":[...]}`.
  - Update `reads_files_history_and_queue_with_tolerant_shapes` to assert unknown fields are tolerated and existing fields still parse.
- [ ] **Step 2: Run `cargo test --test force_import_client` and verify new tests fail to compile/run.**
- [ ] **Step 3: Implement types, trait defaults, `HttpArrClient` methods, `HealthyArrClient` delegation, re-exports, fixtures, and fix existing `QueueItem` literals by adding `..QueueItem::default()` or the new defaulted fields.**
- [ ] **Step 4: Run `cargo test --test force_import_client --test arr_reads_files` and `cargo test --no-run`; expect PASS/compile.**
- [ ] **Step 5: Commit** `git add src/arr src/health.rs tests/force_import_client.rs tests/fixtures/arr tests/arr_reads_files.rs tests/remediation_matrix.rs tests/hydra_fallback.rs tests/engine_dry_run.rs tests/remediation_resume.rs && git commit -m "feat: add *arr force import client methods"`

---

### Task 2: Force Import Logic and Module

**Files:**
- Modify: `src/config.rs`
- Modify: `tests/config_validation.rs`
- Create: `src/force_import.rs`
- Modify: `src/lib.rs`
- Test: `tests/force_import.rs`

**Interfaces:**
- Consumes: Task 1 client methods and types; `InstanceConfig`, `InstanceKind`, `EngineMode` (not in module runner; runner takes `enforce: bool`).
- Produces in `src/config.rs`:
  - `ForceImportConfig { pub enabled: bool }` with `Default { enabled: true }`.
  - `Config.force_import: ForceImportConfig` (`#[serde(deny_unknown_fields, default)]`).
- Produces in `src/force_import.rs`:
  - `pub fn is_stuck(item: &QueueItem) -> bool`
  - `pub fn is_no_files_error(item: &QueueItem) -> bool`
  - `pub fn scan_paths(folder_path: &str) -> Vec<String>`
  - `pub fn candidate_matches(candidate: &ManualImportCandidate, folder_path: &str, download_client_id: Option<&str>) -> bool`
  - `pub fn candidate_to_file(candidate: &ManualImportCandidate, kind: InstanceKind, queue_series_id: Option<i64>, queue_movie_id: Option<i64>, queue_episode_ids: &[i64], queue_download_id: Option<&str>) -> Option<ManualImportFile>`
  - `pub struct ForceImporter` with `pub fn new() -> Self` and `pub async fn process_instance(&self, instance: &InstanceConfig, client: &std::sync::Arc<dyn ArrClient>, enforce: bool) -> Result<ForceImportReport, ArrError>`.
  - `ForceImportReport { pub scanned: usize, pub handled: usize, pub manual_imports: usize, pub deleted: usize, pub planned: usize, pub failures: usize }` with `Default, Debug, Clone, PartialEq, Eq`.
- Behavior:
  - `is_stuck`: case-insensitive tracked state in warning/error/importPending/importBlocked, or status == completed.
  - `is_no_files_error`: any status message contains `no files` or `eligible for import` lowercase.
  - `scan_paths`: original non-empty non-`/` path then `Path::parent` if non-empty and not `/`, deduped in order.
  - `candidate_matches`: path contains folder_path OR matching non-empty downloadId.
  - `candidate_to_file`: Sonarr requires series id (candidate `series_id`, then `series.id`, then queue hint) and non-empty episode IDs (candidate `episodes[].id` plus `episode_ids`, else queue hint); Radarr requires movie id (candidate `movie_id`, then `movie.id`, then queue hint); path non-empty. `import_mode = "move"`.
  - `process_instance`: fetch queue; on error return Err. Prune handled keys for this instance to IDs still present in queue. For each stuck item not handled for this mode authors key `(instance.name, queue_id, enforce)`: mark handled, count scanned; no-files -> delete `(true,false)` in enforce or plan in dry-run; missing outputPath -> failure log only; otherwise run force sequence:
    1. log scan command, call `scan_downloaded` in enforce, warn on error but continue.
    2. for each scan path call `manual_import_candidates`; track any successful non-empty result as `found_any`; on read error record failure flag and continue. Build files for matching candidates. On first scan path with files, call `manual_import` in enforce (count manual_imports/planned) and stop.
    3. if no manual import files: if any scan read failed -> failure only, no delete; else if `found_any` -> success scan-issued log; else delete `(true,false)` in enforce or plan in dry-run.
  - Logs use tracing with instance, queue_id, path, action; never dispatch notify.
- Tests in `tests/force_import.rs` with scripted fake implementing new methods:
  - pure tests for stuck states, no-files matching, scan paths (`/tv/show` -> `/tv/show`, `/tv`; `/tv` -> `/tv`; `/` -> empty), candidate matching/downloadId, Sonarr and Radarr mapping.
  - `sonarr_stuck_item_issues_scan_and_manual_import` asserts command sequence and fields.
  - `radarr_stuck_item_issues_scan_and_manual_import` asserts `DownloadedMoviesScan` and `movieId`.
  - `no_files_error_deletes_queue_without_scan`.
  - `empty_folder_deletes_queue_after_scans`.
  - `manual_import_lookup_error_does_not_delete`.
  - `dry_run_plans_without_mutating`.
  - `handled_item_is_not_processed_twice_same_mode` and `mode_change_reprocesses`.
  - `missing_output_path_marks_handled_without_mutation`.

- [ ] **Step 1: Write failing tests** in `tests/config_validation.rs` (`force_import_defaults_enabled`, `force_import_unknown_key_rejected`) and `tests/force_import.rs` names above.
- [ ] **Step 2: Run `cargo test --test config_validation --test force_import` and verify failures.**
- [ ] **Step 3: Implement `ForceImportConfig`, module logic/runner, and `pub mod force_import` in `src/lib.rs`.**
- [ ] **Step 4: Run `cargo test --test config_validation --test force_import`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/config.rs src/force_import.rs src/lib.rs tests/config_validation.rs tests/force_import.rs && git commit -m "feat: add force import queue logic"`

---

### Task 3: Poller Integration and Documentation

**Files:**
- Modify: `src/poller.rs`
- Modify: `tests/poller.rs`
- Modify: `config.toml.example`
- Modify: `README.md`
- Modify: `tests/docs_contract.rs`
- Modify: `tests/docker_assets.rs`

**Interfaces:**
- Consumes: Task 2 `ForceImporter`, `ForceImportConfig`, `Config.force_import`; `Engine::effective_mode() -> EngineMode`.
- Produces: `Poller` owns `force_import: ForceImporter`. In `sweep_once`, after cache refresh and before history ingest, when `config.force_import.enabled`: compute `enforce = engine.effective_mode() == EngineMode::Enforce`; call `process_instance`; log warn on error and continue the sweep. No report field or notifications.
- Docs:
  - `config.toml.example` adds `[force_import]` with `enabled = true` and a concise comment.
  - `README.md` adds `force_import.enabled` default under config reference, a `## Force import` section with Sonarr/Radarr behavior, dry-run/enforce, no notifications, queue delete flags, and known limits (in-memory dedup, no notification).
  - `tests/docs_contract.rs` requires `force_import.enabled` defaults to true plus key README phrases; `tests/docker_assets.rs` requires `force_import` section in example and config loads enabled true.
- Tests in `tests/poller.rs`:
  - extend `TestClient`/`ClientState` with `force_queue: Vec<QueueItem>`, recording `delete_queue_item`, `scan_downloaded`, `manual_import_candidates`, `manual_import` call logs, and configured manualimport candidates per folder.
  - `poller_sweep_runs_force_import_in_enforce`: enforce config, Sonarr stuck item with outputPath and matching candidate; after sweep assert scan and manual import recorded.
  - `poller_sweep_force_import_dry_run_has_no_mutations`: default dry_run; assert read candidates occurred (or queue read) and no mutation logs.
  - `poller_sweep_skips_force_import_when_disabled`: set `config.force_import.enabled = false` before poller build (add Env tweak helper or modify Env::new) and assert no force mutation.
  - `poller_sweep_force_import_error_does_not_fail_sweep`: queue call returns error or delete error; assert sweep report still succeeds but warning path / no panic; queue read itself can return Ok stuck with scan error; ensure report has no failed instance. (Use scan command error, not queue failure, since poller attempts queue read through fake.)

- [ ] **Step 1: Write failing tests** in `tests/poller.rs` and update docs contract tests.
- [ ] **Step 2: Run `cargo test --test poller poller_sweep_force_import -- --nocapture` plus `cargo test --test docs_contract --test docker_assets`; verify failures.**
- [ ] **Step 3: Implement poller wiring, example config, README, and test updates.**
- [ ] **Step 4: Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --test poller --test docs_contract --test docker_assets`; expect PASS.**
- [ ] **Step 5: Commit** `git add src/poller.rs tests/poller.rs config.toml.example README.md tests/docs_contract.rs tests/docker_assets.rs && git commit -m "feat: run force import on poll sweeps"`

---

### Task 4: Full Verification Gate

**Files:**
- Test/verify only; fix regressions in owned files if any.

- [ ] **Step 1: Run `cargo fmt --check`**; fix with `cargo fmt` if needed.
- [ ] **Step 2: Run `cargo clippy --all-targets -- -D warnings`**; fix warnings.
- [ ] **Step 3: Run `cargo test`**; all tests pass.
- [ ] **Step 4: Commit any formatting/test fixes.**
