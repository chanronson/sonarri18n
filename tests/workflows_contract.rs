//! Contract tests for GitHub Actions workflows and the release version guard
//! (§16, AC8). Pins permissions, conditions, image tags, buildx attestation
//! settings, and the local version-guard drill.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_yaml::Value;

fn repo_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
}

fn read_asset(relative: &str) -> String {
    let path = repo_path(relative);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn parse_yaml(relative: &str) -> Value {
    let text = read_asset(relative);
    serde_yaml::from_str(&text).unwrap_or_else(|err| panic!("parse {relative}: {err}"))
}

fn mapping_get<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value
        .as_mapping()
        .and_then(|map| map.get(Value::String(key.to_string())))
}

fn str_get<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    mapping_get(value, key).and_then(Value::as_str)
}

fn jobs(workflow: &Value) -> &serde_yaml::Mapping {
    mapping_get(workflow, "jobs")
        .and_then(Value::as_mapping)
        .expect("workflow has jobs mapping")
}

fn steps(job: &Value) -> &[Value] {
    mapping_get(job, "steps")
        .and_then(Value::as_sequence)
        .expect("job has steps sequence")
}

fn find_uses<'a>(steps: &'a [Value], prefix: &str) -> Vec<&'a Value> {
    steps
        .iter()
        .filter(|step| {
            str_get(step, "uses")
                .map(|uses| uses.starts_with(prefix))
                .unwrap_or(false)
        })
        .collect()
}

fn build_push_steps(steps: &[Value]) -> Vec<&Value> {
    find_uses(steps, "docker/build-push-action@")
}

fn assert_buildx_attestations(step: &Value) {
    let with = mapping_get(step, "with").expect("build-push step has with mapping");
    assert_eq!(
        mapping_get(with, "provenance").and_then(Value::as_bool),
        Some(true),
        "build-push step must set provenance: true"
    );
    assert_eq!(
        mapping_get(with, "sbom").and_then(Value::as_bool),
        Some(true),
        "build-push step must set sbom: true"
    );
}

fn assert_qemu_and_buildx(steps: &[Value], context: &str) {
    assert!(
        !find_uses(steps, "docker/setup-qemu-action@").is_empty(),
        "{context} must use docker/setup-qemu-action"
    );
    assert!(
        !find_uses(steps, "docker/setup-buildx-action@").is_empty(),
        "{context} must use docker/setup-buildx-action"
    );
}

fn walk_uses(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Mapping(map) => {
            for (key, child) in map {
                if key.as_str() == Some("uses") {
                    if let Some(uses) = child.as_str() {
                        out.push(uses.to_string());
                    }
                }
                walk_uses(child, out);
            }
        }
        Value::Sequence(seq) => {
            for child in seq {
                walk_uses(child, out);
            }
        }
        _ => {}
    }
}

#[test]
fn ci_workflow_pins_permissions_and_builds() {
    let ci = parse_yaml(".github/workflows/ci.yml");
    let ci_text = read_asset(".github/workflows/ci.yml");

    // Workflow-level permissions are read-only.
    let perms = mapping_get(&ci, "permissions").expect("ci workflow permissions");
    assert_eq!(
        mapping_get(perms, "contents").and_then(Value::as_str),
        Some("read")
    );
    assert!(mapping_get(perms, "packages").is_none());
    assert!(mapping_get(perms, "attestations").is_none());

    // Triggers: push on any branch and pull_request.
    let on = mapping_get(&ci, "on")
        .or_else(|| mapping_get(&ci, "true"))
        .expect("ci workflow on mapping");
    assert!(mapping_get(on, "push").is_some());
    assert!(mapping_get(on, "pull_request").is_some());

    let jobs = jobs(&ci);
    let ci_job = jobs
        .get(Value::String("ci".to_string()))
        .expect("ci job exists");
    // Job-level permissions: contents read + checks write only. checks:write
    // is required by rustsec/audit-check to publish on push events (step
    // fails 403 without it); never contents/packages write on PR jobs.
    let ci_perms = mapping_get(ci_job, "permissions").expect("ci job permissions");
    assert_eq!(
        mapping_get(ci_perms, "contents").and_then(Value::as_str),
        Some("read")
    );
    assert_eq!(
        mapping_get(ci_perms, "checks").and_then(Value::as_str),
        Some("write")
    );
    assert!(mapping_get(ci_perms, "packages").is_none());
    let ci_steps = steps(ci_job);

    let run_commands: Vec<&str> = ci_steps
        .iter()
        .filter_map(|step| str_get(step, "run"))
        .collect();
    assert!(run_commands.contains(&"cargo fmt --check"));
    assert!(run_commands.contains(&"cargo clippy -- -D warnings"));
    let ffmpeg_idx = run_commands
        .iter()
        .position(|cmd| cmd.contains("apt-get") && cmd.contains("ffmpeg"))
        .expect("ci job must install ffmpeg for the probe integration test");
    let test_idx = run_commands
        .iter()
        .position(|cmd| *cmd == "cargo test")
        .expect("ci job must run cargo test");
    assert!(
        ffmpeg_idx < test_idx,
        "ffmpeg install must run before cargo test"
    );
    assert!(run_commands.contains(&"cargo test"));
    assert!(run_commands.contains(&"cargo build --release"));
    assert!(
        ci_text.contains("audit"),
        "ci workflow must run cargo audit"
    );
    assert!(
        ci_text.contains("uses: rustsec/audit-check@v2.0.0"),
        "ci workflow must pin existing cargo-audit action ref v2.0.0"
    );
    assert!(
        !ci_text.contains("uses: rustsec/audit-check@v2\n"),
        "ci workflow must not pin nonexistent rustsec/audit-check@v2"
    );
    // Documented audit ignores only: rsa (sqlx-mysql optional dep, feature
    // off, not compiled) and libsqlite3-sys (crafted local DB+WAL pair;
    // fix is a sqlx bump). Any change here must update the CI report.
    let audit_steps = find_uses(ci_steps, "rustsec/audit-check@");
    assert_eq!(audit_steps.len(), 1, "ci job has one audit-check step");
    let audit_with = mapping_get(audit_steps[0], "with").expect("audit with");
    assert_eq!(
        str_get(audit_with, "ignore"),
        Some("RUSTSEC-2023-0071,RUSTSEC-2026-0459")
    );

    assert_qemu_and_buildx(ci_steps, "ci job");
    let build_steps = build_push_steps(ci_steps);
    assert_eq!(build_steps.len(), 1, "ci job has one build-push step");
    let build_with = mapping_get(build_steps[0], "with").expect("build with");
    assert_eq!(
        mapping_get(build_with, "push").and_then(Value::as_bool),
        Some(false),
        "PR/non-main CI build must not push"
    );
    let platforms = str_get(build_with, "platforms").expect("platforms");
    assert!(platforms.contains("linux/amd64"));
    assert!(platforms.contains("linux/arm64"));
    assert_buildx_attestations(build_steps[0]);

    // Main-push publish job with exact condition and explicit permissions.
    let publish = jobs
        .get(Value::String("publish".to_string()))
        .expect("publish job exists");
    assert_eq!(
        str_get(publish, "if"),
        Some("github.event_name == 'push' && github.ref == 'refs/heads/main'")
    );
    assert_eq!(
        str_get(publish, "needs"),
        Some("ci"),
        "publish job must need the ci job"
    );
    let publish_perms = mapping_get(publish, "permissions").expect("publish permissions");
    assert_eq!(
        mapping_get(publish_perms, "contents").and_then(Value::as_str),
        Some("read")
    );
    assert_eq!(
        mapping_get(publish_perms, "packages").and_then(Value::as_str),
        Some("write")
    );
    assert_eq!(
        mapping_get(publish_perms, "attestations").and_then(Value::as_str),
        Some("write")
    );

    let publish_steps = steps(publish);
    assert_qemu_and_buildx(publish_steps, "publish job");
    assert!(
        !find_uses(publish_steps, "docker/login-action@").is_empty(),
        "publish job logs in to ghcr.io"
    );
    let publish_build = build_push_steps(publish_steps);
    assert_eq!(
        publish_build.len(),
        1,
        "publish job has one build-push step"
    );
    let publish_with = mapping_get(publish_build[0], "with").expect("publish build with");
    assert_eq!(
        mapping_get(publish_with, "push").and_then(Value::as_bool),
        Some(true)
    );
    let tags = str_get(publish_with, "tags").expect("publish tags");
    assert!(tags.contains("ghcr.io/chanronson/sonarri18n:main"));
    assert!(
        tags.contains("ghcr.io/chanronson/sonarri18n:sha-"),
        "publish job must tag sha-<short>"
    );
    let platforms = str_get(publish_with, "platforms").expect("publish platforms");
    assert!(platforms.contains("linux/amd64"));
    assert!(platforms.contains("linux/arm64"));
    assert_buildx_attestations(publish_build[0]);
}

#[test]
fn release_workflow_pins_guard_tags_and_attestations() {
    let release = parse_yaml(".github/workflows/release.yml");
    let release_text = read_asset(".github/workflows/release.yml");

    // Trigger: tag push v*.*.*.
    let on = mapping_get(&release, "on")
        .or_else(|| mapping_get(&release, "true"))
        .expect("release workflow on mapping");
    let tags_trigger = mapping_get(on, "push")
        .and_then(|push| mapping_get(push, "tags"))
        .and_then(Value::as_sequence)
        .expect("release pushes tags");
    assert!(tags_trigger
        .iter()
        .any(|value| value.as_str() == Some("v*.*.*")));

    // Explicit workflow-level permissions.
    let perms = mapping_get(&release, "permissions").expect("release permissions");
    assert_eq!(
        mapping_get(perms, "contents").and_then(Value::as_str),
        Some("write")
    );
    assert_eq!(
        mapping_get(perms, "packages").and_then(Value::as_str),
        Some("write")
    );
    assert_eq!(
        mapping_get(perms, "attestations").and_then(Value::as_str),
        Some("write")
    );

    let jobs = jobs(&release);
    let release_job = jobs.values().next().expect("release workflow has a job");
    let release_steps = steps(release_job);

    let guard_index = release_steps
        .iter()
        .position(|step| {
            str_get(step, "run")
                .map(|run| run.contains("./scripts/check-version.sh"))
                .unwrap_or(false)
        })
        .expect("release workflow runs scripts/check-version.sh");
    let build_index = release_steps
        .iter()
        .position(|step| {
            str_get(step, "uses")
                .map(|uses| uses.starts_with("docker/build-push-action@"))
                .unwrap_or(false)
        })
        .expect("release workflow builds image");
    assert!(
        guard_index < build_index,
        "version guard must run before image build"
    );
    let guard_run = str_get(&release_steps[guard_index], "run").expect("guard run");
    assert!(
        guard_run.contains("--tag") && guard_run.contains("GITHUB_REF_NAME"),
        "guard must receive the pushed tag"
    );

    assert_qemu_and_buildx(release_steps, "release job");
    let build_steps = build_push_steps(release_steps);
    assert_eq!(build_steps.len(), 1, "release job has one build-push step");
    let build_with = mapping_get(build_steps[0], "with").expect("release build with");
    assert_eq!(
        mapping_get(build_with, "push").and_then(Value::as_bool),
        Some(true)
    );
    let platforms = str_get(build_with, "platforms").expect("platforms");
    assert!(platforms.contains("linux/amd64"));
    assert!(platforms.contains("linux/arm64"));
    assert_buildx_attestations(build_steps[0]);

    // Tag rules: full X.Y.Z always, X.Y and latest only on stable non-prerelease.
    assert!(release_text.contains("ghcr.io/chanronson/sonarri18n:${version}"));
    assert!(release_text.contains("ghcr.io/chanronson/sonarri18n:${minor}"));
    assert!(release_text.contains("ghcr.io/chanronson/sonarri18n:latest"));
    assert!(
        release_text.contains("!= *-*"),
        "release tags must branch on prerelease marker"
    );

    // GitHub Release with generated notes and prerelease iff tag contains '-'.
    let gh_release = find_uses(release_steps, "softprops/action-gh-release@");
    assert_eq!(gh_release.len(), 1, "one GitHub Release step");
    let gh_with = mapping_get(gh_release[0], "with").expect("release step with");
    assert_eq!(
        mapping_get(gh_with, "generate_release_notes").and_then(Value::as_bool),
        Some(true)
    );
    let prerelease = str_get(gh_with, "prerelease").expect("prerelease expression");
    assert!(
        prerelease.contains("contains(") && prerelease.contains("'-'"),
        "prerelease must be true iff tag contains '-'"
    );
}

#[test]
fn workflows_pin_actions_by_version() {
    for workflow in [".github/workflows/ci.yml", ".github/workflows/release.yml"] {
        let parsed = parse_yaml(workflow);
        let mut uses = Vec::new();
        walk_uses(&parsed, &mut uses);
        assert!(!uses.is_empty(), "{workflow} has action uses");
        for action in uses {
            let reference = action
                .rsplit_once('@')
                .map(|(_, r)| r)
                .unwrap_or_else(|| panic!("{workflow}: action {action} lacks ref"));
            assert!(
                reference.starts_with('v') || reference == "stable",
                "{workflow}: action {action} must pin a tag/major version"
            );
        }
    }
}

#[test]
fn version_guard_script_is_executable_and_drills() {
    let script = repo_path("scripts/check-version.sh");
    let mode = fs::metadata(&script)
        .unwrap_or_else(|err| panic!("stat {}: {err}", script.display()))
        .permissions()
        .mode();
    assert!(
        mode & 0o111 != 0,
        "scripts/check-version.sh must be executable"
    );

    let mismatch = Command::new(&script)
        .arg("--tag")
        .arg("v0.0.0-mismatch")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run check-version.sh mismatch");
    assert!(
        !mismatch.status.success(),
        "mismatched tag must exit nonzero; stdout={} stderr={}",
        String::from_utf8_lossy(&mismatch.stdout),
        String::from_utf8_lossy(&mismatch.stderr)
    );

    let matching_tag = format!("v{}", env!("CARGO_PKG_VERSION"));
    let matched = Command::new(&script)
        .arg("--tag")
        .arg(&matching_tag)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run check-version.sh match");
    assert!(
        matched.status.success(),
        "matching tag {matching_tag} must exit zero; stdout={} stderr={}",
        String::from_utf8_lossy(&matched.stdout),
        String::from_utf8_lossy(&matched.stderr)
    );
}
