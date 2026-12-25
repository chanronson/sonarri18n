//! Runtime instance manager, dynamic redaction, health unregister, and
//! test-connection coverage (GUI-managed instances design §4).

mod common;

use sonarri18n::arr::ArrErrorKind;
use sonarri18n::config::{InstanceConfig, InstanceKind};
use sonarri18n::health::{HealthRegistry, InstanceHealthState};
use sonarri18n::instances::{InstanceManager, TestConnectionResult};
use sonarri18n::redact::{redact, RedactSet};
use std::sync::Arc;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_KEY: &str = "instance-super-secret-999";

fn instance(name: &str, base_url: &str) -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: name.to_string(),
        base_url: base_url.to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

#[test]
fn health_unregister_removes_tracker_and_events() {
    let registry = HealthRegistry::new(&[
        instance("instance-a", "http://127.0.0.1:9"),
        instance("instance-b", "http://127.0.0.1:9"),
    ]);
    let tracker_a = registry.register("instance-a");
    registry.register("instance-b");

    for _ in 0..3 {
        registry.record_failure("instance-a", "timeout".into(), 1_000);
        registry.record_failure("instance-b", "timeout".into(), 1_000);
    }
    assert_eq!(tracker_a.snapshot().state, InstanceHealthState::Unhealthy);

    registry.unregister("instance-a");
    assert!(registry.tracker("instance-a").is_none());
    assert!(registry.snapshot("instance-a").is_none());
    assert!(registry.tracker("instance-b").is_some());

    let events = registry.drain_health_events();
    assert_eq!(
        events.len(),
        1,
        "events for removed instance must be dropped"
    );
    assert_eq!(events[0].instance, "instance-b");
    assert!(registry.drain_health_events().is_empty());

    // Unknown instance unregister is a no-op.
    registry.unregister("missing-instance");
    assert!(registry.tracker("instance-b").is_some());
}

#[test]
fn discard_events_for_removes_only_target_instance_events() {
    let registry = HealthRegistry::new(&[
        instance("instance-a", "http://127.0.0.1:9"),
        instance("instance-b", "http://127.0.0.1:9"),
    ]);
    for _ in 0..3 {
        registry.record_failure("instance-a", "timeout".into(), 1_000);
        registry.record_failure("instance-b", "timeout".into(), 1_000);
    }
    registry.discard_events_for("instance-a");
    let events = registry.drain_health_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].instance, "instance-b");
    assert!(registry.drain_health_events().is_empty());
}

#[tokio::test]
async fn manager_upsert_adds_secret_and_wrapped_client() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(ResponseTemplate::new(500).set_body_string(format!("boom {API_KEY}")))
        .mount(&server)
        .await;

    let health = Arc::new(HealthRegistry::new(&[]));
    let redactor = Arc::new(RedactSet::empty());
    let manager = InstanceManager::new(health.clone(), redactor.clone());
    let config = instance("sonarr-main", &server.uri());

    let entry = manager.upsert_config(config.clone(), API_KEY.to_string());
    assert_eq!(entry.config, config);
    assert_eq!(entry.api_key, API_KEY);
    assert!(redactor.secrets().iter().any(|secret| secret == API_KEY));
    assert!(redact(&format!("leak {API_KEY}"), &redactor).contains("REDACTED"));

    let tracker = health.tracker("sonarr-main").expect("tracker registered");
    assert_eq!(tracker.snapshot().consecutive_failures, 0);
    assert_eq!(manager.get("sonarr-main").unwrap().config, config);
    assert_eq!(manager.configs(), vec![config.clone()]);
    assert!(manager.clients_snapshot().contains_key("sonarr-main"));

    // The stored client is wrapped by HealthyArrClient: a failed call advances
    // the registry tracker.
    let client = manager.client("sonarr-main").expect("client stored");
    let err = client.status().await.unwrap_err();
    assert_eq!(err.kind(), ArrErrorKind::Http5xx);
    assert!(
        !err.message.contains(API_KEY),
        "leaked key: {}",
        err.message
    );
    assert!(
        err.message.contains("REDACTED"),
        "missing redaction: {}",
        err.message
    );
    assert_eq!(tracker.snapshot().consecutive_failures, 1);
    assert_eq!(
        tracker.snapshot().state,
        InstanceHealthState::UnhealthyDegraded
    );

    // Upserting the same name replaces the entry but reuses the existing
    // tracker.
    let updated = instance("sonarr-main", &server.uri());
    manager.upsert_config(updated.clone(), "second-secret-888".to_string());
    assert_eq!(manager.configs(), vec![updated]);
    assert_eq!(manager.configs().len(), 1);
    assert!(Arc::ptr_eq(
        &tracker,
        &health.tracker("sonarr-main").expect("tracker kept")
    ));
}

#[test]
fn manager_remove_cleans_tracker() {
    let health = Arc::new(HealthRegistry::new(&[]));
    let redactor = Arc::new(RedactSet::empty());
    let manager = InstanceManager::new(health.clone(), redactor);
    let config = instance("sonarr-main", "http://127.0.0.1:9");

    manager.upsert_config(config.clone(), API_KEY.to_string());
    let tracker = health.tracker("sonarr-main").expect("tracker registered");
    for _ in 0..3 {
        tracker.record_failure("timeout".into(), 100);
    }

    let removed = manager.remove("sonarr-main").expect("entry removed");
    assert_eq!(removed.config, config);
    assert!(manager.get("sonarr-main").is_none());
    assert!(manager.client("sonarr-main").is_none());
    assert!(manager.configs().is_empty());
    assert!(manager.clients_snapshot().is_empty());
    assert!(health.tracker("sonarr-main").is_none());
    assert!(health.drain_health_events().is_empty());
    assert!(manager.remove("sonarr-main").is_none());
}

#[tokio::test]
async fn manager_debug_and_test_connection_redact_key() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "current": "4.0.0"
        })))
        .mount(&server)
        .await;
    let one_off_key = "one-off-test-key-777";
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_string(format!("failed with {API_KEY} and {one_off_key}")),
        )
        .mount(&server)
        .await;

    let health = Arc::new(HealthRegistry::new(&[]));
    let redactor = Arc::new(RedactSet::empty());
    let manager = InstanceManager::new(health.clone(), redactor.clone());
    let config = instance("debug-instance", "http://127.0.0.1:9");
    let entry = manager.upsert_config(config, API_KEY.to_string());

    let entry_debug = format!("{entry:?}");
    assert!(
        !entry_debug.contains(API_KEY),
        "entry Debug leaked: {entry_debug}"
    );
    assert!(
        entry_debug.contains("REDACTED"),
        "entry Debug: {entry_debug}"
    );
    let manager_debug = format!("{manager:?}");
    assert!(
        !manager_debug.contains(API_KEY),
        "manager Debug leaked: {manager_debug}"
    );
    assert!(
        manager_debug.contains("REDACTED"),
        "manager Debug: {manager_debug}"
    );

    let test_config = instance("temp-instance", &server.uri());
    let result = manager
        .test_connection(&test_config, one_off_key.to_string())
        .await;
    assert!(!result.ok);
    assert!(result.version.is_none());
    assert!(result.app_name.is_none());
    let error = result.error.expect("error present");
    assert!(!error.contains(API_KEY), "error leaked stored key: {error}");
    assert!(
        !error.contains(one_off_key),
        "error leaked test key: {error}"
    );
    assert!(
        error.contains("REDACTED"),
        "error missing redaction: {error}"
    );

    // Test connection never stores the one-off key or mutates the manager.
    assert!(!redactor
        .secrets()
        .iter()
        .any(|secret| secret == one_off_key));
    assert!(manager.get("temp-instance").is_none());
    assert!(health.tracker("temp-instance").is_none());
}

#[tokio::test]
async fn test_connection_success_and_failure() {
    let server = MockServer::start().await;
    let key = "connection-success-key";
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "current": "4.0.0"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "appName": "Sonarr",
            "version": "4.0.0.1234"
        })))
        .mount(&server)
        .await;

    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health.clone(), Arc::new(RedactSet::empty()));
    let config = instance("success-instance", &server.uri());

    let result = manager.test_connection(&config, key.to_string()).await;
    assert_eq!(
        result,
        TestConnectionResult {
            ok: true,
            version: Some("4.0.0.1234".to_string()),
            app_name: Some("Sonarr".to_string()),
            error: None,
        }
    );
    assert!(manager.configs().is_empty());
    assert!(health.tracker("success-instance").is_none());

    // API version succeeds, status returns 500 echoing the key.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "current": "4.0.0"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .respond_with(ResponseTemplate::new(500).set_body_string(format!("status failed {key}")))
        .mount(&server)
        .await;

    let failed = manager.test_connection(&config, key.to_string()).await;
    assert!(!failed.ok);
    assert!(failed.version.is_none());
    assert!(failed.app_name.is_none());
    let error = failed.error.expect("error present");
    assert!(!error.contains(key), "failed error leaked key: {error}");
    assert!(
        error.contains("REDACTED"),
        "failed error missing redaction: {error}"
    );
}

#[tokio::test]
async fn test_connection_success_redacts_one_off_and_stored_keys() {
    let server = MockServer::start().await;
    let one_off_key = "one-off-echo-key-888";
    let stored_key = "stored-echo-key-999";
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", one_off_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "current": format!("4.0.0-{one_off_key}")
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", one_off_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "appName": format!("Sonarr {one_off_key}"),
            "version": format!("4.0.0.{one_off_key}")
        })))
        .mount(&server)
        .await;

    let health = Arc::new(HealthRegistry::new(&[]));
    let redactor = Arc::new(RedactSet::empty());
    let manager = InstanceManager::new(health, redactor.clone());
    let config = instance("temp-instance", &server.uri());

    let result = manager
        .test_connection(&config, one_off_key.to_string())
        .await;
    assert!(result.ok);
    let version = result.version.expect("version present");
    let app_name = result.app_name.expect("app name present");
    assert!(!version.contains(one_off_key), "version leaked: {version}");
    assert!(
        !app_name.contains(one_off_key),
        "app name leaked: {app_name}"
    );
    assert!(
        version.contains("REDACTED"),
        "version not redacted: {version}"
    );
    assert!(
        app_name.contains("REDACTED"),
        "app name not redacted: {app_name}"
    );
    assert!(!redactor
        .secrets()
        .iter()
        .any(|secret| secret == one_off_key));
    assert!(manager.get("temp-instance").is_none());

    // The stored-key path uses the shared redaction set.
    server.reset().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", stored_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "current": "4.0.0"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .and(header("X-Api-Key", stored_key))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "appName": format!("Sonarr {stored_key}"),
            "version": format!("4.0.0.{stored_key}")
        })))
        .mount(&server)
        .await;
    let stored_config = instance("stored-instance", &server.uri());
    manager.upsert_config(stored_config.clone(), stored_key.to_string());
    assert!(redactor.secrets().iter().any(|secret| secret == stored_key));

    let stored_result = manager
        .test_connection(&stored_config, stored_key.to_string())
        .await;
    assert!(stored_result.ok);
    let stored_version = stored_result.version.expect("version present");
    let stored_app_name = stored_result.app_name.expect("app name present");
    assert!(
        !stored_version.contains(stored_key),
        "stored version leaked: {stored_version}"
    );
    assert!(
        !stored_app_name.contains(stored_key),
        "stored app name leaked: {stored_app_name}"
    );
    assert!(
        stored_version.contains("REDACTED"),
        "stored version not redacted: {stored_version}"
    );
    assert!(
        stored_app_name.contains("REDACTED"),
        "stored app name not redacted: {stored_app_name}"
    );
}

#[tokio::test]
async fn test_connection_reports_auth_proxy_redirect_and_html_clearly() {
    let key = "proxy-secret-key-123";
    let health = Arc::new(HealthRegistry::new(&[]));
    let manager = InstanceManager::new(health, Arc::new(RedactSet::empty()));

    // Auth proxy redirect to login is not followed.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "https://auth.example/login")
                .set_body_string(format!("<html>redirect {key}</html>")),
        )
        .mount(&server)
        .await;
    let config = instance("redirect-instance", &server.uri());
    let result = manager.test_connection(&config, key.to_string()).await;
    assert!(!result.ok);
    let error = result.error.expect("error present");
    assert!(error.contains("HTTP 302"), "{error}");
    assert!(error.contains("redirect"), "{error}");
    assert!(error.contains("https://auth.example/login"), "{error}");
    assert!(error.contains("redirects are not followed"), "{error}");
    assert!(!error.contains(key), "redirect error leaked key: {error}");

    // Proxy login page returned as 200 text/html gives clear guidance.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "current": "4.0.0"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            format!("<html><body>Authelia login for {key}</body></html>"),
            "text/html; charset=utf-8",
        ))
        .mount(&server)
        .await;
    let config = instance("html-instance", &server.uri());
    let result = manager.test_connection(&config, key.to_string()).await;
    assert!(!result.ok);
    let error = result.error.expect("error present");
    assert!(error.contains("text/html"), "{error}");
    assert!(error.contains("non-JSON HTML response"), "{error}");
    assert!(error.contains("configure proxy bypass"), "{error}");
    assert!(!error.contains(key), "HTML error leaked key: {error}");
    assert!(
        error.contains("REDACTED"),
        "HTML error missing redaction: {error}"
    );
}
