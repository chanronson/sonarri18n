use sonarri18n::config::{
    effective_port, load_check_config, load_config_with_env, map_media_path,
    validate_instance_name, CheckConfig, DerivationStrategy, EngineMode, ForceImportConfig,
    GuiConfig, InstanceKind,
};
use sonarri18n::evidence::CheckMode;
use sonarri18n::lang::ChineseFamily;
use std::collections::{BTreeMap, HashMap};

const DEFAULT_EXTENSIONS: &[&str] = &[
    "mkv", "mka", "mp4", "m4v", "mov", "avi", "webm", "ts", "m2ts", "m4a", "mp3", "flac", "aac",
    "opus", "ogg", "wav",
];

fn minimal_toml() -> String {
    r#"
[[instances]]
kind = "sonarr"
name = "sonarr-main"
base_url = "http://sonarr:8989"
api_key_env = "SONARR_API_KEY"
"#
    .to_string()
}

/// Writes `body` to a fresh config file and returns the temp dir (kept alive)
/// plus an env map pointing `SONARRI18N_CONFIG` at it.
fn env_with_config(
    body: &str,
    extra: &[(&str, &str)],
) -> (tempfile::TempDir, HashMap<String, String>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, body).unwrap();
    let mut env = HashMap::new();
    env.insert(
        "SONARRI18N_CONFIG".to_string(),
        path.to_string_lossy().into_owned(),
    );
    for (k, v) in extra {
        env.insert((*k).to_string(), (*v).to_string());
    }
    (dir, env)
}

fn env_with_minimal(extra: &[(&str, &str)]) -> (tempfile::TempDir, HashMap<String, String>) {
    env_with_config(&minimal_toml(), extra)
}

fn path_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn loads_defaults_and_enforces_contract() {
    let (_dir, env) = env_with_minimal(&[("SONARR_API_KEY", "s3cr3t")]);
    let cfg = load_config_with_env(&env).unwrap();

    assert_eq!(cfg.server.host, "0.0.0.0");
    assert_eq!(cfg.server.port, 8080);
    assert_eq!(cfg.server.webhook_token, "");
    assert_eq!(cfg.engine.mode, EngineMode::DryRun);
    assert_eq!(cfg.engine.check_mode, CheckMode::Any);
    assert_eq!(cfg.engine.unknown_retries, 3);
    assert_eq!(cfg.engine.probe_retry_delay_secs, 300);
    assert_eq!(cfg.engine.max_attempts, 3);
    assert_eq!(cfg.engine.attempt_cooldown_secs, 1800);
    assert_eq!(cfg.engine.post_failure_search_delay_secs, 60);
    assert_eq!(cfg.engine.search_grab_delay_secs, 300);
    assert_eq!(cfg.engine.command_poll_interval_secs, 2);
    assert_eq!(cfg.engine.command_poll_max_attempts, 30);
    assert_eq!(cfg.engine.lease_secs, 120);

    assert_eq!(
        cfg.language.derivation_strategy,
        DerivationStrategy::ProfileOrConfig
    );
    assert_eq!(cfg.language.default_languages, vec!["en"]);
    assert!(!cfg.language.use_original_language_fallback);
    assert!(!cfg.language.accept_forced_subtitles);
    assert!(cfg.language.accept_hearing_impaired);
    assert!(!cfg.language.require_default_stream_match);
    assert_eq!(cfg.language.chinese_family, ChineseFamily::Macrolanguage);

    assert!(cfg.probe.enabled);
    assert_eq!(cfg.probe.timeout_secs, 15);
    assert_eq!(cfg.probe.concurrency, 2);
    let extensions: Vec<&str> = cfg.probe.extensions.iter().map(String::as_str).collect();
    assert_eq!(extensions, DEFAULT_EXTENSIONS);
    assert!(cfg.probe.allow_mediainfo_fallback);
    assert!(cfg.probe.allow_filename_fallback);

    assert!(cfg.remediation.mark_failed);
    assert!(cfg.remediation.delete_wrong_file);
    assert!(cfg.remediation.arr_search);
    assert!(cfg.remediation.hydra_fallback);
    assert!(cfg.polling.enabled);
    assert_eq!(cfg.polling.interval_secs, 300);
    assert_eq!(cfg.polling.initial_lookback_hours, 24);
    assert_eq!(cfg.notify.url, "");
    assert_eq!(cfg.notify.timeout_secs, 10);
    assert!(cfg.path_map.is_empty());
    assert!(cfg.hydra.is_none());
    assert!(cfg.overrides.sonarr_ids.is_empty());
    assert!(cfg.overrides.instance.is_empty());

    assert_eq!(cfg.instances.len(), 1);
    assert_eq!(cfg.instances[0].kind, InstanceKind::Sonarr);
    assert_eq!(cfg.instances[0].name, "sonarr-main");
    assert_eq!(cfg.instances[0].url_base, "");
    assert_eq!(cfg.instances[0].default_languages, None);
    assert_eq!(cfg.instances[0].check_mode, None);
    assert!(cfg.instance_by_name("sonarr-main").is_some());
    assert!(cfg.instance_by_name("missing").is_none());
    assert!(!cfg.evidence_options().accept_forced_subtitles);
    assert!(cfg.evidence_options().accept_hearing_impaired);
    assert!(!cfg.evidence_options().require_default_stream_match);
    assert_eq!(
        cfg.evidence_options().chinese_family,
        ChineseFamily::Macrolanguage
    );
    assert_eq!(cfg.secret_values(&env).unwrap(), vec!["s3cr3t"]);

    assert_eq!(
        serde_json::to_string(&InstanceKind::Sonarr).unwrap(),
        "\"sonarr\""
    );
    assert_eq!(
        serde_json::to_string(&InstanceKind::Radarr).unwrap(),
        "\"radarr\""
    );
    assert_eq!(
        serde_json::to_string(&EngineMode::DryRun).unwrap(),
        "\"dry_run\""
    );
    assert_eq!(
        serde_json::to_string(&EngineMode::Enforce).unwrap(),
        "\"enforce\""
    );

    validate_instance_name("sonarr-main").unwrap();
    validate_instance_name("a").unwrap();
    assert!(validate_instance_name("").is_err());
    assert!(validate_instance_name("Upper").is_err());
    assert!(validate_instance_name("a.b").is_err());
    assert!(validate_instance_name(&"a".repeat(65)).is_err());
    let reserved = validate_instance_name("test").unwrap_err();
    assert!(
        reserved.to_string().contains("reserved instance name"),
        "unexpected error: {reserved}"
    );

    // Empty instance list is valid (GUI-only deployments).
    let (_d, e) = env_with_config("instances = []\n", &[("SONARR_API_KEY", "x")]);
    let cfg = load_config_with_env(&e).unwrap();
    assert!(cfg.instances.is_empty());

    // Duplicate names fail.
    let dup = r#"
[[instances]]
kind = "sonarr"
name = "dup"
base_url = "http://a:8989"
api_key_env = "A_KEY"

[[instances]]
kind = "radarr"
name = "dup"
base_url = "http://b:7878"
api_key_env = "B_KEY"
"#;
    let (_d, e) = env_with_config(dup, &[("A_KEY", "a"), ("B_KEY", "b")]);
    assert!(load_config_with_env(&e).is_err());

    // Uppercase name fails regex.
    let upper = r#"
[[instances]]
kind = "sonarr"
name = "Sonarr-Main"
base_url = "http://a:8989"
api_key_env = "SONARR_API_KEY"
"#;
    let (_d, e) = env_with_config(upper, &[("SONARR_API_KEY", "a")]);
    assert!(load_config_with_env(&e).is_err());

    // Reserved name fails config validation too.
    let reserved = r#"
[[instances]]
kind = "sonarr"
name = "test"
base_url = "http://a:8989"
api_key_env = "SONARR_API_KEY"
"#;
    let (_d, e) = env_with_config(reserved, &[("SONARR_API_KEY", "a")]);
    let err = load_config_with_env(&e).unwrap_err();
    assert!(
        err.to_string().contains("reserved instance name"),
        "unexpected error: {err}"
    );

    // Explicit empty default_languages stays empty; instance absent is None,
    // explicit [] is Some([]).
    let defaults = format!(
        "{}\n[language]\ndefault_languages = []\n\n[[instances]]\nkind = \"radarr\"\nname = \"radarr-main\"\nbase_url = \"http://radarr:7878\"\napi_key_env = \"RADARR_API_KEY\"\ndefault_languages = []\ncheck_mode = \"audio\"\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(
        &defaults,
        &[("SONARR_API_KEY", "a"), ("RADARR_API_KEY", "b")],
    );
    let cfg = load_config_with_env(&e).unwrap();
    assert!(cfg.language.default_languages.is_empty());
    assert_eq!(cfg.instances[0].default_languages, None);
    assert_eq!(cfg.instances[1].default_languages, Some(vec![]));
    assert_eq!(cfg.instances[1].check_mode, Some(CheckMode::Audio));

    // lease bounds.
    for secs in [9, 3601] {
        let body = format!("{}\n[engine]\nlease_secs = {}\n", minimal_toml(), secs);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "lease_secs={}", secs);
    }
    for secs in [10, 3600] {
        let body = format!("{}\n[engine]\nlease_secs = {}\n", minimal_toml(), secs);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert_eq!(load_config_with_env(&e).unwrap().engine.lease_secs, secs);
    }

    // Unknown key and dry_run boolean in [engine] fail via deny_unknown_fields.
    for extra in ["dry_run = true", "unknown_key = 1"] {
        let body = format!("{}\n[engine]\n{}\n", minimal_toml(), extra);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "engine {}", extra);
    }

    // Override language [] fails; codes normalise; kind-specific sections and
    // check_mode values validate; unknown instance section name fails.
    let overrides = format!(
        r#"{}
[overrides]
sonarr_ids = {{ "12345" = ["eng", "zh-Hans"] }}
radarr_ids = {{ "67890" = ["Japanese"] }}
sonarr_titles = {{ "Example Series" = ["chi"] }}
radarr_titles = {{ "Example Movie" = ["ENG"] }}
check_mode_ids = {{ "12345" = "audio" }}
check_mode_titles = {{ "Example Series" = "all" }}

[overrides.instance."sonarr-main"]
sonarr_ids = {{ "12345" = ["ger"] }}
check_mode_ids = {{ "12345" = "subtitles" }}
check_mode_titles = {{ "Example Series" = "any" }}
"#,
        minimal_toml()
    );
    let (_d, e) = env_with_config(&overrides, &[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&e).unwrap();
    assert_eq!(cfg.overrides.sonarr_ids["12345"], vec!["en", "zh-hans"]);
    assert_eq!(cfg.overrides.radarr_ids["67890"], vec!["ja"]);
    assert_eq!(cfg.overrides.sonarr_titles["Example Series"], vec!["zh"]);
    assert_eq!(cfg.overrides.radarr_titles["Example Movie"], vec!["en"]);
    assert_eq!(cfg.overrides.check_mode_ids["12345"], CheckMode::Audio);
    assert_eq!(
        cfg.overrides.check_mode_titles["Example Series"],
        CheckMode::All
    );
    let scope = &cfg.overrides.instance["sonarr-main"];
    assert_eq!(scope.sonarr_ids["12345"], vec!["de"]);
    assert_eq!(scope.check_mode_ids["12345"], CheckMode::Subtitles);
    assert_eq!(scope.check_mode_titles["Example Series"], CheckMode::Any);

    for bad_override in [
        "[overrides]\nsonarr_ids = { \"1\" = [] }",
        "[overrides]\nsonarr_titles = { \"Example\" = [] }",
        "[overrides.instance.\"sonarr-main\"]\nsonarr_ids = { \"1\" = [] }",
        "[overrides.instance.\"ghost\"]\nsonarr_ids = { \"1\" = [\"en\"] }",
        "[overrides]\ncheck_mode_ids = { \"1\" = \"bogus\" }",
        "[overrides]\ncheck_mode_titles = { \"Example\" = \"bogus\" }",
        "[overrides.instance.\"sonarr-main\"]\ncheck_mode_ids = { \"1\" = \"bogus\" }",
        "[overrides]\nsonarr_ids = { \"not-a-digit\" = [\"en\"] }",
    ] {
        let body = format!("{}\n{}\n", minimal_toml(), bad_override);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(
            load_config_with_env(&e).is_err(),
            "override: {}",
            bad_override
        );
    }

    // effective_port parses valid 1..=65535 and falls back otherwise.
    assert_eq!(effective_port(&HashMap::new(), 8080), 8080);
    let mut e = HashMap::new();
    e.insert("SONARRI18N_PORT".to_string(), "9090".to_string());
    assert_eq!(effective_port(&e, 8080), 9090);
    for bad in ["0", "65536", "abc", "-1", ""] {
        e.insert("SONARRI18N_PORT".to_string(), bad.to_string());
        assert_eq!(effective_port(&e, 8080), 8080, "port={}", bad);
    }
    e.insert("SONARRI18N_PORT".to_string(), "65535".to_string());
    assert_eq!(effective_port(&e, 8080), 65535);

    // The shipped example config is canonical and loads with synthetic secrets.
    let mut example_env = HashMap::new();
    example_env.insert(
        "SONARRI18N_CONFIG".to_string(),
        concat!(env!("CARGO_MANIFEST_DIR"), "/config.toml.example").to_string(),
    );
    example_env.insert("SONARR_API_KEY".to_string(), "example-sonarr".to_string());
    example_env.insert("RADARR_API_KEY".to_string(), "example-radarr".to_string());
    example_env.insert(
        "SONARRI18N_GUI_USERNAME".to_string(),
        "example-gui-user".to_string(),
    );
    example_env.insert(
        "SONARRI18N_GUI_PASSWORD".to_string(),
        "example-gui-password".to_string(),
    );
    let example = load_config_with_env(&example_env).unwrap();
    assert_eq!(example.instances.len(), 2);
    assert_eq!(
        example.instances[0].api_v3_base(),
        "http://sonarr:8989/api/v3"
    );
    assert_eq!(
        example.instances[1].api_v3_base(),
        "http://radarr:7878/api/v3"
    );
    assert_eq!(example.overrides.sonarr_ids["12345"], vec!["zh-hans"]);
}

#[test]
fn instance_api_key_resolves_env_and_missing() {
    let (_d, env) = env_with_minimal(&[("SONARR_API_KEY", "s3cr3t")]);
    let cfg = load_config_with_env(&env).unwrap();
    assert_eq!(
        cfg.instance_api_key("sonarr-main", &env).unwrap(),
        Some("s3cr3t".to_string())
    );
    assert_eq!(cfg.instance_api_key("missing", &env).unwrap(), None);
    assert_eq!(
        cfg.instance_api_key("missing", &HashMap::new()).unwrap(),
        None
    );

    let (_d, missing_env) = env_with_minimal(&[]);
    let cfg = load_config_with_env(&missing_env).unwrap_err();
    assert!(matches!(
        cfg,
        sonarri18n::config::ConfigError::Validation(_)
    ));

    let mut parsed: sonarri18n::config::Config = toml::from_str(&minimal_toml()).unwrap();
    parsed.instances[0].api_key_env = "ABSENT_KEY".to_string();
    assert!(parsed.instance_api_key("sonarr-main", &env).is_err());
}

#[test]
fn hydra_presence_and_categories_validate() {
    // Absent [hydra] with missing NZBHYDRA_API_KEY is Ok.
    let (_d, e) = env_with_minimal(&[("SONARR_API_KEY", "a")]);
    assert!(load_config_with_env(&e).unwrap().hydra.is_none());

    // Present [hydra] with absent categories uses defaults.
    let hydra = format!(
        "{}\n[hydra]\nbase_url = \"http://nzbhydra2:5076\"\napi_key_env = \"NZBHYDRA_API_KEY\"\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(
        &hydra,
        &[("SONARR_API_KEY", "a"), ("NZBHYDRA_API_KEY", "hydra")],
    );
    let cfg = load_config_with_env(&e).unwrap();
    let h = cfg.hydra.as_ref().unwrap();
    assert_eq!(h.tv_categories, vec![5030, 5040]);
    assert_eq!(h.movie_categories, vec![2000]);
    assert_eq!(cfg.secret_values(&e).unwrap(), vec!["a", "hydra"]);

    // Explicit categories validate.
    let explicit = format!(
        "{}\n[hydra]\nbase_url = \"http://nzbhydra2:5076\"\napi_key_env = \"NZBHYDRA_API_KEY\"\ntv_categories = [5030]\nmovie_categories = [2000, 2001]\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(
        &explicit,
        &[("SONARR_API_KEY", "a"), ("NZBHYDRA_API_KEY", "h")],
    );
    let h = load_config_with_env(&e).unwrap().hydra.unwrap();
    assert_eq!(h.tv_categories, vec![5030]);
    assert_eq!(h.movie_categories, vec![2000, 2001]);

    // Empty categories fail; missing api key env fails; negative category fails;
    // bad base_url fails.
    for (body, env) in [
        (
            format!("{}\n[hydra]\nbase_url = \"http://h:5076\"\napi_key_env = \"NZBHYDRA_API_KEY\"\ntv_categories = []\n", minimal_toml()),
            vec![("SONARR_API_KEY", "a"), ("NZBHYDRA_API_KEY", "h")],
        ),
        (
            format!("{}\n[hydra]\nbase_url = \"http://h:5076\"\napi_key_env = \"NZBHYDRA_API_KEY\"\nmovie_categories = []\n", minimal_toml()),
            vec![("SONARR_API_KEY", "a"), ("NZBHYDRA_API_KEY", "h")],
        ),
        (
            hydra.clone(),
            vec![("SONARR_API_KEY", "a")],
        ),
        (
            format!("{}\n[hydra]\nbase_url = \"http://h:5076\"\napi_key_env = \"NZBHYDRA_API_KEY\"\ntv_categories = [-1]\n", minimal_toml()),
            vec![("SONARR_API_KEY", "a"), ("NZBHYDRA_API_KEY", "h")],
        ),
        (
            format!("{}\n[hydra]\nbase_url = \"ftp://h:5076\"\napi_key_env = \"NZBHYDRA_API_KEY\"\n", minimal_toml()),
            vec![("SONARR_API_KEY", "a"), ("NZBHYDRA_API_KEY", "h")],
        ),
    ] {
        let (_d, e) = env_with_config(&body, &env);
        assert!(load_config_with_env(&e).is_err(), "hydra body: {}", body);
    }
}

#[test]
fn path_map_uses_segment_boundaries_and_longest_prefix() {
    let simple = path_map(&[("/tv", "/media/tv")]);
    assert_eq!(
        map_media_path(&simple, "/tv/Show/a.mkv"),
        Some("/media/tv/Show/a.mkv".into())
    );
    assert_eq!(map_media_path(&simple, "/tv2/Show/a.mkv"), None);
    assert_eq!(map_media_path(&simple, "/tv"), Some("/media/tv".into()));
    assert_eq!(
        map_media_path(&simple, "//tv//Show///a.mkv"),
        Some("/media/tv/Show/a.mkv".into())
    );

    let nested = path_map(&[("/tv", "/media/tv"), ("/tv/archive", "/media/archive")]);
    assert_eq!(
        map_media_path(&nested, "/tv/archive/Show/a.mkv"),
        Some("/media/archive/Show/a.mkv".into())
    );
    assert_eq!(
        map_media_path(&nested, "/tv/Show/a.mkv"),
        Some("/media/tv/Show/a.mkv".into())
    );

    let root = path_map(&[("/", "/media")]);
    assert_eq!(
        map_media_path(&root, "/tv/Show/a.mkv"),
        Some("/media/tv/Show/a.mkv".into())
    );
}

#[test]
fn check_loader_needs_no_instances_or_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let mut env = HashMap::new();
    env.insert(
        "SONARRI18N_CONFIG".to_string(),
        dir.path()
            .join("missing.toml")
            .to_string_lossy()
            .into_owned(),
    );
    let check: CheckConfig = load_check_config(&env).unwrap();
    assert_eq!(check.probe.timeout_secs, 15);
    assert_eq!(check.probe.concurrency, 2);
    assert_eq!(check.language.default_languages, vec!["en"]);
    assert_eq!(check.check_mode, CheckMode::Any);

    let (_d, e) = env_with_config("[probe]\ntimeout_secs = 0\n", &[]);
    assert!(load_check_config(&e).is_err());
    let (_d, e) = env_with_config("[probe]\ntimeout_secs = \"oops\"\n", &[]);
    assert!(load_check_config(&e).is_err());
    let (_d, e) = env_with_config("[probe]\nunknown_key = 1\n", &[]);
    assert!(load_check_config(&e).is_err());
    let (_d, e) = env_with_config("[engine]\ncheck_mode = \"bogus\"\n", &[]);
    assert!(load_check_config(&e).is_err());
    let (_d, e) = env_with_config("[language]\ndefault_languages = [\"und\"]\n", &[]);
    assert!(load_check_config(&e).is_err());

    // Full config with unused sections and no secret env still loads for check.
    let full = format!(
        "{}\n[engine]\nmode = \"enforce\"\ncheck_mode = \"all\"\n[language]\ndefault_languages = [\"eng\"]\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(&full, &[]);
    let check = load_check_config(&e).unwrap();
    assert_eq!(check.check_mode, CheckMode::All);
    assert_eq!(check.language.default_languages, vec!["en"]);
}

#[test]
fn config_validation_rejects_invalid_urls_paths_codes_and_extensions() {
    let base = r#"
[[instances]]
kind = "sonarr"
name = "sonarr-main"
base_url = "http://sonarr:8989/"
url_base = "/sonarr/"
api_key_env = "SONARR_API_KEY"
"#;
    let (_d, e) = env_with_config(base, &[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&e).unwrap();
    assert_eq!(
        cfg.instances[0].api_v3_base(),
        "http://sonarr:8989/sonarr/api/v3"
    );

    for bad_base in [
        "sonarr:8989",
        "/sonarr",
        "ftp://sonarr:8989",
        "http:///path",
        "relative",
    ] {
        let body = minimal_toml().replace("http://sonarr:8989", bad_base);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "base_url={}", bad_base);
    }

    let bad_url_base = minimal_toml().replace("api_key_env", "url_base = \"sonarr\"\napi_key_env");
    let (_d, e) = env_with_config(&bad_url_base, &[("SONARR_API_KEY", "a")]);
    assert!(load_config_with_env(&e).is_err());

    // Language codes normalise via §8.6; und/mul/unknown reject.
    for code in ["und", "mul", "xx", "Unknown Language"] {
        let body = format!(
            "{}\n[language]\ndefault_languages = [\"{}\"]\n",
            minimal_toml(),
            code
        );
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "code={}", code);
    }
    let body = format!(
        "{}\n[language]\ndefault_languages = [\"English\", \"ger\", \"zh-Hans\"]\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&e).unwrap();
    assert_eq!(cfg.language.default_languages, vec!["en", "de", "zh-hans"]);

    for body in [
        format!("{}\n[language]\ndefault_languages = []\n", minimal_toml()),
        format!("{}\n[[instances]]\nkind = \"radarr\"\nname = \"r\"\nbase_url = \"http://r:7878\"\napi_key_env = \"R_KEY\"\ndefault_languages = []\n", minimal_toml()),
    ] {
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a"), ("R_KEY", "r")]);
        assert!(load_config_with_env(&e).is_ok());
    }

    // Extensions: mkv ok; .mkv/MKV/no.ext/empty reject; empty list rejects.
    let ok = format!(
        "{}\n[probe]\nextensions = [\"mkv\", \"m2ts\"]\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(&ok, &[("SONARR_API_KEY", "a")]);
    assert_eq!(
        load_config_with_env(&e).unwrap().probe.extensions,
        vec!["mkv", "m2ts"]
    );
    for ext in [".mkv", "MKV", "no.ext", ""] {
        let body = format!("{}\n[probe]\nextensions = [\"{}\"]\n", minimal_toml(), ext);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "extension={}", ext);
    }
    let (_d, e) = env_with_config(
        &format!("{}\n[probe]\nextensions = []\n", minimal_toml()),
        &[("SONARR_API_KEY", "a")],
    );
    assert!(load_check_config(&e).is_err());

    // notify.url empty or absolute http(s).
    for url in ["\"\"", "\"https://hooks.example/notify\""] {
        let body = format!("{}\n[notify]\nurl = {}\n", minimal_toml(), url);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_ok(), "notify.url={}", url);
    }
    for url in ["\"ftp://host\"", "\"relative\""] {
        let body = format!("{}\n[notify]\nurl = {}\n", minimal_toml(), url);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "notify.url={}", url);
    }

    // path_map keys and values must be absolute POSIX paths.
    for line in ["\"/tv\" = \"media/tv\"", "\"tv\" = \"/media/tv\""] {
        let body = format!("{}\n[path_map]\n{}\n", minimal_toml(), line);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "path_map={}", line);
    }
    let body = format!("{}\n[path_map]\n\"/tv\" = \"/media/tv\"\n", minimal_toml());
    let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&e).unwrap();
    assert_eq!(cfg.path_map, path_map(&[("/tv", "/media/tv")]));
}

#[test]
fn gui_defaults_disabled() {
    let default_gui = GuiConfig::default();
    assert!(!default_gui.enabled);
    assert_eq!(default_gui.username_env, "SONARRI18N_GUI_USERNAME");
    assert_eq!(default_gui.password_env, "SONARRI18N_GUI_PASSWORD");
    assert_eq!(default_gui.session_ttl_secs, 86400);

    // Absent [gui] yields the same defaults and disabled credentials.
    let (_d, env) = env_with_minimal(&[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&env).unwrap();
    assert!(!cfg.gui.enabled);
    assert_eq!(cfg.gui.username_env, "SONARRI18N_GUI_USERNAME");
    assert_eq!(cfg.gui.password_env, "SONARRI18N_GUI_PASSWORD");
    assert_eq!(cfg.gui.session_ttl_secs, 86400);
    assert_eq!(cfg.gui_credentials(&env).unwrap(), None);
    assert_eq!(cfg.secret_values(&env).unwrap(), vec!["a"]);
}

#[test]
fn gui_enabled_requires_env_credentials() {
    let body = format!("{}\n[gui]\nenabled = true\n", minimal_toml());

    // Both values present and non-empty passes validation and resolves.
    let (_d, env) = env_with_config(
        &body,
        &[
            ("SONARR_API_KEY", "a"),
            ("SONARRI18N_GUI_USERNAME", "operator"),
            ("SONARRI18N_GUI_PASSWORD", "gui-secret"),
        ],
    );
    let cfg = load_config_with_env(&env).unwrap();
    assert!(cfg.gui.enabled);
    assert_eq!(
        cfg.gui_credentials(&env).unwrap(),
        Some(("operator".to_string(), "gui-secret".to_string()))
    );

    // Missing or empty username or password fails validation.
    for extra in [
        vec![
            ("SONARR_API_KEY", "a"),
            ("SONARRI18N_GUI_PASSWORD", "gui-secret"),
        ],
        vec![
            ("SONARR_API_KEY", "a"),
            ("SONARRI18N_GUI_USERNAME", ""),
            ("SONARRI18N_GUI_PASSWORD", "gui-secret"),
        ],
        vec![
            ("SONARR_API_KEY", "a"),
            ("SONARRI18N_GUI_USERNAME", "operator"),
        ],
        vec![
            ("SONARR_API_KEY", "a"),
            ("SONARRI18N_GUI_USERNAME", "operator"),
            ("SONARRI18N_GUI_PASSWORD", ""),
        ],
    ] {
        let (_d, env) = env_with_config(&body, &extra);
        assert!(
            load_config_with_env(&env).is_err(),
            "GUI credentials must be required: {:?}",
            extra
        );
    }
}

#[test]
fn gui_session_ttl_zero_rejected() {
    for enabled in ["true", "false"] {
        let body = format!(
            "{}\n[gui]\nenabled = {}\nsession_ttl_secs = 0\n",
            minimal_toml(),
            enabled
        );
        let (_d, env) = env_with_config(
            &body,
            &[
                ("SONARR_API_KEY", "a"),
                ("SONARRI18N_GUI_USERNAME", "operator"),
                ("SONARRI18N_GUI_PASSWORD", "gui-secret"),
            ],
        );
        assert!(
            load_config_with_env(&env).is_err(),
            "session_ttl_secs=0 must fail when enabled={}",
            enabled
        );
    }
}

#[test]
fn gui_password_in_secret_values() {
    let body = format!("{}\n[gui]\nenabled = true\n", minimal_toml());
    let (_d, env) = env_with_config(
        &body,
        &[
            ("SONARR_API_KEY", "arr-secret"),
            ("SONARRI18N_GUI_USERNAME", "gui-operator-name"),
            ("SONARRI18N_GUI_PASSWORD", "gui-password-secret"),
        ],
    );
    let cfg = load_config_with_env(&env).unwrap();
    let secrets = cfg.secret_values(&env).unwrap();
    assert!(secrets.contains(&"gui-password-secret".to_string()));
    assert!(!secrets.contains(&"gui-operator-name".to_string()));

    // Disabled GUI credentials never add the password to secret_values.
    let (_d, disabled_env) = env_with_config(
        &minimal_toml(),
        &[
            ("SONARR_API_KEY", "arr-secret"),
            ("SONARRI18N_GUI_USERNAME", "gui-operator-name"),
            ("SONARRI18N_GUI_PASSWORD", "gui-password-secret"),
        ],
    );
    let disabled = load_config_with_env(&disabled_env).unwrap();
    let secrets = disabled.secret_values(&disabled_env).unwrap();
    assert!(!secrets.contains(&"gui-password-secret".to_string()));
    assert_eq!(secrets, vec!["arr-secret"]);
}

#[test]
fn gui_unknown_key_rejected() {
    let body = format!(
        "{}\n[gui]\nenabled = false\nunknown_key = 1\n",
        minimal_toml()
    );
    let (_d, env) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
    assert!(load_config_with_env(&env).is_err());
}

#[test]
fn force_import_defaults_enabled() {
    assert!(ForceImportConfig::default().enabled);

    let (_d, env) = env_with_minimal(&[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&env).unwrap();
    assert!(cfg.force_import.enabled);

    let body = format!("{}\n[force_import]\nenabled = false\n", minimal_toml());
    let (_d, env) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&env).unwrap();
    assert!(!cfg.force_import.enabled);
}

#[test]
fn force_import_unknown_key_rejected() {
    let body = format!(
        "{}\n[force_import]\nenabled = true\nunknown_key = 1\n",
        minimal_toml()
    );
    let (_d, env) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
    assert!(load_config_with_env(&env).is_err());
}

#[test]
fn config_validation_enforces_numeric_bounds() {
    for secs in [9, 3601] {
        let body = format!("{}\n[engine]\nlease_secs = {}\n", minimal_toml(), secs);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err());
    }

    for port in [0, 65536] {
        let body = format!("{}\n[server]\nport = {}\n", minimal_toml(), port);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "port={}", port);
    }
    for port in [1, 65535] {
        let body = format!("{}\n[server]\nport = {}\n", minimal_toml(), port);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert_eq!(load_config_with_env(&e).unwrap().server.port, port);
    }
    let (_d, e) = env_with_minimal(&[("SONARR_API_KEY", "a"), ("SONARRI18N_PORT", "9000")]);
    assert_eq!(load_config_with_env(&e).unwrap().server.port, 9000);

    for (section, key) in [
        ("probe", "timeout_secs"),
        ("probe", "concurrency"),
        ("polling", "interval_secs"),
        ("notify", "timeout_secs"),
        ("engine", "command_poll_interval_secs"),
        ("engine", "command_poll_max_attempts"),
    ] {
        for val in [0, -1] {
            let body = format!("{}\n[{}]\n{} = {}\n", minimal_toml(), section, key, val);
            let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
            assert!(
                load_config_with_env(&e).is_err(),
                "{}.{}={}",
                section,
                key,
                val
            );
        }
    }

    for key in [
        "unknown_retries",
        "max_attempts",
        "probe_retry_delay_secs",
        "attempt_cooldown_secs",
        "post_failure_search_delay_secs",
        "search_grab_delay_secs",
    ] {
        let body = format!("{}\n[engine]\n{} = -1\n", minimal_toml(), key);
        let (_d, e) = env_with_config(&body, &[("SONARR_API_KEY", "a")]);
        assert!(load_config_with_env(&e).is_err(), "engine.{}=-1", key);
    }
    let zero_delays = format!(
        "{}\n[engine]\nunknown_retries = 0\nmax_attempts = 0\nprobe_retry_delay_secs = 0\nattempt_cooldown_secs = 0\npost_failure_search_delay_secs = 0\nsearch_grab_delay_secs = 0\n",
        minimal_toml()
    );
    let (_d, e) = env_with_config(&zero_delays, &[("SONARR_API_KEY", "a")]);
    let cfg = load_config_with_env(&e).unwrap();
    assert_eq!(cfg.engine.unknown_retries, 0);
    assert_eq!(cfg.engine.max_attempts, 0);
    assert_eq!(cfg.engine.probe_retry_delay_secs, 0);
    assert_eq!(cfg.engine.attempt_cooldown_secs, 0);
    assert_eq!(cfg.engine.post_failure_search_delay_secs, 0);
    assert_eq!(cfg.engine.search_grab_delay_secs, 0);
}
