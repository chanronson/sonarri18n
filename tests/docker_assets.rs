//! Contract test for the Docker, Compose, config, and env example assets (§8.3,
//! §11, §15). The Dockerfile currently ships only a skeleton; this test pins the
//! final multi-arch runtime contract before the assets are implemented.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use sonarri18n::config::load_config_with_env;

fn asset(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(name);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn pinned_digest_line(text: &str, image_prefix: &str) -> Option<String> {
    text.lines()
        .find(|line| {
            line.contains(image_prefix)
                && line
                    .split_once("@sha256:")
                    .map(|(_, digest)| {
                        let hex = digest.trim();
                        hex.len() >= 64 && hex[..64].chars().all(|c| c.is_ascii_hexdigit())
                    })
                    .unwrap_or(false)
        })
        .map(|line| line.to_string())
}

#[test]
fn docker_assets_match_runtime_contract() {
    let dockerfile = asset("Dockerfile");

    // Multi-stage build with pinned Rust builder and --locked Cargo.lock build.
    assert!(
        dockerfile.contains("AS build"),
        "Dockerfile needs a build stage"
    );
    assert!(
        pinned_digest_line(&dockerfile, "FROM rust:").is_some(),
        "Dockerfile must pin the Rust builder image by sha256 digest"
    );
    assert!(
        dockerfile.contains("COPY Cargo.lock"),
        "Dockerfile must copy Cargo.lock"
    );
    assert!(
        dockerfile.contains("cargo build --release --locked"),
        "Dockerfile must build with --locked"
    );
    // Concurrent multi-arch builds must not share cargo caches: shared
    // registry unpack races on .cargo-ok (CI buildx failure).
    assert_eq!(
        dockerfile
            .lines()
            .filter(|line| line.contains("--mount=type=cache") && line.contains("sharing=private"))
            .count(),
        2,
        "both cargo cache mounts must use sharing=private"
    );

    // Pinned static-ffmpeg source with a real sha256 digest (§8.3).
    assert!(
        pinned_digest_line(&dockerfile, "FROM mwader/static-ffmpeg:").is_some(),
        "Dockerfile must pin the mwader/static-ffmpeg source by sha256 digest"
    );

    // Pinned runtime, non-root uid 10001, owned /data, entrypoint, healthcheck.
    let runtime_line = pinned_digest_line(&dockerfile, "FROM debian:trixie-slim")
        .expect("runtime must pin debian:trixie-slim@sha256");
    let runtime_body = dockerfile
        .split(&runtime_line)
        .nth(1)
        .expect("runtime body follows runtime FROM");
    assert!(
        runtime_body.contains("chown 10001:10001 /data"),
        "/data must be owned by uid 10001"
    );
    assert!(
        runtime_body.contains("USER 10001"),
        "runtime must run as uid 10001"
    );
    assert!(
        runtime_body.contains("ENTRYPOINT [\"sonarri18n\"]"),
        "runtime ENTRYPOINT must be sonarri18n"
    );
    assert!(
        runtime_body.lines().any(|line| {
            line.starts_with("HEALTHCHECK")
                && (line.contains("\"sonarri18n\", \"healthcheck\"")
                    || line.contains("\"sonarri18n healthcheck\""))
        }),
        "HEALTHCHECK must invoke sonarri18n healthcheck"
    );

    // §8.3 ffprobe availability: pinned static-ffprobe copy OR apt ffmpeg
    // fallback in the runtime stage. Fail ONLY when neither is present.
    let static_copy = dockerfile.lines().any(|line| {
        line.starts_with("COPY --from=ffmpeg") && line.contains("/usr/local/bin/ffprobe")
    });
    let apt_fallback = runtime_body
        .lines()
        .any(|line| line.contains("apt-get install") && line.contains("ffmpeg"));
    assert!(
        static_copy || apt_fallback,
        "runtime needs a pinned static-ffprobe copy or an apt ffmpeg fallback layer"
    );

    // Compose example (§15).
    let compose_raw = asset("docker-compose.yml");
    let compose: serde_yaml::Value =
        serde_yaml::from_str(&compose_raw).expect("parse compose YAML");
    let service = &compose["services"]["sonarri18n"];
    assert_eq!(
        service["image"].as_str(),
        Some("ghcr.io/chanronson/sonarri18n:${IMAGE_TAG:-latest}")
    );
    let ports = service["ports"].as_sequence().expect("compose ports list");
    assert!(
        ports.iter().any(|p| p.as_str() == Some("8080:8080")),
        "compose must bind \"8080:8080\""
    );
    let volumes = service["volumes"]
        .as_sequence()
        .expect("compose volumes list")
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();
    assert!(
        volumes.contains(&"./config.toml:/config/config.toml:ro"),
        "config must be mounted read-only"
    );
    assert!(
        volumes.contains(&"sonarri18n-data:/data"),
        "/data must use a named volume"
    );
    assert!(
        volumes.contains(&"/media:/media:ro"),
        "/media must be mounted read-only"
    );
    let healthcheck = service["healthcheck"]["test"]
        .as_sequence()
        .expect("compose healthcheck test list")
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();
    assert_eq!(healthcheck, vec!["CMD", "sonarri18n", "healthcheck"]);
    let env = service["environment"]
        .as_mapping()
        .expect("compose environment map");
    for key in [
        "SONARR_API_KEY",
        "RADARR_API_KEY",
        "NZBHYDRA_API_KEY",
        "SONARRI18N_GUI_USERNAME",
        "SONARRI18N_GUI_PASSWORD",
    ] {
        assert!(
            env.contains_key(serde_yaml::Value::String(key.to_string())),
            "compose environment must declare {key}"
        );
    }
    for key in ["SONARRI18N_GUI_USERNAME", "SONARRI18N_GUI_PASSWORD"] {
        assert!(
            compose_raw.contains(&format!("{key}: \"${{{key}:?")),
            "compose must pass {key} with ${{VAR:?}} required syntax"
        );
    }
    for key in ["SONARR_API_KEY", "RADARR_API_KEY"] {
        assert_eq!(
            env.get(serde_yaml::Value::String(key.to_string()))
                .and_then(serde_yaml::Value::as_str),
            Some(format!("${{{key}:-}}").as_str()),
            "compose must pass {key} as an optional environment variable"
        );
    }
    assert!(
        !compose_raw.contains("SONARR_API_KEY: \"${SONARR_API_KEY:?"),
        "compose must not require SONARR_API_KEY by default"
    );
    assert!(
        !compose_raw.contains("RADARR_API_KEY: \"${RADARR_API_KEY:?"),
        "compose must not require RADARR_API_KEY by default"
    );
    assert!(
        compose_raw.contains("WARNING")
            && compose_raw.contains("webhook_token")
            && compose_raw.contains("trusted network"),
        "compose must warn about token and trusted network for the published port"
    );

    // Canonical §11 config example with [hydra] commented out.
    let config_raw = asset("config.toml.example");
    let parsed: toml::Value = toml::from_str(&config_raw).expect("parse config example");
    for section in [
        "server",
        "engine",
        "language",
        "probe",
        "remediation",
        "polling",
        "notify",
        "force_import",
        "path_map",
        "overrides",
    ] {
        assert!(parsed.get(section).is_some(), "missing [{section}]");
    }
    assert!(
        parsed.get("instances").is_none(),
        "example config must start in GUI-only mode with no active [[instances]]"
    );
    assert!(
        parsed
            .get("overrides")
            .and_then(|overrides| overrides.get("instance"))
            .is_none(),
        "example config must not reference a missing seed instance override"
    );
    assert!(
        parsed.get("hydra").is_none(),
        "[hydra] must be commented out"
    );
    assert!(
        config_raw.contains("# [hydra]"),
        "[hydra] must appear as a commented optional block"
    );
    assert!(
        config_raw.contains("# api_key_env = \"NZBHYDRA_API_KEY\""),
        "commented hydra block must name NZBHYDRA_API_KEY"
    );
    let mut env = HashMap::new();
    env.insert(
        "SONARRI18N_CONFIG".to_string(),
        format!("{}/config.toml.example", env!("CARGO_MANIFEST_DIR")),
    );
    env.insert("NZBHYDRA_API_KEY".to_string(), String::new());
    env.insert(
        "SONARRI18N_GUI_USERNAME".to_string(),
        "example-gui-user".to_string(),
    );
    env.insert(
        "SONARRI18N_GUI_PASSWORD".to_string(),
        "example-gui-password".to_string(),
    );
    let config = load_config_with_env(&env).expect("base example config boots");
    assert!(config.instances.is_empty());
    assert!(config.overrides.instance.is_empty());
    assert!(config.hydra.is_none());
    assert!(config.gui.enabled);
    assert!(config.force_import.enabled);
    assert!(!config.force_import.enforce);

    // .env.example documents all keys and allows empty NZBHYDRA_API_KEY.
    let env_example = asset(".env.example");
    for line in [
        "SONARR_API_KEY=",
        "RADARR_API_KEY=",
        "NZBHYDRA_API_KEY=",
        "SONARRI18N_GUI_USERNAME=",
        "SONARRI18N_GUI_PASSWORD=",
    ] {
        assert!(
            env_example.lines().any(|l| l.starts_with(line)),
            ".env.example must list {line}"
        );
    }
    assert!(
        env_example
            .lines()
            .any(|l| l.starts_with("NZBHYDRA_API_KEY=") && l == "NZBHYDRA_API_KEY="),
        "NZBHYDRA_API_KEY may stay empty"
    );
}
