# sonarri18n — GUI-Managed Runtime Settings Design

- Status: APPROVED for implementation (2026-12-25).
- Extends `2026-12-25-web-gui-design.md` and lifts NG3 for runtime settings.
- Existing specs remain authoritative elsewhere.

## 1. Intent

Let the operator change all runtime settings from the web GUI. The operator
must not edit `config.toml` to set the webhook token, path map, language
defaults, probe options, remediation flags, polling, force import, notify
URL, or Hydra settings.

## 2. Scope

GUI-managed settings:

- `server.webhook_token` (write-only, clear action)
- `[path_map]`
- `[language]`
- `[engine]` (mode, check mode, retries, delays, caps, lease)
- `[probe]`
- `[remediation]`
- `[polling]`
- `[force_import]`
- `[notify]`
- optional `[hydra]` (base URL, write-only API key, categories, enabled)

Existing GUI-managed functions stay:

- Instances tab: connection rows in SQLite.
- Overrides tab: live language/check-mode overrides and live mode override.
- Items and Actions tabs: item controls and audit rows.

## 3. Non-goals

- No `config.toml` file editor.
- No changes to `server.host`, `server.port`, or bootstrap GUI credentials
  and env names from the GUI. These stay in config or env.
- No automatic edit of Sonarr/Radarr notification settings or recycle bin.
- No automatic NZBHydra2 indexer registration in Sonarr/Radarr.
- No backup/restore UI for `/data`.

The Settings tab shows exact webhook paths for configured instances. The
operator copies those paths into Sonarr/Radarr's own GUI.

## 4. Storage and boot

- One SQLite `gui_settings` row: key `runtime_settings`, value JSON of
  `RuntimeSettings`.
- `RuntimeSettings` contains concrete values for the editable sections and
  an optional `RuntimeHydraConfig { base_url, api_key, tv_categories,
  movie_categories }`.
- When the row is absent, the effective values come from `config.toml`
  plus env-resolved Hydra key at boot.
- When the row exists, it replaces the editable sections. `config.toml`
  still supplies bootstrap settings (`server.host`, `server.port`, GUI env
  config, baseline overrides, seed instances).
- Boot parses and validates the row. A bad row fails boot like a bad live
  override row.
- `RuntimeSettings::validate` reuses config rules:
  - path_map keys and values start with `/`.
  - engine lease in `10..=3600`; command poll interval/max >= 1.
  - language default languages normalise; empty list allowed.
  - probe timeout/concurrency >= 1; extensions non-empty and `^[a-z0-9]+$`.
  - polling interval >= 1.
  - notify URL empty or absolute http(s); timeout >= 1.
  - Hydra enabled requires absolute http(s) base URL, non-empty API key,
    and non-empty category lists.
- Secrets stay write-only in the GUI API. Secrets enter the shared redaction
  set at boot and after every save.

## 5. Live application

`LiveState` gains `settings: Option<RuntimeSettings>` and helper
`effective_config(&self, base: &Config) -> Config`.
Workers read a fresh effective config snapshot at each use:

- Server webhook handler reads the effective `webhook_token`.
- Engine reads effective engine, language, remediation, path map, and Hydra
  settings. Hydra client is built from effective Hydra settings and API key.
- ProbeService reads effective probe, language evidence options, and path
  map. Probe concurrency changes apply on the next probe call.
- Poller reads effective polling and force-import settings on each sweep.
- NotifyService reads effective notify URL and timeout on each POST.

Changing settings takes effect without restart. Existing mode override in
the Overrides tab still overrides `engine.mode`.

## 6. Settings API

Routes:

- `GET /api/settings`: authenticated; returns effective non-secret values.
- `PUT /api/settings`: authenticated plus `X-CSRF-Token`; validates, stores,
  reloads live state, updates redaction, and returns the new GET body.

GET response shape:

```json
{
  "server": {
    "webhook_token_set": false,
    "webhook_path_template": "/webhook/{instance_name}",
    "webhook_paths": [
      {"instance": "sonarr-main", "path": "/webhook/sonarr-main"}
    ]
  },
  "path_map": {"/tv": "/media/tv"},
  "language": {},
  "engine": {},
  "probe": {},
  "remediation": {},
  "polling": {},
  "notify": {},
  "force_import": {},
  "hydra": {
    "enabled": false,
    "base_url": "",
    "tv_categories": [5030, 5040],
    "movie_categories": [2000],
    "api_key_set": false
  }
}
```

- With a webhook token set, each webhook path uses
  `/webhook/<instance>/<token>` and the template is
  `/webhook/{instance_name}/<token>`.
- GET never returns the webhook token or Hydra API key values.
- Language/engine/probe/remediation/polling/notify/force_import objects use
  the same field names as config sections.

PUT request shape:

```json
{
  "webhook_token": null,
  "clear_webhook_token": false,
  "path_map": {"/tv": "/media/tv"},
  "language": {},
  "engine": {},
  "probe": {},
  "remediation": {},
  "polling": {},
  "notify": {},
  "force_import": {},
  "hydra": {
    "enabled": false,
    "base_url": "",
    "api_key": null,
    "tv_categories": [5030, 5040],
    "movie_categories": [2000]
  }
}
```

Secret write rules:

- `clear_webhook_token=true` clears the token.
- Non-empty `webhook_token` replaces the token.
- Omitted or null `webhook_token` keeps the current effective token.
- When Hydra is enabled, non-empty `api_key` replaces the key.
- Omitted or empty `api_key` keeps the existing key when one exists.
- Enabling Hydra with no existing or new key returns `400`.
- Disabling Hydra stores `hydra: null`.

Validation failures return `400` with a redacted message and no write.
Unknown JSON keys fail decoding.

## 7. Settings tab

Add a sixth tab: Overview, Instances, Items, Overrides, Actions, Settings.

The Settings form has:

- Webhook token password field, clear checkbox, and webhook path list.
- Path map textarea, one `source = target` mapping per line.
- Language fields: default languages, original fallback, forced subtitles,
  hearing impaired, default stream match, Chinese family.
- Engine fields: mode, check mode, retries, delay/cap/lease numbers.
- Probe fields: enabled, timeout, concurrency, extensions, fallback flags.
- Remediation checkboxes: mark failed, delete file, *arr search, Hydra.
- Polling fields: enabled, interval, initial lookback.
- Force import enabled checkbox.
- Notify URL and timeout.
- Hydra enabled, base URL, API key, TV/movie categories.
- Save button and status/error messages.

The browser never receives existing secret values. It shows "set" state and
sends a replacement only when the user types one.

## 8. Tests

- RuntimeSettings persistence, boot load, invalid stored row, validation
  table, effective config overlay, live mode override precedence.
- Live server webhook token change and clear.
- Live probe path map/language/probe options.
- Live notify URL.
- Engine/poller effective settings (remediation, force import, polling).
- Hydra dynamic config and write-only key.
- Settings API auth/CSRF, GET no secrets, PUT round-trip, secret preserve,
  invalid inputs, webhook path list.
- GUI asset contracts for Settings tab and input IDs; no `innerHTML`.
- README/docs contracts and config example update.
