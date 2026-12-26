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
        "scan-library-btn",
        "library-scan-status",
        "override-form",
        "mode-select",
        "delete-confirm-input",
        "delete-confirm-btn",
    ];
    for id in required_ids {
        let needle = format!("id=\"{id}\"");
        assert!(html.contains(&needle), "index.html must contain {needle}");
    }
    for label in [
        "Overview",
        "Instances",
        "Items",
        "Overrides",
        "Actions",
        "Settings",
    ] {
        assert!(
            html.contains(label),
            "index.html must contain tab label {label:?}"
        );
    }
}

#[test]
fn index_has_settings_tab_and_fields() {
    let html = asset("index.html");
    for needle in [
        "id=\"tab-settings\"",
        "data-tab=\"settings\"",
        "data-panel=\"settings\"",
        "id=\"settings-form\"",
        ">Settings</button>",
    ] {
        assert!(html.contains(needle), "index.html must contain {needle}");
    }
    let required_ids = [
        "settings-webhook-token",
        "settings-webhook-clear",
        "settings-webhook-paths",
        "settings-path-map",
        "settings-language-default",
        "settings-language-original",
        "settings-language-forced",
        "settings-language-hi",
        "settings-language-default-stream",
        "settings-language-chinese",
        "settings-engine-mode",
        "settings-engine-check-mode",
        "settings-engine-unknown-retries",
        "settings-engine-probe-retry-delay",
        "settings-engine-max-attempts",
        "settings-engine-attempt-cooldown",
        "settings-engine-post-failure-delay",
        "settings-engine-search-grab-delay",
        "settings-engine-command-poll-interval",
        "settings-engine-command-poll-max",
        "settings-engine-lease",
        "settings-probe-enabled",
        "settings-probe-timeout",
        "settings-probe-concurrency",
        "settings-probe-extensions",
        "settings-probe-mediainfo",
        "settings-probe-filename",
        "settings-remediation-mark-failed",
        "settings-remediation-delete",
        "settings-remediation-arr-search",
        "settings-remediation-hydra",
        "settings-polling-enabled",
        "settings-polling-interval",
        "settings-polling-lookback",
        "settings-force-import-enabled",
        "settings-force-import-enforce",
        "settings-notify-url",
        "settings-notify-timeout",
        "settings-hydra-enabled",
        "settings-hydra-base-url",
        "settings-hydra-api-key",
        "settings-hydra-tv-categories",
        "settings-hydra-movie-categories",
        "settings-save-btn",
        "settings-status",
        "settings-error",
    ];
    for id in required_ids {
        let needle = format!("id=\"{id}\"");
        assert!(html.contains(&needle), "index.html must contain {needle}");
    }
    let actions = html
        .find("data-tab=\"actions\"")
        .expect("index.html must contain the Actions tab");
    let settings = html
        .find("data-tab=\"settings\"")
        .expect("index.html must contain the Settings tab");
    assert!(settings > actions, "Settings tab must follow Actions");
}

#[test]
fn js_requests_settings_route_and_handles_secrets() {
    let js = asset("gui.js");
    for needle in [
        "/api/settings",
        "async function loadSettings()",
        "function renderSettings(data)",
        "dom.settingsForm.addEventListener(\"submit\"",
        "dom.settingsWebhookPaths.replaceChildren",
        "settings-save-btn",
        "settings-webhook-token",
        "settings-webhook-clear",
        "settings-webhook-paths",
        "clear_webhook_token",
        "webhook_token: webhookToken || null",
        "api_key: hydraApiKey || null",
        "await loadSettings();",
    ] {
        assert!(
            js.contains(needle),
            "gui.js must contain settings behavior: {needle:?}"
        );
    }
    assert!(
        !js.contains("innerHTML"),
        "gui.js must not contain the string innerHTML"
    );
}

#[test]
fn js_clears_settings_secrets_on_login_view() {
    let js = asset("gui.js");
    let show_login = js
        .split("function showLogin(message)")
        .nth(1)
        .expect("gui.js must define showLogin")
        .split("function showApp()")
        .next()
        .expect("showApp must follow showLogin");
    for needle in [
        "dom.settingsWebhookToken.value = \"\";",
        "dom.settingsWebhookClear.checked = false;",
        "dom.settingsHydraApiKey.value = \"\";",
    ] {
        assert!(
            show_login.contains(needle),
            "showLogin must clear settings secrets: {needle:?}"
        );
    }
}

#[test]
fn js_parses_settings_path_map_and_lists() {
    let js = asset("gui.js");
    for needle in [
        "function parsePathMap(raw)",
        "const trimmed = line.trim();",
        "const equals = trimmed.indexOf(\"=\");",
        "const source = trimmed.slice(0, equals).trim();",
        "const target = trimmed.slice(equals + 1).trim();",
        "function parseLanguageList(raw)",
        ".map((code) => code.trim())",
        "function parseCategoryList(raw)",
        "trimmed.split(\",\")",
        "/^\\d+$/.test(token)",
        "Number.isSafeInteger(value)",
        "function parseIntegerInput(node, label, errors)",
        "const raw = node.value.trim();",
        "/^\\d+$/.test(raw)",
    ] {
        assert!(
            js.contains(needle),
            "gui.js must parse settings inputs: {needle:?}"
        );
    }
}

#[test]
fn css_has_settings_styles() {
    let css = asset("gui.css");
    for needle in [
        ".settings-form",
        ".settings-section",
        ".settings-paths",
        "textarea",
    ] {
        assert!(
            css.contains(needle),
            "gui.css must contain settings style {needle:?}"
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
        "/api/settings",
        "/recheck",
        "/force-remediate",
        "/delete-file",
        "/api/poll/now",
        "/api/library/scan",
        "/api/library/scan/status",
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
fn assets_have_no_external_resource_urls() {
    let css = asset("gui.css").to_ascii_lowercase();
    for needle in ["http://", "https://", "cdn"] {
        assert!(
            !css.contains(needle),
            "gui.css must not contain external URL or CDN marker {needle:?}"
        );
    }
    let html = asset("index.html");
    let lower = html.to_ascii_lowercase();
    for needle in [
        "src=\"http://",
        "src=\"https://",
        "href=\"http://",
        "href=\"https://",
        "url(http://",
        "url(https://",
        "cdn",
    ] {
        assert!(
            !lower.contains(needle),
            "index.html must not load external resources or CDN content: {needle:?}"
        );
    }
    for placeholder in [
        "id=\"settings-notify-url\" type=\"text\" placeholder=\"http://notify.local/hook\"",
        "id=\"settings-hydra-base-url\" type=\"text\" placeholder=\"http://hydra:5076\"",
    ] {
        assert!(
            html.contains(placeholder),
            "index.html must show an absolute URL placeholder: {placeholder:?}"
        );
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

#[test]
fn index_has_dropdown_filters_and_bulk_controls() {
    let html = asset("index.html");
    for needle in [
        "<select id=\"filter-instance\"",
        "<select id=\"filter-state\"",
        "<select id=\"filter-verdict\"",
        "All instances",
        "All states",
        "All verdicts",
        "value=\"Pass\"",
        "value=\"Fail\"",
        "value=\"Unknown\"",
        "value=\"SkippedManual\"",
        "Pending",
        "InProgress",
        "WaitingAction",
        "DonePass",
        "DoneUnknown",
        "DoneExhausted",
        "DoneManual",
        "DoneGone",
        "WouldRemediate",
        "id=\"items-select-all\"",
        "aria-label=\"Select all items on this page\"",
        "id=\"items-selected-count\"",
        "id=\"bulk-recheck-btn\"",
        "id=\"bulk-force-btn\"",
        "id=\"bulk-force-hint\"",
        "id=\"bulk-notice\"",
        "id=\"bulk-results\"",
        "id=\"bulk-results-tbody\"",
    ] {
        assert!(
            html.contains(needle),
            "index.html must contain dropdown filter or bulk control {needle:?}"
        );
    }
    assert!(
        !html.contains("bulk-delete"),
        "index.html must not contain bulk-delete"
    );
    assert!(
        !html.to_ascii_lowercase().contains("delete selected"),
        "index.html must not offer Delete selected"
    );
}

#[test]
fn js_implements_page_selection_and_bulk_actions() {
    let js = asset("gui.js");
    for needle in [
        "/api/items/bulk/recheck",
        "/api/items/bulk/force-remediate",
        "/api/instances",
        "selectedItemKeys",
        "pageItems",
        "effectiveMode",
        "bulkBusy",
        "bulkTitles",
        "window.confirm",
        "item_keys: keys",
        "state.effectiveMode !== \"enforce\"",
        "items-selected-count",
        "bulk-results-tbody",
        "notificationSummary",
        "refreshDetailIfSelected",
    ] {
        assert!(
            js.contains(needle),
            "gui.js must implement page selection or bulk action behavior: {needle:?}"
        );
    }
    assert!(
        !js.contains("innerHTML"),
        "gui.js must not contain the string innerHTML"
    );
    assert!(
        !js.contains("bulk-delete"),
        "gui.js must not contain bulk-delete"
    );
    assert!(
        !js.to_ascii_lowercase().contains("delete selected"),
        "gui.js must not offer delete selected"
    );
}

#[test]
fn css_has_bulk_toolbar_styles() {
    let css = asset("gui.css");
    for needle in [".bulk-bar", ".bulk-results", ".checkbox-cell"] {
        assert!(
            css.contains(needle),
            "gui.css must contain bulk toolbar style {needle:?}"
        );
    }
}

#[test]
fn index_has_language_check_card_and_detail_layout() {
    let html = asset("index.html");
    for id in [
        "language-check",
        "language-check-meta",
        "language-expected",
        "language-audio",
        "language-subtitles",
        "language-hint",
        "detail-summary-fields",
        "detail-technical",
        "detail-fields",
    ] {
        let needle = format!("id=\"{id}\"");
        assert!(html.contains(&needle), "index.html must contain {needle}");
    }
    for label in [
        "Language check",
        "Technical details",
        "Expected",
        "Audio",
        "Subtitles",
    ] {
        assert!(
            html.contains(label),
            "index.html must contain detail label {label:?}"
        );
    }
    for option in [
        "<option value=\"Pending\">Pending</option>",
        "<option value=\"InProgress\">In progress</option>",
        "<option value=\"WaitingAction\">Waiting action</option>",
        "<option value=\"DonePass\">Done pass</option>",
        "<option value=\"DoneUnknown\">Done unknown</option>",
        "<option value=\"DoneExhausted\">Exhausted</option>",
        "<option value=\"DoneManual\">Manual</option>",
        "<option value=\"DoneGone\">Gone</option>",
        "<option value=\"WouldRemediate\">Would remediate</option>",
    ] {
        assert!(
            html.contains(option),
            "index.html must contain friendly state option {option:?}"
        );
    }
}

#[test]
fn js_implements_language_card_and_items_cleanups() {
    let js = asset("gui.js");
    for needle in [
        "function formatCount(",
        "function renderLanguageChips(",
        "function renderDetailLanguage(",
        "function renderDetailSummary(",
        "function renderDetailFields(",
        "renderDetailLanguage(item);",
        "renderDetailSummary(item);",
        "renderDetailFields(item);",
        "language-chip",
        "language-check-meta",
        "detail-summary-fields",
        "detail-technical",
        "toLocaleString",
        "file.audio",
        "file.subtitles",
        "syncFilterInstances(instancesResult.value)",
        "buildItemsParams",
    ] {
        assert!(
            js.contains(needle),
            "gui.js must implement language card or Items cleanup: {needle:?}"
        );
    }
    assert!(
        !js.contains("innerHTML"),
        "gui.js must not contain the string innerHTML"
    );
}

#[test]
fn css_has_language_card_styles() {
    let css = asset("gui.css");
    for needle in [
        ".language-check",
        ".language-grid",
        ".language-chip",
        ".language-chip.match",
        ".summary-fields",
        ".technical-details",
    ] {
        assert!(
            css.contains(needle),
            "gui.css must contain language card style {needle:?}"
        );
    }
}
