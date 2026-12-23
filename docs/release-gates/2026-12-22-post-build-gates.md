# Post-Build Release Gate Record — P10-R and P11-R

Record date: 2026-12-23 (UTC, local workspace clock).
Status rule: `DONE-LOCAL` means local evidence exists in this workspace.
Status rule: `MANUAL-GATE-REMAINING` means a user must do the item later.
This record makes no live claim.
No tag push, image push, or GitHub Release occurred for this record.
No live Sonarr, Radarr, or Hydra contact occurred for this record.
Ruling 1 in `.superpowers/sdd/2026-12-22-sonarri18n/progress.md` requires this form.
Do not recommend `enforce` mode until gate P11-R passes live.
Do not recommend Hydra fallback until gate P11-R passes live.

## Scope and identity

| Field | Value |
|---|---|
| Intended tag (future user action) | `v0.1.0` |
| Cargo package version | `0.1.0` (`Cargo.toml` line 3) |
| Commit range covered | `a6c6617..5efdef3` (28 commits) |
| Range base | `a6c661733ae710bf53c36754c431bcf00f6820f3` |
| Range head at record time | `5efdef3710289831bf13af2e1e3873f131f1be6b` (`5efdef3`) |
| Image name | `ghcr.io/chanronson/sonarri18n` |
| Deferred-minors list | `.superpowers/sdd/2026-12-22-sonarri18n/progress.md` (Task 2–19 minor rows) |

Commit range, newest first:

```text
5efdef3 fix: harden redaction and final notification contracts
f15e191 fix: pin existing cargo-audit action ref
e8b2db8 ci: add release workflows and version guard
1c7f2da docs: document deployment, webhook, safety, and limits
7bb50d6 feat: add multi-arch Docker image and compose example
ac19de9 fix: sanitize pushed download URL in all error paths
4427932 feat: add Hydra release push fallback and exclusions
3700a67 feat: add NZBHydra2 Usenet search and ranking
38c7b2a fix: consume guard (a) marker on passing wake
697c774 fix: rerun guard (a) on wake and hold on lookup errors
4733032 feat: add final-recheck resume and queue-guard checkpoints
a10001e feat: add enforce mutations and arr search command recovery
2fe972d fix: add Radarr current-file lookup and poller wiring order
3bfd913 feat: add polling reconciliation and durable history sweep
b75a685 fix: route wrapped-client health events through registry queue
1e9d925 feat: add webhook server, CLI, health, and notifications
f68a872 feat: add engine state machine and dry-run behavior
8e5db24 feat: add expected-language derivation and verdict table
19e7dce feat: add arr file history and queue reads
d9672a9 feat: add arr v3 client contract and metadata reads
707b849 fix: claim items under BEGIN IMMEDIATE
a32d4e4 feat: add SQLite ledger with leases and notify dedup
7cab00f feat: add ffprobe inspection and secondary evidence matrix
7dbd9d6 feat: add canonical config schema and validation
d6fdf51 fix: strict scripted Chinese expected never matches no-script stream
1c84247 feat: add language normalisation and shared evidence contract
996a375 chore: commit Cargo.lock for reproducible builds
183cac9 feat: scaffold sonarri18n crate and CLI skeleton
```

## Gate P10-R — release asset gate

| # | Item | Status | Evidence or user action |
|---|---|---|---|
| P10-R-1 | CI green on tagged commit | MANUAL-GATE-REMAINING | No push is permitted here. Local fmt, clippy (lib/bin), test, and build pass. User: push branch/tag, then confirm CI green. |
| P10-R-2 | `Cargo.toml` version equals intended `X.Y.Z` (`0.1.0`) | DONE-LOCAL | `grep -n '^version' Cargo.toml` → `3:version = "0.1.0"`. `cargo metadata` → `[('sonarri18n', '0.1.0')]`. No version drift. No bump made. |
| P10-R-3 | Version guard, matching tag `v0.1.0`, exits 0 | DONE-LOCAL | `./scripts/check-version.sh --tag v0.1.0` → match message, exit 0. |
| P10-R-4 | Version guard, mismatch tag, exits nonzero | DONE-LOCAL | `./scripts/check-version.sh --tag v0.0.0-mismatch` → mismatch message, exit 1. |
| P10-R-5 | Push public tag `v0.1.0`; guard passes in `release.yml` | MANUAL-GATE-REMAINING | User action: `git tag v0.1.0` and push the tag. Workflow runs guard first (`.github/workflows/release.yml` lines 18–19). |
| P10-R-6 | GHCR image `ghcr.io/chanronson/sonarri18n:0.1.0` exists | MANUAL-GATE-REMAINING | Requires P10-R-5. Local image `sonarri18n:gate-t20` built only; no push occurred. |
| P10-R-7 | Tags `0.1` and `latest` only for stable; prerelease pushes only `X.Y.Z` | DONE-LOCAL (workflow logic) / MANUAL-GATE-REMAINING (registry result) | `release.yml` lines 23–32 branch on `*-*`. Test `release_workflow_pins_guard_tags_and_attestations` passes. User: verify GHCR tags after release. |
| P10-R-8 | GitHub Release exists; prerelease flag iff tag contains `-` | DONE-LOCAL (workflow logic) / MANUAL-GATE-REMAINING (release result) | `release.yml` lines 54–58 set `prerelease` by `contains(github.ref_name, '-')`. User: verify Release page after release. |
| P10-R-9 | Provenance and SBOM attestations verify (`gh attestation verify`, `docker buildx imagetools inspect`) | MANUAL-GATE-REMAINING | Requires a pushed image. Workflow sets `provenance: true` and `sbom: true` (`release.yml` lines 52–53; `ci.yml` lines 32–33, 62–63). Permissions include `attestations: write`. |
| P10-R-10 | Workflow and compose YAML parse | DONE-LOCAL | Python `yaml.safe_load`: `ci.yml`, `release.yml`, `docker-compose.yml` each `YAML OK`. Contract tests also parse both workflows. |
| P10-R-11 | `docker compose config` validates | DONE-LOCAL | Command with dummy keys and `IMAGE_TAG=gate-smoke` exits 0. Image resolves to `ghcr.io/chanronson/sonarri18n:gate-smoke`. |
| P10-R-12 | Local docker build (single-arch) | DONE-LOCAL | `docker buildx build --platform linux/amd64 -t sonarri18n:gate-t20 --load .` exits 0 in 1m32s (build step). Manifest `sha256:93a34bef43e1f7b8186718cb4c38086ad8981bf68927926c1c0b203b60cfad50`. Container `version` → `0.1.0`, exit 0. `ffprobe -version` → `ffprobe version 9.1`, exit 0. `id` → `uid=10001(sonarri18n)`. |
| P10-R-13 | Both-arch build and ffprobe smoke | DONE-LOCAL (prior task evidence, not redone) | Task 16 report (`.superpowers/sdd/2026-12-22-sonarri18n/task-16-report.md`): amd64 build 3m13s, arm64 QEMU build 42m23s, ffprobe 9.1 and `Pass` check on both arches. The 42-minute arm64 build was not repeated here. |

## Gate P11-R — live Sonarr/Radarr/Hydra checklist

All items in this table need a real stack with *arr recycle bin enabled.
No live stack was available for this record.
Local mock tests give supporting evidence only.
Mock evidence does not pass a live gate item.

| # | Item (brief Step 3) | Status | Local supporting evidence (not a live pass) |
|---|---|---|---|
| P11-R-1 | `dry_run`: deliberate wrong-language download logs intents, zero mutating calls | MANUAL-GATE-REMAINING | `engine_dry_run` tests pass locally (9 tests), incl. zero-mutation mock assertions. |
| P11-R-2 | `enforce`: Fail reveals in logs/webhook | MANUAL-GATE-REMAINING | Notify/redaction contract tests pass locally. |
| P11-R-3 | `enforce`: blocklist marks failed | MANUAL-GATE-REMAINING | `remediation_mutations` tests pass locally. |
| P11-R-4 | `enforce`: *arr delete sends file to recycle bin | MANUAL-GATE-REMAINING | No live *arr exists here. README warns: recycle bin is required (lines 244–247). |
| P11-R-5 | `enforce`: *arr search issues | MANUAL-GATE-REMAINING | `arr_search` persistence/resume tests pass locally. |
| P11-R-6 | Hydra Usenet `/api` search finds and pushes one candidate through `/getnzb/...` | MANUAL-GATE-REMAINING | `hydra_search` and `hydra_fallback` tests pass locally. Code uses `/api` only (`src/hydra.rs` line 325). |
| P11-R-7 | Replacement is probed; `DonePass` results | MANUAL-GATE-REMAINING | `remediation_resume` tests pass locally, incl. `file_replaced_during_final_recheck_resets_and_reprobes`. |
| P11-R-8 | Unknown never searches or deletes | MANUAL-GATE-REMAINING | Unknown zero-mutation tests pass locally (T9/T19). |
| P11-R-9 | Duplicate webhook does not repeat a round | MANUAL-GATE-REMAINING | `duplicate_webhook_mid_remediation_is_noop` passes locally. |
| P11-R-10 | `401`/`404`/`5xx` do not falsely mark `DoneGone` | MANUAL-GATE-REMAINING | `auth_401_is_not_404_and_never_done_gone` passes locally. |
| P11-R-11 | Secrets, tokens, `downloadUrl` absent from logs/actions/notify | MANUAL-GATE-REMAINING | `redaction` and `notify_contract` tests pass locally. Live captures still need user inspection. |
| P11-R-12 | Health degrades and reports recovery per §14 | MANUAL-GATE-REMAINING | `health_notify` tests pass locally (6 tests). |
| P11-R-13 | Queue guard backoff works | MANUAL-GATE-REMAINING | Queue-guard checkpoint tests pass locally (`remediation_matrix`, 2 tests). |

User action for P11-R: run the live wrong-language drill on real
Sonarr, Radarr, and Hydra. Record pass/fail with timestamps per item.
Attach or reference the drill log location when user completes the drill.

## Safety sign-off (brief Step 4)

| Check | Status | Evidence |
|---|---|---|
| README warns recycle bin is required | DONE-LOCAL | `README.md` lines 244–247: enable recycle bin before `enforce`; without one, deletion is permanent. |
| README states `enforce` is opt-in | DONE-LOCAL | `README.md` line 237: `"enforce" requires explicit opt-in in config.toml`. Test `readme_documents_ac9_operations` passes. |
| No raw secrets in captured logs, action rows, notify payloads, HTTP access logs, or panic output | MANUAL-GATE-REMAINING (live captures) / DONE-LOCAL (mock tests) | `redaction` (5 tests) and `notify_contract` (3 tests) pass locally. No live captures exist yet. |

Blocking-issue rule: if any live check fails, record the blocking issue.
Until P11-R passes live, do not recommend enabling `enforce`.
Until P11-R passes live, do not recommend Hydra fallback.

## Exact commands and outputs (local runs, this record)

Environment: Docker 29.9.1, Docker Compose v2.39.2, cargo 1.97.1, rustc 1.97.1, Python 3.13.5.

```text
$ ./scripts/check-version.sh --tag v0.1.0
check-version: tag 'v0.1.0' matches Cargo version '0.1.0'
match_exit=0

$ ./scripts/check-version.sh --tag v0.0.0-mismatch
check-version: tag 'v0.0.0-mismatch' (version '0.0.0-mismatch') does not match Cargo version '0.1.0'
mismatch_exit=1

$ grep -n '^version' Cargo.toml
3:version = "0.1.0"

$ python3 -c 'yaml.safe_load on ci.yml, release.yml, docker-compose.yml'
.github/workflows/ci.yml: YAML OK
.github/workflows/release.yml: YAML OK
docker-compose.yml: YAML OK

$ SONARR_API_KEY=x RADARR_API_KEY=x NZBHYDRA_API_KEY= IMAGE_TAG=gate-smoke docker compose config
compose_config_exit=0
image: ghcr.io/chanronson/sonarri18n:gate-smoke   (ports 8080:8080, ro config+media, healthcheck CMD sonarri18n healthcheck)

$ cargo fmt --check
fmt_exit=0   (no output)

$ cargo clippy -- -D warnings
Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.19s
clippy_lib_exit=0

$ cargo clippy --all-targets -- -D warnings
error: the following explicit lifetimes could be elided: 'a
  --> tests/workflows_contract.rs:59:21
59 | fn build_push_steps<'a>(steps: &'a [Value]) -> Vec<&'a Value> {
clippy_all_exit=101

$ cargo test
cargo_test_exit=0    (28 test binaries ok, 127 tests passed, 0 failed)

$ grep -rn "internalapi" src/ tests/
src/hydra.rs:5://! the sole endpoint value; there is no `/internalapi` or Torznab code path.
tests/hydra_search.rs:185:    // The only endpoint value is UsenetOnly (/api); no internalapi/torznab surface exists.
tests/hydra_search.rs:589:    assert!(!url.contains("internalapi"));
# Interpretation: 3 mentions, 0 call sites. Only endpoint construction is {base}/api (src/hydra.rs:325).

$ docker buildx build --platform linux/amd64 -t sonarri18n:gate-t20 --load .
Finished `release` profile [optimized] target(s) in 1m 32s
exporting manifest sha256:93a34bef43e1f7b8186718cb4c38086ad8981bf68927926c1c0b203b60cfad50
docker_build_exit=0

$ docker run --rm sonarri18n:gate-t20 version
0.1.0            (exit 0)
$ docker run --rm --entrypoint ffprobe sonarri18n:gate-t20 -version
ffprobe version 9.1 Copyright (c) 2007-2026 the FFmpeg developers   (exit 0)
$ docker run --rm --entrypoint id sonarri18n:gate-t20
uid=10001(sonarri18n) gid=10001(sonarri18n) groups=10001(sonarri18n)   (exit 0)
```

Honest notes on the outputs above:

- CI runs `cargo clippy -- -D warnings` without `--all-targets` (`ci.yml` line 19).
- That CI-form clippy command passes locally (exit 0).
- The stricter `--all-targets` form fails on a pre-existing warning.
- The warning is `needless_lifetimes` at `tests/workflows_contract.rs:59`.
- That file is untouched by this task.
- The same warning is already recorded as a Task 19 deferred minor in the ledger.
- `cargo audit` is not installed locally (`cargo-audit` absent on PATH).
- CI owns the audit step (`ci.yml` line 22, `rustsec/audit-check@v2.0.0`, Task 18 ruling).
- No local audit result is claimed in this record.
- `actionlint` and `yamllint` are not installed locally.
- YAML validity rests on Python `yaml.safe_load` and the Rust contract tests.
- No GitHub remote state was queried for this record.

## Known deferred minors

The full list lives in `.superpowers/sdd/2026-12-22-sonarri18n/progress.md`.
That ledger records one or more minor rows per task, Tasks 2–19.
Examples that touch release evidence directly:

- Task 19 minor: pre-existing clippy `needless_lifetimes` at `tests/workflows_contract.rs:59` breaks `--all-targets` (confirmed above, exit 101).
- Task 18 minor: publish job lacks `needs: ci`; audit assertion is substring-only.
- Task 17 minor: `docs_contract` lacks exit-code/`vX.Y.Z` assertions; one README port sentence is unclear.
- Task 16 minor: `docker_assets` doc comment says "skeleton"; test lacks `${VAR:?}` and ffprobe-only-copy assertions.

No deferred minor blocks the local gate items above.
The live gate items remain blocked only on user actions (tag push, GHCR/Release verification, live drill).

## Remaining user actions (summary)

1. Push branch; confirm CI green on the intended release commit.
2. Push tag `v0.1.0`; confirm version guard passes in `release.yml`.
3. Verify GHCR tags `0.1.0`, `0.1`, and `latest` exist for this stable tag.
4. Verify the GitHub Release exists and is not marked prerelease.
5. Verify provenance and SBOM attestations (`gh attestation verify`, `docker buildx imagetools inspect`).
6. Run the live P11-R wrong-language drill on real Sonarr/Radarr/Hydra with recycle bin enabled.
7. Record P11-R pass/fail with timestamps; inspect live logs for raw secrets.
8. Only after P11-R passes live: recommend `enforce` and Hydra fallback.
