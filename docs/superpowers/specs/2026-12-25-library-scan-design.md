# sonarri18n — Library Scan Design

- Status: APPROVED for implementation (2026-12-25).
- Extends `2026-12-22-sonarri18n-design.md`, the web GUI spec, and the force
  import spec.
- Reference behavior: on-demand scan of existing Sonarr and Radarr files
  through the normal probe and verdict flow.

## 1. Intent

Let the operator inspect media that already exists in Sonarr or Radarr.
Today, files enter the ledger only through a new webhook, recent history
polling, force import, or one-off `check`. A full library can contain files
that never appear in those paths.

The operator clicks **Scan library** in the GUI. sonarri18n reads the
instance file lists, creates or revives ledger items, queues them as
`Pending`, and wakes the poller for normal language probing and verdicts.
`dry_run` and `enforce` rules stay with the engine.

## 2. Goals

- G1. Scan every configured Sonarr and Radarr instance on demand.
- G2. Support Sonarr through `GET /api/v3/series` plus
  `GET /api/v3/episodefile?seriesId=<id>`. Support Radarr through
  `GET /api/v3/movie` plus `GET /api/v3/moviefile?movieId=<id>`.
- G3. Create missing ledger items as `Pending`.
- G4. Revive eligible existing ledger items to `Pending` without losing
  remediation attempt counts or download history links.
- G5. Queue work for the normal probe and verdict flow. Scanning does not
  probe inside the HTTP request.
- G6. Respect engine mode. Scan reads *arr and writes the local ledger only.
  `dry_run` makes no mutating *arr or Hydra call. `enforce` runs normal
  remediation for mismatches.
- G7. Add a **Scan library** control to the embedded GUI.
- G8. Isolate instance and file failures. One bad file does not abort the
  scan.
- G9. Return a redacted scan summary.

## 3. Non-goals

- NG1. No automatic scheduled or boot-time library scan.
- NG2. No local filesystem walk. The *arr API defines the library.
- NG3. No config section, CLI subcommand, or runtime setting for scan.
- NG4. No rename, move, import, or delete of library files.
- NG5. No background scan status page, progress stream, or job history.
- NG6. No scan for media types other than Sonarr episodes and Radarr movies.

## 4. Anti-goals

- AG1. A scan sends a mutating *arr or Hydra call.
- AG2. A scan in `dry_run` deletes, blocklists, searches, or pushes a
  release.
- AG3. A scan clears a completed `DonePass` item for an unchanged file.
- AG4. A scan resets an actively leased, `InProgress`, or waiting item.
- AG5. A scan loses an existing `download_id`, `history_id`, or
  `remediation_attempts` value.
- AG6. An API key, password, webhook token, or Hydra key appears in the
  response or logs.
- AG7. A scanned file bypasses probe, verdict, attempt caps, cooldowns, or
  queue guards.

## 5. Approaches

### Chosen: on-demand scan queues ledger rows, then wakes the poller

The HTTP handler reads each instance file list, derives expected languages,
writes or revives `Pending` rows, and returns a summary. It then signals the
poller trigger. The poller runs the normal due-work path: probe, verdict,
and optional remediation under the live effective mode.

This reuses the ledger, lease rules, derivation, probe cache, and mode
handling. The HTTP request does not wait for many ffprobe calls.

### Rejected: probe inside the scan request

Simple control flow, but a large library makes one HTTP request last for
minutes. A browser refresh or proxy timeout can end the request while work
continues invisibly. It also duplicates the engine's queued retry flow.

### Rejected: automatic periodic scan

Scans every library on a timer, including large libraries with no operator
request. This adds *arr load and probe load. The requested control is
on-demand.

## 6. *arr API contracts

Add defaulted `ArrClient` methods:

- `all_series() -> Result<Vec<Series>, ArrError>`: `GET {v3_base}/series`.
- `all_movies() -> Result<Vec<Movie>, ArrError>`: `GET {v3_base}/movie`.
- `episode_files(series_id) -> Result<Vec<EpisodeFile>, ArrError>`:
  `GET {v3_base}/episodefile?seriesId=<series_id>`.
- `movie_files(movie_id) -> Result<Vec<MovieFile>, ArrError>`:
  `GET {v3_base}/moviefile?movieId=<movie_id>`.

The file list endpoints require a parent ID. Sonarr rejects `/episodefile`
without `seriesId` or `episodeFileIds`. Radarr rejects `/moviefile`
without `movieId` or `movieFileIds`.

Each list read accepts a JSON array, a single object, `null`, or an object
with `records`/`items` arrays. `HttpArrClient` uses the existing read retry,
timeout, error mapping, and redaction rules. `HealthyArrClient` delegates
and records each result.

Extend tolerant response types:

- `EpisodeFile.series_id: Option<i64>` (`seriesId` / `series_id`).
- `EpisodeFile.season_number: Option<i32>` and
  `EpisodeFile.episode_number: Option<i32>`.
- `MovieFile.movie_id: Option<i64>` (`movieId` / `movie_id`).

Unknown response fields stay ignored. API response structs never use
`deny_unknown_fields`.

## 7. Library mapping

### Sonarr

1. Read all series with `all_series()`.
2. For each series with a positive ID, read its files with
   `episode_files(series.id)`.
3. For each `EpisodeFile`:
   - Read episode IDs from `episodes[]`.
   - If IDs or season/episode pairs are absent, call
     `episodes_for_series(series_id)` once per scan and match by
     `episode_file_id` or season/episode number.
   - Read the label from `episodes[]`, or from the looked-up episodes.
   - Build a `DownloadPayload`:
     - `kind = Sonarr`, `instance = instance.name`
     - `media_id = series_id`
     - `item_key = make_item_key(instance, Sonarr, series_id, &episode_ids)`
     - `title = series.title`
     - `episode_label = format_episode_label(pairs)`
     - `episode_ids = episode_ids`
     - `download_id = None`, `history_id = None`
     - file ID, path, size, mtime, languages, and mediaInfo from the file
     - quality profile ID and original language from the series

Skip a file and increment `failed` when the path is empty or non-positive
IDs invalidate the file, series, or episode IDs.

### Radarr

1. Read all movies with `all_movies()`.
2. For each movie with a positive ID and a positive `movie_file_id`, read
   its files with `movie_files(movie.id)`.
3. For each `MovieFile`, build a `DownloadPayload`:
   - `kind = Radarr`, `instance = instance.name`
   - `media_id = movie_id`
   - `item_key = make_item_key(instance, Radarr, movie_id, &[])`
   - `title = movie.title`
   - `episode_label = None`, `episode_ids = []`
   - `download_id = None`, `history_id = None`
   - file ID, path, size, mtime, languages, and mediaInfo from the file
   - quality profile ID and original language from the movie

Skip a file and increment `failed` when the path is empty or non-positive
IDs invalidate the file, movie, or movie file ID. Skip movies without a
file.

## 8. Ledger create and revive rules

Scanning computes the expected languages and file identity through the same
engine derivation and fingerprint code as webhook and history ingest.

For each mapped file:

| Existing row | Same file fingerprint? | Result |
|---|---|---|
| None | n/a | Insert `Pending`; count `created`. |
| Any `InProgress` lease, active or expired | any | Leave unchanged; count `unchanged`. |
| `Pending` with `library_scan` annotation | any | Refresh expected languages and check mode; keep state and counters; count `unchanged`. |
| Other `Pending` or `WaitingAction` | any | Leave unchanged; count `unchanged`. |
| `DonePass` | yes | Leave unchanged; count `unchanged`. |
| Terminal other than `DonePass` | yes | Revive to `Pending`; count `revived`. |
| Any non-busy row | no | Install new file identity and revive to `Pending`; count `revived`. |

"Terminal other than `DonePass`" covers `DoneUnknown`, `DoneExhausted`,
`DoneManual`, `DoneGone`, and `WouldRemediate`.

An expired `InProgress` lease stays unchanged. The normal poller due-work
path already claims expired `InProgress` rows. Scan does not duplicate that
lease recovery.

Item identity stays `item_key`, which includes the sorted episode IDs.
When a Sonarr file's episode set changes, scan writes a new row under the
new key. It does not merge or delete an old key. Normal reconciliation
handles old rows.

Revival rules:

- Keep `remediation_attempts`, `download_id`, and `history_id`.
- Reset `probe_retries`, clear verdict, reason, evidence, and
  corroboration, and clear lease, step, resume, command, search, and round
  fields.
- On a changed file fingerprint, reset `guard_stops` to zero, matching the
  existing new-file identity transition.
- Set `next_action_at = NULL`.
- Refresh title, episode label, episode IDs, expected languages, check
  mode, cache-incomplete flag, path, and file fields.
- Set annotation `library_scan` when the row has no `download_id`. Keep an
  existing annotation when the row has a `download_id`.

New rows use annotation `library_scan`. This annotation lets the engine
probe a scanned file that has no Sonarr/Radarr history `downloadId`. The
manual-import guard still marks files without a `downloadId` as
`DoneManual` unless annotation is `library_scan`. Probe success, failure,
Unknown, attempts, cooldowns, and guards then follow the normal engine path.
A later webhook or history ingest refreshes the row through the normal path
and may replace the annotation.

## 9. Queueing and mode behavior

Scanning writes no *arr data and makes no Hydra call. After all instances
finish, the GUI handler calls the shared poller trigger once. The next
sweep processes due `Pending` rows through `Engine::process_item`.

- In `dry_run`, a mismatch becomes `WouldRemediate` with intent actions.
- In `enforce`, a mismatch runs the normal remediation ladder, guards,
  attempt cap, and cooldown rules.
- A healthy file-list read resets the instance health through the existing
  health wrapper, so the triggered sweep can run after an earlier backoff.
- If the poller is not running or polling is disabled without a trigger
  consumer, rows stay `Pending` until a later trigger or poll sweep.
- Per-sweep file reconciliation skips rows whose annotation is
  `library_scan`. This prevents one or two *arr reads per scanned file on
  every poll sweep. A later scan compares the file fingerprint and revives
  changed files.
- Scans and sweeps may overlap. Scan never resets an `InProgress` or
  `WaitingAction` row. Its update re-checks the busy condition in the write
  transaction. Two scans are idempotent: both converge on the same row
  state, and neither clears counters or active leases.

## 10. HTTP API and GUI

Add authenticated, CSRF-protected route `POST /api/library/scan`. It takes
no body, starts a background scan, and returns `202 Accepted`:

```json
{"started": true, "running": true}
```

A second request while a scan runs returns
`202 {"started":false,"running":true}` without starting another scan.

Add authenticated `GET /api/library/scan/status`:

```json
{
  "running": false,
  "report": {
    "scanned": 12,
    "created": 9,
    "revived": 1,
    "unchanged": 2,
    "failed": 0,
    "instances": [
      {
        "instance": "sonarr-main",
        "kind": "sonarr",
        "scanned": 8,
        "created": 6,
        "revived": 1,
        "unchanged": 1,
        "failed": 0,
        "error": null
      }
    ]
  }
}
```

- While a scan runs, `running` is `true` and `report` is `null`.
- `report` is `null` before the first scan or after a restart.
- `error` is a redacted instance-level list/read failure string or `null`.
- Per-file metadata failures increment `failed` and log a warning.
- Instance failures do not stop other instances.
- The poller trigger fires after the background scan completes.
- The background task does not depend on the HTTP connection. A proxy timeout
  does not cancel it.

GUI additions:

- Header button `scan-library-btn` labelled **Scan library**.
- Status line `library-scan-status`.
- The button disables while the request runs.
- On success, show scanned, created, revived, unchanged, failed counts and
  any instance errors. Refresh the active view.
- On error, show the redacted API error in the error banner.
- Logout clears the status text and busy flag.

## 11. File layout and integration

- New module `src/library.rs`: scan report types, pure mapping helpers, and
  per-instance scan logic.
- `src/arr/{types,client,mod}.rs`: new list reads and file fields.
- `src/health.rs`: delegate new `ArrClient` methods.
- `src/engine.rs`: shared payload derivation helper, `queue_library_file`,
  `scan_library`, and annotation-aware manual guard.
- `src/gui/mod.rs`: scan route and response redaction.
- `src/gui/assets/index.html`, `src/gui/assets/gui.js`: control and status.
- `README.md`: library scan behavior, mode rules, and GUI usage.
- Tests: *arr list reads, library mapping/revival, engine mode behavior,
  GUI auth/CSRF/response/trigger, and asset contracts.

## 12. Testing and verification

- Wiremock tests for `GET /series`, `GET /movie`,
  `GET /episodefile?seriesId=`, and `GET /moviefile?movieId=` including
  query parameters, arrays, envelopes, and tolerant fields.
- Pure mapping tests for Sonarr and Radarr payloads and skip cases.
- Ledger tests: create, unchanged `Pending`, unchanged `DonePass`, unchanged
  busy lease, revive `DoneManual`/`DoneGone`/terminal rows, changed
  fingerprint, preserve counters and download/history links.
- Engine tests: scanned row without `downloadId` probes instead of
  `SkippedManual`; `dry_run` records no *arr mutation; `enforce` uses the
  normal remediation path and caps.
- GUI tests: auth, CSRF, scan response shape, per-instance counts, redacted
  errors, poller trigger, and disabled GUI 404.
- Asset tests for `scan-library-btn`, `library-scan-status`, route string,
  and safe DOM updates.
- Full gate: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  and `cargo test`.
