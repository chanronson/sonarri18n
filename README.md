# sonarri18n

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

Set each API key in `.env`.
Do not commit `.env`.

```dotenv
SONARR_API_KEY=<sonarr-api-key>
RADARR_API_KEY=<radarr-api-key>
NZBHYDRA_API_KEY=
```

Leave `NZBHYDRA_API_KEY` empty while the config has no `[hydra]` section.
A config without a `[hydra]` section disables the Hydra fallback.
The app ignores an empty `NZBHYDRA_API_KEY` in that state.
It validates the Hydra secret only when `[hydra]` is present.

Edit `config.toml`.
Set each `[[instances]]` entry for your Sonarr and Radarr instances.
Set `[path_map]` so each *arr path maps to a local path.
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
At least one `[[instances]]` entry is required.
The app takes secrets from environment variables only.
Each `api_key_env` value names an environment variable.
Never put a secret value in `config.toml`.

### Server

- `server.host` defaults to `"0.0.0.0"`.
- `server.port` defaults to `8080`.
- `server.webhook_token` defaults to `""`.
- Set `server.webhook_token` to require the token URL form.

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

### Instances

Each `[[instances]]` entry sets these keys:

- `kind`: `sonarr` or `radarr`.
- `name`: the unique instance name.
- `base_url`: the absolute Sonarr or Radarr URL.
- `url_base`: an optional path prefix, empty by default.
- `api_key_env`: the environment variable that holds the API key.
- `default_languages`: an optional per-instance language list.
- `check_mode`: an optional per-instance check mode.

The instance name must match `^[a-z0-9][a-z0-9_-]{0,63}$`.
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

### Path map and overrides

- `[path_map]` maps each *arr absolute prefix to a local absolute prefix.
- The longest matching prefix wins.
- A key matches only on a path-segment boundary.
- An unmapped path stays unreachable for local probing.
- `[overrides]` sets global per-kind language and check-mode overrides.
- `[overrides.instance."<name>"]` scopes overrides to one instance.
- The override instance name must equal a configured `[[instances]].name`.
- `QUEUE_GUARD_MAX_STOPS = 3` is fixed.
- No config key changes `QUEUE_GUARD_MAX_STOPS`.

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
With a token set, use `/webhook/<name>/<token>` in each notification.
With no token set, use only the bare `/webhook/<name>` form.
With no token set, the token URL form returns `404`.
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
"enforce" requires explicit opt-in in `config.toml`.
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

The app takes secrets from environment variables only.
Config files name secrets through `api_key_env`.
The app redacts every secret value on every output path.
Redaction replaces each secret value with `REDACTED`.
Redaction covers logs, ledger details, notify payloads, and errors.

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

## Releases

The published image is `ghcr.io/chanronson/sonarri18n`.
A release tag uses the `vX.Y.Z` form.
The `vX.Y.Z` tag version must equal the Cargo package version.
A stable release publishes the `X.Y.Z` tag.
A stable release also publishes the `X.Y` tag and `latest`.
A prerelease tag publishes only the full tag.
Set `IMAGE_TAG` to the tag part after `v`.
For example, `IMAGE_TAG=0.1.0` selects the `0.1.0` image tag.
