# GUI Language Evidence and Item Detail Cleanup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Persist and display actual probed audio/subtitle languages beside expected languages, reorganize item detail for scanning, and apply three approved Items tab cleanups.

**Architecture:** Add two JSON array columns to `items` and `file_checks`, write `ProbeOutcome.audio`/`subtitles` during checks, expose them in GUI views, and render a Language check card plus summary and collapsed technical details. Keep all existing auth, redaction, and action semantics.

**Tech Stack:** Rust, sqlx SQLite migrations, axum JSON API, embedded vanilla HTML/CSS/JS, existing Rust tests.

**Spec:** docs/superpowers/specs/2026-12-26-gui-language-evidence-design.md

## Global Constraints

- Existing auth, CSRF, redaction, engine guards, and security rules remain binding.
- All server data rendering uses `textContent`, `createElement`, and `replaceChildren`; never `innerHTML`.
- No new Cargo dependencies. No Node toolchain. No external CDN URLs.
- All timestamps are epoch milliseconds.
- Do not change probe verdict/classification rules or single/bulk action semantics.
- Migration 0005 must work on new and existing SQLite ledgers and be idempotent on reopen.
- Old ledger rows default audio/subtitles to `[]` until a new check runs.

## Review Focus

1. Old ledgers open cleanly after migration 0005, and reopen does not fail on duplicate `ALTER TABLE`.
2. Probe outcome audio/subtitles persist on both the item and the new file check; reset paths do not leave stale languages.
3. API language arrays are redacted and exact JSON shapes update all existing contract tests.
4. Item detail card marks expected matches correctly and shows the empty-evidence hint only when both audio and subtitles are empty.
5. Removing the active filter instance does not render a transient empty Items page.

---

### Task 1: Persist Probe Language Evidence

**Files:**
- Create: `migrations/0005_language_evidence.sql`
- Modify: `src/store.rs`
- Modify: `src/engine.rs`
- Modify: `tests/store_ledger.rs`
- Modify: `tests/gui_engine.rs`
- Modify: `tests/gui_store.rs`
- Modify: `tests/gui_read_api.rs` (FileCheckRow literals only in this task)

**Interfaces:**
- Consumes: `ProbeOutcome { audio: Vec<LangCode>, subtitles: Vec<LangCode> }`, `ItemRow`, `FileCheckRow`, `Store::open`, `probe_and_decide`, `record_check`.
- Produces:
  - Migration 0005 adds `audio_json` and `subtitles_json` TEXT NOT NULL DEFAULT `'[]'` to `items` and `file_checks`.
  - `ItemRow` and `FileCheckRow` add `pub audio_json: String` and `pub subtitles_json: String`.
  - `ITEM_COLUMNS`, `item_from_row`, `file_check_from_row`, `bind_item`, `update_item_row`, save/update SQL, `record_file_check`, and `list_file_checks` include both columns.
  - Engine helper `lang_codes_to_json(codes: &[LangCode]) -> String` returns JSON array string, `"[]"` on serialization failure.
  - `probe_and_decide` sets `item.audio_json = lang_codes_to_json(&outcome.audio)` and `item.subtitles_json = lang_codes_to_json(&outcome.subtitles)`.
  - Engine reset paths that clear `corroboration_json` for new file identity, manual skip, and no-expected-language reset also set both language JSON strings to `"[]"`.
  - `record_check` copies `item.audio_json` and `item.subtitles_json` into `FileCheckRow`.

- [ ] **Step 1: Write failing tests**
  - In `tests/store_ledger.rs`, add `language_evidence_round_trip_and_migration`:
    - Open a fresh store, seed an item, assert default `audio_json == "[]"` and `subtitles_json == "[]"`.
    - Set `row.audio_json = "[\"ja\"]"`, `row.subtitles_json = "[\"en\",\"fr\"]"`, save with `save_item`, reload and assert exact values.
    - Insert a `FileCheckRow` with `audio_json = "[\"ja\"]"` and `subtitles_json = "[\"en\"]"`, list checks and assert exact values.
    - Reopen the same DB path and assert the item/file-check values survive.
    - Query `pragma_table_info('items')` and `pragma_table_info('file_checks')` and assert both columns exist.
  - In `tests/gui_engine.rs`, add `accept_persists_actual_audio_and_subtitles_and_file_check`:
    - Use `Rig::new(EngineMode::DryRun, |_| {})` with existing default `JPN_AUDIO` probe.
    - Accept a download and assert item `audio_json == "[\"ja\"]"` and `subtitles_json == "[]"`.
    - Call `store.list_file_checks(item.pk)` and assert the check has the same exact JSON values.
  - Update all existing `FileCheckRow` literals in `tests/store_ledger.rs`, `tests/gui_store.rs`, and `tests/gui_read_api.rs` with `audio_json: "[]".to_string()`, `subtitles_json: "[]".to_string()` (or explicit values in API seed where needed).
- [ ] **Step 2: Run focused tests and verify failure**

Run: `cargo test --test store_ledger --test gui_engine`
Expected: FAIL for missing fields/columns.

- [ ] **Step 3: Implement migration, store columns, and engine persistence**
  - Add `migrations/0005_language_evidence.sql` with the four `ALTER TABLE ... ADD COLUMN` statements.
  - In `Store::open`, inspect `pragma_table_info` for `items` and `file_checks`. Apply migration 0005 only when any of the four columns is absent; re-open must skip it.
  - Update store row structs, column list, row parsers, bind/update SQL, save SQL, file-check insert/list SQL.
  - Keep `ItemSeed` unchanged so seed inserts use SQL default `'[]'`.
  - Add `lang_codes_to_json` in `engine.rs`; set evidence in `probe_and_decide`; copy in `record_check`; reset to `"[]"` in the three reset paths named in Interfaces.
- [ ] **Step 4: Run tests**

Run: `cargo test --test store_ledger --test gui_engine --test gui_store`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add migrations/0005_language_evidence.sql src/store.rs src/engine.rs tests/store_ledger.rs tests/gui_engine.rs tests/gui_store.rs tests/gui_read_api.rs
git commit -m "feat: persist probe audio and subtitle evidence"
```

---

### Task 2: Expose Language Evidence API and Improve Item Detail UI

**Files:**
- Modify: `src/gui/mod.rs`
- Modify: `src/gui/assets/index.html`
- Modify: `src/gui/assets/gui.css`
- Modify: `src/gui/assets/gui.js`
- Modify: `tests/gui_read_api.rs`
- Modify: `tests/gui_assets.rs`

**Interfaces:**
- Consumes: Task 1 `ItemRow.audio_json/subtitles_json`, `FileCheckRow.audio_json/subtitles_json`.
- Produces:
  - `ItemView` adds `pub audio: Vec<String>` and `pub subtitles: Vec<String>`.
  - `FileCheckView` adds `pub audio: Vec<String>` and `pub subtitles: Vec<String>`.
  - Shared helper parses language JSON and redacts codes; `file_check_view` returns `Result<FileCheckView, ApiError>`.
  - HTML ids: `language-check`, `language-check-meta`, `language-expected`, `language-audio`, `language-subtitles`, `language-hint`, `detail-summary-fields`, `detail-technical`; heading/label text `Language check`, `Expected`, `Audio`, `Subtitles`, `Technical details`.
  - JS functions: `formatCount`, `renderLanguageChips`, `renderDetailLanguage`, `renderDetailSummary`, `renderDetailFields`; `renderDetail` calls language, summary, technical fields; `hideDetail` clears them and closes technical details.
  - State filter options preserve exact values with friendly labels: `Pending`, `In progress`, `Waiting action`, `Done pass`, `Done unknown`, `Exhausted`, `Manual`, `Gone`, `Would remediate`.
  - Items total/page range use `formatCount` (`Showing 100 of 65,275 items`; `1–100 of 65,275`).
  - `loadItems` refetches `/api/items` when `syncFilterInstances` clears a removed selected instance before rendering.

- [ ] **Step 1: Write failing tests**
  - Update `tests/gui_read_api.rs` item detail test:
    - Before detail request, set the seeded item's `audio_json = "[\"ja\"]"`, `subtitles_json = "[\"en\"]"` and save it; seed file check with `audio_json = "[\"ja\"]"`, `subtitles_json = "[\"en\"]"`.
    - Update exact ItemView key set to include `audio`, `subtitles`; FileCheckView key set to include `audio`, `subtitles`.
    - Assert item `audio == ["ja"]`, `subtitles == ["en"]`; file check exact same arrays.
  - In `tests/gui_assets.rs`, add `index_has_language_check_card_and_detail_layout` requiring ids `language-check`, `language-check-meta`, `language-expected`, `language-audio`, `language-subtitles`, `language-hint`, `detail-summary-fields`, `detail-technical`, `detail-fields`, and labels `Language check`, `Technical details`, `Expected`, `Audio`, `Subtitles`; assert state options friendly text `>Done pass<` and `>Would remediate<` while `value="DonePass"` and `value="WouldRemediate"` remain.
  - Add `js_implements_language_card_and_items_cleanups` requiring tokens `renderDetailLanguage`, `renderLanguageChips`, `language-chip`, `language-check-meta`, `detail-summary-fields`, `detail-technical`, `formatCount`, `toLocaleString`, `file.audio`, `file.subtitles`, and refetch logic token `syncFilterInstances(instancesResult.value)` plus `buildItemsParams` (or equivalent named helper used in diff). Keep existing no-`innerHTML` assertions.
  - Add `css_has_language_card_styles` requiring `.language-check`, `.language-grid`, `.language-chip`, `.language-chip.match`, `.summary-fields`, `.technical-details`.
- [ ] **Step 2: Run tests and verify failure**

Run: `cargo test --test gui_read_api --test gui_assets`
Expected: FAIL for missing fields/markup/JS tokens.

- [ ] **Step 3: Implement API and UI**
  - API: parse/redact `audio_json` and `subtitles_json` into `ItemView` and `FileCheckView`; update `item_detail` collect for `Result`.
  - HTML/CSS: replace detail body with language card, summary fields, controls, technical `<details>` with `detail-fields`, keep existing notice/files/actions. Add labels and styling consistent with current dark/light palette.
  - JS: render chips (`expected` blue, `match` green with check mark, empty `—`), meta text `Check mode: <value> · Evidence: <value>`, hint when both probe lists are empty, summary rows, technical rows, file-check Audio/Subtitles columns, friendly state labels in HTML, formatted counts, and removed-instance refetch in `loadItems`.
  - Keep delete confirm dialog, action guard, detail race guard, bulk selection, and refresh behavior unchanged.
- [ ] **Step 4: Run tests and syntax checks**

Run: `cargo test --test gui_read_api --test gui_assets --test gui_controls`
Expected: PASS.
Run: `node --check src/gui/assets/gui.js`
Expected: exit 0.

- [ ] **Step 5: Commit**

```bash
git add src/gui/mod.rs src/gui/assets/index.html src/gui/assets/gui.css src/gui/assets/gui.js tests/gui_read_api.rs tests/gui_assets.rs
git commit -m "feat: show probe language evidence in item detail"
```

---

### Task 3: Documentation and Docs Contract

**Files:**
- Modify: `README.md`
- Modify: `tests/docs_contract.rs`
- Test: `tests/docs_contract.rs`

**Interfaces:**
- Consumes: Task 1 persistence and Task 2 UI/API behavior.
- Produces: README updates and `readme_documents_gui_language_evidence` contract test.

- [ ] **Step 1: Write failing docs test**
  - In `tests/docs_contract.rs`, add `readme_documents_gui_language_evidence` requiring:
    `Language check`, `Expected`, `Audio`, `Subtitles`, `Check mode`, `Technical details`, `actual probed audio and subtitle languages`, `old ledger rows`, `Re-check now`, `friendly state labels`, `thousands separators`, `file_checks`, `audio`, `subtitles`, `ItemView`, `FileCheckView`.
- [ ] **Step 2: Run docs test**

Run: `cargo test --test docs_contract readme_documents_gui_language_evidence`
Expected: FAIL.

- [ ] **Step 3: Update README**
  - In Web GUI Pages and controls Items section, document the Language check card with Expected/Audio/Subtitles chips and match highlighting.
  - Document collapsed Technical details and summary fields.
  - Document that existing rows show `—` and `No language evidence recorded. Run Re-check now.` until checked again.
  - Document file-check history includes audio/subtitles, friendly state dropdown labels, count separators, and removed-instance filter fix.
  - Document API `audio`/`subtitles` fields in `ItemView` and `FileCheckView`.
- [ ] **Step 4: Run docs tests**

Run: `cargo test --test docs_contract`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add README.md tests/docs_contract.rs
git commit -m "docs: document GUI language evidence and detail layout"
```
