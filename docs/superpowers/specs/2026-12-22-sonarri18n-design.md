# sonarri18n — Design Specification

- Status: COMPLETE — make-plan review loop finished (round 8 verdict:
  COMPLETE; decisions A1–A5 folded in).
  Not yet approved for build; user approval pending.
- Date: 2026-12-22
- Repo: `chanronson/sonarri18n` (empty at time of writing)
- Binary name: `sonarri18n`
- Tagline intent: verify that media Sonarr/Radarr downloaded is in the
  language that was requested, and fix it when it is not.

---

## 1. Intent and why

Sonarr and Radarr trust release titles and parsed metadata when they grab a
release. A release can claim the right language in its name and still contain
the wrong audio or subtitle language, or no stream in the requested language
at all. The user finds out at playback time, long after the grab.

sonarri18n closes that gap after the download, before the user watches:

1. Sonarr or Radarr reports a completed download (webhook, or polling).
2. sonarri18n determines the *requested* language for that item.
3. sonarri18n inspects the *actual file* (ffprobe stream languages), not
   just the release name.
4. If the file does not match, sonarri18n triggers a corrective search —
   first through Sonarr/Radarr itself, then through NZBHydra2 as a fallback.
5. Every verdict and action is recorded in a local ledger and logged.

## 2. Goals, non-goals, anti-goals

### Goals (v1)

- G1. Support Sonarr **and** Radarr via their `/api/v3` REST APIs.
- G2. Detect completed downloads via webhook (`Download` event) and via a
  polling reconciliation sweep (catches missed webhooks and restarts).
- G3. Probe the downloaded media file with `ffprobe` and read the actual
  audio/subtitle stream languages.
- G4. Derive the requested language per item from Sonarr/Radarr profile
  data, with config overrides (see §7).
- G5. On a confirmed mismatch, remediate in a configurable ladder:
  mark failed/blocklist → delete wrong file via *arr API (enforce only)
  → trigger *arr search → NZBHydra2 Usenet search + `release/push`
  fallback (§10).
- G6. Be safe by default: `dry_run` observation mode shipped as default,
  no direct file deletion by the app itself (all deletes go through *arr
  API), attempt caps, idempotency ledger.
- G7. Ship as a Rust binary in a multi-arch Docker image, run via
  Docker Compose, built and released by GitHub Actions on `vX.Y.Z` tags.

### Non-goals (v1)

- NG1. No speech-to-text language identification (Whisper etc.). Deferred;
  see §8.4.
- NG2. No direct NZB submission to SABnzbd/NZBGet. All grabs go through
  Sonarr/Radarr so quality profiles, custom formats and history apply.
- NG3. No media library management, renaming, or subtitle downloading.
  (Fixing missing *subtitle files* is out; wrong container language is in.)
- NG4. No web UI. Logs, health endpoints, and a CLI check command only. Superseded for the web GUI feature only by `docs/superpowers/specs/2026-12-25-web-gui-design.md`.
- NG5. No support for Sonarr v5-only APIs in v1. Target `/api/v3`, which
  both current Sonarr (v4) and Radarr (v7) expose.

### Anti-goals (failure even if it "works")

- AG1. Deleting or blocklisting a correct file, or an `Unknown` file.
- AG2. Search loops: repeatedly grabbing replacements for the same item.
- AG3. Fighting a manual choice the user made in Sonarr/Radarr.
- AG4. Leaking API keys, webhook tokens, or raw Hydra `downloadUrl`
  values into any output path: application logs, `actions.detail_json`,
  notify payloads, error messages (including panic paths), or HTTP access
  logs. One `redact()` function is applied at both the HTTP client and
  logger layers (§14).

## 3. Approaches considered

### A. Webhook-only, react immediately (rejected as sole mechanism)

*arr sends `Download` webhook → probe → act. Fast, but a missed webhook,
an app restart, or a file imported while sonarri18n was down leaves items
never checked. No second chance.

### B. Polling-only reconciliation (rejected as sole mechanism)

Periodically scan *arr history/files and check everything not yet in the
ledger. Robust and simple, but slow: a wrong-language file sits unnoticed
until the next sweep, and file paths must be resolved from history records.

### C. Hybrid: webhook for immediacy + polling for completeness (chosen)

Webhook triggers an immediate check. Polling sweep (default every
5 minutes) reconciles: it queries recent download history and re-queues
any item that is not in the ledger, whose file changed, or whose verdict
is still `Unknown` with retries left. This is strictly more code than A
or B, but it is the only option that satisfies G2 and survives restarts.
The engine (§9) is trigger-agnostic: both paths feed the same work queue.

### Remediation approach

- **Through *arr search only** — simplest, but if *arr indexers cannot
  find a correct-language release, nothing more happens. The user
  explicitly requires an NZBHydra2 fallback, so this alone is rejected.
- **Direct NZB download to download client** — bypasses *arr quality,
  language profile, custom-format and history rules. Rejected (NG2).
- **Chosen ladder:** mark failed/blocklist → optional *arr API delete of
  the wrong file (enforce only) → *arr search command → NZBHydra2 Usenet
  Newznab search (`/api` only) → pick best candidate →
  `POST /api/v3/release/push` to the *arr instance, which re-applies its
  own decisions before grabbing (§10).

## 4. Constraints

- Language: Rust (stable), async with Tokio.
- Runtime dependencies: `ffprobe` binary available in the Docker image.
  No FFmpeg library linking (see §8.3).
- External APIs: Sonarr/Radarr `/api/v3` with `X-Api-Key`; NZBHydra2
  Usenet Newznab endpoint `/api` only with `apikey` query param.
  `/torznab/api` is deferred to v1.1 (A4). NZBHydra2 `/internalapi` is
  explicitly **not** used (unstable, CSRF).
- The app must reach media files on a shared filesystem path, or degrade
  gracefully (§6, §8.5).
- All destructive operations go through the *arr APIs. sonarri18n never
  unlinks media files itself in v1 (media mounts are read-only).
  Deleting a confirmed wrong file via `DELETE /api/v3/episodefile/{id}` or
  `moviefile/{id}` is an approved enforce-mode step (A3), gated behind
  `engine.mode = "enforce"` and `remediation.delete_wrong_file`.
  Prerequisite: recycle bin enabled in *arr; without it, deletion is
  permanent (§10.2).
- Secrets (API keys) come from environment variables only — never from
  the committed config file, never logged.

## 5. System overview

```
                 ┌──────────────────── sonarri18n ────────────────────┐
 Sonarr/Radarr   │                                                    │
 ──webhook──────▶│  axum: POST /webhook/{instance_name}[/{token}]    │
 ──REST poll────▶│  poller (history/since)                            │
                 │        │                                           │
                 │        ▼                                           │
                 │   work queue ──▶ engine (verdict state machine)    │
                 │        │            │           │          │       │
                 │        ▼            ▼           ▼          ▼       │
                 │   *arr client   prober     ledger     notifier    │
                 │   (REST v3)   (ffprobe)   (SQLite)   (log+webhook)│
                 │        │            │                              │
                 │        ▼            ▼                              │
                 │   ┌──────────────────────┐   Hydra client ──▶ NZBHydra2
                 └─▶ │  media files (ro)    │         │
                    └──────────────────────┘         └─ via *arr only
```

Webhook URLs carry the exact configured `[[instances]].name`. The handler
resolves that instance's config (`kind`, `base_url`, `api_key_env`, `url_base`,
defaults) before building `item_key` (§14). There are no kind-based routes.

Components:

| Component | Responsibility |
|---|---|
| `config` | Load/validate TOML config + env secrets (§11) |
| `arr` client | Sonarr/Radarr REST v3: status, history, files, profiles, languages, custom formats, queue, commands, release/push, failed/blocklist, delete file (§12) |
| `hydra` client | NZBHydra2 Newznab search: parse JSON results, rank candidates (§10.3) |
| `probe` | Run `ffprobe`, parse stream JSON, cache results (§8) |
| `lang` | ISO 639/BCP 47 normalisation and matching (§8.6) |
| `engine` | Verdict logic + remediation state machine (§9, §10) |
| `store` | SQLite ledger: items, verdicts, attempts, probe cache (§13) |
| `server` | Webhook receiver, `/healthz`, `/readyz` |
| `notify` | Structured log always; optional generic outbound webhook POST |

One binary, subcommands: `run` (default), `check`, `healthcheck`, `version` (§14).

## 6. Configuration model (summary)

Full schema in §11. Key points:

- One TOML file, mounted read-only at `/config/config.toml`
  (path overridable with `SONARRI18N_CONFIG`).
- Instances: list of `{ kind: sonarr|radarr, name, base_url, api_key_env,
  url_base }`. Multiple Sonarr/Radarr instances are allowed. Each `name`
  is unique and validated at startup against
  `^[a-z0-9][a-z0-9_-]{0,63}$` (lowercase; §11); it is the URL segment of
  the canonical webhook route `/webhook/{instance_name}[/{token}]` (§14).
- Media path mapping is a single table `[path_map]` mapping *arr absolute
  prefix → local absolute prefix, longest matching prefix first:
  `"/tv" = "/media/tv"`. There is no array form.
- Secrets: `api_key_env = "SONARR_API_KEY"` names the env var to read.
- `server.port` is overridable with `SONARRI18N_PORT` (used by `run` and
  `healthcheck`; default 8080).
- Notifications: structured logs always + optional generic outbound
  webhook (`notify.url`); no native ntfy (A5).
- Hydra: v1 covers Usenet `/api` only; `[hydra]` absent disables fallback
  (A4).

## 7. Expected-language derivation

**Decision A1 (profile, then config):** `language.derivation_strategy =
"profile_or_config"` is the only v1 value. For each downloaded item
sonarri18n computes an `ExpectedLanguages` set `E` and a `check_mode`
(§9.1) with ONE deterministic total order. Stop at the first step that
returns a non-empty, normalisable value.

**Language override total order (one order, language and check_mode):**
instance-scoped ID > global ID > instance-scoped title > global title >
source defaults.

| Rank | Scope | Key | Language source |
|---|---|---|---|
| 1 | instance | ID | `[overrides.instance."<name>"].sonarr_ids` / `radarr_ids` |
| 2 | global | ID | `[overrides].sonarr_ids` / `radarr_ids` |
| 3 | instance | title | `[overrides.instance."<name>"].sonarr_titles` / `radarr_titles` |
| 4 | global | title | `[overrides].sonarr_titles` / `radarr_titles` |
| 5 | — | profile | §7.1 (Radarr) or §7.2 (Sonarr) |
| 6 | — | original | `series.originalLanguage` / `movie.originalLanguage` only if `language.use_original_language_fallback = true` (default false) |
| 7 | instance | default | `instances[].default_languages` if present and non-empty (explicit `[]` skips this rank only) |
| 8 | global | default | `[language].default_languages` if non-empty (explicit `[]` skips this rank only) |
| 9 | — | none | `Unknown(reason: no_expected_language)` → `DoneUnknown` immediately (see §9.4); never guess |

Rank 9 reachability (explicit): with `[language].default_languages =
["en"]` (default, §11.1), rank 8 always returns `["en"]`, so rank 9 is
**unreachable in normal config**. Explicit `[]` acts per scope only:
instance `[]` skips rank 7 only (the global rank 8 still applies if set);
global `[]` skips rank 8 only. Rank 9 fires only when **both** scopes
resolve empty (both explicitly `[]`) AND derivation ranks 1–6 yield no
normalisable language. Absent instance `default_languages` is unset;
absent global `default_languages` means the default `["en"]` (§11).

**Notify wording (one rule, §14):** "notify only" in §7/§9.3 means a
structured log line is always written; an outbound webhook POST is sent
ONLY when a §14 trigger fires (see §14 `channel` column). ID keys are
digit strings in the per-kind id space (gap 4): `[overrides].sonarr_ids`
and `[overrides.instance."<name>"].sonarr_ids` are keyed by series
`tvdbId`; `radarr_ids` (global and instance-scoped) are keyed by movie
`tmdbId`. `check_mode_ids` lives at `[overrides].check_mode_ids` (global)
and `[overrides.instance."<name>"].check_mode_ids` (instance), with the
same per-kind id space in the section where it appears: in a Sonarr
context the key is a `tvdbId`, in a Radarr context a `tmdbId` (shape
`{ "<digit-string>": "audio|subtitles|any|all" }`). Instance-kind
scoping: a `sonarr_ids` key never matches a Radarr item and a
`radarr_ids` key never matches a Sonarr item; an
`[overrides.instance."<name>"]` section applies only to that named
instance (and by construction to that instance's kind). Global
`[overrides]` sections are **kind-specific by section name**: there is
NO kind-less global ID section (`sonarr_ids`/`radarr_ids`,
`sonarr_titles`/`radarr_titles` match only their own kind). One global
`[overrides].check_mode_titles` applies to BOTH kinds; a Sonarr series
and a Radarr movie with the same title both match it (acceptable, title
match is not kind-specific). Title keys match exact after trim +
lowercase (§20: shapes UNVERIFIED; tolerant extraction).

**originalLanguage tolerant resolution (rank 6):** accept (a) an
`{id, name}` object — resolve via `GET /language` id→name map, then
normalise the name via §8.6; (b) a bare string name — normalise via
§8.6; (c) a numeric id — resolve via `GET /language`. `Any` detection:
the `/language` list entry whose name is `"Any"` (trim + case-insensitive
match on the name, or id equal to that entry's id) is skipped, as is
`Original`. Unresolvable `originalLanguage` (no map hit, unnormalisable)
→ skip rank 6 only (log debug) and continue to rank 7.

`check_mode` resolution uses the identical scope/key order, then source
defaults (first present value wins):

| Rank | Scope | Source |
|---|---|---|
| 1 | instance | `[overrides.instance."<name>"].check_mode_ids` |
| 2 | global | `[overrides].check_mode_ids` |
| 3 | instance | `[overrides.instance."<name>"].check_mode_titles` |
| 4 | global | `[overrides].check_mode_titles` |
| 5 | instance default | `instances[].check_mode` if present |
| 6 | global default | `[engine].check_mode` (default `any`) |

### 7.1 Radarr profile derivation

`GET /api/v3/qualityprofile` (shape UNVERIFIED, §20) returns profiles
with a `language` object (`{id, name}`; tolerate plain string `name`).
Select the profile whose `id` equals `movie.qualityProfileId` from the
webhook or `GET /movie/{id}`. Normalise `language.name` via §8.6. Skip
languages whose id/name normalises to empty/Any/Original. `Any`
detection: the `GET /language` entry named `"Any"` (trim + case-insensitive
name match, or id equal to that entry's id) is skipped, as is `Original`;
an id/name absent from the `GET /language` map is likewise skipped
(tolerant, §20).

### 7.2 Sonarr custom-format derivation

Inputs: `GET /api/v3/customformat`, `GET /api/v3/language` (id → name
map), `GET /api/v3/qualityprofile`, and `series.qualityProfileId` from
the webhook or `GET /series/{id}`. Shapes are UNVERIFIED (§20).

1. Take the profile's `formatItems` list for `series.qualityProfileId`.
   Tolerate a map keyed by format id or an array of `{format, score}` /
   `{id, score}` objects. Only formats listed in `formatItems`
   participate; `score` is **ignored** for `required = true` language
   specs (required wins over score). Unlisted formats never contribute.
2. For each listed `customFormatId`, inspect its `specs`. A spec
   qualifies iff `implementation` equals `"LanguageSpecification"`
   **case-insensitively** (aligns with §20 tolerant rule),
   `required == true`, `negate == false`, and `exceptLanguage == false`
   (serde bool defaults false; missing `required`/`negate` treated
   false).
3. Resolve `spec.language` (or `spec.value` when `spec.language` is
   absent; accept both spellings) through the `GET /language` id → name
   map, then normalise the name via §8.6.
4. Skip the `Any` language and `Original` (tolerant match per §7.1);
   they are not languages. Non-required, negated, or `exceptLanguage`
   specs are excluded.
5. Collect the remaining normalised codes into `E` (deduplicated, sorted).
   Empty `E` → continue to rank 6 of the §7 table.

`GET /language`, custom format, and profile data are cached per instance
at boot and refreshed on restart. Series/movie `originalLanguage` is not
used by default (it describes origin, e.g. Japanese for anime the user
wants dubbed).

### 7.3 Owner parts and fixtures

- P1 defines `ExpectedLanguages`, `DerivationStrategy`, override config
  types, and the shared MediaInfo evidence contract types + fixtures
  (§8.2.1: Sonarr v3 slash-joined strings, Sonarr v5 structured streams,
  Radarr `audioStreams[]`/`subtitleStreams[]`, webhook `mediaInfo`
  arrays); P2 and P4 consume this contract.
- P4 owns the `CustomFormat`, `QualityProfile.formatItems`,
  `Language`, and `Series`/`Movie` type contract plus mock fixtures
  (required=true, negate=true, exceptLanguage=true, Any/Original,
  negative score, unlisted format, plus tolerant shape variants).
- P5 implements the algorithm and tests the full precedence tables,
  including ID-over-title, instance-scoped over title, check_mode order,
  and both ID/title spellings of custom-format specs.

## 8. File inspection (probing)

### 8.1 Primary evidence: ffprobe stream tags

Exact invocation (verified against ffprobe 7.1.5):

```bash
ffprobe -v error \
  -show_entries "stream=index,codec_name,codec_type:stream_tags=language,title:stream_disposition=default,forced,hearing_impaired,comment" \
  -of json -- "$FILE"
```

Parse tolerantly (ignore unknown fields such as `programs`,
`stream_groups`). Extract per stream: `codec_type` (audio/subtitle),
`tags.language` (may be absent in MKV, `"und"` in MP4),
`tags.title` (secondary), dispositions `default`, `forced`,
`hearing_impaired`, `comment`.

Rules:

- `und` / missing tag = **unknown**, never a failure (AG1).
- Tags are claims: a wrong tag passes ffprobe. This is a known limit;
  speech-ID verification is out of scope for v1 (NG1).
- Burned-in subtitles produce no subtitle stream and are undetectable.
  Documented limit; filename token `SUBBED` is weak corroboration only.
- **Commentary rule:** an audio stream is excluded from `A` (§9.1) iff
  `stream.disposition.comment == 1` OR `stream.tags.title` contains
  `"commentary"` (case-insensitive). Exact, deterministic.

### 8.2 Evidence authority and secondary evidence

**Decision (Probe + MediaInfo):** ffprobe is primary and authoritative.
One priority order applies everywhere (§9.1, §9.3, §17):

| Priority | Source | Can produce `Pass` | Can produce `Fail` | Role |
|---|---|---|---|---|
| 1 | `probe` (local ffprobe on mapped path) | Yes | Yes | Authoritative whenever usable |
| 2 | `mediainfo` (*arr MediaInfo) | Yes | Yes, only per §8.2.1 matrix | Substitute when local probe is unusable per matrix; never overrides a usable probe |
| 3 | `sidecar` / `filename` | **Never** | **Never** | Unknown corroboration only; annotate `reason` / `corroboration`; never forces `Unknown` over probe/MediaInfo |

Authority rules, eligibility matrix, and the MediaInfo/string parsing
contract are §8.2.1–§8.2.2. `probe.enabled = false` skips ffprobe; falls
to MediaInfo if allowed, else `Unknown` (`probe_disabled` when
`allow_mediainfo_fallback=true`; `mediainfo_disabled` when false).

#### 8.2.1 Probe outcome matrix (MediaInfo eligibility)

`allow_mediainfo_fallback` default true. MediaInfo is a substitute for
probe ONLY in the two `Yes` rows below; elsewhere it is not read.
**Canonical disabled-fallback rule (one rule):** when the probe outcome is
`path_unreachable` or `probe_disabled` AND
`probe.allow_mediainfo_fallback = false`, the stored `reason` is the
single code `mediainfo_disabled` (it overrides the row's own reason).
All other rows keep their own reason and remain Unknown-only.

| Probe failure reason | Example | MediaInfo allowed? | Verdict ceiling |
|---|---|---|---|
| `path_unreachable` | no `path_map` match; mapped path missing/not regular/unreadable | Yes | MediaInfo Pass/Fail; else `Unknown(path_unreachable)`; if `allow_mediainfo_fallback=false` → `Unknown(mediainfo_disabled)` |
| `probe_disabled` | `probe.enabled = false` (ffprobe skipped entirely) | Yes | MediaInfo Pass/Fail; else `Unknown(probe_disabled)`; if `allow_mediainfo_fallback=false` → `Unknown(mediainfo_disabled)` |
| `probe_timeout` | exceeds `probe.timeout_secs` | No | `Unknown` only (`probe_timeout`) |
| `probe_unavailable` | `ffprobe` missing (`ENOENT`) | No | `Unknown` only (`probe_unavailable`) |
| `probe_failed` | exit non-zero, corrupt file, invalid/empty JSON | No | `Unknown` only (`probe_failed`) |
| `download_in_progress` | in-progress extension | No | `Unknown` only (`download_in_progress`); polling retries later |
| `unsupported_extension` | not in `probe.extensions` | No | `Unknown` only (`unsupported_extension`) |

`probe.enabled = false` skips ffprobe entirely; it is the only case
where MediaInfo is read without `path_unreachable`. When MediaInfo
evidence is obtained, the verdict ceiling is Pass/Fail, or
`Unknown(und_only)` when every stream is `und`/missing (same §9 rules).
`evidence_source = mediainfo` in all obtained cases (§8.2.1 ordered
list below). `probe.allow_filename_fallback` (default true) controls only
whether sidecar/filename corroboration is scanned and annotated; with
`false` the `corroboration` field is **omitted** from the ledger/log JSON
and from the `check` JSON output, and verdict, `reason`, and
`evidence_source` are unchanged.

**Simultaneous probe-failure reason precedence (first matching rule
wins, exact order):**
1. `download_in_progress` — in-progress extension suffix (closed list
   below)
2. `unsupported_extension` — extension not in `probe.extensions`
3. `probe_disabled`
4. `path_unreachable`
5. `probe_unavailable`
6. `probe_failed`
7. `probe_timeout`

`download_in_progress` is evaluated BEFORE `unsupported_extension` (a
`.part` file is in progress regardless of its base extension). The
in-progress extension list is closed, matched as a case-insensitive
suffix: `.part`, `.!qB`, `.crdownload`, `.download`, `.aria2`, `.!ut`,
`.__!`, `.tmp`. A file matches at most one suffix rule. Examples:
`probe.enabled=false` with an unreachable path yields `probe_disabled`;
a timed-out probe on an unreachable path yields `path_unreachable`. When
`allow_mediainfo_fallback=false` and the outcome is `path_unreachable` or
`probe_disabled`, the stored reason is `mediainfo_disabled` (single
override code above).

**Canonical `reason` codes (exact list; `reason` always stays the primary
code — corroboration never replaces it):**

| Code | When set |
|---|---|
| `ok` | Pass from `probe` evidence |
| `ok_mediainfo` | Pass from `mediainfo` evidence |
| `mismatch` | Fail from `probe` evidence (§9.1 positive-evidence rule) |
| `mismatch_mediainfo` | Fail from `mediainfo` evidence |
| `no_expected_language` | Derivation §7 rank 9: `E` empty; exits to `DoneUnknown` immediately (§9.4), never increments `probe_retries` |
| `manual_import` | `SkippedManual`: no `downloadId` |
| `path_unreachable` | No `path_map` match / mapped path missing, not regular, or unreadable; stored only when `allow_mediainfo_fallback=true` and no usable MediaInfo evidence |
| `probe_disabled` | `probe.enabled=false`; stored only when `allow_mediainfo_fallback=true` and no usable MediaInfo evidence |
| `mediainfo_disabled` | Probe outcome is `path_unreachable` or `probe_disabled` AND `allow_mediainfo_fallback=false`; single pinned override code (never stored as `path_unreachable`/`probe_disabled` in this case) |
| `probe_timeout` | ffprobe exceeded `probe.timeout_secs` |
| `probe_failed` | ffprobe exit non-zero, corrupt file, or invalid/empty JSON |
| `probe_unavailable` | `ffprobe` binary missing (`ENOENT`) |
| `download_in_progress` | In-progress extension suffix (closed list `.part`, `.!qB`, `.crdownload`, `.download`, `.aria2`, `.!ut`, `.__!`, `.tmp`; case-insensitive) |
| `unsupported_extension` | Extension not in `probe.extensions` |
| `und_only` | Authoritative evidence exists but every in-scope stream is `und`/missing/commentary-only/forced-only (§9.1 class `U`) |
| `queue_guard_persistent` | `guard_stops >= QUEUE_GUARD_MAX_STOPS` (§9.4) |
| `episodefile_lookup_failed` | History ingest only (§13.1): `GET /episodefile/{id}` failed/404; `item_key` fell back to history `episodeId` alone (ledger annotation, not a verdict reason) |

**Corroboration annotation format (exact):** corroboration is stored in
the ledger/log JSON as a sibling field and never overwrites `reason`:

```json
"corroboration": {
  "filename_tokens": ["zh", "en"],
  "sidecars": [{"file": "Movie.zh-Hans.srt", "language": "zh-Hans"}]
}
```

`filename_tokens` lists normalised §8.2.4 whole-segment tokens found in
the scanned region (empty/absent when none found or scan disabled);
`sidecars` lists §8.2.3 sidecar files with their normalised suffix
language. Stored ledger `corroboration.filename_tokens` is a string
array only (normalised language codes). The `filename_conflict` marker
appears **only** in log detail (a tracing field). It never appears in
stored JSON (ledger `corroboration_json`). The primary `reason` code
above is unchanged.

**`evidence_source` selection rule (every outcome — ordered decision
list):** `evidence_source` reflects the primary evidence actually
obtained, regardless of verdict. Enum is exactly
`probe | mediainfo | none`. Sidecar/filename NEVER set `evidence_source`
(they only populate `corroboration`). Apply in order; first match wins:
1. Probe result obtained (any verdict: Pass, Fail, or `Unknown`
   including `und_only` with all tags missing) → `evidence_source = probe`.
2. Else MediaInfo obtained (any verdict including `und_only` via
   MediaInfo) → `evidence_source = mediainfo`.
3. Else no primary evidence obtained (`probe_failed`, `probe_disabled`,
   `probe_timeout`, `probe_unavailable`,
   `path_unreachable`-without-MediaInfo, `download_in_progress`,
   `unsupported_extension`, `SkippedManual`, `no_expected_language`,
   `DoneGone`) → `evidence_source = none`.

Conflict rules (exact):

- A usable `probe` result ends evidence selection. Example: probe says
  `eng` audio only and `E = {en}` → `Pass`, even if the filename says
  `CHINESE` or a sidecar says `.zh.srt`.
- `mediainfo` is read per the matrix above only. If MediaInfo evidence
  is obtained, it produces Pass/Fail, or `Unknown(und_only)`, with
  `evidence_source = mediainfo` (ordered list above).
- `sidecar` and `filename` never contribute to `A` or `S` in §9.1.
  "Weak corroboration" DOES exactly one thing: add source + token info to
  the verdict's `corroboration` array and annotate `reason`. It never
  sets Pass, never sets Fail, never forces `Unknown` over a probe or
  MediaInfo verdict, and never triggers remediation.
- **Sidecar behavior in `subtitles` mode:** sidecar subtitle languages
  count toward subtitle evidence ONLY as corroboration of an `Unknown`
  verdict; they never satisfy `subtitles` mode (or `any`/`all`) alone.
- `evidence_source` enum (one place, §8.2.1): `probe | mediainfo | none`
  only. `corroboration` is the object defined in §8.2.1
  (`filename_tokens` + `sidecars`), omitted when
  `allow_filename_fallback=false`.

#### 8.2.2 *arr MediaInfo contract (owned by P1, consumed by P2/P4)

All shapes below are UNVERIFIED against a live instance (§20); one
tolerant parser accepts all three encodings and never fails on missing
fields:

| Source | Fields consumed | Encoding |
|---|---|---|
| Webhook `mediaInfo` (Sonarr/Radarr) | `mediaInfo.audioLanguages`, `mediaInfo.subtitles` | array of strings; also tolerate slash-joined string |
| Sonarr v3 file response | `episodeFile.mediaInfo.audioLanguages`, `.subtitles` | slash-joined string, `/` separator, e.g. `"eng/jpn"`; empty string = none |
| Radarr file response/webhook | `mediaInfo.audioStreams[]`, `mediaInfo.subtitleStreams[]` | objects `{language, title, forced, hearingImpaired}` |

Sonarr v5 structured `audioStreams[]`/`subtitleStreams[]` are accepted by
the same structured-stream rule (tolerant, §20).

Parsing rules (exact):

- Split strings/array elements on `/`, trim, drop empty items. Every
  item is normalised via §8.6 (code normalisation first, then full-name
  table / per-instance `GET /language` map when alphabetic >3 chars).
  Empty string, `null`, absent field, or `[]` = **no evidence** for that
  scope (never Fail).
- `language` on a structured stream may be a string code or an object
  with `id`/`name`; resolve `id` via the `GET /language` map, then
  normalise the resulting name via §8.6. `und`/`mul`/unresolvable = no
  evidence.
- Structured `forced = true` subtitle streams are excluded from
  `S` unless `language.accept_forced_subtitles = true`. Slash-joined
  strings carry no forced bit, so they are treated as non-forced.
- Structured `hearingImpaired = true` subtitles count as that language
  when `language.accept_hearing_impaired = true` (default).
- Structured audio stream `title` containing `"commentary"`
  (case-insensitive) is excluded from `A` always (same commentary rule
  as §8.1). Slash-joined strings carry no title, so nothing is excluded.
- **`require_default_stream_match` scope (one rule, §9.1/§9.2):**
  MediaInfo evidence has no default-stream flag, so with MediaInfo
  evidence `require_default_stream_match` is **ignored** (treated as
  `false`); a MediaInfo-based Pass/Fail never depends on the default
  flag. This applies to slash-joined strings and structured streams
  alike (structured streams carry no disposition in the §8.2.2 contract).

#### 8.2.3 Sidecar subtitles

Files next to the media file and in its `Subs/` subfolder:
`Movie.en.srt`, `Movie.zh-Hans.srt`, `Movie.en.forced.srt`. Extensions:
`srt ass ssa vtt sub`. Language from the suffix segment immediately
before the extension (normalised via §8.6); bare `Movie.srt` is
unknown-language. Corroboration only (§8.2); `allow_filename_fallback =
false` disables this scan.

#### 8.2.4 Closed filename token table

Tokenise: strip directory and extension, lowercase, split on
`[\s._\-\[\]()]+`, drop empty segments. Tokens match **whole segments
only** — never substrings (so `ENG` does not match `ENGINE`).

Title-word false-positive rule (deterministic): find the first segment
matching `^(19|20)\d{2}$` (year) or `^s\d{1,4}(e\d{1,4})?$`
(season/episode). If found, scan segments **from that anchor onward**
only. If no anchor, scan segments after the last `-` separator in the
original filename; if none, scan no segments. Example:
`The.English.Patient.1998.1080p.mkv` → anchor `1998`; `English` before
the anchor is ignored.

| Group | Tokens (whole segments, case-insensitive) | Normalised code |
|---|---|---|
| Language | `english eng`, `french fre fra fr`, `german ger deu de`, `spanish spa es`, `italian ita it`, `japanese jpn ja`, `korean kor ko`, `chinese chi zho zh`, `mandarin cmn`, `cantonese yue`, `russian rus ru`, `portuguese por pt`, `dutch nld nl`, `swedish swe sv`, `norwegian nor no`, `danish dan da`, `finnish fin fi`, `polish pol pl`, `arabic ara ar`, `hindi hin hi`, `turkish tur tr`, `thai tha th`, `vietnamese vie vi`, `indonesian ind id` | `en fr de es it ja ko zh cmn yue ru pt nl sv no da fi pl ar hi tr th vi id` (after §8.6) |
| Group (no language code) | `dual`, `multi`, `subbed`, `dubbed`, `hardcoded` | none; annotate only |

Under `chinese_family = "macrolanguage"` (A2), `cmn`/`yue` resolve to
`zh`; under `strict`, they remain `cmn`/`yue`. Conflicting language
tokens in the scanned region are listed in
`corroboration.filename_tokens` (format §8.2.1; stored value is a
string array only). The `filename_conflict` marker appears only in log
detail (a tracing field), never in stored JSON. The primary `reason`
code is unchanged.
They never set
Pass/Fail and never force `Unknown`: an authoritative probe/MediaInfo
verdict always stands.

### 8.3 Implementation choice

Call `ffprobe` as a subprocess; parse JSON with serde_json. No
`ffmpeg-next` FFI (version coupling with system FFmpeg), no pure-Rust
MKV parser (partial container coverage). If `ffprobe` is missing at
runtime (`ENOENT`), probing reports `probe_unavailable` → verdict
`Unknown`; MediaInfo is NOT used (matrix §8.2.1).

Docker: copy a pinned static `ffprobe` binary (`mwader/static-ffmpeg`,
pinned by digest) into a `debian:trixie-slim` runtime. Fallback if the
static binary fails verification on either arch: `apt-get install
--no-install-recommends ffmpeg` (image grows to ~527 MB — acceptable,
documented). Verify both `linux/amd64` and `linux/arm64` in the build
acceptance tests. Pin base images by digest.

### 8.4 Explicitly out for v1: speech language ID

Whisper-class models (75 MiB–2.9 GiB) plus `ffmpeg` extraction per audio
track are heavy, error-prone on sparse dialogue, and hard to ship in the
image. Reserved as a future, feature-flagged sidecar for `Unknown`
cases only. v1 `Unknown` handling is log + §14-trigger webhook +
retry-probe (§9.3/§9.4).

### 8.5 Reachability and degradation

- Probe only if the mapped local path exists and is a regular file with
  a media extension (configurable list; default:
  `mkv mka mp4 m4v mov avi webm ts m2ts m4a mp3 flac aac opus ogg wav`).
  Outcome checks use the §8.2.1 precedence order: in-progress extension
  first (closed case-insensitive suffix list `.part`, `.!qB`,
  `.crdownload`, `.download`, `.aria2`, `.!ut`, `.__!`, `.tmp`) →
  `Unknown(download_in_progress)`; then extension not in
  `probe.extensions` → `Unknown(unsupported_extension)`. A `.part` file
  is `download_in_progress` regardless of its base extension;
  download-in-progress retries by polling later.
- If the file is unreachable inside the container (missing mapped path,
  unreadable, or no `path_map` match), apply the §8.2.1 matrix: MediaInfo
  only when eligible (`allow_mediainfo_fallback = true`), setting
  `evidence_source = mediainfo` only when MediaInfo is obtained
  (§8.2.1 ordered list); if `allow_mediainfo_fallback = false`
  → `Unknown(mediainfo_disabled)`; else `Unknown(path_unreachable)`.
- Timeout per probe: `probe.timeout_secs` (default 15) →
  `Unknown(probe_timeout)` only (no MediaInfo). Concurrency cap:
  `probe.concurrency` (default 2).
- Never use `-count_packets`, `-show_packets`, `-analyze_frames` etc.:
  probing must stay header-only (bounded ~5 MB read), O(header) even on
  20 GB files.

### 8.6 Language code normalisation

- Canonicalise to lowercase BCP-47 primary subtag:
  `en`, `eng` → `en`; `zho`, `chi`, `zh` → `zh`; `cmn` and `yue` remain
  distinct codes under `chinese_family = "strict"` and resolve to `zh`
  only under `chinese_family = "macrolanguage"`, exactly as the Chinese
  script match matrices below state (the strict matrix governs). The
  static code table is closed over the §8.2.4 token
  languages plus the languages named in this spec, covering both
  ISO 639-2 B and T forms (and 639-1):

  | Canonical | 639-1 | 639-2/B | 639-2/T |
  |---|---|---|---|
  | `en` | `en` | `eng` | `eng` |
  | `zh` | `zh` | `chi` | `zho` |
  | `cmn` | — | `cmn` | `cmn` |
  | `yue` | — | `yue` | `yue` |
  | `ja` | `ja` | `jpn` | `jpn` |
  | `ko` | `ko` | `kor` | `kor` |
  | `de` | `de` | `ger` | `deu` |
  | `fr` | `fr` | `fre` | `fra` |
  | `es` | `es` | `spa` | `spa` |
  | `ru` | `ru` | `rus` | `rus` |
  | `it` | `it` | `ita` | `ita` |
  | `pt` | `pt` | `por` | `por` |
  | `nl` | `nl` | `dut` | `nld` |
  | `sv` | `sv` | `swe` | `swe` |
  | `no` | `no` | `nor` | `nor` |
  | `da` | `da` | `dan` | `dan` |
  | `fi` | `fi` | `fin` | `fin` |
  | `pl` | `pl` | `pol` | `pol` |
  | `ar` | `ar` | `ara` | `ara` |
  | `hi` | `hi` | `hin` | `hin` |
  | `tr` | `tr` | `tur` | `tur` |
  | `th` | `th` | `tha` | `tha` |
  | `vi` | `vi` | `vie` | `vie` |
  | `id` | `id` | `ind` | `ind` |

  Unknown codes not in this table pass through as their lowercased
  primary subtag (e.g. `xx-YY` → `xx`); §11 config validation separately
  rejects unknown config codes.
- `und`/`mul`/absent → `Unknown`.
- Region subtag ignored for matching (`en-US` ≈ `en-GB`).
- Script subtags (`zh-Hans`, `zh-Hant`) are distinct **only as the
  §8.6 Chinese script match matrices below state** (the strict matrix
  governs): an expected language without a script ignores any stream
  script; a scripted stream vs a differently-scripted expected is
  `NoMatch` in both modes; in `macrolanguage` mode only, a stream
  lacking a script subtag matches a scripted expected on the primary
  subtag (not MP4-only). Justification: the §8.1 ffprobe command
  requests stream tags only, never container `format_name`, so
  container-based branching is unavailable.

**Full-name → code rule (applies wherever §8.6 is called: §7.1/§7.2,
§8.2.2, §9.4 queue guard, §10.3 Hydra attrs):** trim and casefold the
value. (1) **Code normalisation first**: if the value is a code of ≤3
ASCII letters (ISO 639-1 / ISO 639-2 B and T forms, e.g. `eng`, `ger`,
`deu`, `zho`, `chi`, `cmn`, `yue`) or a BCP-47 tag, apply the static
code table above; `und`/`mul`/absent → `Unknown`. (2) **Name resolution**:
if the value is alphabetic and longer than 3 chars, try the closed
static name table below first, then the per-instance runtime map
`name → id → code` built at boot from `GET /api/v3/language` for each
configured instance (case-insensitive name match; the matched entry's
canonical name is then mapped via the static name table). A name absent
from both tables, or a name mapped to `Any`/`Original`, is
unresolvable (skip that value; never guess). Static table (covers all
§8.2.4 token names and *arr `/language` names):

| Full name (case-insensitive) | Code (after family rules) |
|---|---|
| English | `en` |
| Chinese | `zh` |
| Mandarin | `cmn` (→ `zh` under `macrolanguage`; `cmn` under `strict`) |
| Cantonese | `yue` (→ `zh` under `macrolanguage`; `yue` under `strict`) |
| Japanese | `ja` |
| Korean | `ko` |
| German | `de` |
| French | `fr` |
| Spanish | `es` |
| Russian | `ru` |
| Italian | `it` |
| Portuguese | `pt` |
| Dutch | `nl` |
| Swedish | `sv` |
| Norwegian | `no` |
| Danish | `da` |
| Finnish | `fi` |
| Polish | `pl` |
| Arabic | `ar` |
| Hindi | `hi` |
| Turkish | `tr` |
| Thai | `th` |
| Vietnamese | `vi` |
| Indonesian | `id` |
| Any, Original | skip (not languages) |

Additional *arr names not in this table resolve through the per-instance
`GET /language` map only when their canonical name maps to a code above;
otherwise they are unresolvable (§20 tolerant extraction).

**Decision A2:** `language.chinese_family = "macrolanguage"` (default):
`zh`, `zho`, `chi`, `cmn`, `yue` all count as Chinese unless an explicit
script (`zh-Hans` / `zh-Hant`) is requested. `strict`: only `zh`, `zho`,
`chi` count as Chinese; `cmn` and `yue` remain distinct codes.

**Chinese script match matrix (total — every cell defined).** Cell =
`M` match (satisfies Pass when in mode scope), `N` NoMatch (counts as a
known-language non-matching stream), `U` Unknown (untagged/`und`: no
match, no fail evidence). Expected with no script ignores any stream
script (primary + family rule only). A scripted stream vs a
differently-scripted expected is `N` in BOTH modes (`Hans` ≠ `Hant`).
A no-script stream matches a scripted expected on primary subtag ONLY in
`macrolanguage` mode; in `strict` mode a no-script stream never matches
a scripted expected. This resolves A2 vs the no-script fallback,
which applies in macrolanguage mode (strict matrix governs).

`chinese_family = "macrolanguage"`:

| Expected \ Stream | zh | zho | chi | cmn | yue | zh-Hans | zh-Hant | untagged/und |
|---|---|---|---|---|---|---|---|---|
| `zh` | M | M | M | M | M | M | M | U |
| `zh-Hans` | M | M | M | M | M | M | N | U |
| `zh-Hant` | M | M | M | M | M | N | M | U |

`chinese_family = "strict"` (`zh`/`zho`/`chi` collapse to `zh`; `cmn`,
`yue` are distinct codes and never match any `zh*` expected):

| Expected \ Stream | zh | zho | chi | cmn | yue | zh-Hans | zh-Hant | untagged/und |
|---|---|---|---|---|---|---|---|---|
| `zh` | M | M | M | N | N | M | M | U |
| `zh-Hans` | N | N | N | N | N | M | N | U |
| `zh-Hant` | N | N | N | N | N | N | M | U |

Rationale for the strict scripted rows: in `strict` mode a plain
(no-script) stream is not evidence for a specific script, so it does not
satisfy `zh-Hans`/`zh-Hant`; only an explicitly scripted same-script
stream matches. The `untagged/und` column is `U` in every row and mode.

## 9. Verdict engine

### 9.1 Check modes and complete verdict table

For expected set `E` (§7) and audio languages `A`, subtitle languages `S`
taken **only** from the authoritative source per §8.2 (normalised,
dispositions applied per §9.2):

| Mode | Pass condition |
|---|---|
| `audio` | `A ∩ E ≠ ∅` |
| `subtitles` | `S ∩ E ≠ ∅` (forced subs excluded unless `accept_forced_subtitles=true`) |
| `any` (default) | audio pass **or** subtitle pass |
| `all` | audio pass **and** subtitle pass |

**Evidence classes** (after exclusions: commentary audio excluded from
`A` always; forced subs excluded from `S` unless
`accept_forced_subtitles=true`; `und`/`mul`/missing language is not a
known language):

- `M` = at least one matching language stream in scope (`∩ E ≠ ∅`),
  counted after commentary/forced/hearing-impaired **and default**
  exclusions (§9.2).
- `W` = scope has ≥1 known-language stream counted after disposition +
  default exclusions (§9.2) and none matches `E`.
- `U` = scope has no known-language stream (only `und`/missing, empty,
  commentary-only audio, or forced-only subtitles).

**Positive-evidence rule (exact):** `Fail` requires ≥1 known-language
stream in the mode's scope after exclusions and no matching stream.
Pass requires ≥1 matching stream in the mode's scope. Otherwise
`Unknown`. For `any`: Pass if any scope passes; Fail if no scope passes
and ≥1 scope has positive known-language evidence; else Unknown. For
`all`: Pass if both scopes pass; Fail if ≥1 scope fails; else Unknown.

| Audio `A` class \ Subtitle `S` class | Mode `audio` | Mode `subtitles` | Mode `any` | Mode `all` |
|---|---|---|---|---|
| `A = M`, `S = M` (matching stream present both) | Pass | Pass | Pass | Pass |
| `A = M`, `S = W` | Pass | Fail | Pass | Fail |
| `A = M`, `S = U` (missing/und/forced-only subtitles) | Pass | Unknown | Pass | Unknown |
| `A = W`, `S = M` | Fail | Pass | Pass | Fail |
| `A = W`, `S = W` (only wrong-language streams) | Fail | Fail | Fail | Fail |
| `A = W`, `S = U` | Fail | Unknown | Fail | Fail |
| `A = U`, `S = M` | Unknown | Pass | Pass | Unknown |
| `A = U`, `S = W` | Unknown | Fail | Fail | Fail |
| `A = U`, `S = U` (only und/missing streams) | Unknown | Unknown | Unknown | Unknown |

Special cases folded into the classes:

- **Forced-only subtitle** (`accept_forced_subtitles = false`, default):
  all subtitle streams forced → `S = U` (row `A=M,S=U` etc.). With
  `accept_forced_subtitles = true`, forced subtitles enter `S` as
  normal known-language streams → `S = M` or `S = W`.
- **Commentary-only audio** (all audio streams commentary): `A = U`
  always (`rows A=U`). It never produces Fail and never blocks Pass.
- **Hearing-impaired** subtitles enter `S` normally when
  `accept_hearing_impaired = true` (default); `false` excludes them as
  `U`.
- `require_default_stream_match = true`: non-default streams are
  excluded from BOTH `M` and `W` (invisible to the verdict — a scope
  whose only known streams are non-default becomes class `U`, never
  `W`); default `false` counts all streams. MediaInfo evidence ignores
  this flag (treated as `false`, §8.2.2).
- Sidecar languages and filename tokens never enter `A` or `S` (§8.2).

### 9.2 Disposition rules (defaults, all configurable)

- Any matching stream passes; the matching stream need not be the
  `default` stream (`require_default_stream_match = false` default) —
  multi-audio files pass if a requested language exists anywhere.
  When `true`, non-default streams are excluded from BOTH `M` and `W`
  (§9.1); with MediaInfo evidence the flag is ignored (treated as
  `false`, §8.2.2) because MediaInfo carries no default flag.
- `forced` subtitles do not satisfy a subtitle requirement unless
  `accept_forced_subtitles = true`.
- `hearing_impaired` (SDH) subtitles **do** count as that language
  (`accept_hearing_impaired = true` default).
- Commentary audio streams are excluded from `A` per the §8.1 commentary
  rule (disposition `comment == 1` OR title contains `"commentary"`).

### 9.3 Verdict and state enums (defined once)

**Verdict** — result of evaluating one file (stored in `file_checks` and
`items.verdict`):

| Verdict | Meaning | Default action |
|---|---|---|
| `Pass` | §9.1 satisfied by authoritative evidence (§8.2) | Record in ledger. Nothing else. |
| `Fail` | §9.1 positive-evidence rule met: ≥1 known-language stream in mode scope and none matching | Remediation ladder §10 |
| `Unknown` | No usable/positive authoritative evidence: `und`/missing tags, commentary-only/forced-only scope, probe timeout/unavailable/failed, path unreachable, download in progress, no expected language | Structured log always; outbound webhook ONLY on a §14 trigger (every `DoneUnknown` entry, including `no_expected_language`, is a §14 trigger; intermediate retries are log-only). Intermediate retryable Unknown → `state = WaitingAction`, `next_action_at = now_ms + probe_retry_delay_secs * 1000` (§9.4); when `probe_retries >= unknown_retries` → `DoneUnknown` (until file changes). **Never** search or delete on `Unknown`. |
| `SkippedManual` | No `downloadId` (manual import) | Structured log always; outbound webhook NEVER (§14 row 3, `channel: log-only`); never remediate (AG3) |

**State** — lifecycle of a logical item (stored in `items.state`):

| State | Meaning |
|---|---|
| `Pending` | Queued, not yet probed |
| `InProgress` | Probe or remediation step running; lease held |
| `WaitingAction` | Durable wait until `next_action_at` (intermediate Unknown probe retry / cooldown / post-failure / grab delay / queue-guard stop) |
| `DonePass` | Terminal: Pass recorded |
| `DoneUnknown` | Terminal: `Unknown` retries exhausted |
| `DoneManual` | Terminal: `SkippedManual` |
| `DoneGone` | Terminal (revived only on new fingerprint §9.5): *arr stored-file lookup returned 404 on a row where `is_done_gone_eligible` is true (predicate below) — file vanished externally; log debug only, no notify, no remediation. A 404 where `is_done_gone_eligible` is false is expected absence (§10, §13.1), not `DoneGone` |
| `WouldRemediate` | Terminal dry-run outcome: Fail recorded, no mutating calls |
| `DoneExhausted` | Terminal enforce outcome: `remediation_attempts = max_attempts` with file still wrong, or (enforce only) no mutating step enabled (§10.2.1) |

**`is_done_gone_eligible` (one exact predicate, SQL-testable; use this
name verbatim in every 404/`DoneGone` rule):**
```sql
(lease_owner IS NULL OR lease_expires_at < :now_ms)
AND current_step IS NULL
AND state IN ('Pending','DonePass','DoneUnknown','DoneExhausted','DoneManual','WouldRemediate')
```
A row is eligible iff all three conjuncts hold. `WaitingAction` and
`InProgress` rows are never eligible. Round-end cooldown rows are
`WaitingAction` (they clear `current_step`); they are ineligible. A
post-delete row in `WaitingAction` (search wait, Hydra wait, cooldown)
is ineligible until its wait resolves via ladder recheck. The ladder
recheck does its own lookup; do not mark `DoneGone` from that wait.

`Fail` is never terminal: it enters the §10 ladder (`dry_run` →
`WouldRemediate`; `enforce` → `DonePass`, `DoneExhausted`, or `DoneGone`).

`Fail` requires positive evidence per §9.1. A file with only `und`
streams, only commentary audio, or only forced subs (default flags) is
`Unknown`, not `Fail`. Conflicting filename tokens alone never decide a
verdict and never force `Unknown` over a probe/MediaInfo verdict (§8.2.4).

### 9.4 Safety guards (apply to every remediation)

- **Mode gate:** `engine.mode = "dry_run"` (shipped default) logs would-be
  actions and calls **nothing** mutating on *arr/Hydra. `"enforce"`
  requires explicit opt-in. There is no separate `dry_run` boolean field.
- **Manual-import guard:** items with no `downloadId` → `SkippedManual`.
- **Already-correct queue guard (exact rule):** query
  `GET /api/v3/queue`. Exclude queue items whose `downloadId` equals
  this failed item's `downloadId`. Guard language set = tokens found in
  the queue item **title** ∪ normalised values of the queue item
  `languages` field (when present, tolerant §20: strings or `{id,name}`
  objects; each value normalised via §8.6 code-first, then full-name
  table / per-instance `GET /language` map — see §8.6 and §11 validation).
  Title-token extraction for queue/release
  titles: **whole-segment match only** — a segment is a maximal
  `[A-Za-z]+` run split on non-letters; scan the **entire** title (no
  filename anchor, no position rule — §8.2.4 anchor rules do NOT apply
  here); token table = the §8.2.4 closed table; case-insensitive.
  Explicit warning: in `WEB-DL` titles, `DL` is not in the table and
  `WEB` is not in the table → no false token is produced. Guard is true
  iff any remaining item has guard languages ∩ `E ≠ ∅`; then do not
  start another mutating step. **Checkpoint order (exact, numbered):**
  1. (a) queue-guard checkpoint at round start — runs **FIRST**, BEFORE
     the `remediation_attempts` increment and cap check (§10); a guard
     stop therefore does NOT consume an attempt, consistent with
     `guard_stops`.
  2. (b) queue-guard checkpoint before Hydra push (§10.3).
  3. (c) queue-guard checkpoint at every wait/recheck after a durable
     wait.
  On guard true, record
  action `queue_guard_stop`, increment `items.guard_stops` by 1 (this
  increment happens at the moment the stop is recorded; a guard stop
  does NOT increment `remediation_attempts`), **preserve
  `items.current_step`** (never clear it on a guard stop; checkpoint (c)
  also preserves `items.recheck_next_step`), set
  `WaitingAction` with `next_action_at = now + attempt_cooldown_secs`,
  and recheck later — the poller re-evaluates when `next_action_at` is
  due (§10.2.1). On wake, resume re-runs ONLY that checkpoint's guard;
  if the guard passes, continue at `current_step` without incrementing
  `remediation_attempts` (§9.5.1 resume rule).
  Termination: when `guard_stops >= QUEUE_GUARD_MAX_STOPS` (fixed
  constant `QUEUE_GUARD_MAX_STOPS = 3`, no config key) the item enters
  `DoneExhausted(reason=queue_guard_persistent)` and notifies per §14.
  `guard_stops` resets to 0 only on file-fingerprint change (§9.5).
- **Attempt caps (two separate counters):**
  - `probe_retries` — per current file fingerprint; increments ONLY on
    these exact probe-evidence Unknown reasons:
    `probe_timeout`, `probe_failed`, `download_in_progress` (the §8.2.1
    in-progress row; it DOES increment), and the literal
    `path_unreachable` (stored only when `allow_mediainfo_fallback=true`
    and there is no usable MediaInfo evidence; it DOES increment).
    `unsupported_extension` is ordered after `download_in_progress` but
    does NOT increment `probe_retries` (immediate `DoneUnknown`, reason
    preserved, first evaluation). `mediainfo_disabled` (the
    `allow_mediainfo_fallback=false` override code) NEVER increments
    `probe_retries`: the item exits to `DoneUnknown(mediainfo_disabled)`
    on first evaluation because probing retry cannot change file
    reachability or probe config. Cap `engine.unknown_retries`
    (default 3); boundary: increment `probe_retries`, then if
    `probe_retries >= unknown_retries` → terminal `DoneUnknown`;
    otherwise intermediate Unknown stays in the non-terminal
    `WaitingAction` state with
    `next_action_at = now_ms + probe_retry_delay_secs * 1000`
    (`engine.probe_retry_delay_secs`, default 300, §11). The poller
    re-probes when `next_action_at <= now_ms`; intermediate retries are
    log-only (§14). Reset `probe_retries = 0` on fingerprint change.
    `no_expected_language` does NOT increment `probe_retries` (a probe
    retry cannot change derivation): the item exits to
    `DoneUnknown(reason=no_expected_language)` immediately after the
    first evaluation. Every other Unknown reason not in the list above
    (including `probe_disabled`, `probe_unavailable`, `unsupported_extension`,
    `und_only`, and `mediainfo_disabled`) likewise does not increment
    `probe_retries` and exits to `DoneUnknown` (reason preserved) on
    first evaluation. **Config-change note:** a config change (for
    example flipping `allow_mediainfo_fallback`) takes effect only after
    restart; restart re-evaluates non-terminal rows only, so a
    `DoneUnknown(mediainfo_disabled)` row stays terminal until the file
    changes (fingerprint change revival, §9.5).
  - `remediation_attempts` — per logical item (`item_key`, §9.5),
    **never reset** by file replacement or terminal revival; cap
    `engine.max_attempts` (default 3), with
    `engine.attempt_cooldown_secs` (default 1800) between rounds.
    Increment **once per round at round start** (before Step 1, same
    `BEGIN IMMEDIATE` transaction); if already `≥ max_attempts`, enter
    `DoneExhausted` without starting a round. Cap reached after a round →
    `DoneExhausted`, notify `remediation_exhausted`.
- **Idempotency / file fingerprint:** `file_checks.file_fingerprint`
  identifies one file identity; a re-delivered webhook for the same
  fingerprint is a no-op.
  - Local stat available: `L|instance|kind|file_id|path|size|mtime_ns|
    inode|ctime_ns`.
  - Local stat unavailable (§8.5 unreachable): *arr-reported
    `A|instance|kind|file_id|path|size|mtime` when *arr reports
    size+mtime; else `A|instance|kind|file_id|path|size`.

### 9.5 Logical item identity, durable waits, and concurrency

- **`item_key`** = `instance + "|" + kind + "|" + media_id + "|" +
  sorted(episode_ids).join(",")` (for Sonarr, `media_id = series.id` and
  `episode_ids` from `episodeFile.episodes[].id`; for Radarr,
  `media_id = movie.id` and `episode_ids = ""`). `instance` is the exact
  configured `[[instances]].name`: from the webhook URL `instance_name`
  for webhook ingest, or the polled instance's name for polling. It
  survives file replacement, so `items.remediation_attempts` applies to
  the logical item, not to a single file identity.
- **Counter/row ownership (after round-1 fix):**
  - `items` row: one per `item_key`; holds `remediation_attempts`
    (item-level, survives replacement), `probe_retries` (current file,
    reset on fingerprint change), current file identity/fingerprint,
    `title`/`episode_label`, `annotation`, state, `next_action_at`,
    `current_step`, `arr_command_id`, `arr_search_issued_at`,
    `round_started_at`, and lease.
  - `file_checks` row: one per `file_fingerprint`; verdict/evidence for
    one file identity.
  - `actions` rows: audit per `items.pk`, with `attempt_no` and
    `outcome` (§9.5.1, §13).
- **Terminal revival on file identity change:** when any fingerprint
  change is observed (webhook, or per-item poller comparison §13.1),
  update `items` file columns and fingerprint, insert a NEW
  `file_checks` row, reset `probe_retries = 0` and `guard_stops = 0`,
  keep `remediation_attempts` unchanged, clear `current_step`, and move
  the item to `Pending` for probe. This applies to
  terminal `DonePass`, `DoneUnknown`, `DoneExhausted`, `DoneGone`,
  and `WouldRemediate` (dry-run: recompute the verdict from the new
  file_checks row, reset `probe_retries`, keep `remediation_attempts`
  as-is — `WouldRemediate` entries never increment
  `remediation_attempts`), plus `DoneManual` when a new `downloadId`
  arrives. Re-probe result sets the verdict/state normally: Pass →
  `DonePass`; Unknown → retry rules; Fail → only if
  `remediation_attempts < max_attempts` start a new round; if already at
  cap → `DoneExhausted` (no new remediation).
- **Durable waits:** every sleep is persisted as `items.next_action_at`
  (epoch milliseconds) with `state = WaitingAction`. After restart, the
  poller selects rows with `next_action_at <= now_ms`; no in-memory
  timers are authoritative.
- **Concurrency locking (one mechanism):** SQLite `BEGIN IMMEDIATE`
  transaction claim on `items`:
  `UPDATE items SET state='InProgress', lease_owner=:pid,
  lease_expires_at=:now_ms + :lease_secs * 1000 WHERE item_key=:key AND
  (state != 'InProgress' OR lease_expires_at < :now_ms)`, where
  `:lease_secs = engine.lease_secs` (default 120, validation range
  10..3600, §11) and **`lease_expires_at` is epoch milliseconds** (same
  unit as `next_action_at`). Exactly one row updated means the claim
  succeeded; 0 rows means another worker owns the item. Both the
  webhook handler and the poller call this same claim function (dedup).
  Stale leases are reclaimed after expiry. **Heartbeat/extend rule:** the
  lease covers active processing only and is released (`state =
  WaitingAction`, `lease_owner = NULL`, `lease_expires_at = NULL`) before
  any durable wait — long waits never hold the lease; waits use
  `next_action_at` + `WaitingAction`, never lease extension; a worker
  never extends a lease to span a wait. **Duplicate-claim idempotency:**
  processing steps must be idempotent if a second worker claims an item
  after lease expiry; apply the `actions` success-row check of §9.5.1
  before any mutating call, and never re-issue a mutating call for a step
  already recorded with `outcome='success'` in the current attempt.

- **DoneManual revival:** a download history record (§13.1) with a
  non-empty `downloadId` for an `item_key` currently in `DoneManual`
  revives it to `Pending` for a new `file_check`:
  `probe_retries` resets to 0, `remediation_attempts` is preserved
  (never reset, §9.5). History ingest therefore INCLUDES `DoneManual`
  items (§13.1); only the ledger-retry/due-work selection excludes them.

#### 9.5.1 Durable resume point (restart / lease reclaim)

Persisted resume columns: `items.current_step` (enum
`NULL | mark_failed | delete_file | arr_search | hydra_push |
final_recheck`), `items.recheck_next_step` (TEXT NULL; enum
`mark_failed | delete_file | arr_search | hydra_push | NULL`, predecessor
memory written with the `final_recheck` intent — §13),
`items.round_started_at` (epoch milliseconds set at round start),
`items.arr_command_id` (INTEGER, nullable), and
`items.arr_search_issued_at` (epoch milliseconds, nullable), plus
`actions.attempt_no` (integer, copied from the `remediation_attempts`
value assigned at round start). `attempt_no` is incremented **at round
start only, never on resume**.

| Column | Written at | Meaning |
|---|---|---|
| `items.round_started_at` | round start, in the claim transaction | Start time of the current attempt round |
| `items.current_step` | before each step's API call (intent) | In-flight remediation step; preserved on guard stop |
| `items.current_step` | after step success | Next step in ladder, or `NULL` at round end (exception: `final_recheck` — see exact resume rule and resume action below) |
| `items.recheck_next_step` | same transaction as `current_step='final_recheck'` intent | Ladder step to execute after a successful recheck that finds the same wrong file still current; `NULL` = round end; cleared when consumed or on round end / fingerprint change |
| `items.arr_command_id` | immediately after `POST /command` returns | *arr search command id for crash resume; `NULL` when no search command is outstanding |
| `items.arr_search_issued_at` | same statement as `arr_command_id` | Epoch ms when the `arr_search` command was issued |
| `actions.attempt_no` | every action insert | Attempt round that produced the action |
| `actions.outcome` | every action insert | `success \| rejected \| error \| no_op \| intent` |

**Exact resume rule:** write intent before the call (`current_step =
<step>`), advance `current_step` after success — **EXCEPT
`current_step = final_recheck`**, which is explicitly included in the
"advance after success" exceptions: a `final_recheck` row is a
durable-wait/recheck state, not a mutating call, so it is never advanced
by an `actions(...,'success')` row and never re-issues a mutating step;
on wake/restart it runs the exact `final_recheck` resume action below
using `recheck_next_step`. On wake or restart (or lease reclaim) for any
other step, the engine reads `current_step` and continues the ladder
from that step in the **same attempt**. Re-enter the in-flight step ONLY
if no matching `actions` row exists for `(item_pk, attempt_no, step)`
with `outcome='success'`: first perform an idempotent re-check of queue /
history / file state; issue the mutating call only if that re-check shows
the step has not already taken effect (no duplicate mutating call). A
`success` row means the step completed — advance to the next step
without repeating it. `final_recheck` is read-only and safe to repeat.

**Guard-stop resume rule (one rule, §9.4/§10.2.1):** a queue-guard stop
does **NOT** clear `current_step`; it preserves it. A checkpoint (b)
stop before Hydra push keeps `current_step = hydra_push`; a checkpoint
(c) recheck stop keeps `current_step = final_recheck` and
`recheck_next_step`. On wake from the
resulting guard-stop `WaitingAction`, resume re-runs ONLY that
checkpoint's queue guard. If the guard now passes, the engine continues
the ladder at `current_step` **without incrementing
`remediation_attempts`** (`actions.attempt_no` is unchanged — increment
happens only at round start per §10). For checkpoint (a), no round has
started yet, so a passing guard proceeds to round start and the single
round-start increment; checkpoints (b)/(c) never re-increment. If the
guard still stops, the §10.2.1 guard-stop increment applies again.
Clear `current_step = NULL` only when the round ends (`DonePass`,
`DoneExhausted`, `DoneGone`, or `WaitingAction` at normal round
end/cooldown), never on a guard stop. Note: round-end cooldown rows
are `WaitingAction` with `current_step = NULL`; `is_done_gone_eligible`
(§9.3) is false for them, correctly. Only a row where
`is_done_gone_eligible` is true may enter `DoneGone` on a 404.

**`arr_search` command-id persistence and crash recovery (exact):** on
entering the `arr_search` step, write `current_step = arr_search` intent
→ `POST /api/v3/command` → persist the returned command id
IMMEDIATELY in `items.arr_command_id` together with
`items.arr_search_issued_at = :now_ms` (same transaction or the very
next statement, before any polling) → bounded poll
`GET /api/v3/command/{arr_command_id}`. Crash resume:
- If `arr_command_id` is present, resume by polling/rechecking THAT
  command id (never re-POST). If the command completed with no grab →
  proceed per the no-grab rule (§10 table). If command-id lookup returns
  404/expired → treat as no-grab (proceed to the next step); do NOT
  re-issue within the same attempt.
- If crash occurred after the POST intent was written but before the id
  was persisted (`arr_command_id IS NULL`, `current_step = arr_search`,
  no `actions` success row for `(item_pk, attempt_no, 'arr_search')`):
  recheck queue/history for a grab created after
  `items.round_started_at`; if found, treat the step as done (advance);
  else re-POST once.
Clear `arr_command_id` and `arr_search_issued_at` to `NULL` when the
`arr_search` step resolves, and on round end or fingerprint change.

**`final_recheck` state machine (exact; §10, §10.2.1):** `current_step =
final_recheck` is the persisted wait/recheck state inside an attempt round.

1. **Write points:** write `current_step='final_recheck'` (intent)
   IMMEDIATELY BEFORE every durable wait in an attempt round, in the same
   transaction as `state=WaitingAction`, `next_action_at`, and
   `recheck_next_step`; release the lease before the wait (§9.5):
   - (i) after `mark_failed` success (accepted, rejected 4xx, or no
     history record) and optional `delete_file` → `next_action_at = now +
     post_failure_search_delay_secs * 1000`.
   - (ii) after `arr_search` command issued/completed (or crash recovery
     into that wait) → `next_action_at = now +
     search_grab_delay_secs * 1000`.
   - (iii) after `hydra_push` accepted → `next_action_at = now +
     search_grab_delay_secs * 1000`.
   - (iv) `delete_file` has no durable wait of its own; it folds into the
     following step's wait. Write `current_step=delete_file` before the
     `DELETE` call and advance after success (`404` = already gone =
     success). With `mark_failed` off, `delete_file` folds into the
     `arr_search` or `hydra_push` wait; when no search/Hydra step
     follows, the round ends directly after `delete_file`.
   - **Crash resume into a wait:** if a crash occurs after `arr_search`
     was issued but before a grab is observed (`arr_command_id` present,
     no grab/recheck result), write `current_step=final_recheck` with
     `next_action_at = max(now, arr_search_issued_at +
     search_grab_delay_secs * 1000)` (remaining delay measured from
     `arr_search_issued_at`) and `recheck_next_step` per rule 2; do NOT
     re-POST `/command`. If a crash occurs after `mark_failed` or
     `hydra_push` success before the wait intent is persisted, write
     `final_recheck` with the remaining delay from the step's issue time,
     or the full delay from `now` when no issue time is stored. A
     persisted `final_recheck` row wakes at its stored `next_action_at`.
2. **Predecessor memory (`items.recheck_next_step`):** written together
   with `final_recheck` intent; the ladder step to execute AFTER a
   successful recheck that finds the same wrong file still current.
   Enum: `mark_failed | delete_file | arr_search | hydra_push | NULL`
   (`NULL` = round end). `H` active = `[hydra]` present AND
   `remediation.hydra_fallback = true`. Exact values (disabled steps
   skipped; §10.2.1 matrix):
   - after `mark_failed` wait → `'arr_search'` if `arr_search` enabled,
     else `'hydra_push'` if `H` active, else `NULL`;
   - after `arr_search` wait → `'hydra_push'` if `H` active, else `NULL`;
   - after `hydra_push` wait → `NULL`.
   Clear `recheck_next_step` on consumption, guard-stop termination,
   round end, and fingerprint change.
3. **Resume action at `final_recheck` wake (exact ordered steps; same
   attempt, `remediation_attempts` and `actions.attempt_no` unchanged):**
   1. **Queue-guard checkpoint (c):** if guard true → stay
      `final_recheck` (preserve `recheck_next_step`), record
      `queue_guard_stop`, `guard_stops += 1`, `next_action_at = now +
      attempt_cooldown_secs`, no `remediation_attempts` increment. If
      `guard_stops >= QUEUE_GUARD_MAX_STOPS` →
      `DoneExhausted(reason=queue_guard_persistent)` + §14 notify,
      clear `current_step` and `recheck_next_step`; else stop here and
      wake later.
   2. **Current-file lookup for the item (by ids, §13.1):** `404` → apply
      the §13.1 `is_done_gone_eligible` (§9.3) predicate rules. A
      `final_recheck` row is `WaitingAction`, so it is ineligible →
      expected absence: do NOT mark `DoneGone`, do NOT reset the row;
      proceed to step 4 per the ladder (guard already passed).
   3. **New file (fingerprint changed):** apply the §9.5 file-identity
      transition (new `file_checks` row, reset `probe_retries` and
      `guard_stops`, keep `remediation_attempts`, clear `current_step`,
      `recheck_next_step`, `arr_command_id`, `arr_search_issued_at`),
      then probe the new file:
      - `Pass` → round ends `DonePass` (step fields cleared).
      - `Fail` (new wrong file — replacement arrived but is also wrong)
        → record `actions` outcome `all_replacements_wrong` for this
        attempt, clear step fields, set `state=WaitingAction` and
        `next_action_at = now + attempt_cooldown_secs`; when due,
        §13.1 due-work starts a new round if attempts remain (cap check
        at next round start, §10).
      - `Unknown` → §9.3/§9.4 Unknown rules (log always; outbound webhook
        only on a §14 trigger; never remediate on `Unknown`).
   4. **Same file still current → advance:** `current_step :=
      recheck_next_step` (write intent), clear `recheck_next_step = NULL`,
      and execute that step in the same attempt. If `recheck_next_step IS
      NULL` → round ends exhausted-for-this-round: record the
      `final_recheck` outcome (`no_grab`), clear `current_step`,
      `recheck_next_step`, `arr_command_id`, `arr_search_issued_at`,
      apply the §10 round-end rule (if `remediation_attempts >=
      max_attempts` → `DoneExhausted` + notify `remediation_exhausted`;
      else `WaitingAction` with `next_action_at = now +
      attempt_cooldown_secs`), and let due-work start the next round
      (§13.1; §10 round-start cap check).

## 10. Remediation ladder (on `Fail`, enforce mode)

Steps are gated by config flags; defaults in parentheses. Fixed order:
mark-failed → delete-file → *arr search → Hydra fallback. Each call is
recorded in `actions` before moving on. `delete_wrong_file` is
independent of `arr_search`: gated ONLY by `engine.mode = "enforce"`
and its own flag.

**Attempt round:** on a Fail in enforce, run queue-guard checkpoint (a)
**FIRST** (§9.4 numbered order), before the `remediation_attempts`
increment and cap check; a guard stop does not consume an attempt. Then,
at round start (same `BEGIN IMMEDIATE` transaction) set
`round_started_at = :now_ms` and if `remediation_attempts ≥ max_attempts`
→ `DoneExhausted` + notify `remediation_exhausted` + `current_step =
NULL`, `recheck_next_step = NULL`; else `remediation_attempts += 1` ONCE
(`actions.attempt_no` for this round equals that value) and execute
enabled steps in order,
persisting `items.current_step` as intent before each step and advancing
it after success (§9.5.1). Execution baseline: replacement/guard checks
may stop the round early (`DonePass`, queue guard). Step outcomes:

| Step | Outcome | Next state / step | `next_action_at` |
|---|---|---|---|
| round start (after checkpoint (a)) | attempts < max | `round_started_at=:now_ms`; attempts += 1; run enabled steps | — |
| round start (after checkpoint (a)) | attempts ≥ max | `DoneExhausted`; notify `remediation_exhausted`; `current_step=NULL` | — |
| mark-failed | accepted (2xx) | run optional `delete_file` (no wait of its own; §9.5.1), then write `current_step=final_recheck` + `recheck_next_step` (`arr_search` if enabled, else `hydra_push` if H active, else `NULL`) → `WaitingAction`; wake runs §9.5.1 resume action | `now + post_failure_search_delay_secs` |
| mark-failed | rejected (4xx) or no history record | record; run optional `delete_file` (no wait of its own; §9.5.1), then write `current_step=final_recheck` + `recheck_next_step` (`arr_search` if enabled, else `hydra_push` if H active, else `NULL`) → `WaitingAction` (§9.5.1(i) includes rejected/no-history outcomes in this wait); wake runs §9.5.1 resume action | `now + post_failure_search_delay_secs` |
| mark-failed | error (5xx/network) | record; end round (no further mutating calls) | round-end rule |
| delete-file | accepted (2xx) or 404 (already gone) | record; continue to next enabled step | — |
| delete-file | rejected (4xx other) | record; continue to next enabled step | — |
| delete-file | error (5xx/network, 401/403) | record; end round | round-end rule |
| arr-search | accepted (2xx command) | write `current_step=arr_search` intent → POST `/command` → persist returned id IMMEDIATELY (`arr_command_id`, `arr_search_issued_at`) before polling; poll `GET /command/{id}` bounded (`engine.command_poll_interval_secs` default 2 × `engine.command_poll_max_attempts` default 30; bound reached = no-grab); then write `current_step=final_recheck` + `recheck_next_step` (`hydra_push` if H active, else `NULL`) → `WaitingAction` durable wait; wake runs §9.5.1 resume action | `now + search_grab_delay_secs` (on crash resume: remaining delay from `arr_search_issued_at`) |
| arr-search | crash resume, `arr_command_id` present | poll/recheck THAT command id (never re-POST); command completed with no grab or lookup 404/expired → no-grab (advance, no re-issue this attempt) | per outcome |
| arr-search | crash resume, `arr_command_id` NULL, `current_step=arr_search`, no success `actions` row | recheck queue/history for a grab created after `round_started_at`; found → step done (advance); else re-POST once | per outcome |
| arr-search | rejected (4xx) | record; no grab → Hydra step if active, else end round | round-end rule |
| arr-search | no grab found (command complete/poll bound, no queued download after wait) | proceed to Hydra step if active, else end round | round-end rule |
| arr-search | error (5xx/network) | record; end round (no Hydra) | round-end rule |
| hydra search | no candidate / all excluded / unparseable `pubDate` skipped | record `hydra_no_candidate`; end round | round-end rule |
| hydra push | accepted (2xx) | record; write `current_step=final_recheck` + `recheck_next_step=NULL` → `WaitingAction` durable wait; wake runs §9.5.1 resume action (no grab → end round; one push per round) | `now + search_grab_delay_secs` |
| hydra push | rejected by *arr (4xx incl. profile/custom-format rejection) | record `hydra_candidate_rejected` with release title + guid; add to item's exclusion set; end round (do not retry same round) | round-end rule |
| hydra push | error (5xx/network) | record; end round; candidate NOT excluded (retryable later round) | round-end rule |
| wait/recheck | correct replacement detected (step 3 of §9.5.1 resume action) | probe → `DonePass`; clear `current_step`, `recheck_next_step`, `arr_command_id`, `arr_search_issued_at` | cleared |
| wait/recheck | guard true (step 1 of §9.5.1 resume action) | record `queue_guard_stop`; `guard_stops += 1` (no `remediation_attempts` increment); **preserve `current_step` and `recheck_next_step`** (checkpoint (c) keeps `final_recheck`; checkpoint (b) keeps `hydra_push`; §9.5.1 resume re-runs only that guard); if `guard_stops >= QUEUE_GUARD_MAX_STOPS` → `DoneExhausted(reason=queue_guard_persistent)` + §14 notify (`current_step=NULL`, `recheck_next_step=NULL`), else `WaitingAction` wake at `next_action_at` | `now + attempt_cooldown_secs` |
| wait/recheck | same wrong file still current (step 4 of §9.5.1 resume action) | `current_step := recheck_next_step` (write intent), clear `recheck_next_step`, execute that step in the same attempt (`attempt_no` unchanged); `recheck_next_step=NULL` → apply §10 round-end rule (`DoneExhausted` at cap, else cooldown `WaitingAction` with `current_step=NULL`) | per next step / round-end rule |
| wait/recheck | new wrong file (step 3 of §9.5.1 resume action: replacement arrived but also wrong) | record `actions` outcome `all_replacements_wrong`, clear step fields, `WaitingAction` cooldown; due-work starts new round if attempts remain (§10 round-start cap check) | `now + attempt_cooldown_secs` |
| wait/recheck | new file → `Unknown` (step 3 of §9.5.1 resume action) | §9.3/§9.4 Unknown rules: log always, §14 trigger webhook only, never remediate | per Unknown rule |
| wait/recheck | *arr stored-file 404 where `is_done_gone_eligible` (§9.3) is false (incl. `WaitingAction` after `delete_file`, search/Hydra waits, cooldowns, `current_step` set, leased, `InProgress`) | **expected absence** (we deleted it, or another worker owns it): NOT `DoneGone`, do NOT reset the row; engine proceeds/waits per ladder | per current step |
| wait/recheck | *arr stored-file 404 where `is_done_gone_eligible` (§9.3) is true | file vanished externally → `DoneGone`; debug log only; no remediation | cleared |

**Round-end rule:** if `remediation_attempts ≥ max_attempts` →
`DoneExhausted` + notify `remediation_exhausted`; else `WaitingAction`
with `next_action_at = now + attempt_cooldown_secs` (wake re-probes the
file; still Fail → next round). **Candidate exclusion:** release
title + guid from every `hydra_candidate_rejected` action row for the
item are excluded from Hydra candidate selection in all later rounds
(match by guid, or normalized title for entries without guid).

### 10.1 Step 1 — mark failed / blocklist the bad release (default: on)

History-record selection rule (exact): `GET /api/v3/history?downloadId=<id>`
(tolerant: if server-side filter is unreliable per §20, fetch recent
history pages and filter client-side on `downloadId`), filter records
with `eventType == "download"` (case-insensitive match), choose the
latest by `date` if multiple. Then
`POST /api/v3/history/failed/{historyId}` (no body). \*arr blocklists
that release (same title/hash is not grabbed again) and may itself queue
an automatic redownload search. sonarri18n runs optional `delete_file`
(no wait of its own; §9.5.1), then writes `current_step=final_recheck` +
`recheck_next_step` (`arr_search` if enabled, else `hydra_push` if H
active, else `NULL`) intent immediately before a durable wait of
`engine.post_failure_search_delay_secs` (default 60) via `next_action_at`,
and runs the §9.5.1 resume action on wake: if a correct-language
replacement is already in flight (§9.4 queue guard), stop here. Missing
history record does not fail the round; record and continue.

Queue deletion (`DELETE /queue/{id}` with `blocklist=true`) is **not**
used post-import — the download has already completed and been imported.

### 10.2 Step 2 — delete wrong file via *arr, then trigger *arr search

Before searching, if `remediation.delete_wrong_file = true` (default) AND
`engine.mode = "enforce"`, delete the confirmed wrong file through the
*arr API so the replacement is not blocked by "file already exists":
`DELETE /api/v3/episodefile/{fileId}` or `DELETE /api/v3/moviefile/{fileId}`.
sonarri18n itself never unlinks files (read-only mounts, §4).
If `engine.mode = "dry_run"`, the flag is unreachable: log a would-be
delete and call nothing. Deletion is independent of `arr_search`.

- Sonarr: `POST /api/v3/command {"name":"EpisodeSearch","episodeIds":[…]}`
  with **all** `episodeIds` from the downloaded `episodeFile`
  (§12 multi-episode rule).
- Radarr: `POST /api/v3/command {"name":"MoviesSearch","movieIds":[movieId]}`
- Gate: `remediation.arr_search = true` (default).

This searches all indexers configured **inside** *arr — including
NZBHydra2 if the user already added it there as a Newznab indexer
(recommended setup, §10.4). Write `current_step = arr_search` intent,
POST the command, persist the returned command id immediately in
`items.arr_command_id` with `items.arr_search_issued_at` before any
polling (§9.5.1); crash resume polls that id and never re-POSTs (the
no-id crash recovery re-POSTs once only). Poll `GET /api/v3/command/{id}` bounded
(§10 table); then write `current_step=final_recheck` + `recheck_next_step`
(`hydra_push` if H active, else `NULL`) intent immediately before a
durable wait of `engine.search_grab_delay_secs` (default 300) via
`next_action_at`, and run the §9.5.1 resume action on wake: new file →
probe (correct language → `DonePass`; new wrong file →
`all_replacements_wrong` + cooldown); same wrong file still current and
no grab queued → execute `recheck_next_step` (Step 3 if Hydra fallback
active), else end round. No-grab termination: a completed search with no
queued download after the wait proceeds to the Hydra step.

**Decision A3 (explicit interpretation — user may correct):** deletion via
the *arr API is approved as a normal enforce-mode step; it sends the file
to the *arr recycle bin/trash. It remains gated behind `engine.mode =
"enforce"` (`dry_run` is the shipped default, so nothing is deleted
until the user enables enforce). `remediation.delete_wrong_file` defaults
to `true` within enforce steps and is unreachable in `dry_run`.
**Caveat:** this relies on a recycle bin being configured in *arr;
without one, *arr deletion is permanent. Enabling the recycle bin in
Sonarr/Radarr (Settings → Media Management → Recycle Bin) is a documented
README/setup prerequisite.

### 10.2.1 Disabled-step combination matrix

Legend: `M` = `mark_failed`, `D` = `delete_wrong_file`, `S` =
`arr_search`, `H` = Hydra fallback active (`[hydra]` present AND
`remediation.hydra_fallback = true`), `R[→X]` = durable wait with
`current_step=final_recheck` and `recheck_next_step = X` (`end` = `NULL`;
step names `arr_search` / `hydra_push`; §9.5.1). Order is fixed; skipped
flags are omitted. Any `R` that finds a replacement or hits queue guard
stops the sequence early. `D` has no wait of its own: it runs immediately
after `M` (or at ladder start when `M` is off) and folds into the
following wait; `recheck_next_step` skips disabled steps (§9.5.1 rule 2).

| M | D | S | H | Sequence executed |
|---|---|---|---|---|
| on | on | on | on | M → D → R[→arr_search] → S → R[→hydra_push] → H push → R[→end] |
| on | on | on | off | M → D → R[→arr_search] → S → R[→end] |
| on | on | off | on | M → D → R[→hydra_push] → H push → R[→end] (D runs without S) |
| on | on | off | off | M → D → R[→end] |
| on | off | on | on | M → R[→arr_search] → S → R[→hydra_push] → H push → R[→end] |
| on | off | on | off | M → R[→arr_search] → S → R[→end] |
| on | off | off | on | M → R[→hydra_push] → H push → R[→end] |
| on | off | off | off | M → R[→end] |
| off | on | on | on | D → S → R[→hydra_push] → H push → R[→end] (D folds into S wait) |
| off | on | on | off | D → S → R[→end] |
| off | on | off | on | D → H push → R[→end] |
| off | on | off | off | D → end (no wait) |
| off | off | on | on | S → R[→hydra_push] → H push → R[→end] |
| off | off | on | off | S → R[→end] |
| off | off | off | on | H push → R[→end] |
| off | off | off | off | enforce only: boot warning `no_remediation_steps_enabled`; action row `no_mutating_steps`; `DoneExhausted`; notify `remediation_exhausted`. In `dry_run`: see note below |

`[hydra]` absent forces `H = off` in every row. In `dry_run`, all-off
or on, verdict Fail → `WouldRemediate` (no steps ever run, no mutating
call). `DoneExhausted`/`no_mutating_steps` applies **only** in enforce
with all mutating steps disabled.

**Queue-guard checkpoints (exact order, §9.4 numbered list):**
1. (a) before Step 1 (M/D/S/H), at round start and **before** the
   `remediation_attempts` increment and cap check;
2. (b) before Hydra push;
3. (c) at every wait/recheck (`R[→X]`, `current_step=final_recheck`).

**Guard-stop increment timing (§9.4/§10):** at the moment a checkpoint
finds the guard true, record `queue_guard_stop` and increment
`items.guard_stops` by 1 in the same transaction; `remediation_attempts`
is NOT incremented by a guard stop (a checkpoint-(a) stop happens before
any round-start increment; checkpoints (b)/(c) stops do not add a second
increment beyond the round-start one). A guard stop **does NOT clear
`current_step`**; it preserves it (and `recheck_next_step` at checkpoint
(c)). Each stop sets
`next_action_at = now + attempt_cooldown_secs`; the poller re-evaluates
the item when due. When `guard_stops >= QUEUE_GUARD_MAX_STOPS` (fixed
constant 3, §9.4) → `DoneExhausted(reason=queue_guard_persistent)` +
notify (`current_step=NULL`), so repeated stops always terminate.

**Guard-stop resume table (exact; §9.5.1):**

| Checkpoint | When stop recorded | `current_step` after stop | On wake, guard now passes |
|---|---|---|---|
| (a) round start | before `remediation_attempts` increment/cap check | `NULL` (unchanged) | re-runs only guard (a); proceeds to round start (single round-start increment) |
| (b) before Hydra push | before `hydra_push` call | `hydra_push` (preserved) | re-runs only guard (b); continues ladder at `hydra_push`; no `remediation_attempts` increment (`attempt_no` unchanged) |
| (c) wait/recheck | at `final_recheck` wait/recheck | `final_recheck` (preserved; `recheck_next_step` preserved) | re-runs only guard (c); if passed, runs the ordered §9.5.1 `final_recheck` resume action (file lookup → new-file probe or `current_step := recheck_next_step` / round end); no `remediation_attempts` increment (`attempt_no` unchanged) |

### 10.3 Step 3 — NZBHydra2 Usenet fallback (v1; default: on, if `[hydra]` present)

Only when Step 2 produced no grab, H is active, and queue guard is
false. **Decision A4:** v1 queries the Usenet Newznab endpoint `/api`
only. Torznab/torrent (`/torznab/api`) is deferred to v1.1 and has no v1
config field or code path.

**Consumed source fields (§12):** Sonarr `episode.seasonNumber` and
`episode.episodeNumber` (from `GET /api/v3/episode/{id}` or webhook
`episodes[]`), plus `series.tvdbId` (from webhook or `GET /series/{id}`);
Radarr `movie.tmdbId` and `movie.imdbId` (from webhook or
`GET /movie/{id}`).

Query construction (exact):

- Sonarr with `tvdbId` AND known `seasonNumber`/`episodeNumber`:
  `t=tvsearch&tvdbid=<digits>&season=<n>&ep=<n>&cat=<tv_categories>&o=json`.
- Sonarr without `tvdbId` (text fallback, **only when season/episode
  numbers are known**): `t=search&q=<title> S<ss>E<ee>&cat=<tv_categories>&o=json`
  where `<title>` is series title trim + collapse whitespace, `ss`/`ee`
  are zero-padded at least 2 digits; URL-encode `q`.
- **Sonarr with season/episode numbers unavailable (from any source):
  text fallback without numbers is NOT attempted.** Skip the Hydra
  step, record action `hydra_skipped_no_episode_numbers`, and notify
  `"hydra_skipped"` per §14 to avoid wrong-episode grabs.
- Radarr with id(s): `t=movie&imdbid=<digits>&tmdbid=<digits>&cat=<movie_categories>&o=json`
  (include whichever ids exist; `imdbid` without `tt`).
- Radarr with BOTH `imdbId` and `tmdbId` absent (text fallback):
  `t=search&q=<title> <year>&cat=<movie_categories>&o=json` where
  `<title>` is movie title trim + collapse whitespace, `<year>` is the
  4-digit year from `movie.year` only if known, URL-encode `q`.
- ID syntax: `imdbId` is a string such as `"tt1234567"`; strip leading
  `"tt"` for `imdbid` (digits only); `tmdbid`/`tvdbid` bare digits.
- **Multi-episode rule (Sonarr):** if the item covers more than one
  episode, query Hydra for **EACH** episode (`t=tvsearch` per episode
  with that episode's `seasonNumber`/`episodeNumber` and `tvdbId`, or
  its `SxxExx` text fallback), collect all candidates, and push at most
  the **global best single candidate** across episodes using the
  ranking below. The push uses that winning episode's ids (`tvdbid`,
  `season`, `ep`). *arr `release/push` matching relies on the release
  title (not on season/episode params); this is acceptable — the *arr
  profile and custom formats decide acceptance.

Candidate filtering and ranking (Hydra result fields §12; all shapes
UNVERIFIED §20, parse tolerantly):

1. Drop candidates already in the item's rejected exclusion set (§10).
   Deduplicate by `guid` or normalized title (trim + collapse whitespace
   + lowercase); first seen wins.
2. Skip any candidate whose `pubDate` cannot be parsed as RFC 2822 or
   ISO 8601; parsed time is converted to UTC ISO 8601
   (`YYYY-MM-DDTHH:MM:SSZ`) for the push payload.
3. Drop candidates whose title/release tokens positively indicate a
   language outside `E` when `E` is a single language and the token is
   unambiguous (same closed token table as §8.2.4); keep unknown-token
   ones. Token step: §8.2.4 tokens from the candidate title map to
   languages via the token table, then compare to `E` using
   **primary-subtag match only** (any script in `E` is ignored for this
   comparison, because filename tokens carry no script subtag in the
   closed table — e.g. token `chinese`/`zh` cannot distinguish
   `zh-Hans` from `zh-Hant`).
4. Prefer candidates whose `newznab:attr name="language"` value matches
   `E`; normalise the attr value via the §8.6 code-first then full-name
   table / per-instance `GET /language` map rule before comparing; then higher
   `newznab:attr name="hydraIndexerScore"` (missing score = default
   `0`); then newer `pubDate`; then larger `size`; then deterministic
   `guid`/`title` ascending.
5. Take the best single candidate and push it with
   `POST /api/v3/release/push` camelCase JSON (§12):
   - `title` = result `title`
   - `downloadUrl` = Hydra `link` resolved to absolute http(s) against
     `hydra.base_url` if relative; **enclosure fallback:** if `link`
     is missing/empty, use the enclosure URL; if both are missing/empty,
     skip the candidate; reject non-http(s) URLs
   - `protocol` = `"usenet"`
   - `publishDate` = parsed UTC ISO 8601
   - `size` = Newznab size in bytes, integer, unchanged
   - `indexer` = `newznab:attr name="hydraIndexerName"` value if
     present and non-empty, else literal `"NZBHydra2"`

\*arr runs its normal decision pipeline (quality profile, custom
formats, rejections) before grabbing. A push rejected by \*arr is
recorded with title + guid in `actions`, added to the item exclusion
set, and ends the round; never retried blindly. `downloadUrl` is
redacted in every stored/logged field; the live push uses the real URL
in memory only (§14).

Rate limit: at most one Hydra fallback push per item per attempt round.

### 10.4 Recommended topology (documented, not enforced)

- Add NZBHydra2 **inside** Sonarr/Radarr as a Newznab indexer
  (`baseUrl=http://hydra:5076`, `apiPath=/api`, categories TV
  5030/5040 or Movies 2000). Then Step 2 already searches Hydra.
- sonarri18n's direct Hydra client is the fallback for setups where
  Hydra is not an *arr indexer, or *arr's own search still misses.
- Hydra `/api` searches NZB indexers only. Torznab/torrent indexers are
  deferred to v1.1 (A4); a torrent-caused mismatch cannot be fixed via
  the direct Hydra fallback in v1 — documented limitation.

### 10.5 Engine state machine per item

```
Pending ─▶ probing ─▶ Pass            → DonePass
                      ├▶ Unknown       → log (§14 triggers only for webhook); if reason=probe-evidence: probe_retries++; when probe_retries >= unknown_retries → DoneUnknown; no_expected_language → DoneUnknown immediately (no increment)
                      ├▶ SkippedManual → DoneManual
                      ├▶ file lookup 404 (is_done_gone_eligible §9.3) → DoneGone (debug log only); else expected absence
                      └▶ Fail ─▶ [dry_run → WouldRemediate]
                                  └▶ attempt round (attempts += 1 at round start; ≤ max_attempts):
                                     mark-failed? → delete-file? (no wait)
                                     ─final_recheck(R, post_failure_search_delay,
                                       recheck_next_step=arr_search|hydra_push|NULL)→
                                     *arr search? ─final_recheck(R, search_grab_delay,
                                       recheck_next_step=hydra_push|NULL)→
                                     hydra push? (if active) ─final_recheck(R,
                                       search_grab_delay, recheck_next_step=NULL)→
                                     final_recheck wake (§9.5.1, same attempt):
                                       guard(c) → file lookup → new file: probe
                                         Pass → DonePass
                                         Fail → all_replacements_wrong → cooldown
                                         Unknown → §9.3/§9.4 rules
                                       same wrong file → current_step := recheck_next_step
                                         (or round end when NULL)
                                     → round end (cooldown if attempts < max;
                                       DoneExhausted + notify if cap reached)
```

Re-probing after remediation uses the new file identity (new file_id or
changed path/size/mtime) → a new `file_checks` row, resets
`probe_retries`, while the same `item_key` keeps `remediation_attempts`
(§9.5).

## 11. Configuration schema (v1) — ONE canonical schema

File: TOML, path from `SONARRI18N_CONFIG` (default `/config/config.toml`).
Env vars supply secrets and `SONARRI18N_PORT` override only. Config
structs use serde `deny_unknown_fields`: any key not listed here is a
startup validation error. There is no `dry_run` boolean and no array
form of `path_map`. Every section except `[[instances]]` (required, ≥1
entry) is optional; absent sections/keys take the §11.1 defaults.

```toml
[server]
host = "0.0.0.0"            # default
port = 8080                 # default; overridden by SONARRI18N_PORT
webhook_token = ""          # if set: /webhook/{instance_name}/<token> required (§14)

[engine]
mode = "dry_run"            # dry_run | enforce   (default dry_run)
check_mode = "any"          # audio | subtitles | any | all
unknown_retries = 3
probe_retry_delay_secs = 300 # intermediate Unknown retry wait (§9.4)
max_attempts = 3
attempt_cooldown_secs = 1800
post_failure_search_delay_secs = 60
search_grab_delay_secs = 300
command_poll_interval_secs = 2
command_poll_max_attempts = 30
lease_secs = 120                # 10..3600; covers active processing only (§9.5)

[language]
derivation_strategy = "profile_or_config"  # only v1 value (A1)
default_languages = ["en"]  # absent = ["en"]; explicit [] = no config fallback (§7 rank 9)
use_original_language_fallback = false
accept_forced_subtitles = false
accept_hearing_impaired = true
require_default_stream_match = false
chinese_family = "macrolanguage"   # macrolanguage | strict  (A2)

[probe]
enabled = true
timeout_secs = 15           # canonical name: probe.timeout_secs
concurrency = 2             # canonical name: probe.concurrency
extensions = ["mkv","mka","mp4","m4v","mov","avi","webm","ts","m2ts","m4a","mp3","flac","aac","opus","ogg","wav"]
allow_mediainfo_fallback = true  # §8.2.1 matrix
allow_filename_fallback = true   # corroboration annotation only (§8.2.1)

[remediation]
mark_failed = true
delete_wrong_file = true    # default true within enforce steps; unreachable in dry_run (A3)
arr_search = true
hydra_fallback = true       # gate; only applies when [hydra] is present

[polling]
enabled = true
interval_secs = 300
initial_lookback_hours = 24

[notify]
# generic outbound webhook; POST JSON per §14 (A5: no native ntfy)
url = ""                    # empty or http(s) URL; empty = log only
timeout_secs = 10

[[instances]]
kind = "sonarr"             # sonarr | radarr
name = "sonarr-main"
base_url = "http://sonarr:8989"
url_base = ""               # e.g. "/sonarr" if proxied
api_key_env = "SONARR_API_KEY"
default_languages = ["en"]  # optional per-instance override
check_mode = "any"          # optional per-instance override (absent = inherit)

[[instances]]
kind = "radarr"
name = "radarr-main"
base_url = "http://radarr:7878"
api_key_env = "RADARR_API_KEY"

# [hydra]               # OPTIONAL: uncomment to enable §10.3; requires NZBHYDRA_API_KEY
# base_url = "http://nzbhydra2:5076"
# api_key_env = "NZBHYDRA_API_KEY"
# # Usenet /api only; Torznab is deferred to v1.1 and has no v1 config key
# tv_categories = [5030, 5040]   # absent (when [hydra] present) = default [5030, 5040]; [] = validation error
# movie_categories = [2000]      # absent (when [hydra] present) = default [2000]; [] = validation error
# Absent [hydra] = Hydra fallback disabled (A4); NZBHYDRA_API_KEY is ignored.

[path_map]
# ONE shape: table of *arr absolute prefix → local absolute prefix
# applied longest matching prefix on path-segment boundary (§11.1)
"/tv" = "/media/tv"
"/movies" = "/media/movies"

[overrides]
# Global kind-specific sections; total order: instance ID > global ID > instance title > global title (§7)
# No kind-less global ID section exists; sonarr_* matches Sonarr only, radarr_* matches Radarr only.
sonarr_ids = { "12345" = ["zh-Hans"] }     # tvdbId → language list
radarr_ids = { "67890" = ["en"] }          # tmdbId → language list
sonarr_titles = { "Example Series" = ["zh-Hans"] }
radarr_titles = { "Example Movie" = ["en"] }
check_mode_ids = { "12345" = "audio" }     # per-kind digit string in Sonarr/Radarr context
check_mode_titles = { "Example Series" = "audio" }  # ONE global table for both kinds

[overrides.instance."sonarr-main"]
# Optional instance-scoped scope; ranks per §7 total order
sonarr_ids = { "12345" = ["en"] }
sonarr_titles = { "Example Series" = ["en"] }
check_mode_titles = { "Example Series" = "any" }
```

Validation at startup (fail fast, one clear error per problem):

| Field | Rule |
|---|---|
| unknown keys anywhere | serde `deny_unknown_fields`: startup error |
| `instances` | Required, non-empty; unique `name`; `name` matches `^[a-z0-9][a-z0-9_-]{0,63}$` (lowercase ASCII only); known `kind` (`sonarr`/`radarr`) |
| `api_key_env` | Non-empty name; env var must exist and be non-empty |
| `base_url`, `url_base` | `http`/`https` scheme for `base_url`; `url_base` empty or starts with `/` |
| `engine.mode`, `engine.check_mode`, `language.derivation_strategy`, `language.chinese_family` | Must be allowed enum values |
| `language.default_languages`, `instances[].default_languages` | Absent `[language].default_languages` = default `["en"]`; absent `instances[].default_languages` = unset (inherits `[language].default_languages`). **Explicit `[]` IS allowed** on either, per scope: instance `[]` skips §7 rank 7 only (global rank 8 still applies if set); global `[]` skips rank 8 only. Rank 9 (`no_expected_language`) is reachable only when **both** scopes resolve empty (both explicitly `[]`), §7. Each non-empty code must normalise via §8.6; reject `und`/`mul`/unknown |
| `overrides` language values, `overrides.instance.*` language values | Non-empty list; explicit `[]` is an error here. Each code must normalise via §8.6; reject `und`/`mul`/unknown |
| `instances[].check_mode` | Optional; absent = inherit (§7 check_mode table); present must be allowed enum |
| `overrides.instance.*` section names | Every `<name>` in `[overrides.instance."<name>"]` MUST equal a configured `[[instances]].name`; otherwise startup validation error. The section applies only to that instance and (by construction) its kind |
| `overrides` ID keys and scoping | Global `[overrides]` sections are **kind-specific by section name**: there is NO kind-less global ID section. `sonarr_ids` (global and instance-scoped) keys are series `tvdbId` digit strings and match Sonarr items only; `radarr_ids` keys are movie `tmdbId` digit strings and match Radarr items only. `check_mode_ids` (shape `{ "<digit-string>": "<mode>" }`, global `[overrides].check_mode_ids` and instance `[overrides.instance."<name>"].check_mode_ids`) uses per-kind digit strings: `tvdbId` in a Sonarr context, `tmdbId` in a Radarr context (in a global section, interpreted per item kind). `check_mode_titles` is ONE global table applying to both kinds (a Sonarr series and Radarr movie sharing a title both match — acceptable); `check_mode_*` values in allowed `check_mode` enum. Title keys match exact after trim + lowercase (§7) |
| `engine.lease_secs` | Integer in range 10..=3600 (default 120) |
| `path_map` | Keys and values absolute POSIX paths (start with `/`); key matches on path-segment boundary only (§11.1) |
| `probe.timeout_secs`, `probe.concurrency`, `polling.interval_secs`, `notify.timeout_secs`, `engine.command_poll_interval_secs`, `engine.command_poll_max_attempts` | Integers ≥ 1 |
| `probe.extensions`, `hydra.tv_categories`, `hydra.movie_categories` | Non-empty lists; extensions lowercase without leading dot; categories non-negative integers. When `[hydra]` is present and `tv_categories`/`movie_categories` are absent, defaults apply (`tv_categories = [5030, 5040]`, `movie_categories = [2000]`); a present-but-empty list (`[]`) is a validation error |
| `engine.unknown_retries`, `engine.max_attempts` | Integers ≥ 0; all delays (incl. `engine.probe_retry_delay_secs`) ≥ 0 |
| `notify.url` | Empty string or absolute `http`/`https` URL |
| `server.port` | 1..=65535 (`SONARRI18N_PORT` must parse as such) |
| `[hydra]` | Absent (commented in example config) = fallback disabled; if present, `base_url` http(s) + `api_key_env` set and its env var non-empty. `NZBHYDRA_API_KEY` is validated ONLY when `[hydra]` is active |

### 11.1 Defaults, path mapping, and check_mode

Default for every optional section/key (absent section = these values):

| Section | Defaults |
|---|---|
| `[server]` | `host="0.0.0.0"`, `port=8080`, `webhook_token=""` |
| `[engine]` | `mode="dry_run"`, `check_mode="any"`, `unknown_retries=3`, `probe_retry_delay_secs=300`, `max_attempts=3`, `attempt_cooldown_secs=1800`, `post_failure_search_delay_secs=60`, `search_grab_delay_secs=300`, `command_poll_interval_secs=2`, `command_poll_max_attempts=30`, `lease_secs=120` |
| `[language]` | `derivation_strategy="profile_or_config"`, `default_languages=["en"]`, `use_original_language_fallback=false`, `accept_forced_subtitles=false`, `accept_hearing_impaired=true`, `require_default_stream_match=false`, `chinese_family="macrolanguage"` |
| `[probe]` | `enabled=true`, `timeout_secs=15`, `concurrency=2`, default extension list (§11 code block), `allow_mediainfo_fallback=true`, `allow_filename_fallback=true` |
| `[remediation]` | all four flags `true` |
| `[polling]` | `enabled=true`, `interval_secs=300`, `initial_lookback_hours=24` |
| `[notify]` | `url=""`, `timeout_secs=10` |
| `[path_map]`, `[overrides]`, `[overrides.instance.*]` | empty tables |
| `[hydra]` | absent = Hydra fallback disabled; present with absent `tv_categories`/`movie_categories` uses defaults `[5030, 5040]` / `[2000]` (present-but-empty = validation error) |
| `[[instances]]` | required (≥1); `url_base=""`; `default_languages`/`check_mode` absent = unset |

**`path_map` matching rule:** keys match only on a path-segment boundary
after normalising duplicate slashes. Longest matching key (most path
segments, then longest prefix) wins. Key `/tv` matches `/tv/Show/file`
but NOT `/tv2/Show/file`. The matched key prefix is replaced with the
mapped value, preserving the remainder. No key match → path unmapped →
file treated as unreachable (`path_unreachable`, or `mediainfo_disabled`
when `allow_mediainfo_fallback=false`; §8.2.1 MediaInfo path),
and a warning is logged **once** per unmapped key-prefix per process.

**`check_mode` semantics:** per-item resolution uses the §7 total order
(instance ID > global ID > instance title > global title >
`instances[].check_mode` > `[engine].check_mode`). Same precedence
shape as language overrides.

**`default_languages` and override scoping:** absent
`[language].default_languages` means `["en"]`. Explicit
`default_languages = []` acts per scope: instance `[]` skips §7 rank 7
only; global `[]` skips rank 8 only. §7 rank 9 fires only when both
scopes resolve empty (both explicitly `[]`). Global `[overrides]` sections are
kind-specific by name (`sonarr_*`/`radarr_*`; no kind-less global ID
section); `[overrides.instance."<name>"]` must name a configured
instance and applies only to that instance and its kind. One global
`[overrides].check_mode_titles` applies to both kinds (§7, §11
validation table).

## 12. *arr / Hydra API surface used

Common base: `{base_url}{url_base}/api/v3`, header `X-Api-Key: <key>`
from `api_key_env`. Version detect: `GET /api` (no `/v3`) at boot →
JSON with `current` and `deprecated` arrays (e.g.
`{"current":"v3","deprecated":[]}`); parse tolerantly, log at info,
never fail boot on shape mismatch, and use `/api/v3` fixed (§20:
exact shape unverified).

All *arr response shapes are UNVERIFIED against a live instance (§20);
parse tolerantly (serde defaults, accept both plausible field
spellings) and filter client-side where server-side filters are
unverified (history `downloadId`/`since`, queue `languages`).

| Purpose | Exact request | Notes |
|---|---|---|
| Status | `GET /api/v3/system/status` | boot check per instance |
| Languages | `GET /api/v3/language` | `id` ↔ `name` map (§7.2); shape UNVERIFIED |
| Quality profiles | `GET /api/v3/qualityprofile` | `id`, `language` (Radarr), `formatItems` (Sonarr); shapes UNVERIFIED, tolerant extraction §7, §20 |
| Custom formats | `GET /api/v3/customformat` | `id`, `specs[]` (`spec.language` or `spec.value`); UNVERIFIED, §7.2, §20 |
| Series/movie | `GET /api/v3/series/{id}`, `GET /api/v3/movie/{id}` | `id`, `tvdbId`, `tmdbId`, `imdbId`, `qualityProfileId`, `originalLanguage`, `title`, `year` |
| Episodes (current file) | `GET /api/v3/episode?seriesId=<id>&includeEpisodeFile=true` | current episode file ids for a series; UNVERIFIED query param shape, tolerate response array |
| Episode (numbers) | `GET /api/v3/episode/{id}` | `seasonNumber`, `episodeNumber` (Hydra fallback source, §10.3); webhook `episodes[]` supplies the same fields; UNVERIFIED, tolerant extraction §20 |
| Files | `GET /api/v3/episodefile/{id}`, `GET /api/v3/moviefile/{id}` | `id`, `path`, `size`, `mtime` (if reported), `languages`, `mediaInfo`, `episodes[].id` (Sonarr; `episodes[].seasonNumber`/`episodeNumber` when present); 404 applies §13.1 context rule (`DoneGone` only where `is_done_gone_eligible` (§9.3) is true; else expected absence) |
| History (poll) | `GET /api/v3/history?since=<iso8601>&page=<n>&pageSize=100` | §13.1 pagination; filter records client-side by `date` ≥ cursor |
| History (lookup) | `GET /api/v3/history?downloadId=<guid>` | §10.1 record selection; if filter yields no match or unsupported, fetch recent pages and filter client-side |
| Mark failed | `POST /api/v3/history/failed/{historyId}` (no body) | blocklists release (§10.1) |
| Queue | `GET /api/v3/queue` | `downloadId`, `status`, `languages`/title, §9.4 guard; `languages[]` values normalised via §8.6 (code-first, then full-name / `/language` map); filter/exclude client-side |
| Search command | `POST /api/v3/command` (`EpisodeSearch` with all `episodeIds`; `MoviesSearch` with `movieIds`) | §10.2 |
| Command status | `GET /api/v3/command/{id}` | bounded poll (§10) |
| Delete file | `DELETE /api/v3/episodefile/{fileId}`, `DELETE /api/v3/moviefile/{fileId}` | enforce + `delete_wrong_file` only (§10.2) |
| External push | `POST /api/v3/release/push` | camelCase JSON, §10.3 |
| Hydra search | `GET {hydra}/api?t=…&o=json&apikey=…` | Usenet `/api` only (A4) |

**History record fields consumed (§13.1; exact case UNVERIFIED §20):**
`id`, `downloadId`, `date`, `eventType` (match `"download"`
case-insensitively), `sourceTitle`, and file/media identity:
Sonarr `seriesId` + `episodeId` + `episodeFileId`; Radarr `movieId` +
`movieFileId`. Tolerate alternatives (`series.id`/`movie.id` objects,
`episodeFile.id`/`movieFile.id`, camelCase/snake_case variants) via
serde aliases.

**Multi-episode Sonarr handling:** one `episodeFile` can cover multiple
`episodes[].id`. `item_key` uses the sorted, deduplicated list of those
ids (§9.5); check the file once, then `EpisodeSearch` with ALL those
`episodeIds`. A later partial re-download of a subset has a different
`item_key` and is handled as a separate logical item.

**Webhook routing vs payload (exact):** the webhook payload may carry an
`instanceName` field from *arr. **Routing uses the URL `instance_name`
ONLY**; payload `instanceName` is ignored for instance selection. The
configured `[[instances]]` table is the single source of truth (§14).

**Webhook fixture fields (minimal required, synthetic — §20):**

| Event | Minimal fields |
|---|---|
| Sonarr `Download` | `eventType`, `downloadId`, `series.{id,title,tvdbId,qualityProfileId}`, `episodeFile.{id,path,size,languages,mediaInfo,episodes[].id}`, `release.releaseTitle` |
| Radarr `Download` | `eventType`, `downloadId`, `movie.{id,title,tmdbId,imdbId,year,qualityProfileId}`, `movieFile.{id,path,size,languages,mediaInfo}`, `release.releaseTitle` |
| `Grab` | `eventType`, `downloadId` — logged only in v1 (grab-time language is title-derived and untrusted) |
| Other | 200 ignored, logged at debug |

Webhook `mediaInfo` shape: `mediaInfo.audioLanguages[]` /
`mediaInfo.subtitles[]` arrays (tolerate slash-joined string) per
§8.2.2; file-response shapes differ (Sonarr slash-joined strings, Radarr
structured streams). Parser accepts both everywhere.

**Hydra `/api` JSON result fields consumed (ALL UNVERIFIED, §20):**
`title`, `size` (bytes), `pubDate`, `link`, `guid`, `enclosure`,
`newznab:attr` array of `{name, value}` — specifically `name="language"`,
`name="hydraIndexerScore"`, `name="hydraIndexerName"`. Tolerant extraction:
accept attrs as array or map; accept attr name variants case-insensitively
and `@attributes` wrapper if present. `downloadUrl` selection
(enclosure fallback, §10.3): use `link`; if `link` missing/empty use the
enclosure URL; if both missing/empty skip the candidate. Resolve a
relative URL against `hydra.base_url`; reject non-http(s) URLs.

**`release/push` mapping (camelCase JSON, §10.3):** `title` = candidate
title; `downloadUrl` = absolute http(s) link; `protocol` = `"usenet"`;
`publishDate` = `pubDate` parsed from RFC 2822 or ISO 8601 and converted
to UTC ISO 8601 (`YYYY-MM-DDTHH:MM:SSZ`; unparseable → skip candidate);
`size` = Newznab size bytes unchanged (integer); `indexer` =
`hydraIndexerName` attr if present/non-empty else `"NZBHydra2"`.
\*arr validation errors use PascalCase (`Title`, `DownloadUrl`,
`Protocol`, `PublishDate`, `Indexer`) — map them when logging; never send
PascalCase JSON. Exact required-field set is UNVERIFIED (§20).

Response handling: non-2xx → typed error, item stays retryable;
API errors/timeouts on **any** call to an instance increment that
instance's `consecutive_failures` (§14 health rules). A failed boot
status check counts as 1 failure and starts in internal
`unhealthy_degraded` (no notify); at 3 consecutive failures the instance
becomes `unhealthy` and notifies (polling backs off, `readyz` reports
`unreachable`). No automatic retries on mutating
calls (avoid double grab); reads retry with small backoff (max 3).

## 13. Ledger (SQLite) and polling completeness

File `/data/sonarri18n.db` (volume), WAL mode, schema created/migrated
by embedded migrations at boot. Tables:

- `items(pk INTEGER PRIMARY KEY AUTOINCREMENT, item_key TEXT UNIQUE,
  instance, kind, media_id, title, episode_label, episode_ids_json,
  file_id, download_id, history_id, path, size, mtime_ns, inode,
  ctime_ns, file_fingerprint, expected_json, check_mode, verdict, reason,
  evidence_source, corroboration_json, state, probe_retries,
  remediation_attempts, guard_stops, next_action_at, current_step,
  recheck_next_step TEXT NULL, arr_command_id INTEGER, arr_search_issued_at,
  round_started_at,
  annotation, lease_owner, lease_expires_at,
  first_seen_at, updated_at)`. `guard_stops` counts
  consecutive queue-guard stops for the current file (§9.4); resets to 0
  on fingerprint change.
  `item_key` and PK defined in §9.5; `verdict`/`state` enums in §9.3;
  `file_fingerprint` in §9.4. `title` = series/movie title and
  `episode_label` = Sonarr `SxxExx`/episode label (NULL for Radarr),
  stored at first sight from webhook/`*arr` and updated when changed;
  notify payload `title` comes from this stored column (no refetch).
  `remediation_attempts` belongs to `item_key` and survives file
  replacement; `probe_retries` and `file_fingerprint` belong to the
  current file. `next_action_at`, `round_started_at`,
  `arr_search_issued_at`, and `lease_expires_at` are **epoch
  milliseconds** (§9.5). `current_step`, `round_started_at`,
  `arr_command_id`, and `arr_search_issued_at` are the persisted resume
  point (§9.5.1); `arr_command_id` (nullable) persists the *arr search
  command id immediately after `POST /command` for crash resume, and
  `arr_search_issued_at` records issue time. `recheck_next_step TEXT NULL`
  is predecessor memory (enum `mark_failed | delete_file | arr_search |
  hydra_push | NULL`), written in the same transaction as
  `current_step='final_recheck'` intent and cleared on consumption,
  guard-stop termination, round end, and fingerprint change (§9.5.1).
  `annotation TEXT` holds the non-verdict ledger annotation
  `episodefile_lookup_failed` on history ingest lookup failure and is
  cleared to `NULL` on a successful fetch (§13.1). Stored
  `corroboration_json.filename_tokens` is a string array only. The
  `filename_conflict` marker appears only in log detail (a tracing
  field), never in stored JSON (§8.2.1).
- `file_checks(file_fingerprint TEXT PRIMARY KEY, item_pk INTEGER REFERENCES items(pk),
  verdict, reason, evidence_source, corroboration_json, at)` —
  exact-once dedup for webhook redelivery.
- `actions(id, item_pk INTEGER NOT NULL REFERENCES items(pk), attempt_no,
  step, outcome, detail_json, at)` — audit of every mutating call (or
  would-be call in dry-run); `attempt_no` and `outcome` drive durable
  resume (§9.5.1); `detail_json` passes through `redact()` (§14).
- `probe_cache(cache_key, result_json, ffprobe_version, probed_at)` —
  cache key = canonical path + size + mtime_ns + inode + ctime_ns +
  ffprobe version.
- `meta(key, value)` — schema version, `last_poll_cursor.<instance>`
  (`{date, id}` pair of last processed history record, §13.1),
  `first_run_done`.
- `notify_log(item_key TEXT NOT NULL, state TEXT NOT NULL, reason TEXT NOT
  NULL, sent_at INTEGER NOT NULL, PRIMARY KEY (item_key, state, reason))` —
  persisted dedup ledger for outbound webhook notifications (§14). `sent_at`
  is epoch milliseconds; `state` and `reason` store `''` when absent (never
  SQL `NULL` in the key), so the primary key is total. Checked and inserted
  in the SAME transaction as the verdict/state transition, so dedup survives
  restart.

Retention: no automatic purge in v1 (ledger stays small); documented.

### 13.1 Poller selection, pagination, cursor, dedup

- **Initial lookback:** when `meta.last_poll_cursor.<instance>` is
  absent, query history with `since = boot - polling.initial_lookback_hours`
  (default 24 h), then set `first_run_done`.
- **Pagination:** `GET /api/v3/history?since=<cursor>&page=<n>&pageSize=100`,
  increment `page` until returned `records` is empty (or `totalRecords`
  reached). Stop paging once a full page crosses the cursor `(date, id)`
  or the initial lookback cutoff; *arr history is newest-first, and
  servers may ignore `since` (server filters UNVERIFIED §20). One
  **sweep** = pages fetched; records are processed **oldest-first**
  (sort by `date` ascending client-side, tiebreak `id` ascending).
  Filter client-side by cursor `(date, id)`, initial lookback cutoff,
  and `downloadId`.
- **Consumed history record fields (§12):** `id`, `downloadId`, `date`,
  `eventType`, `sourceTitle`, `seriesId`/`movieId`, `episodeId`/
  `episodeFileId` (Sonarr), `movieFileId` (Radarr). **Ingest ONLY
  records with `eventType == "download"`** (case-insensitive); all other
  event types are skipped. Before building the Sonarr `item_key`, fetch
  `GET /api/v3/episodefile/{episodeFileId}` and use
  `episodeFile.episodes[].id` (all episodes) for `item_key` (§9.5); if
  that fetch fails or returns 404, use the history `episodeId` alone for
  `item_key` and set `items.annotation = 'episodefile_lookup_failed'`
  (§8.2.1 canonical list; stored in the `items.annotation` column, not a
  verdict reason); a successful fetch clears `items.annotation = NULL`.
  The record's file is then fetched
  (`GET /episodefile/{id}` / `GET /moviefile/{id}`) for
  path/size/mediaInfo; if that lookup returns **404**, apply the 404
  context rule below (`DoneGone` only where `is_done_gone_eligible`
  (§9.3) is true; otherwise expected absence).
  Replacement detection: a history record whose file id differs for an
  existing `item_key`, or the current-file lookup below returning a
  different file id, triggers the §9.5 file-identity transition.
  History ingest INCLUDES items currently in `DoneManual` (§9.5 revival);
  only the due-work/retry selection excludes them.
- **404 context rule (expected absence; applies to stored-file lookup,
  history ingest, and reconciliation):** classify a stored-file 404 /
  missing-file response with the one predicate `is_done_gone_eligible`
  (§9.3) before any state change. Where `is_done_gone_eligible` is
  true, mark `DoneGone`; log debug only; send no notify; run no
  remediation. Where it is false, treat the 404 as **expected absence**:
  do NOT mark `DoneGone` and do NOT reset the row (we deleted it, or
  another worker owns it, or a wait is in progress); the engine
  proceeds/waits per the §10 ladder. `WaitingAction` rows (search
  waits, Hydra waits, cooldowns) are always ineligible under this rule.
- **Replacement/current-file lookup (per item):**
  - Stored file id: `GET /api/v3/episodefile/{file_id}` (Sonarr) or
    `GET /api/v3/moviefile/{file_id}` (Radarr). 404 → apply the 404
    context rule above (`is_done_gone_eligible` (§9.3) decides:
    true → `DoneGone`; false → expected absence).
  - Current file for Sonarr item: `GET /api/v3/episode?seriesId=<media_id>&includeEpisodeFile=true`
    (match `episodeFile.id` for stored `episode_ids`); Radarr:
    `GET /api/v3/movie/{media_id}` (`movieFile.id`). Different id →
    replacement; re-fetch that file and update identity.
  - Fingerprint recomputed per item from local stat if reachable, else
    *arr-reported fields per §9.4 (`size`, `mtime` if present, `path`,
    `file_id`).
- **Cursor semantics:** `meta.last_poll_cursor.<instance>` stores the
  pair `{date, id}` of the last record of the completed sweep (tiebreak
  for equal timestamps: larger `id` wins; next sweep accepts records
  with `date > last_date` OR (`date == last_date` AND `id > last_id`),
  processed in `(date asc, id asc)` order). Advance the cursor **only
  after the whole sweep batch is ingested** (every row recorded in the
  ledger). Never advance mid-sweep or before processing.
- **File-identity reconciliation (per item, every sweep):** select only
  unleased rows — reconciliation reset/recheck predicate is
  `lease_owner IS NULL OR lease_expires_at < :now_ms` — together with
  `state != 'DoneManual'` (DoneManual rows are handled only via
  history-ingest revival above, §9.5). Leased rows (lease held and not
  expired) are SKIPPED this sweep; they are not reset, compared, or
  marked gone.
  ```sql
  SELECT pk FROM items
  WHERE state != 'DoneManual'
    AND (lease_owner IS NULL OR lease_expires_at < :now_ms);
  ```
  For each selected row, resolve current file per item above, compute
  fingerprint, and compare to `items.file_fingerprint`. On difference
  (replacement, deletion, changed size/mtime) apply §9.5 terminal
  revival: update file columns, insert new `file_checks` row, reset
  `probe_retries = 0`, keep `remediation_attempts`, state `Pending`. On
  file lookup 404, apply the 404 context rule above:
  `is_done_gone_eligible` (§9.3) decides (true → `DoneGone`;
  false → expected absence, do not reset, do not mark `DoneGone`).
- **Ledger-driven due-work query** (run each `polling.interval_secs`
  sweep, after per-item reconciliation; NO shared fingerprint
  parameter). Restrict selection to **non-terminal states only**
  (`Pending`, `InProgress`, `WaitingAction`); terminal states
  `DoneUnknown`, `DoneGone`, `DonePass`, `DoneExhausted`, `DoneManual`,
  `WouldRemediate` are excluded and revived only via the explicit
  §9.5/§13.1 transitions:
  ```sql
  SELECT item_key FROM items
  WHERE state IN ('Pending', 'InProgress', 'WaitingAction')
    AND (
      state = 'Pending'
      OR (state = 'WaitingAction' AND next_action_at <= :now_ms)
      OR (state = 'InProgress' AND lease_expires_at < :now_ms)
    );
  ```
  `:now_ms` and both timestamp columns are epoch milliseconds.
  Intermediate Unknown retries are selected by their
  `WaitingAction` + `next_action_at` (§9.4), never by a
  `verdict = 'Unknown'` predicate. Fingerprint changes are discovered by
  the per-item reconciliation step above, never by a single SQL
  fingerprint predicate. On wake/restart the engine resumes from
  `items.current_step` per §9.5.1.
- **Webhook + poller dedup:** both call the same `claim_item(item_key)`
  `BEGIN IMMEDIATE` transaction (§9.5). The second caller gets 0 rows
  updated and exits without duplicate work.

## 14. Server, CLI, observability, redaction

HTTP (axum, bind `server.host:port`, `SONARRI18N_PORT` override):

| Route | Contract |
|---|---|
| `POST /webhook/{instance_name}`, `POST /webhook/{instance_name}/{token}` | Canonical multi-instance webhook routes. `200` accepted (also for ignored events); `400` bad JSON; `403` wrong or missing token; `404` unknown route or unknown `instance_name`. Exact routing rules below. *arr webhooks cannot set custom headers, hence path token. Advise trusted-LAN bind + reverse-proxy TLS; the token itself is **never** logged, including error/panic paths. |
| `GET /healthz` | `200` `{"status":"ok"}` always once serving. |
| `GET /readyz` | `200` when `config`, `db`, `ffprobe` are ok; `503` when any of those fails. Exact body: `{"status":"ready"\|"not_ready","checks":{"config":"ok"\|"error","db":"ok"\|"error","ffprobe":"ok"\|"error","arr":{"<instance_name>":"ok"\|"unreachable"}}}`. *arr `unreachable` never changes the status code (degraded in body only). |

**Canonical webhook routing (exact; v1 has no kind-based routes):**

- `{instance_name}` must EXACTLY match a configured `[[instances]].name`
  (validated at startup per §11: `^[a-z0-9][a-z0-9_-]{0,63}$`, unique).
  Resolve the name FIRST: unknown `instance_name` → `404` (no fallback to
  a kind guess), before any token check.
- The handler looks up the instance config by that name → `kind`,
  `base_url`, `url_base`, `api_key_env`, and per-instance defaults;
  `item_key` (§9.5) is built using THAT instance, with `items.instance =
  instance_name` and `items.kind = configured kind`. No kind is inferred
  from the payload.
- Token: if `server.webhook_token` is set, the second path segment is
  required and compared in constant time with the configured token. With
  token configured, bare `/webhook/{instance_name}` → `403`; wrong token
  → `403`. If `server.webhook_token` is unset, only the bare form is
  accepted: `/webhook/{instance_name}/{anything}` → `404`.
- Payload `instanceName` (if present from *arr) is ignored for selection;
  configuration is the source of truth (§12).
- Each *arr instance gets its own webhook notification pointing at
  `/webhook/<name>` (or `/webhook/<name>/<token>` when a token is set);
  see AC9/README guidance (§15, §18).

CLI subcommands:

- `run` (default if no subcommand): start server + poller + engine.
  Does **not** print the version.
- `version`: print crate version (matches git tag, §16).
- `check --path <file> --expected "<lang>[,<lang>...]" [--mode <mode>]`:
  probe one file, print one JSON object to stdout, no *arr calls and no
  ledger writes. `--path` required (`--path` flag or positional path;
  exactly one form accepted). `--expected` required comma-separated list;
  each code normalised per §8.6, invalid/`und`/`mul` → exit `3`. `--mode`
  optional; default `[engine].check_mode` from config (or `any` if no
  config); invalid → exit `3`. **Validation scope for `check`:** loads
  config with defaults for unused sections and does NOT require
  `[[instances]]` or secret env vars; it validates only `[probe]`,
  `[language].*` used flags, and `engine.check_mode`. A missing config
  FILE entirely = built-in defaults (documented behaviour). Malformed
  used fields = exit `3`. Full §11 validation applies to `run` only.
  Sidecar/filename scanning and verdict logic are identical to the
  engine (`allow_filename_fallback` honored; with `false` the
  `corroboration` field is omitted, §8.2.1); behaves like one engine
  probe; MediaInfo is unavailable (no *arr calls) so
  `evidence_source=mediainfo` is never emitted. Exit codes:
  `0=Pass`, `1=Fail`, `2=Unknown`, `3=usage/IO error`. JSON shape:
  `{"verdict":"Pass|Fail|Unknown","reason":"...","evidence_source":"probe|mediainfo|none","corroboration":{"filename_tokens":[],"sidecars":[]},"expected":["en"],"audio":["en"],"subtitles":[],"path":"..."}`.
- `healthcheck`: config path from `SONARRI18N_CONFIG` (default
  `/config/config.toml`), port from `server.port`, overridden by
  `SONARRI18N_PORT`, fallback `8080` if config unreadable; GET
  `http://127.0.0.1:<port>/healthz`; exit 0 on 200, 1 otherwise.
  Used by Docker `HEALTHCHECK` (slim images lack curl/wget).

**Redaction (AG4):** ONE `redact()` function applied at both the HTTP
client layer and the logger/formatter layer (including panic hook and
error paths). It covers **every** output path: logs,
`actions.detail_json`, notify payloads, error messages, HTTP access
logs.

Algorithm (exact): collect every configured secret VALUE (each
instance's `api_key_env` value, `server.webhook_token` if non-empty,
`[hydra]` `api_key_env` value if present). `redact(string)` replaces
every literal occurrence of every secret value anywhere in the string
with `REDACTED` — query, path segment, userinfo, header, or body
regardless of formatting. Then, defense-in-depth, replace query param
values for `apikey`, `api_key`, `token`, `key` and header values
`X-Api-Key` with `REDACTED`.

| Secret / value | Rule |
|---|---|
| All configured secret values | Literal value replaced with `REDACTED` wherever it appears (query, path segment, userinfo, body) |
| `X-Api-Key`, `api_key_env` values | Never logged; header value replaced with `REDACTED` |
| URL query params `apikey`, `api_key`, `token`, `key` | Value replaced with `REDACTED` (e.g. `apikey=REDACTED`) |
| Webhook path token | Never logged (including 403, 400, and panic messages); path logged as `/webhook/<instance_name>/[TOKEN]` |
| Hydra `downloadUrl` | Stored in ledger / `actions.detail_json` / logs / notify payloads **only redacted**; may be query-form or path/userinfo-form (`http://host/<apikey>/api...`, `http://user:<apikey>@host/...`). The live `release/push` uses the real URL in memory only |

Logging: `tracing` JSON to stdout, fields `instance,item,verdict,
reason,evidence,action,attempt`.

**Decision A5 (notifications — ONE consistent rule, matches §7/§9.3):**
a structured log line is always written on verdict ≠ Pass (Pass only at
debug). An outbound webhook POST (when `notify.url` is set) is sent ONLY
when a trigger below fires; "notify only" in §7/§9.3 means log-always +
webhook-only-if-trigger. This trigger table is exhaustive for outbound
webhook. The `channel` column states the decision per event: `webhook`
= outbound POST when `notify.url` is set; `log-only` = structured log
only, never an outbound POST. Intermediate retries and `DoneGone` are
log-only with no trigger row. No native
ntfy/Discord/Telegram code in v1.

| # | Trigger (exact) | event | channel |
|---|---|---|---|
| 1 | verdict `Fail` recorded in enforce | `"fail"` | webhook |
| 2 | **`DoneUnknown` entered (every entry, any reason)** — covers `no_expected_language`, `und_only`, `unsupported_extension`, `probe_unavailable`, `probe_disabled`, `mediainfo_disabled`, `download_in_progress`, `path_unreachable`, `probe_timeout`, `probe_failed`, and `probe_retry_exhausted` (`probe_retries >= unknown_retries`, §9.4) | `"unknown_final"` | webhook |
| 3 | `SkippedManual` recorded | `"skipped_manual"` | log-only (info structured log; **no** outbound webhook — manual imports are the user's own action, AG3) |
| 4 | remediation exhausted (`DoneExhausted`, incl. `queue_guard_persistent`) | `"remediation_exhausted"` | webhook |
| 5 | `WouldRemediate` recorded in `dry_run` | `"would_remediate"` | webhook |
| 6 | instance `unhealthy` notify: `consecutive_failures` reaches 3 (first entry into state `unhealthy`, including from boot `unhealthy_degraded`; §14 health rules) | `"instance_unhealthy"` | webhook |
| 7 | instance `instance_recovered`: success while state `unhealthy` AND `unhealthy_notified=true` (§14 health rules) | `"instance_recovered"` | webhook |
| 8 | Hydra skipped: no season/episode numbers (§10.3) | `"hydra_skipped"` | webhook |

`unknown_final` `reason` field = the terminal Unknown reason code above
(`probe_retry_exhausted` is set when the `probe_retries >=
unknown_retries` boundary was the terminating condition; the underlying
last probe reason stays in `items.reason` and the structured log).
Intermediate `Unknown` retries (probe retries remaining) are **log-only**
(no webhook). `SkippedManual` is log-only. `DoneGone` is debug log only,
never notified (log-only, no trigger row). **Dedup rule (persisted):** one
webhook per `(item_key, state, reason)` — the `notify_log` table (§13) is
checked and inserted in the SAME transaction as the verdict/state
transition, so dedup survives restart. Re-entry into `DoneUnknown` (or any
state) with the same `(item_key, state, reason)` does not refire; a
dry-run Fail emits only `would_remediate` for that transition. Instance
events fire only on edge transitions (per-boot in-memory health state).

**`notify_log` pinned values (per trigger; verdict events only):** the
`state`/`reason` stored for dedup are pinned per §14 trigger row so
distinct alerts never share one tuple: `fail` → state `Fail`, reason =
the §8.2.1 verdict reason code; `would_remediate` → state
`WouldRemediate`, reason = verdict reason code; `remediation_exhausted`
→ state `DoneExhausted`, reason = `attempts_exhausted` |
`queue_guard_persistent` | `no_mutating_steps`; `unknown_final` → state
`DoneUnknown`, reason = terminal Unknown reason code (row 2 list);
`hydra_skipped` → state `Fail`, reason `hydra_skipped` (distinct from
the `fail` row's verdict reason, so both alerts fire). Health events
(`instance_unhealthy`/`instance_recovered`) are EXEMPT from
`notify_log` (`item_key` is null): they dedup by edge transition only
(per-boot in-memory health state, §14 health rules). `skipped_manual`
is log-only: no webhook, no `notify_log` row.

**Notify payload schema (ONE exact schema, all redacted):** ALL keys
listed below are ALWAYS present in every payload; a key not applicable
to an event type has value **`null`** (never omitted). `actions` is
always an array of step-name strings (`[]` when none). `item` is an
object with the pinned subkeys for verdict events and `null` for health
events.

| Key | Type | Nullable? | Verdict events: `fail`, `unknown_final`, `skipped_manual`, `remediation_exhausted`, `would_remediate`, `hydra_skipped` | `instance_unhealthy` | `instance_recovered` |
|---|---|---|---|---|---|
| `event` | string | no | event name from trigger table | `"instance_unhealthy"` | `"instance_recovered"` |
| `item` | object | yes | item object (subkeys table below) | `null` | `null` |
| `instance` | string | no | `item.instance` | instance name | instance name |
| `verdict` | string | yes | stored verdict | `"instance_health"` | `"instance_health"` |
| `reason` | string | yes | reason code | `null` | `null` |
| `evidence_source` | string | yes | `probe \| mediainfo \| none` | `null` | `null` |
| `corroboration` | object | yes | §8.2.1 object; `null` when `allow_filename_fallback=false` | `null` | `null` |
| `expected` | array of string | yes | expected language codes | `null` | `null` |
| `state` | string | yes | ledger state | `null` | `null` |
| `remediation_attempts` | integer | yes | item counter | `null` | `null` |
| `health` | object | yes | `null` | health object (subkeys below) | health object (subkeys below) |
| `actions` | array of string | no | step names executed this round (e.g. `["mark_failed","delete_file","arr_search","hydra_push","final_recheck","queue_guard_stop"]`); `[]` if none | `[]` | `[]` |
| `at` | string | no | UTC ISO 8601 timestamp | same | same |

**Pinned `item` object subkeys (verdict events; aligned with §13 stored
columns; path redacted per this section):**

| Subkey | Type | Nullable? | Value |
|---|---|---|---|
| `kind` | string | no | `sonarr \| radarr` (`items.kind`) |
| `instance` | string | no | `items.instance` |
| `item_key` | string | no | `items.item_key` |
| `title` | string | no | stored `items.title` |
| `episode_label` | string | yes | stored `items.episode_label` (`null` for Radarr) |
| `file_id` | integer | yes | stored `items.file_id` |
| `path` | string | yes | stored `items.path` (redacted) |

**Pinned `health` object subkeys (`instance_unhealthy`,
`instance_recovered`):**

| Subkey | Type | Nullable? | Value |
|---|---|---|---|
| `consecutive_failures` | integer | no | Current consecutive failure count |
| `last_error_kind` | string | yes | Short typed error kind (e.g. `timeout`, `http_401`, `http_5xx`, `connection`), redacted |

**Instance health rules (exact, per configured instance; ONE state
machine):**

- A **failure** is an API error or timeout on **any** call to that
  instance (read or mutating); each failure increments
  `consecutive_failures`.
- Boot status check (`GET /api/v3/system/status`, §12) success sets
  initial state `healthy` with `consecutive_failures = 0`; boot status
  check failure counts as 1 consecutive failure and sets initial state
  `unhealthy_degraded` (internal only, `unhealthy_notified = false`, NO
  notify).
- State machine: failures increment the counter and hold state
  `unhealthy_degraded` while count < 3; when count reaches 3 (2→3,
  including from boot `unhealthy_degraded`), state becomes `unhealthy`,
  `instance_unhealthy` fires once and sets `unhealthy_notified = true`.
  A success before 3 returns state to `healthy` silently (no
  `instance_recovered` unless an unhealthy notify was previously sent
  this boot). A success while `unhealthy` resets count 0/state `healthy`
  and fires `instance_recovered` **iff `unhealthy_notified = true`**
  (then clears it).
- Backoff while `unhealthy`: polling for that instance pauses; retry
  after `60s`, then `120s`, then `300s` cap (sequence `60 → 120 → 300 →
  300 …`).

| Event | State after | `consecutive_failures` | Outbound notify |
|---|---|---|---|
| boot status check success | `healthy` | 0 | none |
| boot status check failure | `unhealthy_degraded` (internal) | 1 | none |
| failure while count < 3 (incl. 0→1, 1→2) | `unhealthy_degraded` | +1 | none |
| failure reaching 3 (2→3) | `unhealthy` | 3 | `instance_unhealthy` once; sets `unhealthy_notified = true` |
| success before 3 | `healthy` | 0 | none (silent) |
| success while `unhealthy` | `healthy` | 0 | `instance_recovered` iff `unhealthy_notified = true`; clear flag |

## 15. Docker and Compose

Multi-stage Dockerfile:

1. Build: `rust:<pinned>-alpine` (or bookworm-slim) → `cargo build
   --release`, static musl binary preferred.
2. Probe stage: pinned `mwader/static-ffmpeg:<tag>@sha256:…` —
   copy only `ffprobe`.
3. Runtime: `debian:trixie-slim@sha256:<pinned>`, non-root user
   `sonarri18n` (uid 10001), `/data` volume dir owned by that user,
   `ENTRYPOINT ["sonarri18n"]`, `HEALTHCHECK` via `healthcheck`
   subcommand. No shell needed beyond what slim ships for debugging.

`docker-compose.yml` (example shipped in repo; real secrets via `.env`,
which is git-ignored):

```yaml
services:
  sonarri18n:
    image: ghcr.io/chanronson/sonarri18n:${IMAGE_TAG:-latest}
    container_name: sonarri18n
    restart: unless-stopped
    environment:
      SONARR_API_KEY: "${SONARR_API_KEY:?set in .env}"
      RADARR_API_KEY: "${RADARR_API_KEY:?set in .env}"
      NZBHYDRA_API_KEY: "${NZBHYDRA_API_KEY:-}"   # may stay empty; validated only when [hydra] is active
    ports:
      - "8080:8080"     # webhook receiver — WARNING: reachable on all interfaces; protect with webhook token + trusted network / reverse proxy (see note below)
    volumes:
      - ./config.toml:/config/config.toml:ro
      - sonarri18n-data:/data
      - /media:/media:ro          # read-only: app never deletes files
    healthcheck:
      test: ["CMD", "sonarri18n", "healthcheck"]
      interval: 30s
      timeout: 5s
      retries: 3
volumes:
  sonarri18n-data:
```

`.env.example` documents the three keys. `config.toml.example` mirrors
§11: `[hydra]` is a commented-out optional block by default, so
`NZBHYDRA_API_KEY` may stay empty (it is validated ONLY when `[hydra]`
is active). The AC1 boot test uses this base config without `[hydra]`.

**Webhook reachability and setup note:** create **one *arr webhook
notification per instance**, each pointing at its own
`/webhook/<instance_name>` URL (or `/webhook/<instance_name>/<token>`
when `server.webhook_token` is set), where `<instance_name>` is the exact
`[[instances]].name` (for example `sonarr-main` →
`http://sonarri18n:8080/webhook/sonarr-main/<token>`).
The example binds `"8080:8080"` (all interfaces) because a
`127.0.0.1:8080:8080` localhost binding only works when *arr runs on the
host — it is unreachable when *arr runs in Docker (on the same compose
network, use service-name URLs such as the one above and bind normally;
the published port is then only needed for host-side callers). If *arr
runs on the host, a localhost binding is acceptable and safer. In all
cases: set `server.webhook_token`, run only on a trusted network or
behind a reverse proxy with TLS, and never expose the port publicly
without the token.

## 16. GitHub Actions and releases

- `ci.yml` — on `push` to any branch and on `pull_request`:
  - Steps: `cargo fmt --check`, `cargo clippy -- -D warnings`,
    `cargo test`, `cargo build --release`, `cargo audit` (cargo-audit
    action), Docker image build (multi-arch `linux/amd64,linux/arm64`).
    Integration tests needing `ffmpeg` run on the runner (ubuntu has it).
  - Explicit permissions: workflow-level
    `permissions: { contents: read }`. Image push exists only in the
    main-push job, whose exact condition is
    `if: github.event_name == 'push' && github.ref == 'refs/heads/main'`
    and which declares
    `permissions: { contents: read, packages: write, attestations: write }`.
    PR and non-main runs build with `push: false`; they never push images
    or request package writes.
  - On that main-push job only: push `ghcr.io/chanronson/sonarri18n:main`
    and `:sha-<short>`.
- `release.yml` — on tag push matching `v*.*.*`:
  - Explicit `permissions:` block at workflow level:
    `{ contents: write, packages: write, attestations: write }`.
  - Version guard: run committed `scripts/check-version.sh` (step uses
    the pushed tag, e.g. `GITHUB_REF_NAME`). Script reads crate version
    via `cargo metadata --no-deps --format-version 1` (fallback: grep
    `[package] version` in `Cargo.toml`), strips leading `v` from tag,
    and exits non-zero on mismatch. Accepts `--tag <tag>` override for
    local mismatch drills: `scripts/check-version.sh --tag v0.0.0-mismatch`
    must fail.
  1. Run the version guard; fail if tag `vX.Y.Z` ≠ Cargo version.
  2. Build + push multi-arch image to GHCR
     `ghcr.io/chanronson/sonarri18n` with tags: full `X.Y.Z`, `X.Y`
     (non-prerelease only), and `latest` (stable releases only).
     Prerelease tags (`v1.2.3-rc.1`) push only the full tag.
  3. Create a GitHub Release for the tag with auto-generated notes;
     mark prerelease iff the tag contains `-`.
- All workflows pin actions by major version (tag), builds use
  `docker/setup-qemu-action` + buildx. Both buildx steps (release tag
  push and `main` push) explicitly set `provenance: true` and
  `sbom: true` in `docker/build-push-action`, requiring the
  `attestations: write` permission in each workflow. Attestations are
  not claimed by buildx defaults.

## 17. Testing strategy

- **Unit (P1/P2/P4/P5):**
  - Language normalisation table (B/T forms, `zh-Hans`, `zh-Hant`,
    `cmn`/`yue` under both `chinese_family` values, `und`, `en-US`,
    stream lacking script subtag matches expected script on primary
    subtag in macrolanguage mode only (strict matrix governs), unknown code passes through lowercased primary
    subtag); §8.6 full-name → code rule (code-first,
    alphabetic >3 chars → static name table then per-instance
    `GET /language` map) and §8.2.1 simultaneous-failure reason
    precedence (order 1 `download_in_progress`, 2 `unsupported_extension`,
    then `probe_disabled`, `path_unreachable`, `probe_unavailable`,
    `probe_failed`, `probe_timeout`; closed in-progress suffix list).
  - Complete §9.1 verdict table (modes × evidence classes M/W/U incl.
    forced-only subtitles, commentary-only audio, positive-evidence
    Fail rule), plus §8.2 authority rules and §8.2.1 probe-outcome
    matrix (MediaInfo only for `path_unreachable`/`probe_disabled` when
    `allow_mediainfo_fallback=true`; when false stored reason pinned to
    `mediainfo_disabled`; timeout/unavailable/failed/extension rows
    Unknown-only; `allow_filename_fallback=false`) and
    filename-conflict never overriding probe/MediaInfo verdicts.
  - Closed filename token table (§8.2.4): delimiters, whole-segment
    only (`ENG` in `ENGINE`), `The.English.Patient.1998.1080p.mkv`
    false positive, group tokens, conflicting tokens annotate only.
  - Commentary detection (§8.1): `disposition.comment == 1` and
    `"commentary"` in `tags.title`, case-insensitive.
  - Sidecar scan (§8.2.3): `Subs/` subfolder, `.forced`, bare `.srt`.
  - Config validation failures (§11 table incl. deny_unknown_fields,
    empty language lists, optional check_mode inherit, path_map
    segment boundary `/tv` vs `/tv2`, unmapped path warning once),
    default values table (§11.1), path mapping, total-order override
    precedence (§7), explicit `default_languages = []` per scope
    (instance `[]` skips rank 7 only; global `[]` skips rank 8 only;
    rank 9 only when both scopes resolve empty), override instance-name validation and
    kind-scoping, `[hydra]` absent with empty `NZBHYDRA_API_KEY`,
  `[hydra]` present with absent categories using defaults
  `[5030, 5040]`/`[2000]` and present-but-empty categories failing
  validation.
- **Contract (mock HTTP, P4/P8):** `wiremock` fixtures for Sonarr/Radarr
  webhook `Download` payloads (§12 minimal field lists; mark synthetic),
  `language`, `qualityprofile`, `customformat`, `history` (pagination,
  filters, record fields), `episodefile`/`moviefile` 404, `episode`
  current-file lookup, `history/failed`, `command` (bounded poll),
  `release/push`, and Hydra Newznab JSON (`o=json`, tolerant attr
  shapes, unparseable pubDate skip, missing score default 0).
  Assert exact request shapes, including `EpisodeSearch` with all
  `episodeIds`, Radarr `t=search&q=<title> <year>` fallback,
  `imdbid` with `tt` stripped, Sonarr `SxxExx` text fallback with
  numbers, multi-episode per-episode `tvsearch` queries and single
  global-best push, `hydra_skipped` when season/episode numbers are
  unavailable, camelCase `release/push` JSON with `indexer`, UTC
  `publishDate`, size bytes unchanged.
- **MediaInfo type contract (owned by P1, consumed by P2/P4):** fixtures
  for Sonarr v3 slash-joined strings (`"eng/jpn"`, empty string),
  Sonarr v5 structured streams, Radarr
  `audioStreams[]`/`subtitleStreams[]` (`language`/`title`/`forced`/
  `hearingImpaired`), and webhook `mediaInfo` arrays; null/empty =
  no evidence; forced/commentary rules; `spec.language` and
  `spec.value` variants; Any/Original tolerant detection.
- **Probe integration (P2):** tiny synthetic media generated with
  `ffmpeg` in CI (silent `eng` audio + `jpn` subtitle stream; an
  `und`-tagged file; a file with no language tags) → assert
  Pass/Fail/Unknown.
- **Engine (P5/P7/P8):** fake `arr` client trait — Pass; Fail→search;
  Fail→mark-failed-only (`arr_search=false`) → Hydra/no-Hydra;
  Fail→Hydra push; full disabled-step matrix (§10.2.1); all-mutating-off
  boot warning; Unknown→log always + webhook only on §14 trigger, never remediate; dry-run makes **zero** mutating
  calls (mock assertion); separate `probe_retries` (reset on new file)
  and `remediation_attempts` (increment once at round start; never
  reset on revival) caps; step-outcome table incl. rejected push
  exclusion in later rounds; queue guard at all three checkpoints;
  durable `next_action_at` honored across restart; lease dedup;
  manual-import skip; already-correct queue guard (excluding same
  `downloadId`, normalised `languages[]` ∪ title tokens only for this
  guard, checkpoint order (a) before attempt increment, (b) before
  Hydra push, (c) at recheck); guard stop preserves `current_step` and
  resume re-runs only that guard without incrementing
  `remediation_attempts`; intermediate Unknown → `WaitingAction`
  with `probe_retry_delay_secs`; `mediainfo_disabled` never increments
  `probe_retries` and exits `DoneUnknown` first evaluation;
  `unsupported_extension` no increment; durable resume from `current_step` /
  `round_started_at` / `actions.attempt_no` with the success-row check
  (no duplicate mutating call); `arr_search` persists `arr_command_id`
  immediately and resumes by polling that id (404/expired = no-grab, no
  re-POST; missing-id crash rechecks queue/history after
  `round_started_at` then re-POSTs once); exact `final_recheck` state
  machine (§9.5.1): write intent before every durable wait,
  `recheck_next_step` predecessor memory skips disabled steps, crash
  resume into a wait uses remaining delay from `arr_search_issued_at`,
  ordered wake action (guard(c) → file lookup/404 predicate → new-file
  probe with `all_replacements_wrong` → same-file advance to
  `recheck_next_step` / round end) with `attempt_no` unchanged; file
  reconciliation skips
  leased rows (`lease_owner IS NULL OR lease_expires_at < :now_ms`) and
  404 context rule (`is_done_gone_eligible` (§9.3) decides; expected
  absence where false; post-delete 404 during `WaitingAction` does not
  set `DoneGone`; 404 on a `Pending` row sets `DoneGone`); WouldRemediate
  revival on fingerprint change; idempotent webhook redelivery; per-item
  fingerprint reconciliation and terminal revival
  (`DonePass`/`DoneUnknown`/`DoneExhausted`/`DoneGone`/
  `WouldRemediate`).
- **HTTP/CLI/notify contracts (P6/P11):** `/readyz` status codes and
  JSON body; canonical webhook routing 200/400/403/404 (exact configured
  `[[instances]].name` → instance config lookup for `kind`/`base_url`/
  defaults and `item_key` with `items.instance=name`; unknown name → 404
  with no kind guess; token set: bare path 403, wrong token 403 constant-time
  compare, correct token 200; token unset: `/{anything}` 404; payload
  `instanceName` ignored for routing); `check` exit codes 0/1/2/3,
  `--expected` comma list and `--mode` default, JSON shape, no ledger
  writes; `healthcheck` port config/env; notify trigger list and dedup
  rule `(item_key, state, reason)` persisted in `notify_log` (checked and
  inserted in the same transaction as the verdict transition; survives
  restart), exact payload schema table (ALL keys
  always present, `null` when not applicable): verdict events carry
  `item` object with pinned subkeys `{kind, instance, item_key, title,
  episode_label, file_id, path}` and `health=null`; health events carry
  `item=null`, `verdict="instance_health"`, `health:{consecutive_failures,
  last_error_kind}`, `actions=[]`; `corroboration=null` when
  `allow_filename_fallback=false`; health state machine: boot failure
  count 1 + `unhealthy_degraded` no notify, threshold 3 → `unhealthy` +
  `instance_unhealthy` (even from degraded), success <3 silent, success
  from unhealthy `instance_recovered` iff `unhealthy_notified=true`;
  backoff `60→120→300s`;
  redaction
  across logs, `actions.detail_json`, notify payloads, error messages,
  and HTTP access logs — including every secret literal in path-form
  Hydra URL (`http://host/<apikey>/api...`) and userinfo URL
  (`http://user:<apikey>@host/...`) redacted in stored actions/logs.
- **Docker smoke (P9):** `docker compose config` validates; image
  contains working `ffprobe` (`sonarri18n check` on a mounted sample
  passes in the container on both `linux/amd64` and `linux/arm64`).
- **Release guard (P10):** `scripts/check-version.sh` local mismatch
  drill with `--tag v0.0.0-mismatch` expected to exit non-zero; matching
  tag exits zero.
- **Live manual checklist — post-build release gate (not CI, not
  builder-blocking; P11-R):** against a real Sonarr/Radarr/Hydra stack —
  deliberate wrong-language download, observe verdict, blocklist,
  *arr search, Hydra Usenet fallback, replacement, recycle-bin behavior.
  Required before `enforce` mode is recommended to users.

## 18. Acceptance criteria (v1 done when…)

- AC1. `docker compose up` with the **locally built image tag**
  (`IMAGE_TAG=<local-tag>`) and the base example config **without
  `[hydra]`** (§15, §11) boots with empty `NZBHYDRA_API_KEY`; `/healthz`
  and `/readyz` behave per §14; invalid config fails fast with a clear
  message. Post-release GHCR tag verification is a release gate (§20),
  not an AC1 builder requirement.
- AC2. A Sonarr and a Radarr `Download` webhook posted to their exact
  configured `/webhook/{instance_name}[/{token}]` routes (§14) each
  produce a ledger row with `instance` = URL `instance_name`, kind and
  API defaults from that named instance, correct expected languages (§7),
  probe evidence (§8), and verdict (§9) — demonstrable with the §17
  fixtures. Unknown instance name returns `404`; token rules per §14.
- AC3. Polling sweep (§13.1) picks up a download that arrived while
  sonarri18n was stopped, exactly once (idempotency §9.4).
- AC4. In `dry_run`, a Fail item logs mark-failed/delete/search/push
  intents and performs no mutating API calls (verified by mock test).
- AC5. In `enforce`, a Fail item goes through §10 steps in order per
  the §10.2.1 disabled-step matrix and §10 step-outcome table, respects
  caps/cooldowns/manual-import and all three queue-guard checkpoints,
  increments `remediation_attempts` once at round start, excludes
  rejected Hydra candidates in later rounds, and ends in one of:
  `DonePass`, `DoneExhausted`, `DoneGone`, or the non-terminal
  `WaitingAction` on a queue-guard stop (§9.4) — each with a full
  `actions` audit. Repeated guard stops terminate via
  `QUEUE_GUARD_MAX_STOPS` → `DoneExhausted`.
- AC6. Hydra Usenet fallback pushes at most one release per attempt
  (§10.3); a profile-rejected push counts as a failed attempt, not a
  loop; push mapping (`indexer` default, UTC `publishDate`, size bytes,
  missing score 0) verified with mock fixtures.
- AC7. `Unknown` files are never searched, blocklisted, or deleted in
  any scenario (AG1, §9.3) — covered by engine tests; `DoneGone` (404)
  is debug-log only with no remediation.
- AC8. CI green on fmt/clippy/test/audit; `release.yml` version-guard
  script `scripts/check-version.sh` mismatch fails locally with
  `--tag v0.0.0-mismatch` and matching tag passes; workflow YAML
  validated with explicit permissions blocks (§16) and explicit
  `provenance: true`, `sbom: true`, `attestations: write`. Live tag
  push, GHCR tags, and GitHub Release are post-build manual release
  gates (P10-R, §20).
- AC9. README documents: quickstart, config reference (§11), webhook
  setup in Sonarr/Radarr (one webhook notification per *arr instance
  pointing at its `/webhook/<name>[/<token>]` URL, where `<name>` is the
  exact `[[instances]].name`, §14) incl. port-binding reachability (the
  `"8080:8080"` example, service-name URLs when *arr shares the compose
  network, localhost binding only when *arr runs on the host — §15),
  recommended Hydra-as-indexer topology (§10.4), safety defaults incl.
  *arr recycle-bin prerequisite (A3), and known limits (§8, §10.4, v1
  Usenet-only Hydra).

## 19. Implementation plan (parts, order, dependencies)

Derived into `plan-sidecar.md` for the build loop. Summary:

| Part | Content | Depends on |
|---|---|---|
| P0 | Repo scaffold: Cargo project, workspace layout, `ci.yml` skeleton, Dockerfile skeleton, `.gitignore`, `config.toml.example`, `.env.example` | — |
| P1 | `config` + `lang` modules + shared type contract: §11 schema/validation, §7 `ExpectedLanguages`/`DerivationStrategy`/override types, §8.6 normalisation, §8.2.2 MediaInfo evidence contract types + fixtures | P0 |
| P2 | `probe` module: ffprobe subprocess, cache, secondary evidence (§8.1–8.2, §8.5) consuming P1's MediaInfo contract | P1 |
| P3 | `store`: SQLite ledger + migrations + claim function (§9.5, §13, §13.1) | P1 |
| P4 | `arr` client (read paths + types), §7 derivation fixtures; owns CustomFormat/QualityProfile/Language/Series/Movie types (consumes P1 MediaInfo contract) | P1 |
| P5 | `engine`: derivation algorithm (§7), verdicts, guards, state machine, attempt round/disabled matrix (§9, §10) — dry-run only | P2, P3, P4 |
| P6 | `server` webhooks + `poller` (§3C, §12, §13.1, §14): history ingest, per-item fingerprint reconciliation/revival, `DoneGone`, notify triggers/dedup, `check` CLI | P5 |
| P7 | Remediation mutations: mark-failed, *arr delete, search command, attempt outcomes, queue guard checkpoints (§10.1–10.2.1) | P5, P4 |
| P8 | `hydra` client (Usenet `/api`) + `release/push` fallback mapping/exclusions (§10.3) | P7 |
| P9 | Dockerfile final (static ffprobe, non-root), compose example, README/AC9, both-arch runtime ffprobe check (§15) | P6–P8 |
| P10 | `ci.yml`/`release.yml` workflows, committed `scripts/check-version.sh`, permissions blocks, explicit buildx attestations (§16); builder verifies syntax/guard mismatch/local build | P9 |
| P11 | Hardening: literal-value redaction (§14), HTTP/CLI/notify contracts, timeouts/backoff (§12), full test suite green | P7–P10 |
| P10-R / P11-R | **Manual release gates after build (not builder-blocking):** P10-R tag push / GHCR + GitHub Release checks; P11-R live Sonarr/Radarr/Hydra checklist (§17) | P10, P11 |

## 20. User decisions, release gates, and research unknowns

**Decisions (folded in):**

| ID | Decision | Sections |
|---|---|---|
| A1 | Profile, then config (`profile_or_config`): total order instance ID > global ID > instance title > global title > profile → optional original-language fallback → instance default → global default → `Unknown` | §7, §11 |
| A2 | `zh` family incl. `cmn`/`yue` = Chinese unless explicit `zh-Hans`/`zh-Hant` script requested; `chinese_family = "macrolanguage"` (default) vs `strict` | §8.6, §11 |
| A3 | Deletion via *arr API approved as normal enforce-mode step (goes to recycle bin/trash); gated behind `engine.mode = "enforce"` (`dry_run` shipped default); `delete_wrong_file = true` within enforce, unreachable in dry_run; independent of `arr_search`; recycle bin prerequisite; explicit interpretation stated for user correction | §4, §10.2, §10.2.1, §11, AC9 |
| A4 | Hydra Usenet `/api` only in v1; Torznab/torrent deferred to v1.1; no v1 Torznab config key or code path | §4, §10.3–10.4, §11 |
| A5 | Notifications: logs + generic outbound webhook only; no native ntfy; explicit trigger list + dedup rule | §6, §14 |
| Webhook routing | Canonical `POST /webhook/{instance_name}[/{token}]`; exact configured `[[instances]].name` (lowercase regex); no kind-based routes; payload `instanceName` ignored; token rules per §14 | §5, §6, §11, §12, §14, AC2, AC9 |
| Evidence | Probe + MediaInfo: ffprobe primary; *arr MediaInfo Pass/Fail ONLY per §8.2.1 matrix (local file unreachable or probe disabled, when `allow_mediainfo_fallback=true`); sidecar/filename tokens never Pass/Fail/trigger remediation/force Unknown over probe/MediaInfo (Unknown corroboration only; sidecar subtitles corroborate Unknown only) | §8.2, §8.2.1, §9.1, §9.3 |
| Verification | P10 tag/GHCR and P11 live Sonarr/Radarr/Hydra checks are manual post-build release gates; builders verify with mocks/fixtures | §17, §18, §19 |

**Manual release gates (after build, not builder-blocking):**

- P10-R: push `vX.Y.Z` tag; confirm GHCR tags, GitHub Release,
  provenance/SBOM attestations (§16).
- P11-R: live Sonarr/Radarr/Hydra checklist (§17); includes recycle-bin
  deletion check and Hydra `/getnzb/...` push acceptance before
  recommending `enforce` + Hydra fallback.

**Research unknowns carried into build (mitigations in §17 fixtures).**
Tolerant-extraction rule for every row: API response structs use serde
defaults and NO `deny_unknown_fields` (only config structs deny unknown
keys); accept both plausible field spellings; filter client-side when
server-side filters are unverified; synthetic fixtures drive contract
tests. Never treat unverified shapes as exact.

| Unverified shape | Sections | Tolerant-extraction rule |
|---|---|---|
| Sonarr `qualityprofile` `formatItems` shape (map vs array) | §7.2, §12 | accept map keyed by id or array of `{format,score}`/`{id,score}` |
| `customformat` `specs[]` fields (`spec.language` vs `spec.value`, `implementation`, `required`, `negate`, `exceptLanguage`) | §7.2, §12 | serde defaults false; accept both language spellings; require `implementation=="LanguageSpecification"` match case-insensitively |
| `Any`/`Original` language detection (id/name) | §7.1–7.2 | tolerant: name/id absent from `GET /language` map or name normalized in `{any, original}` → skip |
| History filters (`since`, `page`, `pageSize`, `downloadId`) and record field names (`episodeFileId`/`movieFileId`, `eventType`, `sourceTitle`, `date`) | §10.1, §12, §13.1 | paginate then filter client-side by date/`downloadId`/eventType; serde aliases for field spellings; `eventType` match case-insensitive |
| Queue `languages` shape and filtering | §9.4, §12 | accept array of strings or language objects (`{id,name}`); fallback title tokens; client-side downloadId exclusion |
| Webhook payload `mediaInfo` arrays vs file-response strings/streams; `release.push` required-field set | §8.2.2, §12 | parser accepts array/string/structured stream forms; serde defaults; assert request shape only via synthetic fixtures |
| `GET /api` version-detect shape | §12 | tolerant log only; never fail boot; use `/api/v3` fixed |
| Current-file lookup `episode?seriesId=&includeEpisodeFile=true` / `movie/{id}` | §12, §13.1 | tolerate response array/single object; fallback to `GET /series/{id}` episode list |
| Hydra `link` vs `enclosure`, `newznab:attr` shape/casing, `hydraIndexerName` attr, `pubDate` format, size units | §10.3, §12 | accept attrs array/map and case-insensitive names; `link` primary with `base_url` resolution; parse RFC 2822 or ISO 8601 else skip candidate; `size` treated as bytes |
| Static-ffprobe-on-slim verification for both arches | §8.3 | P9 gate; apt fallback documented in §8.3 |
