# sonarri18n

<p align="center"><img src="src/gui/assets/logo.webp" alt="sonarri18n logo" width="180"></p>

sonarri18n verifies the language of media that Sonarr or Radarr downloads.
It probes each file with ffprobe and compares the result with the expected language.
It remediates a confirmed mismatch through the *arr API only in `enforce` mode.
The shipped default mode is `dry_run`.
In `dry_run`, sonarri18n makes no mutating *arr or Hydra call.

## Quickstart

Copy the example config and the example env file:

```bash
cp config.toml.example config.toml
cp .env.example .env
```

Set the GUI login values in `.env`.
Do not commit `.env`.

```dotenv
SONARRI18N_GUI_USERNAME=<gui-username>
SONARRI18N_GUI_PASSWORD=<gui-password>
NZBHYDRA_API_KEY=
```

The example config starts in GUI-only mode.
You do not need `SONARR_API_KEY` or `RADARR_API_KEY` for the example config.
Set `SONARR_API_KEY` and `RADARR_API_KEY` only when `config.toml` has `[[instances]]` seed entries.

Leave `NZBHYDRA_API_KEY` empty while the config has no `[hydra]` section.
A config without a `[hydra]` section disables the Hydra fallback.
The app ignores an empty `NZBHYDRA_API_KEY` in that state.
It validates the Hydra secret only when `[hydra]` is present.

Set both GUI login values when `[gui].enabled = true`.
The example config enables the GUI.
The compose example requires both GUI values from `.env`.

Edit `config.toml` for bootstrap settings.
Add Sonarr and Radarr instances in the GUI.
Use `[[instances]]` only for first-boot seeding.
Set the initial `[path_map]` in `config.toml`, or edit it in the Settings tab.
Keep the media mount read-only.

Build a local image or pull the published image.
Build a local image with the published image name and your local tag:

```bash
docker build -t ghcr.io/chanronson/sonarri18n:<local-tag> .
IMAGE_TAG=<local-tag> docker compose up
```

The compose file mounts `config.toml` read-only at `/config/config.toml`.
It mounts media read-only at `/media`.
It stores the ledger in the `sonarri18n-data` volume at `/data`.
It publishes port `8080` on all interfaces by default.
Read the webhook section before you expose that port.

The image copies a pinned static ffprobe binary into the runtime image.
If either architecture rejects the static ffprobe build, use the apt ffmpeg fallback instead.
The fallback installs the distro `ffmpeg` package in the runtime stage.

## Configuration reference

`config.toml.example` is the canonical config reference.
The spec §11 text defines the semantics of every key.
This README lists the shipped defaults from `src/config.rs`.
The defaults below match spec §11.1 and the implemented config.

The config path comes from `SONARRI18N_CONFIG`.
The default config path is `/config/config.toml`.
`SONARRI18N_PORT` overrides `server.port`.
All config structs use serde `deny_unknown_fields`.
An unknown key fails startup validation.
Every section except `[[instances]]` is optional.
`[[instances]]` may be empty for a GUI-only deployment.
Each present `[[instances]]` entry must still pass config validation.
Seed instances require their named API key environment variables at boot.
The app takes config API key secrets from environment variables only.
Each `api_key_env` value names an environment variable.
Never put a secret value in `config.toml`.

These runtime settings start from `config.toml` defaults.
The Settings tab stores runtime settings in the SQLite database.
Saved runtime settings replace the editable `config.toml` sections.
`config.toml` still supplies bootstrap settings after the first save.
Bootstrap settings include `server.host`, `server.port`, GUI env names, baseline overrides, and seed instances.
The GUI never changes `server.host`, `server.port`, or GUI credentials.

### Server

- `server.host` defaults to `"0.0.0.0"`.
- `server.port` defaults to `8080`.
- `server.webhook_token` defaults to `""`.
- Set `server.webhook_token` to require the token URL form.
- You can also set or clear the webhook token in the Settings tab.

### Engine

- `engine.mode` selects `dry_run` or `enforce`.
- `engine.check_mode` defaults to `"any"`.
- `engine.unknown_retries` defaults to `3`.
- `engine.probe_retry_delay_secs` defaults to `300`.
- `engine.max_attempts` defaults to `3`.
- `engine.attempt_cooldown_secs` defaults to `1800`.
- `engine.post_failure_search_delay_secs` defaults to `60`.
- `engine.search_grab_delay_secs` defaults to `300`.
- `engine.command_poll_interval_secs` defaults to `2`.
- `engine.command_poll_max_attempts` defaults to `30`.
- `engine.lease_secs` defaults to `120`.
- `engine.lease_secs` must stay in the range `10..=3600`.

### Language

- `language.derivation_strategy = "profile_or_config"` is the only v1 value.
- `language.default_languages` defaults to `["en"]` when absent.
- Explicit `default_languages = []` removes the config fallback for that scope.
- `language.use_original_language_fallback` defaults to `false`.
- `language.accept_forced_subtitles` defaults to `false`.
- `language.accept_hearing_impaired` defaults to `true`.
- `language.require_default_stream_match` defaults to `false`.
- `language.chinese_family` defaults to `"macrolanguage"`.
- Set `language.chinese_family = "strict"` for strict Chinese matching.

### Probe

- `probe.enabled` defaults to `true`.
- `probe.timeout_secs` defaults to `15`.
- `probe.concurrency` defaults to `2`.
- `probe.extensions` defaults to the list in `config.toml.example`.
- `probe.allow_mediainfo_fallback` defaults to `true`.
- `probe.allow_filename_fallback` defaults to `true`.
- Filename and sidecar evidence only corroborates an `Unknown` verdict.
- Filename and sidecar evidence never produces `Pass` or `Fail`.

### Remediation

- `remediation.mark_failed` defaults to `true`.
- `remediation.delete_wrong_file` defaults to `true`.
- `remediation.arr_search` defaults to `true`.
- `remediation.hydra_fallback` defaults to `true`.
- `remediation.hydra_fallback` applies only when `[hydra]` is present.
- Only `enforce` mode runs a remediation step.
- `dry_run` makes every remediation flag unreachable.

### Polling and notify

- `polling.enabled` defaults to `true`.
- `polling.interval_secs` defaults to `300`.
- `polling.initial_lookback_hours` defaults to `24`.
- `notify.url` defaults to `""`.
- `notify.timeout_secs` defaults to `10`.
- An empty `notify.url` sends no outbound webhook.
- A set `notify.url` receives the generic JSON payload from spec §14.

### Force import

- `force_import.enabled` defaults to `true`.
- With `force_import.enabled = false`, the poller skips force import.
- `force_import.enforce` defaults to `false`.
- With `force_import.enforce = true`, force import runs queue mutations even when `engine.mode = "dry_run"`.
- This keeps the language engine in `dry_run`.
- Force import otherwise uses the live effective engine mode.
- `dry_run` makes no mutating calls when `force_import.enforce = false`.
- `enforce` runs the queue mutations.

### GUI

- `gui.enabled` defaults to `false`.
- `gui.username_env` defaults to `"SONARRI18N_GUI_USERNAME"`.
- `gui.password_env` defaults to `"SONARRI18N_GUI_PASSWORD"`.
- `gui.session_ttl_secs` defaults to `86400`.
- `gui.session_ttl_secs` must be greater than `0`.
- With `gui.enabled = true`, both named env values must be non-empty.
- A missing or empty GUI credential fails startup validation.
- The example config sets `gui.enabled = true`.
- The compose example requires both GUI environment variables.
- With `gui.enabled = false`, `/`, `/assets/*`, and `/api/*` return `404`.
- The GUI password env value is a secret and enters the redaction set.
- The GUI username is not a secret.
- The GUI API never serializes config secrets.

### Instances

These entries are optional.
The example config has no active `[[instances]]` entries.
Add Sonarr and Radarr instances in the GUI.
Use `[[instances]]` only to seed the SQLite database on first boot.
See [GUI instances](#gui-instances) for runtime management.

Each `[[instances]]` entry sets these keys:

- `kind`: `sonarr` or `radarr`.
- `name`: the unique instance name.
- `base_url`: the absolute Sonarr or Radarr URL.
- `url_base`: an optional path prefix, empty by default.
- `api_key_env`: the environment variable that holds the API key.
- `default_languages`: an optional per-instance language list.
- `check_mode`: an optional per-instance check mode.

The instance name must match `^[a-z0-9][a-z0-9_-]{0,63}$`.
The name `test` is reserved.
The app builds the *arr base as `{base_url}{url_base}/api/v3`.
It sends the API key in the `X-Api-Key` header.

### Hydra

- An absent `[hydra]` section disables the Hydra fallback.
- A present `[hydra]` section requires `base_url` and `api_key_env`.
- `hydra.tv_categories` defaults to `[5030, 5040]` when present.
- `hydra.movie_categories` defaults to `[2000]` when present.
- An empty category list fails validation.
- The app calls the Hydra Usenet `/api` endpoint only.
- The app never calls `/internalapi`.
- The Settings tab can enable and configure Hydra at runtime.

### Path map and overrides

- `[path_map]` maps each *arr absolute prefix to a local absolute prefix.
- The longest matching prefix wins.
- A key matches only on a path-segment boundary.
- An unmapped path stays unreachable for local probing.
- `[overrides]` sets global per-kind language and check-mode overrides.
- `[overrides.instance."<name>"]` scopes overrides to one instance.
- In `config.toml`, `[overrides.instance."<name>"]` must match a `[[instances]]` name in `config.toml`.
- For GUI-added instances, use the live overrides in the GUI Overrides tab.
- The override instance name must equal an existing instance name.
- `QUEUE_GUARD_MAX_STOPS = 3` is fixed.
- No config key changes `QUEUE_GUARD_MAX_STOPS`.

## Web GUI

The GUI is a single-page app embedded in the binary.
It uses no Node toolchain and no external CDN.
Open `http://<host>:8080/` in a browser.
The login form takes the username and password from the env values.
Set both values in `.env`:

```dotenv
SONARRI18N_GUI_USERNAME=<gui-username>
SONARRI18N_GUI_PASSWORD=<gui-password>
```

The example config sets `[gui].enabled = true`.
With `gui.enabled = false`, `/`, `/assets/*`, and all `/api/*` routes return `404`.

### Login, session, and logout

Log in with `POST /api/auth/login`.
A failed login waits 300 ms before it returns `401`.
The GUI has no lockout in v1.
Restart the server to clear all sessions.
A session expires after `gui.session_ttl_secs`.
The server sets the `sonarri18n_gui_session` cookie.
The cookie has `HttpOnly; SameSite=Strict; Path=/` and no `Secure` flag.
Terminate TLS at a reverse proxy.
All `/api/*` routes except login require a valid session cookie.
All authenticated mutating requests require the `X-CSRF-Token` header.
Login is exempt.
The header value must equal the session CSRF token.
Logout removes the server session and clears the cookie.

### Pages and controls

The header has six tabs: Overview, Instances, Items, Overrides, Actions, and Settings.
The header has `Poll now`, `Scan library`, and `Log out` buttons.
The active view refreshes every 5 seconds for Overview, Instances, Items, Overrides, and Actions.
The Settings tab loads on tab entry and after a save. It does not auto-refresh.

- **Overview:** shows the effective mode banner, instance health cards, ledger state counts, and recent actions.
- **Instances:** lists, adds, edits, tests, and deletes Sonarr and Radarr connections.
- **Items:** filters by instance, state, and verdict. It opens item detail with file checks, actions, and item controls.
- **Overrides:** sets the live engine mode, adds and deletes live overrides, and shows the enforce warning.
- **Actions:** lists recent actions with their detail text.
- **Settings:** edits runtime settings, shows webhook paths, and stores secrets write-only.

Item controls:

- **Re-check now:** resets probe retries and runs the normal item path. It works in either mode. It refuses a busy item with `409 item_busy`.
- **Force remediation:** requires an effective `enforce` mode. The UI asks for confirmation. It sets `next_action_at` to now and skips the pending wait. Existing guards and attempt caps still apply. In `dry_run` it returns `409 dry_run_active`. A busy item returns `409 item_busy`.
- **Delete file via *arr:** calls only the *arr API and records a `delete_file` action. The dialog requires typing `DELETE`. It never unlinks local files. It works in either mode. An item with no file id returns `409 no_file_id`.

The Overrides page shows this warning on enforce:
"Enforce mode will automatically remediate media. Confirm your guards and recycle bin settings before enabling it."

Enable the *arr recycle bin before you use the delete control.
Without a recycle bin, deletion is permanent.
The delete dialog repeats this recycle-bin requirement.

### Items filters and bulk actions

The Items tab uses dropdown filters for instance, state, and verdict.
The `filter-instance` dropdown lists `All instances` plus the configured instance names.
The Items tab refreshes the instance list from `GET /api/instances`.
The `filter-state` dropdown lists `All states` plus friendly state labels: `Pending`, `In progress`, `Waiting action`, `Done pass`, `Done unknown`, `Exhausted`, `Manual`, `Gone`, and `Would remediate`.
The option values stay exact stored state values.
The `filter-verdict` dropdown lists `All verdicts` plus `Pass`, `Fail`, `Unknown`, and `SkippedManual`.
Filter query parameters and server filtering stay unchanged.

The Items table has a checkbox column and a select-all checkbox `items-select-all`.
Checkboxes select items on the current page only.
The visible selected count is `items-selected-count` and shows `<N> selected`.
Selection clears on filter submit, filter reset, previous page, and next page.
The 5-second refresh removes selected keys that are not on the current page.
A checkbox click does not open item detail.

- **Bulk Re-check now:** runs Re-check now for the selected items. It works in `dry_run` and `enforce`.
- **Bulk Force remediation:** runs Force remediation for the selected items. It is enforce mode only. The UI asks for explicit confirmation with `window.confirm` before it sends the request.
- No bulk delete control exists. Bulk delete through *arr is not available.

The bulk buttons are disabled when no item is selected, during a bulk request, and during a detail action.
`bulk-force-btn` is disabled unless the effective mode is `enforce`.
`bulk-force-hint` explains the enforce requirement in `dry_run`.
The UI sends only keys selected on the current page.

The Items tab shows per-item results in a table after a bulk action.
Each result row shows the item title and key, the status, the result code, and the detail text.
Result rows stay in request order.
A busy item returns a per-item `409 item_busy` result.
A busy item is skipped and does not fail the whole request or block other items.
The server returns per-item results, never one combined pass/fail result.
After completion, selection clears, the item list refreshes, and an open detail panel refreshes.
The result table uses only safe DOM methods for server data.

### Item detail and language evidence

The item detail view starts with a Language check card.
The card meta shows `Check mode: <value> · Evidence: <value>`.
Three labeled chip groups show Expected, Audio, and Subtitles.
The card shows the actual probed audio and subtitle languages beside the expected languages.
Expected chips use the expected style.
Audio and subtitle codes that match expected use the green match style with a visible check mark.
Empty chip groups show a muted `—`.
When both audio and subtitles are empty, the card shows `No language evidence recorded. Run Re-check now.`
Existing old ledger rows have no stored language evidence.
Old ledger rows show `—` and `No language evidence recorded. Run Re-check now.` until checked again.

A short summary shows State, Verdict, Reason, and Updated.
A collapsed Technical details section shows Item key, Instance, Kind, Media ID, Episode, Path, Probe retries, Remediation attempts, Guard stops, Next action, Cache incomplete, and Annotation.
The File checks table shows file-check history and includes Audio and Subtitles columns beside Fingerprint, Verdict, Reason, Source, Corroboration, and Time.

The Items total uses `Showing <N> of <total> items` with thousands separators, for example `Showing 100 of 65,275 items`.
The page range also uses thousands separators, for example `1–100 of 65,275`.
When `/api/instances` removes the selected instance, the Items tab clears the instance filter and refetches items before render.
The Items tab does not show a transient empty page for the removed instance.

The `ItemView` API object adds `audio` and `subtitles` string arrays.
Each `file_checks` row serializes as a `FileCheckView` in the item detail `files` array.
`FileCheckView` adds `audio` and `subtitles` string arrays.
The server redacts every language code in `expected`, `audio`, and `subtitles`.

### Bulk item HTTP API

Both bulk routes require a valid session cookie and the `X-CSRF-Token` header:

- `POST /api/items/bulk/recheck`
- `POST /api/items/bulk/force-remediate`

The request body has only `item_keys`:

```json
{"item_keys":["key-1","key-2"]}
```

Validation returns `400 bad_request` with a redacted message when `item_keys` is empty, has more than 100 item keys, has an empty key, has a duplicate key, or the body has invalid JSON or extra fields.
The limit is 100 item keys per request.

`POST /api/items/bulk/force-remediate` returns top-level `409 dry_run_active` when the effective mode is not `enforce`, and it processes no item.
The engine checks the effective mode again for each item.

A successful response has `200` and a `results` array.
Each result has the exact keys `item_key`, `status`, `error`, `message`, `item`, and `notifications`.
On item success, `status` is `200`, `error` and `message` are `null`, `item` is the post-action `ItemView`, and `notifications` uses the `NotifyView` shape.
On a per-item error, `status` is the HTTP status number, `error` is `not_found`, `item_busy`, `dry_run_active`, `no_file_id`, or `internal`, and `message` is the redacted message.
On a per-item error, `item` is `null` and `notifications` is `[]`.
Successful item actions dispatch notifications with the same contract as the single-item handlers.

### GUI instances

The SQLite database is the source of truth for instances.
First boot seeds the database from `[[instances]]` in `config.toml` when no instances exist.
After seeding, the app ignores `config.toml` `[[instances]]`.
`[[instances]]` may be empty for a GUI-only deployment.
Each `[[instances]]` entry must still pass config validation.
The example config has no seed entries and needs no *arr API keys.

Open the Instances tab to list, add, edit, test, and delete instances.
The Instances tab sits between Overview and Items.
The table shows name, kind, base URL, health, and API key set.
The add and edit form sets name, kind, base URL, URL base, API key, default languages, and check mode.
Create, update, and delete changes apply live without a restart.
Create and update reload the instance cache.
The poller and webhook routes use the updated instance list.

API keys are write-only in the GUI.
The API returns only `api_key_set` and never the key value.
The edit form leaves the API key blank to keep the stored key.
A new key enters the live redaction set immediately.

Test connection checks `api_version` then `status` on a temporary client without storing the key.
On edit, a blank key uses the stored key for the test.
The result shows the app name and version, or a redacted error.

Typing `DELETE` confirms instance deletion.
Deleting an instance removes its configuration, health state, and engine cache.
Deleting an instance keeps existing ledger items and actions.

Instance API keys stay in the SQLite database under `/data`.
The database is not encrypted at rest.
Back up `/data` to keep instance API keys across redeployments.
Use container file permissions to protect the database.

### Live overrides

Live overrides are stored in the SQLite database.
They apply immediately and survive a restart.
The mode setting accepts `inherit`, `dry_run`, or `enforce`.
The effective baseline mode comes from stored runtime settings or `config.toml`.
`inherit` removes the override and uses the effective baseline mode.
A set live mode overrides the effective baseline mode.
The engine reads the effective mode at each entry and round decision.
A mode change to `enforce` does not start remediation for existing `WouldRemediate` items.
Use Re-check now or Force remediation to start a new round.

Overrides use a scope (`global` or `instance`), a kind (`sonarr` or `radarr`), and a match type (`id` or `title`).
An instance override requires an existing instance of that kind.
Kind maps never cross-match.
Title lookup is a case-insensitive exact title match.
An override needs non-empty languages, a valid check mode, or both.
Invalid override input returns `400`.

Language and check mode overrides follow this total order:

1. instance ID (live, then config)
2. global ID (live, then config)
3. instance title (live, then config)
4. global title (live, then config)
5. profile
6. original language (if enabled)
7. instance default
8. global default
9. none (`Unknown(no_expected_language)`)

Check mode uses the same live-then-config ID and title ranks.
It then uses the instance default `check_mode` and `engine.check_mode`.

The GUI does not edit `config.toml`.
Instance connections live in SQLite, not `config.toml`.
Runtime settings live in SQLite and are edited in the Settings tab.
The GUI has no log viewer in v1.
The Actions page shows the audit table.

### Settings

The Settings tab sits after Actions.
Runtime settings are stored in the SQLite database.
The app stores them in `gui_settings` key `runtime_settings`.
Settings apply immediately and survive a restart.
`config.toml` still supplies bootstrap settings after the first save.
The Settings tab never edits `server.host`, `server.port`, or GUI credentials.
Bootstrap settings also include baseline overrides and seed instances.

The Settings form has these sections:

- **Webhook:** sets the token, clears the token, and shows webhook path patterns.
- **Path map:** maps one `source = target` entry per line.
- **Language:** sets default languages, fallback flags, stream match, and Chinese family.
- **Engine:** sets mode, check mode, retries, delays, caps, and lease.
- **Probe:** sets enabled, timeout, concurrency, extensions, and fallback flags.
- **Remediation:** sets mark failed, delete file, *arr search, and Hydra fallback.
- **Polling:** sets enabled, interval, and initial lookback.
- **Force import:** sets the force import enabled flag.
- **Notify:** sets the notify URL and timeout.
- **Hydra:** sets enabled, base URL, API key, and TV and movie categories.

The webhook path list shows one path pattern for each configured instance.
The browser never receives the webhook token.
With a token set, each path ends with the literal `<token>` placeholder.
The token path template is `/webhook/{instance_name}/<token>`.
Replace `<token>` with the saved webhook token before you save the notification.
A copied placeholder path without the real token returns `403`.

Secrets are write-only in the GUI.
The GET response shows `webhook_token_set` and `api_key_set`, never the secret values.
The browser never receives existing secret values.
A blank webhook token field keeps the current token.
The clear webhook token checkbox removes the current token.
A non-empty webhook token field replaces the current token.
A saved webhook token takes effect immediately.
A blank Hydra API key field keeps the existing key when one exists.
Enabling Hydra with no existing or new key returns `400`.
Disabling Hydra removes the stored Hydra configuration.
New secrets enter the redaction set immediately.
The API returns `400` on validation failure and makes no change.

### Polling trigger

`POST /api/poll/now` and the `Poll now` button wake the poller for an immediate sweep.
The endpoint returns `202 {"triggered":true}`.
A poll trigger runs a sweep even when `polling.enabled = false`.

### Security notes

Run the server behind a reverse proxy with TLS.
Never expose the GUI port directly to the internet.
The GUI cookie has no `Secure` flag, so use HTTPS at the proxy.
The GUI has one account and no roles.
It has no lockout in v1.
Use a strong password and restrict network access.

The GUI password is redacted from logs, API errors, and action details.
API keys are redacted from all GUI JSON, action details, and errors.
The server never sends secrets to the browser.
All GUI writes except login require a valid session and the `X-CSRF-Token` header.
The GUI deletes files through the *arr API only.

## Sonarr and Radarr webhook setup

Create one webhook notification per `[[instances]].name`.
Point each notification at the URL for that exact instance.
Use `/webhook/<instance-name>[/<token>]` as the URL pattern.
Use `/webhook/<name>[/<token>]` in the *arr notification form.
The routes are `POST /webhook/{instance_name}` and `POST /webhook/{instance_name}/{token}`.
The name in the URL must equal the exact `[[instances]].name` value.
No kind-based webhook route exists.
The payload `instanceName` value never selects the instance.

Enable the `Download` event in each *arr webhook notification.
The server accepts other events with `200` and ignores them.
The server returns `404` for an unknown instance name.
The server returns `404` for an unknown route.
The server returns `400` for bad JSON.
The server returns `403` for a wrong or missing token.

Set `server.webhook_token` before you publish the port.
The Settings tab can set the webhook token without a restart.
The Settings tab shows webhook path patterns for each configured instance.
With a token set, use `/webhook/<name>/<token>` in each notification.
With no token set, use only the bare `/webhook/<name>` form.
With no token set, the token URL form returns `404`.
The server accepts only the current webhook token.
The server rejects an old token after a change or clear.
Never log the webhook token.
Run the service on a trusted network behind a reverse proxy with TLS.
Never expose the port publicly without the token.

### Port reachability

The compose example publishes `"8080:8080"` on all interfaces.
On the same compose network, use service-name URLs.
For example, Sonarr uses `http://sonarri18n:8080/webhook/sonarr-main/<token>`.
A `127.0.0.1:8080:8080` localhost binding works only for a host *arr.
A localhost binding does not reach the container from a Docker *arr.
Keep the localhost binding only when *arr runs on the host.
The published port serves host callers when *arr shares the network.

## Hydra topology

### Recommended Hydra-as-indexer topology

Add NZBHydra2 inside Sonarr and Radarr as a Newznab indexer.
Use `baseUrl=http://hydra:5076` for the indexer URL.
Use `apiPath=/api` for the indexer path.
Use categories `5030` and `5040` for TV.
Use category `2000` for movies.
Sonarr and Radarr then search Hydra during the normal *arr search step.
This Hydra-as-indexer setup is the recommended topology.

### Direct Hydra fallback

The `sonarri18n` direct Hydra fallback runs after the *arr search step.
It runs only when `[hydra]` is present.
It runs only when no grab follows the *arr search.
v1 uses Usenet `/api` only.
Torznab is deferred to v1.1.
No v1 config key enables Torznab.
No v1 code path calls the Torznab endpoint.

## Safety defaults

`engine.mode = "dry_run"` is the shipped default.
"enforce" requires explicit opt-in in `config.toml`, the Settings tab, or the Overrides tab.
Stored runtime settings override `config.toml` engine defaults.
A live mode override in the Overrides tab still wins over stored runtime settings.
In `dry_run`, a `Fail` verdict records `WouldRemediate`.
In `dry_run`, the app calls no mutating *arr or Hydra endpoint.
In `enforce`, the ladder runs mark-failed, delete, search, then Hydra.
Each ladder step obeys its own `remediation` flag.

Deletion uses the *arr API only.
Enable the *arr recycle bin before you enable `enforce`.
Set the recycle bin in Settings → Media Management → Recycle Bin.
The file then goes to trash only with a recycle bin; without one, deletion is permanent.
The recycle bin requirement is a prerequisite for `enforce` mode.
The app mounts media read-only in the compose example.
The app never unlinks media files itself.
*arr sends a deleted file to its recycle bin or trash.

`Unknown` never remediates.
The app never searches, blocklists, or deletes an `Unknown` file.
A manual import records `SkippedManual` and never remediates.

The app takes config API key secrets from environment variables only.
Config files name secrets through `api_key_env`.
GUI instance API keys are write-only in the GUI and stored in SQLite.
Runtime webhook and Hydra secrets are write-only in the GUI.
Runtime settings secrets are stored in SQLite under `/data`.
The database is not encrypted at rest.
The app redacts every secret value on every output path.
Redaction replaces each secret value with `REDACTED`.
Redaction covers logs, ledger details, notify payloads, and errors.

## Force import

On each poll sweep, sonarri18n clears stuck queue items before history ingest.
It runs force import when `force_import.enabled = true`.
It supports Sonarr and Radarr.
A queue item is stuck when its tracked state is `warning`, `error`, `importPending`, or `importBlocked`.
A queue item with status `completed` is also stuck.
These checks ignore letter case.
A stuck item without a no-files message and with `outputPath` gets a downloaded scan.
Sonarr uses the `DownloadedEpisodesScan` command.
Radarr uses the `DownloadedMoviesScan` command.
The scan command sets `path`, `downloadClientId`, and `importMode = "move"`.

Force import then looks up manual import candidates for `outputPath` and its parent folder.
It skips an empty path and `/`.
It matches a candidate when the candidate path contains `outputPath` or the download ID matches.
It maps matched candidates to the `ManualImport` command with `importMode = "move"`.
Sonarr sends `seriesId` and `episodeIds`.
Radarr sends `movieId`.
It uses candidate IDs first and then queue item hints.

A status message with `no files` or `eligible for import` deletes the queue item without a scan.
An empty folder after successful lookups also deletes the queue item.
A failed candidate lookup never deletes the queue item.
Every force import queue delete uses `removeFromClient=true` and `blocklist=false`.
A scan command error logs a warning.
Force import continues with manual import lookup after a scan error.

Force import follows the live effective engine mode.
With `force_import.enforce = true`, force import mutates even when the engine mode is `dry_run`.
The language engine stays in `dry_run` in that case.
`dry_run` calls read APIs and logs planned actions when `force_import.enforce = false`.
`dry_run` makes no delete, scan command, or manual import call when `force_import.enforce = false`.
`enforce` runs the delete, scan command, and manual import calls.
The Settings tab has a `Force import mutations in dry-run` checkbox for this setting.
Force import sends no notification.
It writes logs only.
It runs once per poll sweep per instance.
It keeps handled queue items in memory for each mode.
A handled item is not processed again in the same mode.
Force import prunes a handled item when it leaves the queue.
A missing or empty `outputPath` logs a warning and makes no mutation.
A manual import lookup failure logs a warning and does not delete the queue item.
The handled-item memory does not survive a restart.

## Library scan

The GUI header has a `Scan library` button.
It calls `POST /api/library/scan` with a valid session and CSRF header.
The endpoint starts a background scan and returns `202`.
The GUI polls `GET /api/library/scan/status` and shows the summary when complete.
A reverse proxy timeout does not cancel the server scan.
The scan reads `GET /api/v3/series` to list Sonarr series.
It reads `GET /api/v3/episodefile?seriesId=<id>` for each series.
It reads `GET /api/v3/movie` to list Radarr movies.
It reads `GET /api/v3/moviefile?movieId=<id>` for each movie with a file.
It creates missing ledger items as `Pending`.
It revives eligible existing items as `Pending`.
It keeps `remediation_attempts`, `download_id`, and `history_id` on revival.
It does not reset an active lease, `InProgress`, `WaitingAction`, `Pending`, or a `DonePass` item with the same file fingerprint.
It resets `probe_retries`, resume fields, and verdict fields on revival.
A changed file fingerprint clears `guard_stops` and installs the new file identity.
A file with missing path, missing parent ID, missing episode IDs, or failed metadata counts as failed and creates no partial row.
A file-list error on one instance does not stop scans for other instances.
The response redacts API keys and other secrets from instance errors.
The scan makes no mutating *arr call and no Hydra call.
It wakes the poller after queueing.
The poller then runs the normal due-work path with the live effective mode.
`dry_run` makes no mutating *arr or Hydra call.
A mismatch becomes `WouldRemediate` with intent actions.
`enforce` runs the normal remediation ladder, guards, and attempt caps.
The scan sets annotation `library_scan` on scanned items without a `download_id`.
This annotation lets the normal probe run instead of marking the file `DoneManual`.
A later webhook or history ingest may refresh the row through the normal path.
The poller skips per-sweep file reconciliation for `library_scan` rows.
This keeps large scans from making one *arr read per file on every sweep.
A later `Scan library` compares file identity and revives changed files.
A later `Scan library` refreshes expected languages and check mode for `Pending` `library_scan` rows.
It does not reset state, retry counters, or schedules.
The app does not scan automatically.
Click `Scan library` to run a scan on demand.
If the poller is not running, queued rows stay `Pending` until a later poll sweep.
Large libraries can take time to probe after the scan returns.

## Health, readiness, and check

`GET /healthz` returns `200` once the server serves requests.
`GET /readyz` returns `200` when config, database, and ffprobe pass.
`GET /readyz` returns `503` when a required check fails.
The `readyz` body reports each configured *arr instance state.
An unreachable *arr instance degrades the body only.

The Docker `HEALTHCHECK` runs the `healthcheck` subcommand.
The `healthcheck` subcommand polls the local `/healthz` endpoint.
It exits `0` on HTTP `200`.
It exits `1` otherwise.

Probe one file with the `check` CLI:

```bash
sonarri18n check --path /media/tv/Show/episode.mkv --expected en
```

Use `--expected` with a comma-separated language list.
Use `--mode` to override the configured check mode for one run.
The `check` command makes no *arr call.
The `check` command writes no ledger row.
Exit code `0` means `Pass`.
Exit code `1` means `Fail`.
Exit code `2` means `Unknown`.
Exit code `3` means a usage or IO error.

## Known limits

- Stream tags are claims, not proof of the spoken language.
- A wrong tag passes ffprobe and produces a `Pass` verdict.
- `und` / missing tag = unknown for that stream scope.
- An `und` result is never a failure.
- Burned-in subtitles produce no subtitle stream.
- Burned-in subtitles remain undetectable.
- Filename token `SUBBED` gives weak corroboration only.
- v1 performs no speech ID and no speech identification.
- A torrent-caused mismatch cannot be fixed via the direct Hydra fallback in v1.
- Torznab support arrives in v1.1 at the earliest.
- The app requires a shared filesystem for local probing.
- `[path_map]` must map each *arr path to the shared filesystem.
- The ledger has no automatic purge in v1.
- Force import handled-item dedup is in memory only and resets on restart.
- Force import sends no Slack or outbound webhook notification.
- Force import cannot scan a stuck queue item without `outputPath`.
- Library scan runs only on demand and has no schedule.
- A library scan does not merge rows when a Sonarr episode set changes its item key.

## Releases

The published image is `ghcr.io/chanronson/sonarri18n`.
A release tag uses the `vX.Y.Z` form.
The `vX.Y.Z` tag version must equal the Cargo package version.
A stable release publishes the `X.Y.Z` tag.
A stable release also publishes the `X.Y` tag and `latest`.
A prerelease tag publishes only the full tag.
Set `IMAGE_TAG` to the tag part after `v`.
For example, `IMAGE_TAG=0.1.0` selects the `0.1.0` image tag.
