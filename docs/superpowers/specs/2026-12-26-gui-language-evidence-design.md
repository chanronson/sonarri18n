# sonarri18n — GUI Language Evidence and Item Detail Cleanup Design

- Status: APPROVED (2026-12-26).
- Extends `docs/superpowers/specs/2026-12-25-web-gui-design.md`.
- Existing auth, CSRF, redaction, engine guard, and security rules remain binding.

## 1. Intent

Show the actual probed audio and subtitle languages beside the expected languages
in the item detail view. Reorganize item detail so operators can process the
language result quickly without scanning a long flat field list. Include three
small Items tab cleanups approved with this work.

## 2. Language evidence persistence

- `ProbeOutcome` already contains normalized `audio` and `subtitles` vectors.
  Persist them instead of dropping them.
- Add migration `migrations/0005_language_evidence.sql`:
  - `items.audio_json TEXT NOT NULL DEFAULT '[]'`
  - `items.subtitles_json TEXT NOT NULL DEFAULT '[]'`
  - `file_checks.audio_json TEXT NOT NULL DEFAULT '[]'`
  - `file_checks.subtitles_json TEXT NOT NULL DEFAULT '[]'`
- `Store::open` applies migration 0005 idempotently on new and existing ledgers.
- `ItemRow` and `FileCheckRow` add `audio_json: String` and
  `subtitles_json: String`.
- Item seeds keep the default `[]`; `probe_and_decide` writes the probe outcome
  vectors into the item before `record_check` and save. `record_check` copies
  the same JSON into `FileCheckRow`.
- Paths that clear corroboration/evidence for a new file, manual skip, or
  no-expected-language exit also reset `audio_json` and `subtitles_json` to
  `"[]"`.

## 3. API views

- `ItemView` adds `audio: Vec<String>` and `subtitles: Vec<String>`.
- `FileCheckView` adds `audio: Vec<String>` and `subtitles: Vec<String>`.
- Parse JSON arrays with an internal-error fallback on invalid stored JSON.
- Apply `red_string` to every language code, same as `expected`.
- Existing item and file-check JSON key sets expand to include the new fields.

## 4. Item detail layout

Order inside `#item-detail`:

1. Detail header with title and Close.
2. **Language check** card (`#language-check`):
   - Heading `Language check`.
   - Meta (`#language-check-meta`): `Check mode: <value> · Evidence: <value>`.
   - Three labeled groups with chips:
     - `Expected` (`#language-expected`)
     - `Audio` (`#language-audio`)
     - `Subtitles` (`#language-subtitles`)
   - Expected chips use the blue/expected style.
   - Audio and subtitle codes present in expected use the green match style and
     include a visible check mark. Other codes stay neutral.
   - Empty groups show a muted `—`.
   - When both audio and subtitles are empty, show:
     `No language evidence recorded. Run Re-check now.`
3. Short summary `#detail-summary-fields`: State, Verdict, Reason, Updated.
4. Existing controls row.
5. Existing detail notice.
6. Collapsed `#detail-technical` `<details>` with summary `Technical details`
   containing `#detail-fields`: Item key, Instance, Kind, Media ID, Episode,
   Path, Probe retries, Remediation attempts, Guard stops, Next action, Cache
   incomplete, Annotation.
7. File checks table adds `Audio` and `Subtitles` columns beside the existing
   columns.
8. Actions table stays unchanged.

`hideDetail` clears all new language/summary nodes and closes technical details.
All server data uses `textContent`, `createElement`, and `replaceChildren`. No
`innerHTML`.

## 5. Approved Items tab cleanups

- **Friendly state filter labels:** State `<option>` text uses
  `Pending`, `In progress`, `Waiting action`, `Done pass`, `Done unknown`,
  `Exhausted`, `Manual`, `Gone`, `Would remediate`. Values stay exact.
- **Formatted counts:** Items total and page range use thousands separators:
  `Showing 100 of 65,275 items` and `1–100 of 65,275`.
- **Removed filter instance:** If `/api/instances` removes the currently
  selected instance, `loadItems` synchronizes the filter and refetches items
  with the cleared instance filter before render. It must not show a transient
  empty page for the removed instance.

## 6. Tests

- Store: migration 0005 columns exist, reopen is idempotent, item and file-check
  language JSON round-trip and preserve old rows as `[]`.
- Engine: probe result writes actual audio/subtitles to item and file checks;
  reset paths clear stale arrays.
- API: `ItemView` and `FileCheckView` expose exact `audio`/`subtitles` arrays
  and redact codes; existing exact-key tests update.
- Assets: new language card, summary, technical details, file-check columns,
  friendly state labels, count formatting, and removed-instance refetch token.
- Docs: README documents actual vs expected language card, technical details,
  old-item re-check note, new API fields, and cleanups.

## 7. Non-goals

- No changes to probe language classification or verdict rules.
- No changes to single or bulk action semantics.
- No new dependencies or Node toolchain.
