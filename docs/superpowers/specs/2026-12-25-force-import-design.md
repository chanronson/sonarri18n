# sonarri18n — Force Import Design

- Status: APPROVED for implementation (2026-12-25).
- Extends `2026-12-22-sonarri18n-design.md` and the GUI specs.
- Reference behavior: `ronson/sonarr-autoimport` (no Slack notifications).

## 1. Intent

Clear stuck imports in Sonarr and Radarr queues before language checking.
On each poll sweep, find queue items that are stuck in import. Try a normal
download scan and an explicit manual import. Delete the queue item when the
download folder has no files. Send no Slack or outbound webhook messages.

## 2. Goals

- G1. Support Sonarr and Radarr through `/api/v3`.
- G2. Detect stuck queue items with the reference rules:
  `trackedDownloadState` in `warning`, `error`, `importPending`, or
  `importBlocked`, or `status == "completed"` (case-insensitive).
- G3. If a status message contains `no files` or `eligible for import`
  (case-insensitive), delete the queue item with `removeFromClient=true`
  and `blocklist=false`.
- G4. For an item with `outputPath`, POST the kind scan command
  (`DownloadedEpisodesScan` for Sonarr, `DownloadedMoviesScan` for
  Radarr) with `path`, `downloadClientId`, and `importMode="move"`.
- G5. Call `GET /manualimport?folder=<path>&filterExistingFiles=false`
  for `outputPath` and `dirname(outputPath)` (skip empty and `/`).
  Match a candidate when its `path` contains `outputPath` or its
  `downloadId` equals the queue item's `downloadId`.
- G6. Map matched candidates to a `ManualImport` command with
  `importMode="move"`. Sonarr sends `seriesId` and `episodeIds`; Radarr
  sends `movieId`. Use candidate IDs first, then queue item hints.
- G7. When no manual import files were found in successful scans, delete
  the queue item with `removeFromClient=true` and `blocklist=false`.
- G8. Run at most once per queue item per mode; track handled queue IDs in
  memory and prune entries when the item leaves the queue.
- G9. Respect `engine.mode` by default. `enforce` mutates. `dry_run`
  still calls read APIs, logs planned actions, and makes zero mutating
  calls. With `force_import.enforce = true`, force import mutates even
  when the engine mode is `dry_run`; the language engine stays `dry_run`.
- G10. Add `[force_import] enabled` (default `true`) and `enforce`
  (default `false`). When `enabled` is false, skip.

## 3. Non-goals

- No Slack, no interactive buttons, no notification feature.
- No GUI controls or new ledger tables.
- No torrent-specific behavior and no direct media file deletion.

## 4. Safety decisions

- A manual import lookup error is not an empty folder. Do not delete the
  queue item when a scan read fails and no files were found. Return an
  error log only.
- A scan command POST error logs a warning and still tries manual import.
- A missing or empty `outputPath` logs a warning, sends no mutation, and
  marks the queue item handled for that mode.
- Mutating calls remain behind `engine.mode = enforce` (including the live
  GUI mode override via `Engine::effective_mode()`).

## 5. Configuration

```toml
[force_import]
enabled = true
enforce = false
```

Unknown keys still fail validation through `deny_unknown_fields`.

## 6. Integration

`Poller::sweep_once` calls `ForceImporter::process_instance` once per
instance after the health-backoff check and before history ingest. Errors
are logged and never abort the sweep. No new notifications are emitted.
