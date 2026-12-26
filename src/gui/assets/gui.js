(() => {
  "use strict";

  const REFRESH_MS = 5000;
  const ITEMS_PAGE_SIZE = 100;
  const DELETE_CONFIRM = "DELETE";

  const STATE_LABELS = {
    Pending: "Pending",
    InProgress: "In progress",
    WaitingAction: "Waiting action",
    DonePass: "Done pass",
    DoneUnknown: "Done unknown",
    DoneExhausted: "Exhausted",
    DoneManual: "Manual",
    DoneGone: "Gone",
    WouldRemediate: "Would remediate",
  };

  const dom = {
    loginView: document.getElementById("login-view"),
    loginForm: document.getElementById("login-form"),
    loginUsername: document.getElementById("login-username"),
    loginPassword: document.getElementById("login-password"),
    loginError: document.getElementById("login-error"),
    appView: document.getElementById("app-view"),
    tabButtons: Array.from(document.querySelectorAll(".tab")),
    tabPanels: Array.from(document.querySelectorAll(".tab-panel")),
    pollStatus: document.getElementById("poll-status"),
    pollNowBtn: document.getElementById("poll-now-btn"),
    scanLibraryBtn: document.getElementById("scan-library-btn"),
    libraryScanStatus: document.getElementById("library-scan-status"),
    currentUser: document.getElementById("current-user"),
    logoutBtn: document.getElementById("logout-btn"),
    errorBanner: document.getElementById("error-banner"),
    modeBanner: document.getElementById("mode-banner"),
    instancesGrid: document.getElementById("instances-grid"),
    countsGrid: document.getElementById("counts-grid"),
    overviewActionsTbody: document.getElementById("overview-actions-tbody"),
    instancesTbody: document.getElementById("instances-tbody"),
    instanceForm: document.getElementById("instance-form"),
    instanceFormTitle: document.getElementById("instance-form-title"),
    instanceName: document.getElementById("instance-name"),
    instanceKind: document.getElementById("instance-kind"),
    instanceBaseUrl: document.getElementById("instance-base-url"),
    instanceUrlBase: document.getElementById("instance-url-base"),
    instanceApiKey: document.getElementById("instance-api-key"),
    instanceDefaultLanguages: document.getElementById("instance-default-languages"),
    instanceCheckMode: document.getElementById("instance-check-mode"),
    instanceTestBtn: document.getElementById("instance-test-btn"),
    instanceSaveBtn: document.getElementById("instance-save-btn"),
    instanceResetBtn: document.getElementById("instance-reset-btn"),
    instanceTestResult: document.getElementById("instance-test-result"),
    instanceFormError: document.getElementById("instance-form-error"),
    instanceDeleteDialog: document.getElementById("instance-delete-dialog"),
    instanceDeleteDialogForm: document.getElementById("instance-delete-dialog-form"),
    instanceDeleteDialogText: document.getElementById("instance-delete-dialog-text"),
    instanceDeleteDialogError: document.getElementById("instance-delete-dialog-error"),
    instanceDeleteConfirmInput: document.getElementById("instance-delete-confirm-input"),
    instanceDeleteConfirmBtn: document.getElementById("instance-delete-confirm-btn"),
    instanceDeleteCancelBtn: document.getElementById("instance-delete-cancel-btn"),
    itemsFilterForm: document.getElementById("items-filter-form"),
    filterInstance: document.getElementById("filter-instance"),
    filterState: document.getElementById("filter-state"),
    filterVerdict: document.getElementById("filter-verdict"),
    filterResetBtn: document.getElementById("filter-reset-btn"),
    itemsTotal: document.getElementById("items-total"),
    itemsPrevBtn: document.getElementById("items-prev-btn"),
    itemsNextBtn: document.getElementById("items-next-btn"),
    itemsPageInfo: document.getElementById("items-page-info"),
    itemsSelectAll: document.getElementById("items-select-all"),
    itemsSelectedCount: document.getElementById("items-selected-count"),
    itemsTbody: document.getElementById("items-tbody"),
    bulkRecheckBtn: document.getElementById("bulk-recheck-btn"),
    bulkForceBtn: document.getElementById("bulk-force-btn"),
    bulkForceHint: document.getElementById("bulk-force-hint"),
    bulkNotice: document.getElementById("bulk-notice"),
    bulkResults: document.getElementById("bulk-results"),
    bulkResultsTbody: document.getElementById("bulk-results-tbody"),
    itemDetail: document.getElementById("item-detail"),
    detailTitle: document.getElementById("detail-title"),
    detailCloseBtn: document.getElementById("detail-close-btn"),
    languageCheckMeta: document.getElementById("language-check-meta"),
    languageExpected: document.getElementById("language-expected"),
    languageAudio: document.getElementById("language-audio"),
    languageSubtitles: document.getElementById("language-subtitles"),
    languageHint: document.getElementById("language-hint"),
    detailSummaryFields: document.getElementById("detail-summary-fields"),
    detailTechnical: document.getElementById("detail-technical"),
    detailFields: document.getElementById("detail-fields"),
    recheckBtn: document.getElementById("recheck-btn"),
    forceBtn: document.getElementById("force-btn"),
    deleteBtn: document.getElementById("delete-btn"),
    detailNotice: document.getElementById("detail-notice"),
    detailFiles: document.getElementById("detail-files"),
    detailActions: document.getElementById("detail-actions"),
    modeSelect: document.getElementById("mode-select"),
    modeApplyBtn: document.getElementById("mode-apply-btn"),
    modeWarning: document.getElementById("mode-warning"),
    modeMessage: document.getElementById("mode-message"),
    overridesTbody: document.getElementById("overrides-tbody"),
    overrideForm: document.getElementById("override-form"),
    overrideScope: document.getElementById("override-scope"),
    overrideInstanceField: document.getElementById("override-instance-field"),
    overrideInstance: document.getElementById("override-instance"),
    overrideKind: document.getElementById("override-kind"),
    overrideMatchType: document.getElementById("override-match-type"),
    overrideMatchValue: document.getElementById("override-match-value"),
    overrideLanguages: document.getElementById("override-languages"),
    overrideCheckMode: document.getElementById("override-check-mode"),
    overrideError: document.getElementById("override-error"),
    actionsTbody: document.getElementById("actions-tbody"),
    settingsForm: document.getElementById("settings-form"),
    settingsWebhookToken: document.getElementById("settings-webhook-token"),
    settingsWebhookClear: document.getElementById("settings-webhook-clear"),
    settingsWebhookPaths: document.getElementById("settings-webhook-paths"),
    settingsPathMap: document.getElementById("settings-path-map"),
    settingsLanguageDefault: document.getElementById("settings-language-default"),
    settingsLanguageOriginal: document.getElementById("settings-language-original"),
    settingsLanguageForced: document.getElementById("settings-language-forced"),
    settingsLanguageHi: document.getElementById("settings-language-hi"),
    settingsLanguageDefaultStream: document.getElementById("settings-language-default-stream"),
    settingsLanguageChinese: document.getElementById("settings-language-chinese"),
    settingsEngineMode: document.getElementById("settings-engine-mode"),
    settingsEngineCheckMode: document.getElementById("settings-engine-check-mode"),
    settingsEngineUnknownRetries: document.getElementById("settings-engine-unknown-retries"),
    settingsEngineProbeRetryDelay: document.getElementById("settings-engine-probe-retry-delay"),
    settingsEngineMaxAttempts: document.getElementById("settings-engine-max-attempts"),
    settingsEngineAttemptCooldown: document.getElementById("settings-engine-attempt-cooldown"),
    settingsEnginePostFailureDelay: document.getElementById("settings-engine-post-failure-delay"),
    settingsEngineSearchGrabDelay: document.getElementById("settings-engine-search-grab-delay"),
    settingsEngineCommandPollInterval: document.getElementById(
      "settings-engine-command-poll-interval",
    ),
    settingsEngineCommandPollMax: document.getElementById("settings-engine-command-poll-max"),
    settingsEngineLease: document.getElementById("settings-engine-lease"),
    settingsProbeEnabled: document.getElementById("settings-probe-enabled"),
    settingsProbeTimeout: document.getElementById("settings-probe-timeout"),
    settingsProbeConcurrency: document.getElementById("settings-probe-concurrency"),
    settingsProbeExtensions: document.getElementById("settings-probe-extensions"),
    settingsProbeMediainfo: document.getElementById("settings-probe-mediainfo"),
    settingsProbeFilename: document.getElementById("settings-probe-filename"),
    settingsRemediationMarkFailed: document.getElementById("settings-remediation-mark-failed"),
    settingsRemediationDelete: document.getElementById("settings-remediation-delete"),
    settingsRemediationArrSearch: document.getElementById("settings-remediation-arr-search"),
    settingsRemediationHydra: document.getElementById("settings-remediation-hydra"),
    settingsPollingEnabled: document.getElementById("settings-polling-enabled"),
    settingsPollingInterval: document.getElementById("settings-polling-interval"),
    settingsPollingLookback: document.getElementById("settings-polling-lookback"),
    settingsForceImportEnabled: document.getElementById("settings-force-import-enabled"),
    settingsForceImportEnforce: document.getElementById("settings-force-import-enforce"),
    settingsNotifyUrl: document.getElementById("settings-notify-url"),
    settingsNotifyTimeout: document.getElementById("settings-notify-timeout"),
    settingsHydraEnabled: document.getElementById("settings-hydra-enabled"),
    settingsHydraBaseUrl: document.getElementById("settings-hydra-base-url"),
    settingsHydraApiKey: document.getElementById("settings-hydra-api-key"),
    settingsHydraTvCategories: document.getElementById("settings-hydra-tv-categories"),
    settingsHydraMovieCategories: document.getElementById("settings-hydra-movie-categories"),
    settingsSaveBtn: document.getElementById("settings-save-btn"),
    settingsStatus: document.getElementById("settings-status"),
    settingsError: document.getElementById("settings-error"),
    deleteDialog: document.getElementById("delete-dialog"),
    deleteDialogForm: document.getElementById("delete-dialog-form"),
    deleteDialogText: document.getElementById("delete-dialog-text"),
    deleteDialogError: document.getElementById("delete-dialog-error"),
    deleteConfirmInput: document.getElementById("delete-confirm-input"),
    deleteConfirmBtn: document.getElementById("delete-confirm-btn"),
    deleteCancelBtn: document.getElementById("delete-cancel-btn"),
  };

  const state = {
    csrfToken: null,
    username: "",
    activeTab: "overview",
    selectedItemKey: null,
    detailKey: null,
    detailItem: null,
    detailRequestId: 0,
    pendingDeleteKey: null,
    editingInstanceName: null,
    pendingDeleteInstance: null,
    itemsOffset: 0,
    selectedItemKeys: new Set(),
    pageItems: [],
    filterInstanceSignature: null,
    effectiveMode: "dry_run",
    bulkBusy: false,
    bulkTitles: {},
    refreshTimer: null,
    refreshing: false,
    actionBusy: false,
    libraryScanBusy: false,
    settingsDerivationStrategy: "profile_or_config",
  };

  function setText(node, value) {
    node.textContent = value === null || value === undefined ? "" : String(value);
  }

  function make(tag, className, text) {
    const node = document.createElement(tag);
    if (className) {
      node.className = className;
    }
    if (text !== undefined) {
      setText(node, text);
    }
    return node;
  }

  function td(value) {
    return make("td", "", formatValue(value));
  }

  function emptyTable(tbody, colspan, message) {
    const row = document.createElement("tr");
    const cell = document.createElement("td");
    cell.colSpan = colspan;
    cell.className = "muted";
    cell.textContent = message;
    row.appendChild(cell);
    tbody.replaceChildren(row);
  }

  function stateLabel(key) {
    return STATE_LABELS[key] || key;
  }

  function formatValue(value) {
    if (value === null || value === undefined || value === "") {
      return "—";
    }
    if (Array.isArray(value)) {
      return value.length > 0 ? value.join(", ") : "—";
    }
    if (typeof value === "boolean") {
      return value ? "true" : "false";
    }
    return String(value);
  }

  function formatCount(value) {
    const numeric = Number(value);
    if (!Number.isFinite(numeric)) {
      return String(value === null || value === undefined ? "" : value);
    }
    return numeric.toLocaleString("en-US");
  }

  function formatTime(ms) {
    if (ms === null || ms === undefined || ms === "") {
      return "—";
    }
    const numeric = Number(ms);
    if (!Number.isFinite(numeric)) {
      return String(ms);
    }
    const date = new Date(numeric);
    if (Number.isNaN(date.getTime())) {
      return String(ms);
    }
    return date.toLocaleString();
  }

  function prettyJson(raw) {
    if (raw === null || raw === undefined || raw === "") {
      return "";
    }
    if (typeof raw !== "string") {
      try {
        return JSON.stringify(raw, null, 2);
      } catch (_error) {
        return String(raw);
      }
    }
    try {
      return JSON.stringify(JSON.parse(raw), null, 2);
    } catch (_error) {
      return raw;
    }
  }

  function pre(value, fallback) {
    const node = document.createElement("pre");
    const text = value === null || value === undefined || value === "" ? fallback || "" : value;
    node.textContent = text;
    return node;
  }

  function detailCell(raw) {
    const cell = document.createElement("td");
    const text = prettyJson(raw);
    if (text === "") {
      cell.textContent = "—";
    } else {
      cell.appendChild(pre(text));
    }
    return cell;
  }

  function showError(message) {
    setText(dom.errorBanner, message || "Request failed");
    dom.errorBanner.classList.remove("hidden");
  }

  function clearBanner() {
    setText(dom.errorBanner, "");
    dom.errorBanner.classList.add("hidden");
  }

  function stopRefresh() {
    if (state.refreshTimer !== null) {
      window.clearInterval(state.refreshTimer);
      state.refreshTimer = null;
    }
  }

  function startRefresh() {
    stopRefresh();
    state.refreshTimer = window.setInterval(() => {
      void refreshActiveView(false);
    }, REFRESH_MS);
  }

  function showLogin(message) {
    stopRefresh();
    state.csrfToken = null;
    state.username = "";
    state.selectedItemKey = null;
    state.detailKey = null;
    state.detailItem = null;
    state.detailRequestId += 1;
    state.pendingDeleteKey = null;
    state.itemsOffset = 0;
    state.selectedItemKeys.clear();
    state.pageItems = [];
    state.filterInstanceSignature = null;
    state.effectiveMode = "dry_run";
    state.bulkBusy = false;
    state.bulkTitles = {};
    state.actionBusy = false;
    setText(dom.bulkNotice, "");
    dom.bulkResults.classList.add("hidden");
    dom.bulkResultsTbody.replaceChildren();
    syncSelectionUi();
    dom.appView.classList.add("hidden");
    dom.loginView.classList.remove("hidden");
    setText(dom.loginError, message || "");
    dom.loginPassword.value = "";
    closeDeleteDialog();
    closeInstanceDeleteDialog();
    resetInstanceForm();
    dom.settingsWebhookToken.value = "";
    dom.settingsWebhookClear.checked = false;
    dom.settingsHydraApiKey.value = "";
    setText(dom.settingsStatus, "");
    setText(dom.settingsError, "");
    hideDetail();
    clearBanner();
    setText(dom.pollStatus, "");
    state.libraryScanBusy = false;
    dom.scanLibraryBtn.disabled = false;
    setText(dom.libraryScanStatus, "");
  }

  function showApp() {
    dom.loginView.classList.add("hidden");
    dom.appView.classList.remove("hidden");
    setText(dom.currentUser, state.username || "");
  }

  async function api(path, options = {}) {
    const method = (options.method || "GET").toUpperCase();
    const headers = new Headers(options.headers || {});
    const init = {
      method,
      headers,
      credentials: "same-origin",
    };
    if (options.body !== undefined && options.body !== null) {
      headers.set("Content-Type", "application/json");
      init.body = JSON.stringify(options.body);
    }
    if (method !== "GET" && method !== "HEAD" && method !== "OPTIONS" && state.csrfToken) {
      headers.set("X-CSRF-Token", state.csrfToken);
    }
    const response = await fetch(path, init);
    const raw = await response.text();
    let payload = null;
    if (raw) {
      try {
        payload = JSON.parse(raw);
      } catch (_error) {
        payload = null;
      }
    }
    if (response.status === 401 && path !== "/api/auth/login") {
      showLogin(path === "/api/auth/session" ? "" : "Session expired. Log in again.");
      const error = new Error("Session expired. Log in again.");
      error.status = 401;
      throw error;
    }
    if (!response.ok) {
      const message =
        payload && typeof payload.message === "string"
          ? payload.message
          : `Request failed (${response.status})`;
      const error = new Error(message);
      error.status = response.status;
      error.code = payload && typeof payload.error === "string" ? payload.error : "";
      throw error;
    }
    return payload;
  }

  async function refreshActiveView(showErrors) {
    if (!state.csrfToken || state.refreshing) {
      return;
    }
    state.refreshing = true;
    try {
      if (state.activeTab === "overview") {
        await loadOverview();
      } else if (state.activeTab === "instances") {
        await loadInstances();
      } else if (state.activeTab === "items") {
        await loadItems();
        if (state.selectedItemKey) {
          await loadDetail(state.selectedItemKey, true);
        }
      } else if (state.activeTab === "overrides") {
        await loadOverrides();
      } else if (state.activeTab === "actions") {
        await loadActions();
      }
    } catch (error) {
      if (error.status !== 401 && showErrors) {
        showError(error.message || "Request failed");
      }
    } finally {
      state.refreshing = false;
    }
  }

  async function switchTab(tab) {
    if (!["overview", "instances", "items", "overrides", "actions", "settings"].includes(tab)) {
      return;
    }
    state.activeTab = tab;
    clearBanner();
    for (const button of dom.tabButtons) {
      const active = button.dataset.tab === tab;
      button.classList.toggle("active", active);
      button.setAttribute("aria-selected", active ? "true" : "false");
    }
    for (const panel of dom.tabPanels) {
      panel.classList.toggle("hidden", panel.dataset.panel !== tab);
    }
    if (tab === "settings") {
      await loadSettings();
    } else {
      await refreshActiveView(true);
    }
  }

  async function enterApp() {
    showApp();
    startRefresh();
    await switchTab("overview");
  }

  async function loadOverview() {
    const data = await api("/api/overview");
    renderOverview(data);
  }

  function renderOverview(data) {
    const enforce = data.mode === "enforce";
    dom.modeBanner.className = `mode-banner ${enforce ? "enforce" : "dry-run"}`;
    dom.modeBanner.replaceChildren(
      make("div", "", enforce ? "ENFORCE" : "DRY RUN"),
      make(
        "small",
        "",
        `Mode source: ${data.mode_source} · config mode: ${data.config_mode}`,
      ),
    );

    const instances = Array.isArray(data.instances) ? data.instances : [];
    if (instances.length === 0) {
      dom.instancesGrid.replaceChildren(make("p", "muted", "No configured instances."));
    } else {
      const cards = instances.map((instance) => {
        const card = make("article", "card");
        card.appendChild(make("h3", "", instance.name));
        const healthLine = make("div", "card-line");
        healthLine.appendChild(make("span", "", "Health"));
        healthLine.appendChild(
          make(
            "span",
            `badge ${instance.health === "ok" ? "ok" : "unreachable"}`,
            instance.health,
          ),
        );
        card.appendChild(healthLine);
        const lines = [
          ["Kind", instance.kind],
          ["Base URL", instance.base_url],
          ["Consecutive failures", instance.consecutive_failures],
          [
            "Next poll",
            instance.next_poll_at_ms === null || instance.next_poll_at_ms === undefined
              ? "—"
              : formatTime(instance.next_poll_at_ms),
          ],
        ];
        for (const [label, value] of lines) {
          const line = make("div", "card-line");
          line.appendChild(make("span", "", label));
          line.appendChild(make("span", "", formatValue(value)));
          card.appendChild(line);
        }
        return card;
      });
      dom.instancesGrid.replaceChildren(...cards);
    }

    const counts = Object.entries(data.counts || {});
    if (counts.length === 0) {
      dom.countsGrid.replaceChildren(make("p", "muted", "No ledger items yet."));
    } else {
      const tiles = counts.map(([key, count]) => {
        const tile = make("div", "tile");
        tile.appendChild(make("div", "tile-value", count));
        tile.appendChild(make("div", "tile-label", `${stateLabel(key)} (${key})`));
        return tile;
      });
      dom.countsGrid.replaceChildren(...tiles);
    }

    renderOverviewActions(Array.isArray(data.recent_actions) ? data.recent_actions : []);
  }

  function renderOverviewActions(actions) {
    if (actions.length === 0) {
      emptyTable(dom.overviewActionsTbody, 5, "No recent actions.");
      return;
    }
    const rows = actions.map((action) => {
      const row = document.createElement("tr");
      row.appendChild(td(formatTime(action.at)));
      row.appendChild(td(action.step));
      row.appendChild(td(action.outcome));
      row.appendChild(td(action.attempt_no));
      row.appendChild(detailCell(action.detail_json));
      return row;
    });
    dom.overviewActionsTbody.replaceChildren(...rows);
  }

  async function loadInstances() {
    const data = await api("/api/instances");
    renderInstances(data);
  }

  function renderInstances(data) {
    const instances = Array.isArray(data.instances) ? data.instances : [];
    if (instances.length === 0) {
      emptyTable(dom.instancesTbody, 6, "No configured instances.");
      return;
    }
    const rows = instances.map((instance) => {
      const row = document.createElement("tr");
      row.appendChild(td(instance.name));
      row.appendChild(td(instance.kind));
      row.appendChild(td(instance.base_url));
      const healthCell = document.createElement("td");
      healthCell.appendChild(
        make(
          "span",
          `badge ${instance.health === "ok" ? "ok" : "unreachable"}`,
          instance.health,
        ),
      );
      row.appendChild(healthCell);
      row.appendChild(td(instance.api_key_set ? "yes" : "no"));
      const actionsCell = document.createElement("td");
      const actions = make("div", "row-actions");
      const editButton = make("button", "", "Edit");
      editButton.type = "button";
      editButton.addEventListener("click", () => {
        editInstance(instance);
      });
      const deleteButton = make("button", "danger", "Delete");
      deleteButton.type = "button";
      deleteButton.addEventListener("click", () => {
        openInstanceDeleteDialog(instance.name);
      });
      actions.append(editButton, deleteButton);
      actionsCell.appendChild(actions);
      row.appendChild(actionsCell);
      return row;
    });
    dom.instancesTbody.replaceChildren(...rows);
  }

  function parseLanguageList(raw) {
    return raw
      .split(",")
      .map((code) => code.trim())
      .filter((code) => code.length > 0);
  }

  function buildInstancePayload(includeName) {
    const payload = {
      kind: dom.instanceKind.value,
      base_url: dom.instanceBaseUrl.value.trim(),
      url_base: dom.instanceUrlBase.value.trim(),
    };
    const name = dom.instanceName.value.trim();
    if (includeName && name) {
      payload.name = name;
    }
    const apiKey = dom.instanceApiKey.value;
    if (apiKey) {
      payload.api_key = apiKey;
    }
    const languages = parseLanguageList(dom.instanceDefaultLanguages.value);
    if (languages.length > 0) {
      payload.default_languages = languages;
    }
    const checkMode = dom.instanceCheckMode.value;
    if (checkMode) {
      payload.check_mode = checkMode;
    }
    return payload;
  }

  function setInstanceTestResult(ok, message) {
    dom.instanceTestResult.className = ok === null ? "notice" : ok ? "notice ok" : "notice error";
    setText(dom.instanceTestResult, message);
  }

  function resetInstanceForm() {
    state.editingInstanceName = null;
    dom.instanceForm.reset();
    dom.instanceName.disabled = false;
    dom.instanceApiKey.placeholder = "";
    setText(dom.instanceFormTitle, "Add instance");
    setText(dom.instanceFormError, "");
    setInstanceTestResult(null, "");
  }

  function editInstance(instance) {
    state.editingInstanceName = instance.name;
    dom.instanceName.value = instance.name;
    dom.instanceName.disabled = true;
    dom.instanceKind.value = instance.kind;
    dom.instanceBaseUrl.value = instance.base_url;
    dom.instanceUrlBase.value = instance.url_base || "";
    dom.instanceApiKey.value = "";
    dom.instanceApiKey.placeholder = "leave blank to keep key";
    dom.instanceDefaultLanguages.value = Array.isArray(instance.default_languages)
      ? instance.default_languages.join(", ")
      : "";
    dom.instanceCheckMode.value = instance.check_mode || "";
    setText(dom.instanceFormTitle, `Edit instance: ${instance.name}`);
    setText(dom.instanceFormError, "");
    setInstanceTestResult(null, "");
  }

  async function testInstance() {
    clearBanner();
    setText(dom.instanceFormError, "");
    dom.instanceTestBtn.disabled = true;
    setInstanceTestResult(null, "Testing connection...");
    try {
      const data = await api("/api/instances/test", {
        method: "POST",
        body: buildInstancePayload(true),
      });
      if (data && data.ok) {
        const appName = data.app_name ? ` (${data.app_name})` : "";
        setInstanceTestResult(
          true,
          `Connection OK${appName}: version ${data.version || "unknown"}`,
        );
      } else {
        const detail = data && data.error ? data.error : "unknown error";
        setInstanceTestResult(false, `Connection failed: ${detail}`);
      }
    } catch (error) {
      if (error.status !== 401) {
        setInstanceTestResult(false, error.message || "Connection test failed");
      }
    } finally {
      dom.instanceTestBtn.disabled = false;
    }
  }

  async function saveInstance() {
    clearBanner();
    setText(dom.instanceFormError, "");
    const editing = state.editingInstanceName;
    const payload = buildInstancePayload(true);
    if (!editing) {
      if (!payload.name) {
        setText(dom.instanceFormError, "Name is required.");
        return;
      }
      if (!payload.base_url) {
        setText(dom.instanceFormError, "Base URL is required.");
        return;
      }
      if (!payload.api_key) {
        setText(dom.instanceFormError, "API key is required.");
        return;
      }
    }
    dom.instanceSaveBtn.disabled = true;
    try {
      if (editing) {
        await api(`/api/instances/${encodeURIComponent(editing)}`, {
          method: "PUT",
          body: payload,
        });
      } else {
        await api("/api/instances", { method: "POST", body: payload });
      }
      resetInstanceForm();
      await loadInstances();
    } catch (error) {
      if (error.status !== 401) {
        setText(dom.instanceFormError, error.message || "Failed to save instance");
      }
    } finally {
      dom.instanceSaveBtn.disabled = false;
    }
  }

  function openInstanceDeleteDialog(name) {
    state.pendingDeleteInstance = name;
    setText(dom.instanceDeleteDialogText, `Instance: ${name}`);
    dom.instanceDeleteConfirmInput.value = "";
    dom.instanceDeleteConfirmBtn.disabled = true;
    dom.instanceDeleteCancelBtn.disabled = false;
    setText(dom.instanceDeleteDialogError, "");
    if (typeof dom.instanceDeleteDialog.showModal === "function") {
      dom.instanceDeleteDialog.showModal();
    } else {
      dom.instanceDeleteDialog.setAttribute("open", "");
    }
    dom.instanceDeleteConfirmInput.focus();
  }

  function closeInstanceDeleteDialog() {
    if (typeof dom.instanceDeleteDialog.close === "function" && dom.instanceDeleteDialog.open) {
      dom.instanceDeleteDialog.close();
    } else {
      dom.instanceDeleteDialog.removeAttribute("open");
    }
    state.pendingDeleteInstance = null;
    dom.instanceDeleteConfirmInput.value = "";
    dom.instanceDeleteConfirmBtn.disabled = true;
    dom.instanceDeleteCancelBtn.disabled = false;
    setText(dom.instanceDeleteDialogError, "");
  }

  function syncFilterInstances(data) {
    const instances = Array.isArray(data && data.instances) ? data.instances : [];
    const names = instances
      .map((instance) => instance && instance.name)
      .filter((name) => typeof name === "string" && name.length > 0);
    const signature = JSON.stringify(names);
    const selected = dom.filterInstance.value;
    if (signature === state.filterInstanceSignature) {
      if (selected && !names.includes(selected)) {
        dom.filterInstance.value = "";
      }
      return;
    }
    const allOption = make("option", "", "All instances");
    allOption.value = "";
    const options = [allOption];
    for (const name of names) {
      const option = make("option", "", name);
      option.value = name;
      options.push(option);
    }
    dom.filterInstance.replaceChildren(...options);
    state.filterInstanceSignature = signature;
    dom.filterInstance.value = names.includes(selected) ? selected : "";
  }

  function buildItemsParams() {
    const params = new URLSearchParams();
    const instance = dom.filterInstance.value.trim();
    const stateFilter = dom.filterState.value.trim();
    const verdict = dom.filterVerdict.value.trim();
    if (instance) {
      params.set("instance", instance);
    }
    if (stateFilter) {
      params.set("state", stateFilter);
    }
    if (verdict) {
      params.set("verdict", verdict);
    }
    params.set("limit", String(ITEMS_PAGE_SIZE));
    params.set("offset", String(state.itemsOffset));
    return params;
  }

  async function loadItems() {
    const [instancesResult, overviewResult, itemsResult] = await Promise.allSettled([
      api("/api/instances"),
      api("/api/overview"),
      api(`/api/items?${buildItemsParams().toString()}`),
    ]);
    for (const result of [instancesResult, overviewResult]) {
      if (result.status === "rejected" && result.reason && result.reason.status === 401) {
        throw result.reason;
      }
    }
    if (overviewResult.status === "fulfilled") {
      const overview = overviewResult.value;
      state.effectiveMode = overview && overview.mode === "enforce" ? "enforce" : "dry_run";
    }
    let data;
    if (instancesResult.status === "fulfilled") {
      const selectedBefore = dom.filterInstance.value;
      syncFilterInstances(instancesResult.value);
      if (selectedBefore && dom.filterInstance.value !== selectedBefore) {
        data = await api(`/api/items?${buildItemsParams().toString()}`);
      }
    }
    if (data === undefined) {
      if (itemsResult.status === "rejected") {
        throw itemsResult.reason;
      }
      data = itemsResult.value;
    }
    renderItems(data);
  }

  function renderItems(data) {
    const items = Array.isArray(data.items) ? data.items : [];
    state.pageItems = items;
    state.bulkTitles = {};
    for (const item of items) {
      if (item && typeof item.item_key === "string") {
        state.bulkTitles[item.item_key] = item.title || item.item_key;
      }
    }
    const pageKeys = new Set(items.map((item) => item.item_key));
    for (const key of Array.from(state.selectedItemKeys)) {
      if (!pageKeys.has(key)) {
        state.selectedItemKeys.delete(key);
      }
    }
    const total = typeof data.total === "number" ? data.total : items.length;
    setText(
      dom.itemsTotal,
      `Showing ${formatCount(items.length)} of ${formatCount(total)} items`,
    );
    const start = items.length === 0 ? 0 : state.itemsOffset + 1;
    const end = state.itemsOffset + items.length;
    setText(
      dom.itemsPageInfo,
      total === 0 ? "0" : `${formatCount(start)}–${formatCount(end)} of ${formatCount(total)}`,
    );
    dom.itemsPrevBtn.disabled = state.itemsOffset <= 0;
    dom.itemsNextBtn.disabled = state.itemsOffset + ITEMS_PAGE_SIZE >= total;

    if (items.length === 0) {
      emptyTable(dom.itemsTbody, 9, "No items match the filter.");
      syncSelectionUi();
      return;
    }
    const rows = items.map((item) => {
      const row = document.createElement("tr");
      row.className = "clickable";
      if (item.item_key === state.selectedItemKey) {
        row.classList.add("selected");
      }
      row.dataset.itemKey = item.item_key;
      row.tabIndex = 0;
      const checkboxCell = document.createElement("td");
      checkboxCell.className = "checkbox-cell";
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = state.selectedItemKeys.has(item.item_key);
      checkbox.setAttribute(
        "aria-label",
        `Select ${item.title || item.item_key} for bulk actions`,
      );
      checkbox.addEventListener("click", (event) => {
        event.stopPropagation();
      });
      checkbox.addEventListener("keydown", (event) => {
        event.stopPropagation();
      });
      checkbox.addEventListener("change", () => {
        if (checkbox.checked) {
          state.selectedItemKeys.add(item.item_key);
        } else {
          state.selectedItemKeys.delete(item.item_key);
        }
        syncSelectionUi();
      });
      checkboxCell.appendChild(checkbox);
      row.appendChild(checkboxCell);
      row.appendChild(td(item.title));
      row.appendChild(td(item.episode_label));
      row.appendChild(td(item.instance));
      row.appendChild(td(stateLabel(item.state)));
      row.appendChild(td(item.verdict));
      row.appendChild(td(item.reason));
      row.appendChild(td(item.remediation_attempts));
      row.appendChild(td(formatTime(item.updated_at)));
      const open = () => {
        void selectItem(item.item_key);
      };
      row.addEventListener("click", open);
      row.addEventListener("keydown", (event) => {
        if (event.target !== row) {
          return;
        }
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          open();
        }
      });
      return row;
    });
    dom.itemsTbody.replaceChildren(...rows);
    syncSelectionUi();
  }

  function clearPageSelection() {
    state.selectedItemKeys.clear();
    syncSelectionUi();
  }

  function syncSelectionUi() {
    const pageKeys = state.pageItems.map((item) => item.item_key);
    let selectedOnPage = 0;
    for (const key of pageKeys) {
      if (state.selectedItemKeys.has(key)) {
        selectedOnPage += 1;
      }
    }
    const checkboxes = dom.itemsTbody.querySelectorAll(
      "tr[data-item-key] input[type=\"checkbox\"]",
    );
    for (const checkbox of checkboxes) {
      const row = checkbox.closest("tr");
      checkbox.checked = Boolean(row && state.selectedItemKeys.has(row.dataset.itemKey));
      checkbox.disabled = state.bulkBusy || state.actionBusy;
    }
    dom.itemsSelectAll.checked = pageKeys.length > 0 && selectedOnPage === pageKeys.length;
    dom.itemsSelectAll.indeterminate = selectedOnPage > 0 && selectedOnPage < pageKeys.length;
    dom.itemsSelectAll.disabled = pageKeys.length === 0 || state.bulkBusy || state.actionBusy;
    setText(dom.itemsSelectedCount, `${selectedOnPage} selected`);
    const disabled = selectedOnPage === 0 || state.bulkBusy || state.actionBusy;
    dom.bulkRecheckBtn.disabled = disabled;
    const enforce = state.effectiveMode === "enforce";
    dom.bulkForceBtn.disabled = disabled || !enforce;
    setText(
      dom.bulkForceHint,
      enforce ? "" : "Bulk Force remediation requires enforce mode.",
    );
  }

  function renderBulkResults(results) {
    if (results.length === 0) {
      dom.bulkResults.classList.add("hidden");
      dom.bulkResultsTbody.replaceChildren();
      return;
    }
    const rows = results.map((result) => {
      const row = document.createElement("tr");
      const title = state.bulkTitles[result.item_key] || result.item_key;
      const itemCell = document.createElement("td");
      itemCell.appendChild(make("div", "", title));
      itemCell.appendChild(make("div", "muted", result.item_key));
      row.appendChild(itemCell);
      const statusText =
        result.status === 200 ? "200" : `${result.status} ${result.error || "error"}`;
      row.appendChild(td(statusText));
      row.appendChild(td(result.status === 200 ? "ok" : "failed"));
      const notifications = Array.isArray(result.notifications) ? result.notifications : [];
      const detail =
        notifications.length > 0
          ? notificationSummary("", notifications)
          : result.message || "";
      row.appendChild(td(detail || "—"));
      return row;
    });
    dom.bulkResultsTbody.replaceChildren(...rows);
    dom.bulkResults.classList.remove("hidden");
  }

  async function refreshAfterBulk() {
    try {
      await loadItems();
      if (state.selectedItemKey) {
        await refreshDetailIfSelected(state.selectedItemKey);
      }
    } catch (error) {
      if (error.status !== 401) {
        showError(error.message || "Refresh failed");
      }
    }
  }

  async function runBulkAction(kind) {
    if (state.bulkBusy || state.actionBusy) {
      return;
    }
    const keys = state.pageItems
      .map((item) => item.item_key)
      .filter((key) => state.selectedItemKeys.has(key));
    if (keys.length === 0) {
      setText(dom.bulkNotice, "Select at least one item on this page.");
      syncSelectionUi();
      return;
    }
    if (kind === "force" && state.effectiveMode !== "enforce") {
      setText(dom.bulkNotice, "Bulk Force remediation requires enforce mode.");
      syncSelectionUi();
      return;
    }
    const isForce = kind === "force";
    const confirmed = isForce
      ? window.confirm(
          `Force remediation for ${keys.length} selected item${keys.length === 1 ? "" : "s"}? Guards, attempt caps, and the 100 item key limit still apply.`,
        )
      : true;
    if (!confirmed) {
      return;
    }
    clearBanner();
    state.bulkBusy = true;
    setText(
      dom.bulkNotice,
      isForce
        ? `Running bulk force remediation for ${keys.length} items...`
        : `Running bulk re-check for ${keys.length} items...`,
    );
    syncSelectionUi();
    const path = isForce
      ? "/api/items/bulk/force-remediate"
      : "/api/items/bulk/recheck";
    const actionName = isForce ? "Bulk Force remediation" : "Bulk Re-check now";
    try {
      let data;
      try {
        data = await api(path, {
          method: "POST",
          body: { item_keys: keys },
        });
      } catch (error) {
        if (error.status === 401) {
          return;
        }
        const message = error.message || "Bulk action failed";
        setText(dom.bulkNotice, message);
        showError(message);
        state.selectedItemKeys.clear();
        await refreshAfterBulk();
        return;
      }
      const results = Array.isArray(data && data.results) ? data.results : [];
      renderBulkResults(results);
      const failed = results.filter((result) => result.status !== 200).length;
      const notifications = results.reduce(
        (total, result) =>
          total + (Array.isArray(result.notifications) ? result.notifications.length : 0),
        0,
      );
      setText(
        dom.bulkNotice,
        `${actionName} complete: ${results.length} results, ${failed} failed, ${notifications} notifications.`,
      );
      state.selectedItemKeys.clear();
      await refreshAfterBulk();
    } finally {
      state.bulkBusy = false;
      syncSelectionUi();
    }
  }

  function updateSelectedRow() {
    const rows = dom.itemsTbody.querySelectorAll("tr[data-item-key]");
    for (const row of rows) {
      row.classList.toggle("selected", row.dataset.itemKey === state.selectedItemKey);
    }
  }

  async function selectItem(itemKey) {
    state.selectedItemKey = itemKey;
    updateSelectedRow();
    clearBanner();
    setText(dom.detailNotice, "");
    try {
      const loaded = await loadDetail(itemKey, false);
      if (!loaded) {
        return;
      }
      if (typeof dom.itemDetail.scrollIntoView === "function") {
        dom.itemDetail.scrollIntoView({ behavior: "smooth", block: "start" });
      }
    } catch (error) {
      if (state.selectedItemKey !== itemKey) {
        return;
      }
      if (error.status !== 401) {
        setText(dom.detailNotice, error.message || "Failed to load item");
        showError(error.message || "Failed to load item");
      }
    }
  }

  async function loadDetail(itemKey, preserveNotice) {
    if (!preserveNotice) {
      setText(dom.detailNotice, "");
    }
    const requestId = state.detailRequestId + 1;
    state.detailRequestId = requestId;
    const data = await api(`/api/items/${encodeURIComponent(itemKey)}`);
    if (requestId !== state.detailRequestId || state.selectedItemKey !== itemKey) {
      return false;
    }
    const item = data && data.item;
    if (!item || item.item_key !== itemKey) {
      return false;
    }
    renderDetail(data);
    return true;
  }

  async function refreshDetailIfSelected(itemKey) {
    if (state.selectedItemKey === itemKey) {
      await loadDetail(itemKey, true);
    }
  }

  function renderFieldList(node, fields) {
    const nodes = [];
    for (const [label, value] of fields) {
      nodes.push(make("dt", "", label));
      nodes.push(make("dd", "", formatValue(value)));
    }
    node.replaceChildren(...nodes);
  }

  function renderLanguageChips(node, codes, expected, isExpected) {
    const list = Array.isArray(codes) ? codes : [];
    if (list.length === 0) {
      node.replaceChildren(make("span", "muted", "—"));
      return;
    }
    const expectedSet = new Set(Array.isArray(expected) ? expected : []);
    const chips = list.map((code) => {
      const text = code === null || code === undefined ? "" : String(code);
      const match = !isExpected && expectedSet.has(text);
      const className = isExpected
        ? "language-chip expected"
        : match
          ? "language-chip match"
          : "language-chip";
      return make("span", className, match ? `✓ ${text}` : text);
    });
    node.replaceChildren(...chips);
  }

  function renderDetailLanguage(item) {
    setText(
      dom.languageCheckMeta,
      `Check mode: ${formatValue(item.check_mode)} · Evidence: ${formatValue(item.evidence_source)}`,
    );
    const expected = Array.isArray(item.expected) ? item.expected : [];
    const audio = Array.isArray(item.audio) ? item.audio : [];
    const subtitles = Array.isArray(item.subtitles) ? item.subtitles : [];
    renderLanguageChips(dom.languageExpected, expected, [], true);
    renderLanguageChips(dom.languageAudio, audio, expected, false);
    renderLanguageChips(dom.languageSubtitles, subtitles, expected, false);
    if (audio.length === 0 && subtitles.length === 0) {
      setText(dom.languageHint, "No language evidence recorded. Run Re-check now.");
      dom.languageHint.classList.remove("hidden");
    } else {
      setText(dom.languageHint, "");
      dom.languageHint.classList.add("hidden");
    }
  }

  function renderDetailSummary(item) {
    renderFieldList(dom.detailSummaryFields, [
      ["State", `${stateLabel(item.state)} (${item.state})`],
      ["Verdict", item.verdict],
      ["Reason", item.reason],
      ["Updated", formatTime(item.updated_at)],
    ]);
  }

  function renderDetail(data) {
    const item = data.item;
    if (!item) {
      return;
    }
    state.detailKey = item.item_key;
    state.detailItem = item;
    setText(dom.detailTitle, item.title);
    renderDetailLanguage(item);
    renderDetailSummary(item);
    renderDetailFields(item);
    renderDetailFiles(Array.isArray(data.files) ? data.files : []);
    renderDetailActions(Array.isArray(data.actions) ? data.actions : []);
    dom.itemDetail.classList.remove("hidden");
    updateItemButtons();
  }

  function renderDetailFields(item) {
    renderFieldList(dom.detailFields, [
      ["Item key", item.item_key],
      ["Instance", item.instance],
      ["Kind", item.kind],
      ["Media ID", item.media_id],
      ["Episode", item.episode_label],
      ["Path", item.path],
      ["Probe retries", item.probe_retries],
      ["Remediation attempts", item.remediation_attempts],
      ["Guard stops", item.guard_stops],
      [
        "Next action",
        item.next_action_at === null || item.next_action_at === undefined
          ? null
          : formatTime(item.next_action_at),
      ],
      ["Cache incomplete", item.cache_incomplete ? "yes" : "no"],
      ["Annotation", item.annotation],
    ]);
  }

  function renderDetailFiles(files) {
    if (files.length === 0) {
      dom.detailFiles.replaceChildren(make("p", "muted", "No file checks recorded."));
      return;
    }
    const table = document.createElement("table");
    const thead = document.createElement("thead");
    const headRow = document.createElement("tr");
    for (const label of [
      "Fingerprint",
      "Verdict",
      "Reason",
      "Source",
      "Audio",
      "Subtitles",
      "Corroboration",
      "Time",
    ]) {
      headRow.appendChild(make("th", "", label));
    }
    thead.appendChild(headRow);
    const tbody = document.createElement("tbody");
    for (const file of files) {
      const row = document.createElement("tr");
      row.appendChild(td(file.file_fingerprint));
      row.appendChild(td(file.verdict));
      row.appendChild(td(file.reason));
      row.appendChild(td(file.evidence_source));
      row.appendChild(td(file.audio));
      row.appendChild(td(file.subtitles));
      row.appendChild(detailCell(file.corroboration_json));
      row.appendChild(td(formatTime(file.at)));
      tbody.appendChild(row);
    }
    table.append(thead, tbody);
    dom.detailFiles.replaceChildren(table);
  }

  function renderDetailActions(actions) {
    if (actions.length === 0) {
      dom.detailActions.replaceChildren(make("p", "muted", "No actions recorded."));
      return;
    }
    const table = document.createElement("table");
    const thead = document.createElement("thead");
    const headRow = document.createElement("tr");
    for (const label of ["Time", "Attempt", "Step", "Outcome", "Detail"]) {
      headRow.appendChild(make("th", "", label));
    }
    thead.appendChild(headRow);
    const tbody = document.createElement("tbody");
    for (const action of actions) {
      const row = document.createElement("tr");
      row.appendChild(td(formatTime(action.at)));
      row.appendChild(td(action.attempt_no));
      row.appendChild(td(action.step));
      row.appendChild(td(action.outcome));
      row.appendChild(detailCell(action.detail_json));
      tbody.appendChild(row);
    }
    table.append(thead, tbody);
    dom.detailActions.replaceChildren(table);
  }

  function hideDetail() {
    state.detailKey = null;
    state.detailItem = null;
    state.detailRequestId += 1;
    state.selectedItemKey = null;
    dom.itemDetail.classList.add("hidden");
    setText(dom.detailTitle, "Item detail");
    dom.languageCheckMeta.replaceChildren();
    dom.languageExpected.replaceChildren();
    dom.languageAudio.replaceChildren();
    dom.languageSubtitles.replaceChildren();
    setText(dom.languageHint, "");
    dom.languageHint.classList.add("hidden");
    dom.detailSummaryFields.replaceChildren();
    dom.detailTechnical.open = false;
    dom.detailFields.replaceChildren();
    dom.detailFiles.replaceChildren();
    dom.detailActions.replaceChildren();
    setText(dom.detailNotice, "");
  }

  function updateItemButtons() {
    const busy = state.actionBusy;
    dom.recheckBtn.disabled = busy;
    dom.forceBtn.disabled = busy;
    dom.deleteBtn.disabled = busy;
    syncSelectionUi();
  }

  function setItemBusy(busy) {
    state.actionBusy = busy;
    updateItemButtons();
  }

  function notificationSummary(prefix, notifications) {
    const lead = prefix ? `${prefix} ` : "";
    if (!Array.isArray(notifications) || notifications.length === 0) {
      return `${lead}No notifications.`;
    }
    const parts = notifications.map((entry) => {
      const actions =
        Array.isArray(entry.actions) && entry.actions.length > 0
          ? ` [${entry.actions.join(", ")}]`
          : "";
      const reason = entry.reason ? ` (${entry.reason})` : "";
      return `${entry.event}: ${entry.state}${reason}${actions}`;
    });
    return `${lead}${parts.join("; ")}`;
  }

  function openDeleteDialog(itemKey, title) {
    state.pendingDeleteKey = itemKey;
    setText(dom.deleteDialogText, `Item: ${title}`);
    dom.deleteConfirmInput.value = "";
    dom.deleteConfirmBtn.disabled = true;
    dom.deleteCancelBtn.disabled = false;
    setText(dom.deleteDialogError, "");
    if (typeof dom.deleteDialog.showModal === "function") {
      dom.deleteDialog.showModal();
    } else {
      dom.deleteDialog.setAttribute("open", "");
    }
    dom.deleteConfirmInput.focus();
  }

  function closeDeleteDialog() {
    if (typeof dom.deleteDialog.close === "function" && dom.deleteDialog.open) {
      dom.deleteDialog.close();
    } else {
      dom.deleteDialog.removeAttribute("open");
    }
    state.pendingDeleteKey = null;
    dom.deleteConfirmInput.value = "";
    dom.deleteConfirmBtn.disabled = true;
    dom.deleteCancelBtn.disabled = false;
    setText(dom.deleteDialogError, "");
  }

  async function loadOverrides() {
    const data = await api("/api/overrides");
    renderOverrides(data);
  }

  function updateModeWarning() {
    dom.modeWarning.classList.toggle("hidden", dom.modeSelect.value !== "enforce");
  }

  function renderOverrides(data) {
    const currentMode =
      data.mode_override === null || data.mode_override === undefined
        ? "inherit"
        : data.mode_override;
    if (document.activeElement !== dom.modeSelect) {
      dom.modeSelect.value = currentMode;
    }
    updateModeWarning();

    const overrides = Array.isArray(data.overrides) ? data.overrides : [];
    if (overrides.length === 0) {
      emptyTable(dom.overridesTbody, 9, "No live overrides.");
      return;
    }
    const rows = overrides.map((entry) => {
      const row = document.createElement("tr");
      row.appendChild(td(entry.scope));
      row.appendChild(td(entry.instance || "—"));
      row.appendChild(td(entry.kind));
      row.appendChild(td(entry.match_type));
      row.appendChild(td(entry.match_value));
      row.appendChild(
        td(Array.isArray(entry.languages) && entry.languages.length > 0 ? entry.languages.join(", ") : "—"),
      );
      row.appendChild(td(entry.check_mode || "—"));
      row.appendChild(td(formatTime(entry.updated_at)));
      const actionsCell = document.createElement("td");
      const deleteButton = make("button", "danger", "Delete");
      deleteButton.type = "button";
      deleteButton.addEventListener("click", () => {
        void deleteOverride(entry.id, deleteButton);
      });
      actionsCell.appendChild(deleteButton);
      row.appendChild(actionsCell);
      return row;
    });
    dom.overridesTbody.replaceChildren(...rows);
  }

  async function deleteOverride(id, button) {
    if (button) {
      button.disabled = true;
    }
    clearBanner();
    try {
      await api(`/api/overrides/${encodeURIComponent(id)}`, { method: "DELETE" });
      await loadOverrides();
    } catch (error) {
      if (error.status !== 401) {
        showError(error.message || "Failed to delete override");
      }
      if (button) {
        button.disabled = false;
      }
    }
  }

  function updateOverrideScope() {
    const isInstance = dom.overrideScope.value === "instance";
    dom.overrideInstanceField.classList.toggle("hidden", !isInstance);
    dom.overrideInstance.disabled = !isInstance;
    if (!isInstance) {
      dom.overrideInstance.value = "";
    }
  }

  async function loadActions() {
    const data = await api("/api/actions?limit=100");
    renderActions(Array.isArray(data.actions) ? data.actions : []);
  }

  function renderActions(actions) {
    if (actions.length === 0) {
      emptyTable(dom.actionsTbody, 9, "No actions recorded.");
      return;
    }
    const rows = actions.map((action) => {
      const row = document.createElement("tr");
      row.appendChild(td(formatTime(action.at)));
      row.appendChild(td(action.item_key));
      row.appendChild(td(action.title));
      row.appendChild(td(action.instance));
      row.appendChild(td(action.kind));
      row.appendChild(td(action.attempt_no));
      row.appendChild(td(action.step));
      row.appendChild(td(action.outcome));
      row.appendChild(detailCell(action.detail_json));
      return row;
    });
    dom.actionsTbody.replaceChildren(...rows);
  }

  function setInputNumber(node, value) {
    node.value = value === null || value === undefined ? "" : String(value);
  }

  function parseCategoryList(raw) {
    const trimmed = raw.trim();
    if (!trimmed) {
      return [];
    }
    const categories = [];
    for (const part of trimmed.split(",")) {
      const token = part.trim();
      if (!token) {
        continue;
      }
      if (!/^\d+$/.test(token)) {
        return null;
      }
      const value = Number(token);
      if (!Number.isSafeInteger(value)) {
        return null;
      }
      categories.push(value);
    }
    return categories;
  }

  function parsePathMap(raw) {
    const map = {};
    for (const line of raw.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (!trimmed) {
        continue;
      }
      const equals = trimmed.indexOf("=");
      if (equals === -1) {
        return null;
      }
      const source = trimmed.slice(0, equals).trim();
      const target = trimmed.slice(equals + 1).trim();
      if (!source || !target) {
        return null;
      }
      map[source] = target;
    }
    return map;
  }

  function parseIntegerInput(node, label, errors) {
    const raw = node.value.trim();
    if (!/^\d+$/.test(raw)) {
      errors.push(`${label} must be a non-negative whole number.`);
      return 0;
    }
    const value = Number(raw);
    if (!Number.isSafeInteger(value)) {
      errors.push(`${label} must be a safe whole number.`);
      return 0;
    }
    return value;
  }

  function renderWebhookPaths(server) {
    const template = server.webhook_path_template || "/webhook/{instance_name}";
    const nodes = [make("p", "muted", `Webhook path template: ${template}`)];
    const paths = Array.isArray(server.webhook_paths) ? server.webhook_paths : [];
    if (paths.length === 0) {
      nodes.push(make("p", "muted", "No configured instances."));
    } else {
      for (const entry of paths) {
        const row = make("div", "settings-path-row");
        row.appendChild(make("span", "settings-path-instance", entry.instance));
        row.appendChild(make("code", "", entry.path));
        nodes.push(row);
      }
    }
    dom.settingsWebhookPaths.replaceChildren(...nodes);
  }

  function renderSettings(data) {
    const server = data.server || {};
    const pathMap = data.path_map || {};
    const language = data.language || {};
    const engine = data.engine || {};
    const probe = data.probe || {};
    const remediation = data.remediation || {};
    const polling = data.polling || {};
    const forceImport = data.force_import || {};
    const notify = data.notify || {};
    const hydra = data.hydra || {};

    dom.settingsWebhookToken.value = "";
    dom.settingsWebhookToken.placeholder = server.webhook_token_set
      ? "Token is set; leave blank to keep"
      : "No token set";
    dom.settingsWebhookClear.checked = false;
    renderWebhookPaths(server);

    dom.settingsPathMap.value = Object.entries(pathMap)
      .map(([source, target]) => `${source} = ${target}`)
      .join("\n");

    state.settingsDerivationStrategy = language.derivation_strategy || "profile_or_config";
    dom.settingsLanguageDefault.value = Array.isArray(language.default_languages)
      ? language.default_languages.join(", ")
      : "";
    dom.settingsLanguageOriginal.checked = Boolean(language.use_original_language_fallback);
    dom.settingsLanguageForced.checked = Boolean(language.accept_forced_subtitles);
    dom.settingsLanguageHi.checked = Boolean(language.accept_hearing_impaired);
    dom.settingsLanguageDefaultStream.checked = Boolean(language.require_default_stream_match);
    dom.settingsLanguageChinese.value = language.chinese_family || "macrolanguage";

    dom.settingsEngineMode.value = engine.mode || "dry_run";
    dom.settingsEngineCheckMode.value = engine.check_mode || "any";
    setInputNumber(dom.settingsEngineUnknownRetries, engine.unknown_retries);
    setInputNumber(dom.settingsEngineProbeRetryDelay, engine.probe_retry_delay_secs);
    setInputNumber(dom.settingsEngineMaxAttempts, engine.max_attempts);
    setInputNumber(dom.settingsEngineAttemptCooldown, engine.attempt_cooldown_secs);
    setInputNumber(dom.settingsEnginePostFailureDelay, engine.post_failure_search_delay_secs);
    setInputNumber(dom.settingsEngineSearchGrabDelay, engine.search_grab_delay_secs);
    setInputNumber(dom.settingsEngineCommandPollInterval, engine.command_poll_interval_secs);
    setInputNumber(dom.settingsEngineCommandPollMax, engine.command_poll_max_attempts);
    setInputNumber(dom.settingsEngineLease, engine.lease_secs);

    dom.settingsProbeEnabled.checked = Boolean(probe.enabled);
    setInputNumber(dom.settingsProbeTimeout, probe.timeout_secs);
    setInputNumber(dom.settingsProbeConcurrency, probe.concurrency);
    dom.settingsProbeExtensions.value = Array.isArray(probe.extensions)
      ? probe.extensions.join(", ")
      : "";
    dom.settingsProbeMediainfo.checked = Boolean(probe.allow_mediainfo_fallback);
    dom.settingsProbeFilename.checked = Boolean(probe.allow_filename_fallback);

    dom.settingsRemediationMarkFailed.checked = Boolean(remediation.mark_failed);
    dom.settingsRemediationDelete.checked = Boolean(remediation.delete_wrong_file);
    dom.settingsRemediationArrSearch.checked = Boolean(remediation.arr_search);
    dom.settingsRemediationHydra.checked = Boolean(remediation.hydra_fallback);

    dom.settingsPollingEnabled.checked = Boolean(polling.enabled);
    dom.settingsForceImportEnabled.checked = Boolean(forceImport.enabled);
    dom.settingsForceImportEnforce.checked = Boolean(forceImport.enforce);
    setInputNumber(dom.settingsPollingInterval, polling.interval_secs);
    setInputNumber(dom.settingsPollingLookback, polling.initial_lookback_hours);

    dom.settingsNotifyUrl.value = notify.url || "";
    setInputNumber(dom.settingsNotifyTimeout, notify.timeout_secs);

    dom.settingsHydraEnabled.checked = Boolean(hydra.enabled);
    dom.settingsHydraBaseUrl.value = hydra.base_url || "";
    dom.settingsHydraApiKey.value = "";
    dom.settingsHydraApiKey.placeholder = hydra.api_key_set
      ? "API key is set; leave blank to keep"
      : "API key required when enabled";
    dom.settingsHydraTvCategories.value = Array.isArray(hydra.tv_categories)
      ? hydra.tv_categories.join(", ")
      : "";
    dom.settingsHydraMovieCategories.value = Array.isArray(hydra.movie_categories)
      ? hydra.movie_categories.join(", ")
      : "";
  }

  async function loadSettings() {
    setText(dom.settingsStatus, "");
    setText(dom.settingsError, "");
    try {
      const data = await api("/api/settings");
      renderSettings(data);
    } catch (error) {
      if (error.status !== 401) {
        setText(dom.settingsError, error.message || "Failed to load settings");
      }
    }
  }

  function buildSettingsPayload() {
    const pathMap = parsePathMap(dom.settingsPathMap.value);
    if (pathMap === null) {
      return { error: "Each path map line must use source = target." };
    }
    const tvCategories = parseCategoryList(dom.settingsHydraTvCategories.value);
    if (tvCategories === null) {
      return { error: "Hydra TV categories must be comma-separated integers." };
    }
    const movieCategories = parseCategoryList(dom.settingsHydraMovieCategories.value);
    if (movieCategories === null) {
      return { error: "Hydra movie categories must be comma-separated integers." };
    }
    const errors = [];
    const engine = {
      mode: dom.settingsEngineMode.value,
      check_mode: dom.settingsEngineCheckMode.value,
      unknown_retries: parseIntegerInput(
        dom.settingsEngineUnknownRetries,
        "Unknown retries",
        errors,
      ),
      probe_retry_delay_secs: parseIntegerInput(
        dom.settingsEngineProbeRetryDelay,
        "Probe retry delay",
        errors,
      ),
      max_attempts: parseIntegerInput(dom.settingsEngineMaxAttempts, "Max attempts", errors),
      attempt_cooldown_secs: parseIntegerInput(
        dom.settingsEngineAttemptCooldown,
        "Attempt cooldown",
        errors,
      ),
      post_failure_search_delay_secs: parseIntegerInput(
        dom.settingsEnginePostFailureDelay,
        "Post-failure search delay",
        errors,
      ),
      search_grab_delay_secs: parseIntegerInput(
        dom.settingsEngineSearchGrabDelay,
        "Search grab delay",
        errors,
      ),
      command_poll_interval_secs: parseIntegerInput(
        dom.settingsEngineCommandPollInterval,
        "Command poll interval",
        errors,
      ),
      command_poll_max_attempts: parseIntegerInput(
        dom.settingsEngineCommandPollMax,
        "Command poll max attempts",
        errors,
      ),
      lease_secs: parseIntegerInput(dom.settingsEngineLease, "Lease", errors),
    };
    const probe = {
      enabled: dom.settingsProbeEnabled.checked,
      timeout_secs: parseIntegerInput(dom.settingsProbeTimeout, "Probe timeout", errors),
      concurrency: parseIntegerInput(dom.settingsProbeConcurrency, "Probe concurrency", errors),
      extensions: parseLanguageList(dom.settingsProbeExtensions.value),
      allow_mediainfo_fallback: dom.settingsProbeMediainfo.checked,
      allow_filename_fallback: dom.settingsProbeFilename.checked,
    };
    const polling = {
      enabled: dom.settingsPollingEnabled.checked,
      interval_secs: parseIntegerInput(dom.settingsPollingInterval, "Polling interval", errors),
      initial_lookback_hours: parseIntegerInput(
        dom.settingsPollingLookback,
        "Initial lookback",
        errors,
      ),
    };
    const notify = {
      url: dom.settingsNotifyUrl.value.trim(),
      timeout_secs: parseIntegerInput(dom.settingsNotifyTimeout, "Notify timeout", errors),
    };
    if (errors.length > 0) {
      return { error: errors[0] };
    }
    const webhookToken = dom.settingsWebhookToken.value;
    const hydraApiKey = dom.settingsHydraApiKey.value;
    return {
      payload: {
        webhook_token: webhookToken || null,
        clear_webhook_token: dom.settingsWebhookClear.checked,
        path_map: pathMap,
        language: {
          derivation_strategy: state.settingsDerivationStrategy || "profile_or_config",
          default_languages: parseLanguageList(dom.settingsLanguageDefault.value),
          use_original_language_fallback: dom.settingsLanguageOriginal.checked,
          accept_forced_subtitles: dom.settingsLanguageForced.checked,
          accept_hearing_impaired: dom.settingsLanguageHi.checked,
          require_default_stream_match: dom.settingsLanguageDefaultStream.checked,
          chinese_family: dom.settingsLanguageChinese.value,
        },
        engine,
        probe,
        remediation: {
          mark_failed: dom.settingsRemediationMarkFailed.checked,
          delete_wrong_file: dom.settingsRemediationDelete.checked,
          arr_search: dom.settingsRemediationArrSearch.checked,
          hydra_fallback: dom.settingsRemediationHydra.checked,
        },
        polling,
        notify,
        force_import: {
          enabled: dom.settingsForceImportEnabled.checked,
          enforce: dom.settingsForceImportEnforce.checked,
        },
        hydra: {
          enabled: dom.settingsHydraEnabled.checked,
          base_url: dom.settingsHydraBaseUrl.value.trim(),
          api_key: hydraApiKey || null,
          tv_categories: tvCategories,
          movie_categories: movieCategories,
        },
      },
    };
  }

  async function saveSettings() {
    clearBanner();
    setText(dom.settingsError, "");
    setText(dom.settingsStatus, "");
    const built = buildSettingsPayload();
    if (built.error) {
      setText(dom.settingsError, built.error);
      return;
    }
    dom.settingsSaveBtn.disabled = true;
    setText(dom.settingsStatus, "Saving settings...");
    try {
      const data = await api("/api/settings", { method: "PUT", body: built.payload });
      renderSettings(data);
      setText(dom.settingsStatus, "Settings saved.");
    } catch (error) {
      if (error.status !== 401) {
        setText(dom.settingsStatus, "");
        setText(dom.settingsError, error.message || "Failed to save settings");
      }
    } finally {
      dom.settingsSaveBtn.disabled = false;
    }
  }

  function bindEvents() {
    dom.loginForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      setText(dom.loginError, "");
      const username = dom.loginUsername.value.trim();
      const password = dom.loginPassword.value;
      if (!username || !password) {
        setText(dom.loginError, "Enter username and password.");
        return;
      }
      const submit = dom.loginForm.querySelector('button[type="submit"]');
      if (submit) {
        submit.disabled = true;
      }
      try {
        const session = await api("/api/auth/login", {
          method: "POST",
          body: { username, password },
        });
        state.csrfToken = session.csrf_token;
        state.username = session.username;
        dom.loginPassword.value = "";
        setText(dom.loginError, "");
        await enterApp();
      } catch (error) {
        setText(dom.loginError, error.message || "Login failed");
      } finally {
        if (submit) {
          submit.disabled = false;
        }
      }
    });

    dom.logoutBtn.addEventListener("click", async () => {
      dom.logoutBtn.disabled = true;
      try {
        await api("/api/auth/logout", { method: "POST" });
      } catch (_error) {
        // The session is gone even if the request returned an error.
      } finally {
        dom.logoutBtn.disabled = false;
        showLogin("");
      }
    });

    for (const button of dom.tabButtons) {
      button.addEventListener("click", () => {
        void switchTab(button.dataset.tab);
      });
    }

    dom.pollNowBtn.addEventListener("click", async () => {
      clearBanner();
      dom.pollNowBtn.disabled = true;
      setText(dom.pollStatus, "");
      try {
        await api("/api/poll/now", { method: "POST" });
        setText(dom.pollStatus, "Poll triggered");
      } catch (error) {
        if (error.status !== 401) {
          showError(error.message || "Failed to trigger poll");
        }
      } finally {
        dom.pollNowBtn.disabled = false;
      }
    });

    dom.scanLibraryBtn.addEventListener("click", async () => {
      if (state.libraryScanBusy) {
        return;
      }
      clearBanner();
      state.libraryScanBusy = true;
      dom.scanLibraryBtn.disabled = true;
      setText(dom.libraryScanStatus, "Scanning library...");
      try {
        await api("/api/library/scan", { method: "POST" });
        let status = null;
        while (true) {
          status = await api("/api/library/scan/status");
          if (!status.running) {
            break;
          }
          await new Promise((resolve) => window.setTimeout(resolve, 1000));
        }
        const data = status.report;
        if (!data) {
          setText(dom.libraryScanStatus, "Library scan finished.");
        } else {
          const summary = `Library scan: ${data.scanned || 0} scanned, ${data.created || 0} created, ${data.revived || 0} revived, ${data.unchanged || 0} unchanged, ${data.failed || 0} failed.`;
          const errors = Array.isArray(data.instances)
            ? data.instances
                .filter((entry) => entry && typeof entry.error === "string" && entry.error)
                .map((entry) => `${entry.instance}: ${entry.error}`)
            : [];
          if (errors.length > 0) {
            setText(dom.libraryScanStatus, `${summary} Errors: ${errors.join("; ")}`);
          } else {
            setText(dom.libraryScanStatus, summary);
          }
        }
        await refreshActiveView(false);
      } catch (error) {
        if (error.status !== 401) {
          setText(dom.libraryScanStatus, "");
          showError(error.message || "Failed to scan library");
        }
      } finally {
        state.libraryScanBusy = false;
        dom.scanLibraryBtn.disabled = false;
      }
    });

    dom.itemsFilterForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      state.itemsOffset = 0;
      clearPageSelection();
      clearBanner();
      await refreshActiveView(true);
    });

    dom.filterResetBtn.addEventListener("click", async () => {
      dom.filterInstance.value = "";
      dom.filterState.value = "";
      dom.filterVerdict.value = "";
      state.itemsOffset = 0;
      clearPageSelection();
      clearBanner();
      await refreshActiveView(true);
    });

    dom.itemsPrevBtn.addEventListener("click", async () => {
      if (state.itemsOffset <= 0) {
        return;
      }
      state.itemsOffset = Math.max(0, state.itemsOffset - ITEMS_PAGE_SIZE);
      clearPageSelection();
      clearBanner();
      await refreshActiveView(true);
    });

    dom.itemsNextBtn.addEventListener("click", async () => {
      state.itemsOffset += ITEMS_PAGE_SIZE;
      clearPageSelection();
      clearBanner();
      await refreshActiveView(true);
    });

    dom.itemsSelectAll.addEventListener("change", () => {
      if (state.bulkBusy || state.actionBusy) {
        syncSelectionUi();
        return;
      }
      const selectAll = dom.itemsSelectAll.checked;
      for (const item of state.pageItems) {
        if (selectAll) {
          state.selectedItemKeys.add(item.item_key);
        } else {
          state.selectedItemKeys.delete(item.item_key);
        }
      }
      syncSelectionUi();
    });

    dom.bulkRecheckBtn.addEventListener("click", () => {
      void runBulkAction("recheck");
    });

    dom.bulkForceBtn.addEventListener("click", () => {
      void runBulkAction("force");
    });

    dom.detailCloseBtn.addEventListener("click", () => {
      hideDetail();
      updateSelectedRow();
    });

    dom.recheckBtn.addEventListener("click", async () => {
      const key = state.detailKey;
      if (!key || state.actionBusy) {
        return;
      }
      clearBanner();
      setItemBusy(true);
      setText(dom.detailNotice, "Running re-check...");
      try {
        const data = await api(`/api/items/${encodeURIComponent(key)}/recheck`, {
          method: "POST",
        });
        setText(dom.detailNotice, notificationSummary("Re-check complete.", data.notifications));
        await refreshDetailIfSelected(key);
        await loadItems();
      } catch (error) {
        if (error.status !== 401) {
          const message = error.message || "Re-check failed";
          setText(dom.detailNotice, message);
          showError(message);
        }
      } finally {
        setItemBusy(false);
      }
    });

    dom.forceBtn.addEventListener("click", async () => {
      const key = state.detailKey;
      if (!key || state.actionBusy) {
        return;
      }
      const confirmed = window.confirm(
        "Force a remediation round for this item now? Guards and attempt caps still apply.",
      );
      if (!confirmed) {
        return;
      }
      clearBanner();
      setItemBusy(true);
      setText(dom.detailNotice, "Running force remediation...");
      try {
        const data = await api(`/api/items/${encodeURIComponent(key)}/force-remediate`, {
          method: "POST",
        });
        setText(
          dom.detailNotice,
          notificationSummary("Force remediation complete.", data.notifications),
        );
        await refreshDetailIfSelected(key);
        await loadItems();
      } catch (error) {
        if (error.status !== 401) {
          const message = error.message || "Force remediation failed";
          setText(dom.detailNotice, message);
          showError(message);
        }
      } finally {
        setItemBusy(false);
      }
    });

    dom.deleteBtn.addEventListener("click", () => {
      const detail = state.detailItem;
      if (!detail || !detail.item_key || state.actionBusy) {
        return;
      }
      openDeleteDialog(detail.item_key, detail.title || detail.item_key);
    });

    dom.deleteConfirmInput.addEventListener("input", () => {
      dom.deleteConfirmBtn.disabled = dom.deleteConfirmInput.value !== DELETE_CONFIRM;
    });

    dom.deleteCancelBtn.addEventListener("click", () => {
      closeDeleteDialog();
    });

    dom.deleteDialog.addEventListener("close", () => {
      state.pendingDeleteKey = null;
      dom.deleteConfirmInput.value = "";
      dom.deleteConfirmBtn.disabled = true;
      dom.deleteCancelBtn.disabled = false;
      setText(dom.deleteDialogError, "");
    });

    dom.deleteDialogForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      const key = state.pendingDeleteKey;
      if (!key || state.actionBusy) {
        return;
      }
      if (dom.deleteConfirmInput.value !== DELETE_CONFIRM) {
        setText(dom.deleteDialogError, "Type DELETE to confirm.");
        return;
      }
      setText(dom.deleteDialogError, "");
      setItemBusy(true);
      dom.deleteConfirmBtn.disabled = true;
      dom.deleteCancelBtn.disabled = true;
      try {
        const data = await api(`/api/items/${encodeURIComponent(key)}/delete-file`, {
          method: "POST",
          body: { confirm: DELETE_CONFIRM },
        });
        closeDeleteDialog();
        const outcome = data && data.outcome ? data.outcome : "unknown";
        const message = data && data.message ? data.message : "";
        setText(
          dom.detailNotice,
          `Delete file outcome: ${outcome}${message ? ` — ${message}` : ""}`,
        );
        await refreshDetailIfSelected(key);
        await loadItems();
      } catch (error) {
        if (error.status !== 401) {
          const message = error.message || "Delete request failed";
          setText(dom.deleteDialogError, message);
          showError(message);
        }
      } finally {
        dom.deleteConfirmBtn.disabled = dom.deleteConfirmInput.value !== DELETE_CONFIRM;
        dom.deleteCancelBtn.disabled = false;
        setItemBusy(false);
      }
    });

    dom.instanceForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      await saveInstance();
    });

    dom.instanceResetBtn.addEventListener("click", () => {
      resetInstanceForm();
      setText(dom.instanceFormError, "");
    });

    dom.instanceTestBtn.addEventListener("click", () => {
      void testInstance();
    });

    dom.instanceDeleteConfirmInput.addEventListener("input", () => {
      dom.instanceDeleteConfirmBtn.disabled =
        dom.instanceDeleteConfirmInput.value !== DELETE_CONFIRM;
    });

    dom.instanceDeleteCancelBtn.addEventListener("click", () => {
      closeInstanceDeleteDialog();
    });

    dom.instanceDeleteDialog.addEventListener("close", () => {
      state.pendingDeleteInstance = null;
      dom.instanceDeleteConfirmInput.value = "";
      dom.instanceDeleteConfirmBtn.disabled = true;
      dom.instanceDeleteCancelBtn.disabled = false;
      setText(dom.instanceDeleteDialogError, "");
    });

    dom.instanceDeleteDialogForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      const name = state.pendingDeleteInstance;
      if (!name) {
        return;
      }
      if (dom.instanceDeleteConfirmInput.value !== DELETE_CONFIRM) {
        setText(dom.instanceDeleteDialogError, "Type DELETE to confirm.");
        return;
      }
      setText(dom.instanceDeleteDialogError, "");
      dom.instanceDeleteConfirmBtn.disabled = true;
      dom.instanceDeleteCancelBtn.disabled = true;
      try {
        await api(`/api/instances/${encodeURIComponent(name)}`, { method: "DELETE" });
        closeInstanceDeleteDialog();
        if (state.editingInstanceName === name) {
          resetInstanceForm();
        }
        await loadInstances();
      } catch (error) {
        if (error.status !== 401) {
          const message = error.message || "Failed to delete instance";
          setText(dom.instanceDeleteDialogError, message);
          showError(message);
        }
      } finally {
        dom.instanceDeleteConfirmBtn.disabled =
          dom.instanceDeleteConfirmInput.value !== DELETE_CONFIRM;
        dom.instanceDeleteCancelBtn.disabled = false;
      }
    });

    dom.modeSelect.addEventListener("change", updateModeWarning);

    dom.modeApplyBtn.addEventListener("click", async () => {
      const mode = dom.modeSelect.value;
      clearBanner();
      dom.modeApplyBtn.disabled = true;
      setText(dom.modeMessage, "");
      try {
        const data = await api("/api/overrides/mode", {
          method: "POST",
          body: { mode },
        });
        renderOverrides(data);
        setText(dom.modeMessage, `Mode override saved: ${mode}`);
      } catch (error) {
        if (error.status !== 401) {
          setText(dom.modeMessage, error.message || "Failed to update mode");
        }
      } finally {
        dom.modeApplyBtn.disabled = false;
      }
    });

    dom.settingsForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      await saveSettings();
    });

    dom.overrideScope.addEventListener("change", updateOverrideScope);

    dom.overrideForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      clearBanner();
      setText(dom.overrideError, "");
      const scope = dom.overrideScope.value;
      const kind = dom.overrideKind.value;
      const matchType = dom.overrideMatchType.value;
      const matchValue = dom.overrideMatchValue.value.trim();
      if (!matchValue) {
        setText(dom.overrideError, "Match value is required.");
        return;
      }
      const payload = {
        scope,
        kind,
        match_type: matchType,
        match_value: matchValue,
      };
      if (scope === "instance") {
        const instance = dom.overrideInstance.value.trim();
        if (!instance) {
          setText(dom.overrideError, "Instance is required for instance scope.");
          return;
        }
        payload.instance = instance;
      }
      const languages = dom.overrideLanguages.value
        .split(",")
        .map((code) => code.trim())
        .filter((code) => code.length > 0);
      if (languages.length > 0) {
        payload.languages = languages;
      }
      const checkMode = dom.overrideCheckMode.value;
      if (checkMode) {
        payload.check_mode = checkMode;
      }
      if (languages.length === 0 && !checkMode) {
        setText(dom.overrideError, "Provide languages or a check mode.");
        return;
      }
      const submit = dom.overrideForm.querySelector('button[type="submit"]');
      if (submit) {
        submit.disabled = true;
      }
      try {
        await api("/api/overrides", { method: "POST", body: payload });
        setText(dom.overrideError, "");
        dom.overrideMatchValue.value = "";
        dom.overrideLanguages.value = "";
        dom.overrideCheckMode.value = "";
        await loadOverrides();
      } catch (error) {
        if (error.status !== 401) {
          setText(dom.overrideError, error.message || "Failed to save override");
        }
      } finally {
        if (submit) {
          submit.disabled = false;
        }
      }
    });
  }

  async function init() {
    bindEvents();
    updateOverrideScope();
    updateModeWarning();
    try {
      const session = await api("/api/auth/session");
      if (session && session.authenticated) {
        state.csrfToken = session.csrf_token;
        state.username = session.username;
        await enterApp();
      } else {
        showLogin("");
      }
    } catch (error) {
      if (error.status !== 401) {
        showLogin("Unable to reach the server. Check your connection.");
      }
    }
  }

  void init();
})();
