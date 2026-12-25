//! T6: embedded single-page GUI asset content contracts.

use std::fs;
use std::path::Path;

fn asset(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/gui/assets")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

#[test]
fn index_has_login_form_and_tabs() {
    let html = asset("index.html");
    let required_ids = [
        "login-form",
        "login-username",
        "login-password",
        "logout-btn",
        "poll-now-btn",
        "override-form",
        "mode-select",
        "delete-confirm-input",
        "delete-confirm-btn",
    ];
    for id in required_ids {
        let needle = format!("id=\"{id}\"");
        assert!(html.contains(&needle), "index.html must contain {needle}");
    }
    for label in ["Overview", "Instances", "Items", "Overrides", "Actions"] {
        assert!(
            html.contains(label),
            "index.html must contain tab label {label:?}"
        );
    }
}

#[test]
fn index_has_instances_view_and_form() {
    let html = asset("index.html");
    let required_ids = [
        "instances-view",
        "instance-form",
        "instance-name",
        "instance-kind",
        "instance-base-url",
        "instance-url-base",
        "instance-api-key",
        "instance-default-languages",
        "instance-check-mode",
        "instance-test-btn",
        "instance-save-btn",
        "instance-delete-confirm-btn",
    ];
    for id in required_ids {
        let needle = format!("id=\"{id}\"");
        assert!(html.contains(&needle), "index.html must contain {needle}");
    }
    assert!(
        html.contains("type=\"password\""),
        "instance API key input must be a password input"
    );
    assert!(
        html.contains("data-tab=\"instances\""),
        "index.html must contain the Instances tab button"
    );
    assert!(
        html.contains("data-panel=\"instances\""),
        "index.html must contain the Instances tab panel"
    );
}

#[test]
fn js_requests_instance_routes() {
    let js = asset("gui.js");
    for route in ["/api/instances", "/test"] {
        assert!(
            js.contains(route),
            "gui.js must reference instance API route {route:?}"
        );
    }
}

#[test]
fn js_uses_text_content_replace_children_and_no_innerhtml() {
    let js = asset("gui.js");
    assert!(js.contains("textContent"), "gui.js must use textContent");
    assert!(
        js.contains("replaceChildren"),
        "gui.js must use replaceChildren"
    );
    assert!(
        !js.contains("innerHTML"),
        "gui.js must not contain the string innerHTML"
    );
}

#[test]
fn js_requests_all_api_routes() {
    let js = asset("gui.js");
    let routes = [
        "/api/auth/login",
        "/api/auth/session",
        "/api/auth/logout",
        "/api/overview",
        "/api/items",
        "/api/actions",
        "/api/overrides",
        "/api/overrides/mode",
        "/recheck",
        "/force-remediate",
        "/delete-file",
        "/api/poll/now",
    ];
    for route in routes {
        assert!(
            js.contains(route),
            "gui.js must reference API route {route:?}"
        );
    }
}

#[test]
fn index_uses_embedded_logo_as_brand_and_favicon() {
    let html = asset("index.html");
    assert!(
        html.contains("rel=\"icon\" type=\"image/webp\" href=\"/assets/logo.webp\""),
        "index.html must use the logo as favicon"
    );
    assert!(
        html.contains("class=\"logo logo-login\" src=\"/assets/logo.webp\""),
        "login view must show the app logo"
    );
    assert!(
        html.contains("class=\"logo logo-topbar\" src=\"/assets/logo.webp\""),
        "topbar must show the app logo"
    );
    let css = asset("gui.css");
    assert!(
        css.contains(".logo-login"),
        "gui.css must style the login logo"
    );
    assert!(
        css.contains(".logo-topbar"),
        "gui.css must style the topbar logo"
    );
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/gui/assets/logo.webp");
    let bytes = fs::read(&path).expect("read logo.webp");
    assert!(bytes.starts_with(b"RIFF"), "logo.webp must be a WebP image");
    assert!(
        &bytes[8..12] == b"WEBP",
        "logo.webp must have WEBP signature"
    );
}

#[test]
fn css_has_no_external_urls() {
    for (name, text) in [
        ("gui.css", asset("gui.css")),
        ("index.html", asset("index.html")),
    ] {
        let lower = text.to_ascii_lowercase();
        assert!(
            !lower.contains("http://"),
            "{name} must not contain external http:// URLs"
        );
        assert!(
            !lower.contains("https://"),
            "{name} must not contain external https:// URLs"
        );
        assert!(!lower.contains("cdn"), "{name} must not reference a CDN");
    }
}

#[test]
#[allow(non_snake_case)]
fn delete_dialog_requires_DELETE() {
    let html = asset("index.html");
    let js = asset("gui.js");
    assert!(
        html.contains("id=\"delete-confirm-input\""),
        "index.html must contain delete-confirm-input"
    );
    assert!(
        html.contains("id=\"delete-confirm-btn\""),
        "index.html must contain delete-confirm-btn"
    );
    assert!(
        js.contains("DELETE"),
        "gui.js must require the typed DELETE confirmation"
    );
}

#[test]
fn detail_race_guard_and_delete_dialog_use_rendered_item() {
    let js = asset("gui.js");
    for needle in [
        "detailRequestId",
        "requestId !== state.detailRequestId || state.selectedItemKey !== itemKey",
        "item.item_key !== itemKey",
        "state.detailItem = item",
        "openDeleteDialog(detail.item_key, detail.title || detail.item_key)",
        "state.pendingDeleteKey = itemKey",
    ] {
        assert!(
            js.contains(needle),
            "gui.js must contain detail race guard or detail-item usage: {needle:?}"
        );
    }
    assert!(
        !js.contains("selectedItemTitle"),
        "delete dialog must not use a stale list title"
    );
}

#[test]
fn action_response_refresh_only_when_item_still_selected() {
    let js = asset("gui.js");
    assert!(
        js.contains("async function refreshDetailIfSelected(itemKey)"),
        "gui.js must guard action-response detail refresh"
    );
    assert!(
        js.contains("if (state.selectedItemKey === itemKey) {"),
        "action refresh must check the current selection"
    );
    assert_eq!(
        js.matches("await refreshDetailIfSelected(key);").count(),
        3,
        "recheck, force, and delete action responses must use the guarded refresh"
    );
    assert!(
        !js.contains("await loadDetail(key, true);"),
        "action responses must not bypass the selection guard"
    );
}
