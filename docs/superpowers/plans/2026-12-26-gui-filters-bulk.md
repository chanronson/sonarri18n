# GUI Item Filters and Bulk Actions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add dropdown item filters, current-page checkboxes, bulk re-check, and enforce-only bulk force remediation with per-item results.

**Architecture:** Two authenticated POST routes iterate selected item keys through existing engine controls and return per-item result objects. The embedded vanilla JS Items tab adds selects, page-local checkbox selection, an enforce-aware bulk toolbar, per-item result table, and confirmation.

**Tech Stack:** Rust, axum, serde/serde_json, vanilla HTML/CSS/JS via embedded assets, existing test harness.

**Spec:** docs/superpowers/specs/2026-12-26-gui-filters-bulk-design.md

## Global Constraints

- Existing spec rules remain binding: auth + CSRF on all mutations, redaction on every error/message/detail, engine guards and caps, no secrets in GUI JSON or logs.
- No bulk delete through *arr.
- Bulk request limit is 100 item keys, matching the visible page size.
- Bulk responses return per-item results in request order, never one combined pass/fail.
- Busy items return per-item `409 item_busy`; they do not block other items.
- Bulk force remediation is only allowed in effective `enforce` mode; otherwise top-level `409 dry_run_active` with no mutations.
- UI uses only `textContent`, `createElement`, and `replaceChildren`; never `innerHTML`.
- No Node toolchain, no external CDN URLs, no new Cargo dependencies.
- All timestamps are epoch milliseconds.
- Selection is limited to the visible page. Clear selection on filter/page changes.

## Review Focus

1. Mixed bulk selection with one busy item: busy item must stay unchanged, return per-item `409 item_busy`, and not block success for other items.
2. Bulk force in `dry_run`: must return top-level `409 dry_run_active` and make no item mutations or *arr calls.
3. Bulk body validation: empty list, >100 keys, duplicate keys, empty key, and unknown fields must return `400` before any engine call.
4. Page-local selection: select-all and row checkboxes must never include off-page keys; selected count must match visible selected rows; checkbox clicks must not open detail.
5. Redaction: per-item error messages and notifications in bulk responses must be redacted like single-item responses.

---

### Task 1: Bulk Item Action API

**Files:**
- Modify: `src/gui/mod.rs`
- Create: `tests/gui_bulk_actions.rs`
- Test: `tests/gui_bulk_actions.rs`

**Interfaces:**
- Consumes: existing `require_auth`, `require_csrf`, `now_ms`, `engine.gui_recheck`, `engine.gui_force_remediate`, `engine.effective_mode`, `engine_error`, `item_action_response` internals, `item_view`, `ApiError`, `ProcessResult`, `EngineMode`.
- Produces:
  - Routes `POST /api/items/bulk/recheck` and `POST /api/items/bulk/force-remediate`.
  - Request struct `BulkItemsBody { item_keys: Vec<String> }` with `deny_unknown_fields`.
  - Response `200 {"results": [...]}` where each result has exact keys `item_key`, `status`, `error`, `message`, `item`, `notifications`.
  - Constant `BULK_ITEMS_MAX: usize = 100`.
  - Validation helper `validate_bulk_item_keys(rt, keys) -> Result<Vec<String>, ApiError>`: non-empty, <=100, each non-empty, duplicate rejected; returns keys in order.
  - Refactor `item_action_response` so a reusable helper returns `{"item": ItemView, "notifications": [NotifyView...]}` (dispatch included), then single handlers wrap that helper and bulk success results reuse it.

- [ ] **Step 1: Write failing tests** in `tests/gui_bulk_actions.rs` using the existing `tests/gui_controls.rs` harness pattern (copy needed helper types/config/start_server/login/seed setup; do not add production APIs for tests):
  - `bulk_recheck_returns_per_item_results_and_skips_busy`: seed one pending unknown item, one `InProgress` busy item, request `[pending_key, busy_key, "missing-key"]`; expect 200, `results.len() == 3`, exact keys per result, first `status=200,error=null,message=null,item.state="DoneUnknown"` and `notifications` array with `unknown_final`; second `status=409,error="item_busy",message="item is busy",item=null,notifications=[]`; third `status=404,error="not_found"`; assert busy item state and counter unchanged.
  - `bulk_recheck_validates_body_without_mutation`: cases empty array, 101 synthetic keys, duplicate key, empty key, extra field `{"item_keys":["a"],"extra":true}`; each returns 400 `bad_request`; assert seeded target row unchanged.
  - `bulk_force_requires_enforce_and_returns_per_item_results`: seed `WouldRemediate` item and busy `InProgress` item; in dry_run expect 409 `dry_run_active` and target row unchanged; set live mode `Enforce`; request `[target_key, busy_key]`; expect 200 results statuses `[200, 409]`, first item success with notifications, second error `item_busy`.
  - `bulk_routes_require_auth_and_csrf`: no cookie returns 401; cookie without `x-csrf-token` returns 403; assert no item changed.
- [ ] **Step 2: Run tests**

Run: `cargo test --test gui_bulk_actions`
Expected: FAIL with 404/route or missing handler failures.

- [ ] **Step 3: Implement backend** in `src/gui/mod.rs`:
  - Add routes `.route("/api/items/bulk/recheck", post(bulk_recheck_items))` and `.route("/api/items/bulk/force-remediate", post(bulk_force_remediate_items))` before/alongside item routes.
  - Add `const BULK_ITEMS_MAX: usize = 100;`.
  - Add `#[derive(Deserialize)] #[serde(deny_unknown_fields)] struct BulkItemsBody { item_keys: Vec<String> }`.
  - Add validation: reject empty list, `len() > BULK_ITEMS_MAX`, any empty key, duplicate keys (use `BTreeSet`; keep order in output Vec).
  - `bulk_recheck_items`: auth + CSRF; parse JSON body; validate; for each key call `state.engine.gui_recheck(&key, now).await` and map to result JSON. Success calls reusable item action payload helper and sets `status:200,error:null,message:null,item,notifications`; engine error calls `engine_error(&rt, error)` and sets `status=api.status.as_u16(), error=api.code, message=api.message, item:null, notifications:[]`.
  - `bulk_force_remediate_items`: auth + CSRF; parse/validate body; if `state.engine.effective_mode() != EngineMode::Enforce` return `ApiError::new(StatusCode::CONFLICT, "dry_run_active", "dry run is active")`; then same per-item loop using `gui_force_remediate`.
  - Keep redaction by reusing `engine_error`, `item_view`, `red_string` in the shared helper. Dispatch notifications exactly once per successful item as `item_action_response` currently does.
- [ ] **Step 4: Run tests**

Run: `cargo test --test gui_bulk_actions --test gui_controls`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/gui/mod.rs tests/gui_bulk_actions.rs
git commit -m "feat: add bulk item action API with per-item results"
```

---

### Task 2: Dropdown Filters, Page Selection, and Bulk Controls UI

**Files:**
- Modify: `src/gui/assets/index.html`
- Modify: `src/gui/assets/gui.css`
- Modify: `src/gui/assets/gui.js`
- Modify: `tests/gui_assets.rs`

**Interfaces:**
- Consumes: Task 1 routes `POST /api/items/bulk/recheck` and `POST /api/items/bulk/force-remediate`; existing `GET /api/items`, `GET /api/instances`, `GET /api/overview`, `api()` helper, `loadDetail`, `refreshDetailIfSelected`, `notificationSummary`.
- Produces:
  - `<select id="filter-instance">` with `All instances` option; `<select id="filter-state">` with `All states` and exact stored state values; `<select id="filter-verdict">` with `All verdicts`, `Pass`, `Fail`, `Unknown`, `SkippedManual`.
  - Items table first checkbox column: header `items-select-all`, row checkbox inputs with `aria-label` describing the item.
  - Bulk toolbar with `items-selected-count`, `bulk-recheck-btn`, `bulk-force-btn`, `bulk-force-hint`; status `bulk-notice`; results `bulk-results` table with `bulk-results-tbody`.
  - JS state fields `selectedItemKeys` (Set), `pageItems`, `effectiveMode`, `bulkBusy`, `bulkTitles`.
  - Bulk action request body exactly `{item_keys: keys}`; keys derived by filtering current `state.pageItems` by `state.selectedItemKeys`.
  - `window.confirm` on bulk force with count and guard/cap warning.

- [ ] **Step 1: Write failing asset tests** in `tests/gui_assets.rs`:
  - `index_has_dropdown_filters_and_bulk_controls`: HTML contains `<select id="filter-instance"`, `<select id="filter-state"`, `<select id="filter-verdict"`, `id="items-select-all"`, `id="items-selected-count"`, `id="bulk-recheck-btn"`, `id="bulk-force-btn"`, `id="bulk-force-hint"`, `id="bulk-results-tbody"`, and option values `Pass`, `Fail`, `Unknown`, `SkippedManual`; assert no `bulk-delete` or `Delete selected` string.
  - `js_implements_page_selection_and_bulk_actions`: JS contains `/api/items/bulk/recheck`, `/api/items/bulk/force-remediate`, `/api/instances`, `selectedItemKeys`, `pageItems`, `effectiveMode`, `window.confirm`, `item_keys: keys`, `state.effectiveMode !== "enforce"`, `items-selected-count`, `bulk-results-tbody`; asserts `!js.includes("innerHTML")` (existing test also covers). Assert string `/api/delete-file` is not used in a bulk context by checking `!js.includes("bulk-delete")` and no `delete selected` text.
  - `css_has_bulk_toolbar_styles`: CSS contains `.bulk-bar`, `.bulk-results`, `.checkbox-cell`.
- [ ] **Step 2: Run asset tests**

Run: `cargo test --test gui_assets`
Expected: FAIL on new assertions.

- [ ] **Step 3: Implement HTML/CSS/JS**:
  - HTML: replace filter text inputs with selects and options; add bulk bar below `items-meta`; add first `<th><input id="items-select-all" type="checkbox" aria-label="Select all items on this page"></th>`; add bulk results table hidden by default; keep existing ids/labels intact.
  - JS: add DOM references; set `showLogin` resets `selectedItemKeys`, `pageItems`, `effectiveMode`, `bulkBusy`, `bulkTitles`, bulk notice/results. Add `loadFilterInstances()` populating `filter-instance` without `innerHTML`; call it during `loadItems`. Fetch `/api/overview` in `loadItems` to update `state.effectiveMode`. Build row checkbox cell; stop propagation on checkbox click; guard row keydown so checkbox keys do not open detail. Implement `syncSelectionUi()` updating checkboxes, select-all checked/indeterminate, `N selected`, buttons, and enforce hint. Clear selection on filter submit/reset/prev/next. Prune selection to page keys on render. Implement `runBulkAction(kind)` sending keys from visible page, confirmation for force, per-item result rendering with titles, notifications summary/message, selection clear, refresh items and selected detail. Disable force button unless `effectiveMode === "enforce"`.
  - CSS: style `.bulk-bar`, `.bulk-results`, `.checkbox-cell`, checkbox spacing and wrap behavior; keep dark/light compatible.
- [ ] **Step 4: Run asset tests and frontend syntax check**

Run: `cargo test --test gui_assets --test gui_controls`
Expected: PASS.
Run: `node --check src/gui/assets/gui.js` (if node is available; if not, report that it is unavailable).
Expected: exit 0 with no output.

- [ ] **Step 5: Commit**

```bash
git add src/gui/assets/index.html src/gui/assets/gui.css src/gui/assets/gui.js tests/gui_assets.rs
git commit -m "feat: add dropdown filters and bulk item actions UI"
```

---

### Task 3: Documentation and Docs Contract

**Files:**
- Modify: `README.md`
- Modify: `tests/docs_contract.rs`
- Test: `tests/docs_contract.rs`

**Interfaces:**
- Consumes: Task 1 API contract and Task 2 UI ids/behavior from the spec.
- Produces: README Items documentation and a `readme_documents_gui_item_bulk_actions` docs contract test.

- [ ] **Step 1: Write failing docs contract test** in `tests/docs_contract.rs`:
  - Add `readme_documents_gui_item_bulk_actions` requiring phrases:
    `dropdown filters`, `All instances`, `All states`, `All verdicts`, `current page`, `selected count`, `Bulk Re-check now`, `Bulk Force remediation`, `enforce mode only`, `explicit confirmation`, `per-item results`, `409 item_busy`, `100 item keys`, `No bulk delete`, `POST /api/items/bulk/recheck`, `POST /api/items/bulk/force-remediate`, `results`, `notifications`. Use exact phrases documented in README after the edit.
- [ ] **Step 2: Run docs test**

Run: `cargo test --test docs_contract readme_documents_gui_item_bulk_actions`
Expected: FAIL because README lacks new text.

- [ ] **Step 3: Update README** in the Web GUI Items/controls section:
  - Describe dropdown filters: instance from configured instances, state and verdict with all option.
  - Describe checkbox selection for current page only, select-all, visible selected count, clear on filter/page change.
  - Document bulk Re-check now works in both modes; bulk Force remediation only in enforce mode after explicit confirmation; no bulk delete.
  - Document per-item results, busy item `409 item_busy` skip, 100 item key page limit, exact API routes and result fields.
  - Do not disturb existing docs contract phrases.
- [ ] **Step 4: Run docs test**

Run: `cargo test --test docs_contract`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add README.md tests/docs_contract.rs
git commit -m "docs: document GUI item filters and bulk actions"
```
