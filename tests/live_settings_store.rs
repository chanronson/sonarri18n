use sonarri18n::config::{Config, EngineMode, HydraConfig, RuntimeHydraConfig, RuntimeSettings};
use sonarri18n::live::{load_live_state, LiveState};
use sonarri18n::store::{Store, StoreError};
use std::collections::BTreeMap;

const NOW: i64 = 1_700_000_000_000;

fn default_settings() -> RuntimeSettings {
    let mut settings = RuntimeSettings::from_config(&Config::default(), None);
    settings.validate().expect("default settings validate");
    settings
}

fn valid_hydra() -> RuntimeHydraConfig {
    RuntimeHydraConfig {
        base_url: "http://nzbhydra2:5076".to_string(),
        api_key: "hydra-secret".to_string(),
        tv_categories: vec![5030, 5040],
        movie_categories: vec![2000],
    }
}

#[tokio::test]
async fn runtime_settings_roundtrip_persists_and_loads_from_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();

    let mut cfg = Config::default();
    cfg.server.webhook_token = "old-token".to_string();
    cfg.path_map
        .insert("/tv".to_string(), "/media/tv".to_string());
    cfg.language.default_languages = vec!["eng".to_string(), "ger".to_string()];
    cfg.engine.mode = EngineMode::Enforce;
    cfg.engine.lease_secs = 300;
    cfg.probe.concurrency = 3;
    cfg.remediation.mark_failed = false;
    cfg.polling.interval_secs = 120;
    cfg.notify.url = "https://hooks.example/notify".to_string();
    cfg.force_import.enabled = false;
    cfg.hydra = Some(HydraConfig {
        base_url: "http://nzbhydra2:5076".to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030],
        movie_categories: vec![2000, 2001],
    });

    let mut settings = RuntimeSettings::from_config(&cfg, Some("hydra-secret"));
    settings.validate().unwrap();
    assert_eq!(
        settings.hydra.as_ref().unwrap().api_key,
        "hydra-secret".to_string()
    );
    assert_eq!(settings.language.default_languages, vec!["en", "de"]);

    let json = serde_json::to_string(&settings).unwrap();
    store
        .set_gui_setting("runtime_settings", Some(&json), NOW)
        .await
        .unwrap();

    let loaded = load_live_state(&store).await.unwrap();
    assert_eq!(loaded.mode, None);
    assert_eq!(loaded.settings, Some(settings));
    assert_eq!(
        store
            .get_gui_setting("runtime_settings")
            .await
            .unwrap()
            .as_deref(),
        Some(json.as_str())
    );
}

#[tokio::test]
async fn invalid_stored_runtime_settings_fails_load() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();

    store
        .set_gui_setting("runtime_settings", Some("{not-json"), NOW)
        .await
        .unwrap();
    match load_live_state(&store).await {
        Err(StoreError::Invalid(_)) => {}
        other => panic!("expected Invalid for malformed runtime_settings, got {other:?}"),
    }

    let mut invalid = default_settings();
    invalid.engine.lease_secs = 5;
    let json = serde_json::to_string(&invalid).unwrap();
    store
        .set_gui_setting("runtime_settings", Some(&json), NOW)
        .await
        .unwrap();
    match load_live_state(&store).await {
        Err(StoreError::Invalid(_)) => {}
        other => panic!("expected Invalid for invalid runtime_settings, got {other:?}"),
    }

    // Unknown JSON keys are rejected by deny_unknown_fields and fail load.
    let mut value = serde_json::to_value(default_settings()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("bogus".to_string(), serde_json::json!(true));
    store
        .set_gui_setting("runtime_settings", Some(&value.to_string()), NOW)
        .await
        .unwrap();
    match load_live_state(&store).await {
        Err(StoreError::Invalid(_)) => {}
        other => panic!("expected Invalid for unknown runtime_settings key, got {other:?}"),
    }

    // A valid row loads again.
    let valid = default_settings();
    store
        .set_gui_setting(
            "runtime_settings",
            Some(&serde_json::to_string(&valid).unwrap()),
            NOW,
        )
        .await
        .unwrap();
    assert_eq!(load_live_state(&store).await.unwrap().settings, Some(valid));
}

#[test]
fn runtime_settings_validation_matrix() {
    // Path map keys and values must start with '/'.
    let mut s = default_settings();
    s.path_map.insert("tv".to_string(), "/media/tv".to_string());
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.path_map.insert("/tv".to_string(), "media/tv".to_string());
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.path_map
        .insert("/tv".to_string(), "/media/tv".to_string());
    assert!(s.validate().is_ok());

    // Engine lease bounds and command poll limits.
    for lease_secs in [0, 9, 3601] {
        let mut s = default_settings();
        s.engine.lease_secs = lease_secs;
        assert!(s.validate().is_err(), "lease_secs={lease_secs}");
    }
    for lease_secs in [10, 3600] {
        let mut s = default_settings();
        s.engine.lease_secs = lease_secs;
        assert!(s.validate().is_ok(), "lease_secs={lease_secs}");
    }
    let mut s = default_settings();
    s.engine.command_poll_interval_secs = 0;
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.engine.command_poll_max_attempts = 0;
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.engine.command_poll_interval_secs = 1;
    s.engine.command_poll_max_attempts = 1;
    assert!(s.validate().is_ok());

    // Language default languages normalise; empty list allowed; unknown rejects.
    let mut s = default_settings();
    s.language.default_languages = vec![
        "English".to_string(),
        "ger".to_string(),
        "zh-Hans".to_string(),
        "en".to_string(),
    ];
    s.validate().unwrap();
    assert_eq!(s.language.default_languages, vec!["en", "de", "zh-hans"]);
    let mut s = default_settings();
    s.language.default_languages = Vec::new();
    s.validate().unwrap();
    assert!(s.language.default_languages.is_empty());
    for code in ["und", "mul", "xx", "Unknown Language"] {
        let mut s = default_settings();
        s.language.default_languages = vec![code.to_string()];
        assert!(s.validate().is_err(), "language={code}");
    }

    // Probe timeout/concurrency bounds and extension validation.
    let mut s = default_settings();
    s.probe.timeout_secs = 0;
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.probe.concurrency = 0;
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.probe.extensions = Vec::new();
    assert!(s.validate().is_err());
    for ext in ["", "MKV", "m-kv", "m2 ts"] {
        let mut s = default_settings();
        s.probe.extensions = vec![ext.to_string()];
        assert!(s.validate().is_err(), "extension={ext:?}");
    }
    let mut s = default_settings();
    s.probe.extensions = vec!["m2ts".to_string(), "mkv".to_string()];
    assert!(s.validate().is_ok());

    // Polling interval.
    let mut s = default_settings();
    s.polling.interval_secs = 0;
    assert!(s.validate().is_err());
    let mut s = default_settings();
    s.polling.interval_secs = 1;
    assert!(s.validate().is_ok());

    // Notify URL empty or absolute http(s); timeout >= 1.
    for url in [
        "",
        "http://hooks.example/notify",
        "https://hooks.example/notify",
    ] {
        let mut s = default_settings();
        s.notify.url = url.to_string();
        assert!(s.validate().is_ok(), "notify.url={url}");
    }
    for url in [
        "ftp://hooks.example/notify",
        "not a url",
        "http:///path",
        "/relative",
    ] {
        let mut s = default_settings();
        s.notify.url = url.to_string();
        assert!(s.validate().is_err(), "notify.url={url}");
    }
    let mut s = default_settings();
    s.notify.timeout_secs = 0;
    assert!(s.validate().is_err());

    // Hydra: URL, non-empty key, and non-empty categories.
    let mut s = default_settings();
    s.hydra = Some(valid_hydra());
    assert!(s.validate().is_ok());

    let mut s = default_settings();
    s.hydra = Some(RuntimeHydraConfig {
        base_url: "ftp://nzbhydra2:5076".to_string(),
        ..valid_hydra()
    });
    assert!(s.validate().is_err());

    let mut s = default_settings();
    s.hydra = Some(RuntimeHydraConfig {
        api_key: String::new(),
        ..valid_hydra()
    });
    assert!(s.validate().is_err());

    let mut s = default_settings();
    s.hydra = Some(RuntimeHydraConfig {
        tv_categories: Vec::new(),
        ..valid_hydra()
    });
    assert!(s.validate().is_err());

    let mut s = default_settings();
    s.hydra = Some(RuntimeHydraConfig {
        movie_categories: Vec::new(),
        ..valid_hydra()
    });
    assert!(s.validate().is_err());

    // deny_unknown_fields on both RuntimeSettings and RuntimeHydraConfig.
    let mut value = serde_json::to_value(default_settings()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("unknown_field".to_string(), serde_json::json!(1));
    assert!(serde_json::from_value::<RuntimeSettings>(value).is_err());

    let mut value = serde_json::to_value(default_settings()).unwrap();
    value["hydra"] = serde_json::to_value(valid_hydra()).unwrap();
    value["hydra"]
        .as_object_mut()
        .unwrap()
        .insert("unknown_hydra_field".to_string(), serde_json::json!(1));
    assert!(serde_json::from_value::<RuntimeSettings>(value).is_err());
    let mut hydra_value = serde_json::to_value(valid_hydra()).unwrap();
    hydra_value
        .as_object_mut()
        .unwrap()
        .insert("bogus".to_string(), serde_json::json!(1));
    assert!(serde_json::from_value::<RuntimeHydraConfig>(hydra_value).is_err());

    // Section-level deny_unknown_fields also apply to embedded config structs.
    let mut value = serde_json::to_value(default_settings()).unwrap();
    value["engine"]
        .as_object_mut()
        .unwrap()
        .insert("bogus".to_string(), serde_json::json!(1));
    assert!(serde_json::from_value::<RuntimeSettings>(value).is_err());
}

#[test]
fn effective_config_overlays_sections_and_mode_override() {
    let mut base = Config::default();
    base.server.host = "127.0.0.1".to_string();
    base.server.port = 9999;
    base.server.webhook_token = "base-token".to_string();
    base.gui.enabled = true;
    base.path_map
        .insert("/base".to_string(), "/base/media".to_string());
    base.instances.push(sonarri18n::config::InstanceConfig {
        kind: sonarri18n::config::InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: "http://sonarr:8989".to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    });
    base.overrides
        .sonarr_ids
        .insert("7".to_string(), vec!["fr".to_string()]);
    base.hydra = Some(HydraConfig {
        base_url: "http://base-hydra:5076".to_string(),
        api_key_env: "BASE_HYDRA_KEY".to_string(),
        tv_categories: vec![1],
        movie_categories: vec![2],
    });

    let mut settings = default_settings();
    settings.webhook_token = "new-token".to_string();
    settings.path_map = BTreeMap::from([("/tv".to_string(), "/media/tv".to_string())]);
    settings.language.default_languages = vec!["ja".to_string()];
    settings.engine.mode = EngineMode::DryRun;
    settings.engine.lease_secs = 240;
    settings.probe.concurrency = 5;
    settings.remediation.arr_search = false;
    settings.polling.interval_secs = 60;
    settings.notify.url = "https://hooks.example/new".to_string();
    settings.notify.timeout_secs = 30;
    settings.force_import.enabled = false;
    settings.force_import.enforce = true;
    settings.hydra = Some(valid_hydra());

    let mut live = LiveState {
        mode: None,
        settings: Some(settings.clone()),
        ..Default::default()
    };
    let effective = live.effective_config(&base);

    // Bootstrap and non-editable sections stay from base.
    assert_eq!(effective.server.host, "127.0.0.1");
    assert_eq!(effective.server.port, 9999);
    assert_eq!(effective.gui, base.gui);
    assert_eq!(effective.instances, base.instances);
    assert_eq!(effective.overrides, base.overrides);

    // Editable sections come from stored settings.
    assert_eq!(effective.server.webhook_token, "new-token");
    assert_eq!(effective.path_map, settings.path_map);
    assert_eq!(effective.language, settings.language);
    assert_eq!(effective.engine, settings.engine);
    assert_eq!(effective.probe, settings.probe);
    assert_eq!(effective.remediation, settings.remediation);
    assert_eq!(effective.polling, settings.polling);
    assert_eq!(effective.notify, settings.notify);
    assert_eq!(effective.force_import, settings.force_import);

    let hydra = effective.hydra.as_ref().unwrap();
    assert_eq!(hydra.base_url, "http://nzbhydra2:5076");
    assert_eq!(hydra.api_key_env, "");
    assert_eq!(hydra.tv_categories, vec![5030, 5040]);
    assert_eq!(hydra.movie_categories, vec![2000]);

    // Disabled Hydra in stored settings removes base Hydra.
    live.settings.as_mut().unwrap().hydra = None;
    assert!(live.effective_config(&base).hydra.is_none());

    // Live mode override applies on top of settings engine.mode and config.
    live.mode = Some(EngineMode::Enforce);
    assert_eq!(
        live.effective_config(&base).engine.mode,
        EngineMode::Enforce
    );
    live.settings.as_mut().unwrap().engine.mode = EngineMode::Enforce;
    live.mode = Some(EngineMode::DryRun);
    assert_eq!(live.effective_config(&base).engine.mode, EngineMode::DryRun);

    // With no stored settings, base values apply and mode override still wins.
    let live_no_settings = LiveState {
        mode: Some(EngineMode::Enforce),
        settings: None,
        ..Default::default()
    };
    let effective = live_no_settings.effective_config(&base);
    assert_eq!(effective.server.webhook_token, "base-token");
    assert_eq!(effective.path_map, base.path_map);
    assert_eq!(effective.hydra, base.hydra);
    assert_eq!(effective.engine.mode, EngineMode::Enforce);
    assert_eq!(effective.engine.lease_secs, base.engine.lease_secs);
}

#[tokio::test]
async fn runtime_settings_default_from_config_when_absent() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();
    let loaded = load_live_state(&store).await.unwrap();
    assert_eq!(loaded.settings, None);

    let mut base = Config::default();
    base.server.webhook_token = "base-token".to_string();
    base.path_map
        .insert("/tv".to_string(), "/media/tv".to_string());
    base.language.default_languages = vec!["de".to_string()];
    base.engine.lease_secs = 111;
    base.probe.timeout_secs = 22;
    base.remediation.hydra_fallback = false;
    base.polling.interval_secs = 33;
    base.notify.url = "http://hooks.example/base".to_string();
    base.force_import.enabled = false;
    base.hydra = Some(HydraConfig {
        base_url: "http://nzbhydra2:5076".to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030],
        movie_categories: vec![2000],
    });

    let expected = RuntimeSettings::from_config(&base, None);
    assert_eq!(expected.hydra.as_ref().unwrap().api_key, "");
    assert_eq!(loaded.runtime_settings(&base), expected);
    assert_eq!(loaded.effective_config(&base), base);
}
