# sonarri18n — Implementation Plan (plan-sidecar)

Canonical design: `docs/superpowers/specs/2026-12-22-sonarri18n-design.md`
(§ references below point at that spec). This file is the build order
for the builder/reviewer loop. It contains no requirements beyond the spec;
on any conflict the spec wins and this file must be corrected.

Build parts P0–P11 as defined in spec §19. Each part is built by one
subagent task, then reviewed by a separate reviewer subagent against the
spec sections named for that part. A part is done only when its acceptance
criteria (§18 ACs mapped below) pass with executed tests. P10-R and P11-R
are manual post-build release gates; they never block a builder.

| Part | Spec refs | Done when |
|---|---|---|
| P0 Scaffold | §5, §15 skeleton, §16 ci skeleton | `cargo build` green; `version` subcommand prints version (no-arg runs the server, does **not** print version); ci skeleton runs fmt/clippy/test on push |
| P1 config+lang+shared contract | §6, §7 types, §8.2.2, §8.6, §11 | Canonical §11 schema + validation table tests pass (serde `deny_unknown_fields`, `[[instances]].name` unique and matching `^[a-z0-9][a-z0-9_-]{0,63}$` lowercase, defaults table, absent-section defaults, `[language].default_languages` absent = `["en"]` but **explicit `default_languages = []` allowed** per scope (instance `[]` skips rank 7 only; global `[]` skips rank 8 only; rank 9 only when both scopes resolve empty), override language values non-empty, optional `instances[].check_mode` inherit, `path_map` segment-boundary matching `/tv` vs `/tv2`, no `dry_run` field, `probe.timeout_secs`, `probe.concurrency`, `engine.probe_retry_delay_secs` default 300, `[hydra]` absent/commented = disabled and empty `NZBHYDRA_API_KEY` ignored, `[hydra]` present with absent `tv_categories`/`movie_categories` defaults `[5030, 5040]`/`[2000]` and present-but-empty `[]` = validation error, `[overrides.instance."<name>"]` unknown instance name = error, kind-specific global override sections); lang normalisation passes (closed B/T table §8.6, unknown code passes through lowercased primary subtag, `zh-Hans`/`zh-Hant`, `cmn`/`yue`, `und`, `en-US`, §8.6 Chinese script match matrix for both `chinese_family` values incl. untagged=Unknown column, §8.6 code-first then static full-name table then per-instance `GET /language` name→id→code map for alphabetic >3 chars); `engine.lease_secs` default 120 range 10..3600 validated; `ExpectedLanguages`/`DerivationStrategy`/override types defined; owns shared MediaInfo evidence contract types + fixtures (Sonarr v3 slash-joined strings, Sonarr v5 structured, Radarr streams, webhook arrays; forced/commentary/empty handling) consumed by P2/P4 |
| P2 probe | §8, §8.1–8.2.4, §8.3, §8.5, §17 | ffprobe command includes `stream_disposition=...,comment`; commentary detection (`comment==1` OR title contains `commentary`); closed filename token table + delimiter/title-anchor rules; sidecar scan; synthetic-media integration tests Pass/Fail/Unknown; secondary-evidence tests using P1 MediaInfo contract assert §8.2 authority + §8.2.1 outcome matrix + §8.2.1 reason-precedence test (`download_in_progress` before `unsupported_extension`; T4 owns it); MediaInfo only `path_unreachable`/`probe_disabled` when `allow_mediainfo_fallback=true`; when false stored reason pinned to single `mediainfo_disabled` override code; timeout/unavailable/failed/extension rows Unknown-only; closed in-progress suffix list `.part`, `.!qB`, `.crdownload`, `.download`, `.aria2`, `.!ut`, `.__!`, `.tmp` case-insensitive; precedence 1 `download_in_progress`, 2 `unsupported_extension`, then `probe_disabled`, `path_unreachable`, `probe_unavailable`, `probe_failed`, `probe_timeout`; flags `allow_mediainfo_fallback`/`allow_filename_fallback`); sidecar/filename conflicts annotate only via §8.2.1 `corroboration` object (`filename_tokens`/`sidecars`), never override probe/MediaInfo, never force Unknown, never satisfy `subtitles`; stored `filename_tokens` is a string array only and `filename_conflict` appears only in log detail (tracing field), never in stored JSON; `evidence_source` enum is `probe\|mediainfo\|none` only, selected by §8.2.1 ordered list (probe obtained incl. `und_only` → `probe`; else MediaInfo obtained incl. `und_only` → `mediainfo`; else no primary evidence → `none`); `allow_filename_fallback=false` omits `corroboration` field, verdict/reason/evidence_source unchanged; `probe.timeout_secs`/`probe.concurrency` honored; unmapped-path warning once per unmapped key-prefix per process (`path_map` non-match, §11.1/§8.5 — owned here in P2, not P1) |
| P3 store | §9.5, §9.5.1, §13, §13.1 | Migrations create `items` (`pk`, `item_key`, `kind`, `instance`, `title`, `episode_label`, `file_id`, `path`, `probe_retries`, `remediation_attempts`, `guard_stops`, `next_action_at`, `current_step`, `arr_command_id INTEGER NULL`, `arr_search_issued_at`, `round_started_at`, `recheck_next_step TEXT NULL` (predecessor memory enum `mark_failed\|delete_file\|arr_search\|hydra_push\|NULL`, written with `final_recheck` intent, cleared on consumption/guard-stop termination/round end/fingerprint change), `annotation`, `lease_owner`, `lease_expires_at`, `file_fingerprint`), `file_checks`, `actions` (`item_pk` FK to `items.pk`, `attempt_no`, `outcome`), `probe_cache`, `meta`, `notify_log(item_key,state,reason,sent_at)` (persisted §14 dedup key `PRIMARY KEY (item_key,state,reason)` with `''` for absent `state`/`reason`; checked and inserted in the SAME transaction as the verdict/state transition, survives restart); `next_action_at`, `round_started_at`, `arr_search_issued_at`, `lease_expires_at` all epoch ms (`lease_expires_at = :now_ms + :lease_secs * 1000`); due-work query restricts to non-terminal states `Pending`/`InProgress`/`WaitingAction` (excludes `DoneUnknown`/`DoneGone`/`DonePass`/`DoneExhausted`/`DoneManual`/`WouldRemediate`); `claim_item(item_key)` `BEGIN IMMEDIATE` transaction tests pass; ledger round-trip, durable wait across restart, `current_step` resume + `actions` success-row check (guard stop preserves `current_step`), `arr_command_id`/`arr_search_issued_at` persistence and nullable round-trip, idempotency-key tests, local/*arr fingerprint formats, terminal revival rows, `items.annotation` set/clear on `episodefile_lookup_failed`, leased-row reconciliation skip predicate (`lease_owner IS NULL OR lease_expires_at < :now_ms`), 404 context via `is_done_gone_eligible` (§9.3 predicate verbatim; false → expected absence, true → DoneGone), DoneGone state tests, `recheck_next_step` nullable round-trip tests, and `notify_log` persisted dedup-across-restart tests pass |
| P4 arr client (reads) + derivation fixtures | §7.1–7.3, §12, §20 | wiremock contract tests for `GET /api` version detect (tolerant), `/system/status`, `/language`, `/qualityprofile`, `/customformat`, `/series/{id}`, `/movie/{id}`, `/episode?seriesId=&includeEpisodeFile=true`, `/episodefile/{id}`, `/moviefile/{id}` (incl. 404), `/history` pagination/filtering/record fields, `/queue`; consumes P1 MediaInfo contract; owns CustomFormat/QualityProfile/Language/Series/Movie types; owns §7.2 fixture set (required=true, negate=true, exceptLanguage=true, Any/Original, negative score, unlisted format, `spec.language` and `spec.value`, tolerant shape variants); unverified shapes parsed per §20 rules (serde defaults, client-side filters) |
| P5 engine dry-run | §7, §9, §9.1–9.5.1, §10.5 | Deterministic §7 derivation total order (instance ID > global ID > instance title > global title > profile > original fallback > instance default > global default > Unknown; rank 9 reachable only when both scopes resolve empty (both `default_languages = []`; instance `[]` skips rank 7 only, global `[]` skips rank 8 only)) and identical check_mode order; §9.1 complete verdict table (modes × M/W/U incl. forced-only subtitle, commentary-only audio, positive-evidence Fail rule); §9.3 verdict/state enums incl. DoneGone; commentary exclusion; guards (manual, already-correct queue guard excluding same `downloadId`, whole-segment `[A-Za-z]+` title-token scan of entire queue title (no anchor/position rule) ∪ queue `languages[]` normalised via §8.6, checkpoint order **(a) first at round start before attempt increment/cap check, (b) before Hydra push, (c) at recheck**, `guard_stops` counter with fixed `QUEUE_GUARD_MAX_STOPS=3` → `DoneExhausted(queue_guard_persistent)`, guard stop does not increment `remediation_attempts`, guard stop preserves `current_step` and wake re-runs only that checkpoint guard; if it passes continues at `current_step` with `attempt_no` unchanged); separate `probe_retries` (increments ONLY on `probe_timeout`/`probe_failed`/`download_in_progress`/literal `path_unreachable` with `allow_mediainfo_fallback=true` and no MediaInfo evidence; increment then `>= unknown_retries` → `DoneUnknown`, else intermediate `WaitingAction` with `next_action_at = now_ms + probe_retry_delay_secs * 1000` (default 300); `mediainfo_disabled` NEVER increments and exits `DoneUnknown` first evaluation; `unsupported_extension` no increment immediate `DoneUnknown`; `no_expected_language` → `DoneUnknown` immediately, no increment) vs `remediation_attempts` caps surviving file replacement; `item_key` multi-episode; durable `next_action_at`; lease dedup (epoch ms lease, released before waits); durable resume from `current_step`/`round_started_at`/`actions.attempt_no` with success-row idempotency check (guard stop preserves `current_step`, replays only guard with no increment); `WouldRemediate` revival on fingerprint change (recompute verdict, `probe_retries` reset, `remediation_attempts` unchanged); dry-run zero-mutation assertion (AC4, AC7) |
| P6 server+poller | §3C, §12, §13.1, §14 | Canonical multi-instance webhook routing `POST /webhook/{instance_name}` and `POST /webhook/{instance_name}/{token}` (§14): `{instance_name}` EXACTLY matches a configured `[[instances]].name` (regex `^[a-z0-9][a-z0-9_-]{0,63}$`, unique); lookup that instance's `kind`/`base_url`/`url_base`/`api_key_env`/defaults and build `item_key` + `items.instance=name` from it; unknown name → 404 (no kind guess); token set → second segment required, constant-time compare, bare path 403, mismatch 403; token unset → `/{anything}` 404; payload `instanceName` ignored for selection; no kind-based `/webhook/sonarr` or `/webhook/radarr` routes; webhook fixture → ledger row (AC2) storing `title`/`episode_label`; HTTP contracts `/readyz` 200/503 + exact JSON, webhook 200/400/403/404; `check` syntax `--path`/`--expected` comma list/`--mode` default, exit codes 0/1/2/3 + JSON shape, no ledger writes, limited validation scope (defaults for unused sections, no `[[instances]]`/secrets required, missing config file = built-in defaults, malformed used fields → exit 3; full §11 validation is `run`-only); `healthcheck` port from config/`SONARRI18N_PORT` (fallback 8080); history ingest ONLY `eventType=="download"`, Sonarr `item_key` from `GET /episodefile/{episodeFileId}` `episodes[].id` (fallback history `episodeId` + `episodefile_lookup_failed` annotation), paginate `since`/`page`/`pageSize=100` until empty (sweep = all pages, oldest-first `(date,id)`), initial 24 h lookback, cursor `{date,id}` advances only after whole sweep ingested, per-item fingerprint reconciliation (no shared SQL fingerprint param) selecting only unleased rows (`lease_owner IS NULL OR lease_expires_at < :now_ms`; leased rows skipped this sweep) with terminal revival/reset probe_retries/keep remediation_attempts incl. `WouldRemediate`, `items.annotation='episodefile_lookup_failed'` set on lookup failure and cleared on successful fetch, `DoneManual` revival on non-empty `downloadId` history record, 404 context rule via `is_done_gone_eligible` (§9.3 predicate verbatim: `(lease_owner IS NULL OR lease_expires_at < :now_ms) AND current_step IS NULL AND state IN ('Pending','DonePass','DoneUnknown','DoneExhausted','DoneManual','WouldRemediate')`; false incl. `WaitingAction` after delete_file/search/Hydra waits/cooldowns → expected absence, not DoneGone, no reset, proceed/wait per ladder; true → `DoneGone`), test requirement: post-delete 404 during `WaitingAction` does not set DoneGone; 404 on a `Pending` row does, due-work query restricted to non-terminal states `Pending`/`InProgress`/`WaitingAction` (epoch ms `:now_ms`, no `verdict='Unknown'` predicate), shared `claim_item` dedup with webhook (AC3), instance health rules (failure on any API call/timeout, boot status failure = 1 failure + initial internal `unhealthy_degraded` no notify; failures reach 3 → `unhealthy` + `instance_unhealthy` once even from degraded; success <3 → healthy silently; success from unhealthy → `instance_recovered` iff `unhealthy_notified=true`; backoff 60/120/300s), notify trigger table with per-event `channel` (log always; webhook only on §14 trigger; `DoneUnknown` entered fires `unknown_final` with `reason`; `SkippedManual` and intermediate retries log-only) + persisted dedup `(item_key, state, reason)` via `notify_log` (§13), checked/entered in the same transaction as the verdict transition and surviving restart |
| P7 remediation mutations | §9.5.1, §10, §10.1, §10.2, §10.2.1 | Mock tests: `GET /history?downloadId=` (client-side filter fallback) → `eventType=download` latest by `date` → `POST /history/failed/{historyId}`; `DELETE /episodefile/{id}` / `moviefile/{id}` when `delete_wrong_file=true` (default true) **only in enforce**, unreachable in dry_run; delete independent of search; `EpisodeSearch` with all `episodeIds` and `MoviesSearch` with `movieIds`; write `current_step=arr_search` intent → POST `/command` → persist returned `arr_command_id` + `arr_search_issued_at` IMMEDIATELY before bounded GET `/command/{id}` polling; crash resume with `arr_command_id` present polls that id (never re-POST; completed no grab or 404/expired = no-grab, no re-issue this attempt); crash with `arr_command_id NULL` + `current_step=arr_search` + no success actions row rechecks queue/history for grab after `round_started_at` then re-POSTs once; durable waits; queue-guard checkpoint (a) FIRST before round-start `remediation_attempts += 1` once and cap check, set `round_started_at`/`actions.attempt_no`, write `current_step` intent before each call and advance after success, guard stop preserves `current_step` (b) keeps `hydra_push`, (c) keeps `final_recheck`, wake replays only that guard with no increment, resume rule with `actions` success-row check (§9.5.1; `current_step=final_recheck` explicitly excluded from "advance after success" and handled by the resume action below), cap/cooldown; exact `final_recheck` state machine (§9.5.1): write `current_step='final_recheck'` intent IMMEDIATELY before every durable wait (i after mark_failed + optional delete_file → `post_failure_search_delay_secs`, ii after arr_search command issued/completed → `search_grab_delay_secs`, iii after hydra_push → `search_grab_delay_secs`; delete_file has no wait of its own and folds into the following step's wait; crash resume into a wait with `arr_command_id` present but no grab → `final_recheck` with `next_action_at` per remaining delay from `arr_search_issued_at`, no re-POST), write `recheck_next_step` predecessor memory in the same transaction (after mark_failed wait → `arr_search` if enabled else `hydra_push` if H active else NULL; after arr_search wait → `hydra_push` if H active else NULL; after hydra_push wait → NULL; disabled steps skipped per §10.2.1 matrix), ordered wake action: 1 guard(c) stop → stay `final_recheck`, preserve `recheck_next_step`, `guard_stops += 1`, `next_action_at=now+attempt_cooldown_secs`, no attempt increment (terminate at `QUEUE_GUARD_MAX_STOPS=3`), 2 current-file lookup 404 → §13.1 `is_done_gone_eligible` rules (`WaitingAction` ineligible → expected absence), 3 new file → file-identity transition + probe (Pass → DonePass; Fail → `all_replacements_wrong` outcome, clear step fields, `WaitingAction` cooldown for next round; Unknown → §9.3/§9.4 rules), 4 same wrong file still current → `current_step := recheck_next_step`, clear `recheck_next_step`, execute that step in same attempt (`attempt_no` unchanged), or NULL → round end (clear step fields + §10 round-end rule); step-outcome table (accepted/rejected/no-grab/error incl. wait/recheck rows) and rejection candidate exclusion; full §10.2.1 flag matrix incl. `arr_search=false` flows, `[hydra]` absent ends ladder, all-mutating-off `no_mutating_steps` + boot `no_remediation_steps_enabled` warning (enforce only; in dry_run verdict Fail → `WouldRemediate`, all-off or on) (AC5 partial); queue-guard checkpoints in exact order (a) before Step 1, (b) before Hydra push, (c) at recheck; repeated guard stops increment `guard_stops` (not `remediation_attempts`), wake at `next_action_at = now + attempt_cooldown_secs`, terminate at `QUEUE_GUARD_MAX_STOPS=3` → `DoneExhausted` (AC5 end states incl. `DonePass`/`DoneExhausted`/`DoneGone` only where `is_done_gone_eligible` (§9.3) is true — post-delete 404 during `WaitingAction` is expected absence, not DoneGone/`WaitingAction` guard stop) |
| P8 hydra fallback | §10.3, §10.4, §12 | Usenet `/api` only (no Torznab v1 code/config); season/episode source `episode.seasonNumber`/`episodeNumber` (`GET /episode/{id}` or webhook `episodes[]`), `series.tvdbId`, `movie.tmdbId`/`imdbId` (`"tt123"` → strip `tt`); multi-episode: per-episode `tvsearch` and at most ONE global best push using that episode's ids (title-based *arr matching acceptable, profile decides); no season/episode numbers → NO text fallback without numbers, skip Hydra + `hydra_skipped` notify; mock tests for Newznab JSON (`title`, `size`, `pubDate`, `link`, `guid`, `enclosure`, `newznab:attr` language/hydraIndexerScore/hydraIndexerName), ID syntax, Sonarr `SxxExx` / Radarr `<title> <year>` text fallbacks, ranking (`newznab:attr language` normalised via §8.6 code-first then name table/map vs E, token step primary-subtag-only vs E (script in E ignored, tokens carry no script), score default 0, pubDate desc, size desc), `link`→enclosure URL fallback (both missing = skip candidate), guid/title dedup, unparseable pubDate skip, rejected-candidate exclusion from actions, camelCase `release/push` with absolute `downloadUrl`, `indexer` default `NZBHydra2`, UTC `publishDate`, size bytes, one-push-per-attempt, redacted URL in ledger/logs (AC6); categories from `[hydra]` `tv_categories`/`movie_categories` default `[5030, 5040]`/`[2000]` when absent in an active `[hydra]` (`[]` is invalid config) |
| P9 docker+compose+README | §15, AC9, §17 | Multi-arch image builds; runtime `ffprobe` check works on **both `linux/amd64` and `linux/arm64`**; compose example (`"8080:8080"` binding with token/trusted-network warning) validates with locally built tag; `config.toml.example` mirrors §11 with `[hydra]` as a commented-out optional block (requires `NZBHYDRA_API_KEY`) and `NZBHYDRA_API_KEY` may stay empty by default (AC1 boots base config without `[hydra]`); README/AC9 includes quickstart, §11 config reference, webhook setup (one *arr webhook notification per instance pointing at `/webhook/<name>[/<token>]` with `<name>` = exact `[[instances]].name`) incl. port reachability (service-name URLs on shared compose network; localhost binding only when *arr runs on host), Hydra-as-indexer topology (§10.4 Usenet-only v1), safety defaults incl. *arr recycle-bin prerequisite (A3), known limits |
| P10 release workflows | §16, AC8 | `ci.yml` explicit permissions (`contents: read`; main-push job `if: github.event_name == 'push' && github.ref == 'refs/heads/main'` with `packages: write`+`attestations: write`, PR/other runs push=false); `release.yml` permissions `contents: write`+`packages: write`+`attestations: write`, committed `scripts/check-version.sh` (cargo metadata/grep compare, `--tag` override), release version-guard step, GHCR tags, GitHub Release, explicit buildx `provenance: true` + `sbom: true` on both buildx steps; builder verifies YAML validity, local build, and `scripts/check-version.sh --tag v0.0.0-mismatch` fails; live `vX.Y.Z` tag push / GHCR / attestation verification is **P10-R**, a manual post-build release gate |
| P11 hardening | §12, §14, §17 | Audit green; single `redact()` at HTTP client + logger/panic layers covering logs, `actions.detail_json`, notify payloads, error messages, HTTP access logs; literal replacement of every configured secret value anywhere in a string (query, path segment, userinfo, body); tests incl. path-form Hydra URL `http://host/<apikey>/api...` and userinfo URL redacted in stored actions/logs; webhook token never logged; notify payload exact schema table (ALL keys always present, `null` when not applicable, never omitted): verdict events carry `item` object `{kind,instance,item_key,title,episode_label,file_id,path}` (path redacted, stored title) + `health=null`; health events `item=null`/`verdict="instance_health"`/`health:{consecutive_failures,last_error_kind}`/`actions=[]`; `actions` always array of step-name strings; `corroboration=null` when `allow_filename_fallback=false`; triggers/dedup `(item_key,state,reason)` persisted in `notify_log` (same transaction as verdict transition; survives restart); `is_done_gone_eligible` (§9.3) test requirement: post-delete 404 during `WaitingAction` does not set DoneGone; 404 on a `Pending` row does; full test suite green. Live Sonarr/Radarr/Hydra checklist is **P11-R**, a manual post-build release gate |

Cross-part rules for builders:

- No part may invent API endpoints beyond spec §12. Unknowns in spec §20
  are handled with tolerant parsing: serde defaults, NO `deny_unknown_fields`
  on API responses (only config structs deny), accept both field spellings,
  client-side filtering for history/queue, synthetic fixtures. Never treat
  unverified shapes as exact.
- P1 owns the shared MediaInfo evidence contract types + fixtures; P2 and
  P4 consume it (P2 does not wait for P4).
- Canonical config names only: `engine.mode = "dry_run" | "enforce"` (no
  `dry_run` boolean); `probe.timeout_secs`, `probe.concurrency`;
  `[path_map]` table form only; `language.derivation_strategy =
  "profile_or_config"`; `language.chinese_family = "macrolanguage" |
  "strict"`; `remediation.delete_wrong_file = true` (enforce-only,
  unreachable in dry_run, independent of `arr_search`); `[hydra]` absent =
  Hydra fallback disabled, with `remediation.hydra_fallback` as a gate only
  when `[hydra]` exists.
- Webhook routing (§5, §6, §11, §12, §14, AC2): canonical
  `POST /webhook/{instance_name}` and
  `POST /webhook/{instance_name}/{token}` only; `{instance_name}` must
  EXACTLY match a configured `[[instances]].name` (unique, lowercase
  `^[a-z0-9][a-z0-9_-]{0,63}$`), resolved FIRST, unknown name → 404
  before any token check (no kind guess);
  handler uses THAT instance's config for `kind`/`base_url`/defaults and
  `item_key` with `items.instance=name`; if `server.webhook_token` set,
  bare path → 403 and token constant-time compared (mismatch → 403); if
  unset, `/{anything}` → 404; payload `instanceName` ignored for
  selection. No `/webhook/sonarr` or `/webhook/radarr` kind-based routes.
- Precedence total order (§7): instance ID > global ID > instance title >
  global title > profile > optional original fallback > instance default >
  global default > Unknown; identical scope/key order for `check_mode`
  then `instances[].check_mode` then `[engine].check_mode`. Rank 9
  (`no_expected_language`) is reachable only when both scopes resolve
  empty (both explicitly `[]`; instance `[]` skips rank 7 only, global
  `[]` skips rank 8 only; absent global key = `["en"]`; override
  language lists must stay non-empty). Global `[overrides]` sections are kind-specific by
  name (`sonarr_*`/`radarr_*`; no kind-less global ID section); one
  global `check_mode_titles` applies to both kinds;
  `[overrides.instance."<name>"]` must name a configured instance and
  applies only to that instance and its kind.
- Language value normalisation (§8.6): code normalisation first (≤3
  ASCII letters / BCP-47), then static full-name table and per-instance
  `GET /language` name→id→code map when alphabetic >3 chars; applies in
  §7.1/§7.2, §8.2.2, §9.4 queue guard `languages[]`, and §10.3 Hydra
  language attrs.
- Lease and resume (§9.5/§9.5.1): `next_action_at`, `round_started_at`,
  `arr_search_issued_at`, and `lease_expires_at` are epoch milliseconds
  (`lease_expires_at = :now_ms + :lease_secs * 1000`); long waits never
  hold the lease (released before wait); `items.current_step` intent
  written before each step, advanced after success (EXCEPT
  `current_step=final_recheck`, explicitly excluded from "advance after
  success": it is a durable-wait/recheck state, not a mutating call, and
  runs the §9.5.1 ordered resume action using `recheck_next_step`); guard
  stop PRESERVES `current_step` (never clears it; checkpoint (b) keeps
  `hydra_push`, (c) keeps `final_recheck` and `recheck_next_step`) and
  wake re-runs only that checkpoint guard then continues at
  `current_step` with `attempt_no` unchanged; on
  restart/resume re-enter the in-flight step only with no matching
  `actions(attempt_no, step, outcome='success')` row, after an
  idempotent queue/history/file re-check (no duplicate mutating call);
  `attempt_no` increments at round start only; `arr_search` persists
  `arr_command_id` immediately after POST and crash resume polls that id
  (never re-POST; 404/expired = no-grab, no re-issue same attempt);
  missing-id crash rechecks queue/history for grab after
  `round_started_at`, else re-POSTs once. `final_recheck` (§9.5.1):
  write `current_step='final_recheck'` + `recheck_next_step` intent
  immediately before every durable wait (after mark_failed+optional
  delete_file → post_failure_search_delay; after arr_search →
  search_grab_delay; after hydra_push → search_grab_delay; delete_file has
  no wait of its own); crash resume into a wait with `arr_command_id`
  present but no grab uses remaining delay from `arr_search_issued_at`;
  `recheck_next_step` skips disabled steps (arr_search|hydra_push|NULL
  after mark_failed wait, hydra_push|NULL after arr_search wait, NULL after
  hydra_push wait); ordered wake action = guard(c) → file lookup/404
  predicate → new-file probe (Pass→DonePass; Fail→all_replacements_wrong
  + cooldown; Unknown→§9.3/§9.4) → same-file advance to
  `recheck_next_step` (or round end when NULL), `attempt_no` unchanged.
- Evidence authority (§8.2/§8.2.1): ffprobe primary; MediaInfo Pass/Fail
  only per matrix (`path_unreachable` or `probe_disabled`, if
  `allow_mediainfo_fallback=true`; when false stored reason pinned to
  single override code `mediainfo_disabled`); timeout/unavailable/failed/extension
  Unknown-only; in-progress closed suffix list `.part`, `.!qB`,
  `.crdownload`, `.download`, `.aria2`, `.!ut`, `.__!`, `.tmp`
  (case-insensitive) checked BEFORE `unsupported_extension`; sidecar/filename tokens never Pass/Fail, never trigger
  remediation, never force Unknown over probe/MediaInfo (corroboration
  annotation only, §8.2.1 object format; stored `filename_tokens` is a
  string array only and `filename_conflict` appears only in log detail
  (tracing field), never in stored JSON); sidecar subtitles corroborate
  Unknown only; `evidence_source` ∈ `probe|mediainfo|none` only, by
  §8.2.1 ordered list (probe obtained incl. `und_only` → `probe`; else
  MediaInfo obtained incl. `und_only` → `mediainfo`; else none);
  `allow_filename_fallback=false` omits `corroboration`, verdict/reason/
  evidence_source unchanged.
- Verdicts (§9.1/§9.3): Pass requires matching stream in mode scope; Fail
  requires positive evidence (≥1 known-language stream in scope after
  exclusions, none matching); forced subs excluded unless flag, commentary
  audio always excluded; `require_default_stream_match=true` excludes
  non-default streams from BOTH `M` and `W`, ignored (treated false) for
  MediaInfo evidence; `Unknown` never searched/blocklisted/deleted.
  `probe_retries` increments ONLY on `probe_timeout`/`probe_failed`/
  `download_in_progress`/literal `path_unreachable` when
  `allow_mediainfo_fallback=true` and no MediaInfo evidence, boundary
  `>= unknown_retries` → `DoneUnknown`; `mediainfo_disabled` NEVER
  increments and exits `DoneUnknown` first evaluation (config change
  requires restart; DoneUnknown stays until fingerprint change);
  `unsupported_extension` no increment immediate `DoneUnknown`;
  `no_expected_language` → `DoneUnknown` immediately with no increment.
- Ledger ownership (§9.5): `remediation_attempts` item-level never reset
  on file/replacement/revival; `probe_retries` per current file resets on
  fingerprint change; `guard_stops` per current file resets on fingerprint
  change; new fingerprint → new `file_checks` row + revocation
  to Pending; 404 context rule via `is_done_gone_eligible` (§9.3
  predicate verbatim; false = expected absence, no DoneGone, no reset,
  proceed per ladder; true = `DoneGone` debug only; `WaitingAction`
  rows are always ineligible); reconciliation reset/recheck
  selects only unleased rows (`lease_owner IS NULL OR lease_expires_at <
  :now_ms`) and skips leased rows this sweep; fingerprint local
  stat else *arr-reported; retry selection checks fingerprint per item.
  Lease = `engine.lease_secs` (default 120, 10..3600), active processing
  only, released before any wait (waits use `next_action_at`).
- Attempt rounds (§10): increment `remediation_attempts` once at round
  start inside claim transaction; step-outcome table and disabled-step
  matrix apply; queue guard at all three checkpoints (guard stop
  increments `guard_stops` only, preserves `current_step` (and
  `recheck_next_step` at checkpoint (c)), wakes at
  `now+attempt_cooldown_secs`, wake replays only that guard with no
  increment, terminates at fixed `QUEUE_GUARD_MAX_STOPS=3`); `final_recheck`
  write points, `recheck_next_step` predecessor memory (skips disabled
  steps per §10.2.1 matrix), and ordered wake action per §9.5.1; rejected
  Hydra candidates excluded via actions in later rounds.
- Notify (§14): structured log always; outbound webhook ONLY on a §14
  trigger (`channel` column per event; `SkippedManual` and intermediate
  retries log-only); persisted dedup `(item_key,state,reason)` via
  `notify_log` (§13), checked and entered in the SAME transaction as the
  verdict/state transition, survives restart. Exact ONE payload schema per event class: ALL keys
  always present with `null` when not applicable; verdict events have
  `item` object `{kind,instance,item_key,title,episode_label,file_id,path}`
  (redacted path) and `health=null`; health events have `item=null`,
  `verdict="instance_health"`, `health:{consecutive_failures,last_error_kind}`,
  `actions=[]`; `actions` always array of step-name strings. Boot health:
  boot status failure = 1 failure + internal `unhealthy_degraded` no
  notify; notify `instance_unhealthy` when consecutive_failures reaches
  3 (even from degraded); success <3 returns healthy silently; success
  from unhealthy fires `instance_recovered` iff `unhealthy_notified=true`.
  Override ID keys are per-kind digit strings
  (`sonarr_ids`=series `tvdbId`, `radarr_ids`=movie `tmdbId`,
  `check_mode_ids` same space per section kind).
- Secrets only via env (`api_key_env`); single `redact()` (spec §14) at
  HTTP client + logger layers across every output path (logs,
  `actions.detail_json`, notify payloads, error/panic messages, HTTP
  access logs), replacing every configured secret value literally anywhere
  (query, path segment, userinfo, body). Hydra `downloadUrl` is stored only
  redacted; the live push uses the real URL in memory only.
- Mutating calls (history/failed, file delete, command, release/push)
  exist only behind `engine.mode = "enforce"` paths from P7 onward.
- Every part adds tests listed in spec §17 for its section; a part
  without executed tests is not done.

User decisions folded in (spec §20 — final, no placeholders):

- A1 Expected language: "Profile, then config" — Radarr profile language /
  Sonarr required custom formats first, fall back to config
  `default_languages` (§7, §11).
- A2 Chinese: `zh`, `zho`, `chi`, `cmn`, `yue` all count as Chinese unless
  explicit `zh-Hans`/`zh-Hant` script requested
  (`chinese_family = "macrolanguage"` default; `strict` alternative) (§8.6).
- A3 Safety/delete: deletion via *arr API is an approved normal enforce-mode
  step (sends file to *arr recycle bin/trash), gated behind
  `engine.mode = "enforce"` (`dry_run` shipped default);
  `remediation.delete_wrong_file = true` within enforce steps, unreachable
  in dry_run. Caveat: requires recycle bin configured in *arr, otherwise
  deletion is permanent; README/setup documents this prerequisite.
  Interpretation stated in spec §10.2 for user correction.
- A4 Hydra: Usenet `/api` only in v1; Torznab/torrent deferred to v1.1,
  no v1 config key or code path (§10.3–10.4, §11).
- A5 Notifications: logs + generic outbound webhook only; no native ntfy (§14).
- Verification: P10 tag/GHCR and P11 live Sonarr/Radarr/Hydra checks are
  manual post-build release gates (P10-R, P11-R); builders verify with
  mocks/fixtures (§17, §18, §19).
