# sonarri18n — GUI Item Filters and Bulk Actions Design

- Status: APPROVED (2026-12-26).
- Extends `docs/superpowers/specs/2026-12-25-web-gui-design.md`.
- All existing GUI auth, CSRF, redaction, engine guard, and security rules remain binding.

## 1. Intent

Improve the Items tab so operators can filter with dropdowns and run safe bulk
actions on the current page. Add bulk re-check and bulk force remediation.
Bulk delete through *arr is intentionally excluded.

## 2. Requirements

### 2.1 Dropdown filters

- Replace the Items filter text inputs with selects:
  - `filter-instance`: `All instances` plus configured instance names.
  - `filter-state`: `All states` plus exact stored state values.
  - `filter-verdict`: `All verdicts` plus `Pass`, `Fail`, `Unknown`,
    and `SkippedManual`.
- Filter query parameters and server filtering semantics stay unchanged.
- The Items tab refreshes the instance dropdown from `GET /api/instances`.

### 2.2 Current-page selection

- Add a checkbox column to the Items table.
- Add a header select-all checkbox `items-select-all` for the current page.
- Row checkbox selection is limited to item keys on the currently rendered page.
- The visible selected count element is `items-selected-count` and shows
  `<N> selected`.
- Clear selection on filter submit, filter reset, previous page, and next page.
- The 5-second refresh prunes selected keys not present on the current page.
- Clicking a checkbox must not open item detail.

### 2.3 Bulk actions

- Add bulk Re-check now. It works in `dry_run` and `enforce`.
- Add bulk Force remediation. It is allowed only when the effective mode is
  `enforce`. The UI asks for explicit confirmation with `window.confirm`.
- Do not add bulk Delete file via *arr.
- The UI sends only keys selected on the visible page.
- The server rejects a bulk request with more than 100 item keys.
- Busy items return a per-item `409 item_busy` result. They do not fail the
  whole request and do not block other items.
- Return per-item results in request order. Never return one combined pass/fail.
- Display per-item results in the Items tab.

### 2.4 Bulk HTTP API

Routes (auth + CSRF required for POST):

- `POST /api/items/bulk/recheck`
- `POST /api/items/bulk/force-remediate`

Request body (`deny_unknown_fields`):

```json
{"item_keys":["key-1","key-2"]}
```

Validation (`400 bad_request`, redacted message):

- `item_keys` must be non-empty.
- `item_keys` must contain 100 or fewer entries.
- Every item key must be non-empty.
- Duplicate keys are rejected.
- Invalid JSON or extra fields return `400`.

Force remediation mode guard:

- When effective mode is not `Enforce`, `POST /api/items/bulk/force-remediate`
  returns top-level `409 dry_run_active` and processes no item.
- The engine re-checks effective mode per item.

Success response (`200`):

```json
{
  "results": [
    {
      "item_key": "key-1",
      "status": 200,
      "error": null,
      "message": null,
      "item": {"item_key":"key-1", "...": "ItemView"},
      "notifications": []
    },
    {
      "item_key": "key-2",
      "status": 409,
      "error": "item_busy",
      "message": "item is busy",
      "item": null,
      "notifications": []
    }
  ]
}
```

- Each result always has exact keys `item_key`, `status`, `error`, `message`,
  `item`, `notifications`.
- On success: `status=200`, `error=null`, `message=null`, `item` is the
  post-action `ItemView`, and `notifications` uses the existing `NotifyView`
  shape.
- On per-item error: map `EngineError` with the existing `engine_error` mapping.
  `status` is the HTTP status number, `error` is `not_found`, `item_busy`,
  `dry_run_active`, `no_file_id`, or `internal`, and `message` is the redacted
  message. `item=null`, `notifications=[]`.
- Successful item actions dispatch notifications with the same contract as the
  single-item handlers.
- Item results preserve request order.

### 2.5 Items tab UI

New pinned IDs:

- `filter-instance`, `filter-state`, `filter-verdict` are `<select>` elements.
- `items-select-all`, `items-selected-count`.
- `bulk-recheck-btn`, `bulk-force-btn`, `bulk-force-hint`.
- `bulk-notice`, `bulk-results`, `bulk-results-tbody`.

Behavior:

- The Items tab fetches effective mode from `GET /api/overview` while loading
  the page. `bulk-force-btn` is disabled unless mode is `enforce`.
- Bulk action buttons are disabled when no item is selected, while a bulk
  request runs, or while a detail action runs.
- `bulk-force-hint` explains that force remediation requires enforce mode when
  the effective mode is `dry_run`.
- Bulk force asks `window.confirm` before sending the request.
- On completion, show per-item result rows with item title/key, result code and
  status, and detail (notification summary or redacted message).
- Clear selection after the bulk request finishes, refresh items, and refresh
  the detail panel if the selected item is still open.
- Use only `textContent`, `createElement`, and `replaceChildren` for server
  data. Never use `innerHTML`.

## 3. Tests

- `tests/gui_bulk_actions.rs`:
  - Mixed bulk recheck: one success, one busy item unchanged, one unknown key;
    exact per-item result fields and request order.
  - Validation: empty keys, more than 100 keys, duplicate keys, empty key,
    unknown field; each returns 400 without mutations.
  - Bulk force: dry_run returns 409 `dry_run_active` with no mutation; enforce
    returns per-item success and busy results.
  - Auth and CSRF: missing cookie returns 401; missing CSRF returns 403 with no
    mutation.
- `tests/gui_assets.rs`: dropdown select ids, checkbox/select-all ids, selected
  count, bulk controls, bulk routes, `window.confirm`, current-page selection,
  and no bulk delete control.
- `tests/docs_contract.rs`: README documents dropdown filters, current-page
  checkboxes, selected count, bulk re-check, bulk force remediation in enforce
  mode with confirmation, per-item results, `409 item_busy` skip, 100-item page
  limit, and no bulk delete.

## 4. Non-goals

- No bulk delete through *arr.
- No cross-page selection.
- No selection after filter or page change.
- No new dependencies.
- No change to single-item endpoints.
