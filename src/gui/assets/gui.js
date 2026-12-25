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
    itemsTbody: document.getElementById("items-tbody"),
    itemDetail: document.getElementById("item-detail"),
    detailTitle: document.getElementById("detail-title"),
    detailCloseBtn: document.getElementById("detail-close-btn"),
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
    refreshTimer: null,
    refreshing: false,
    actionBusy: false,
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
    state.actionBusy = false;
    dom.appView.classList.add("hidden");
    dom.loginView.classList.remove("hidden");
    setText(dom.loginError, message || "");
    dom.loginPassword.value = "";
    closeDeleteDialog();
    closeInstanceDeleteDialog();
    resetInstanceForm();
    hideDetail();
    clearBanner();
    setText(dom.pollStatus, "");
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
    if (!["overview", "instances", "items", "overrides", "actions"].includes(tab)) {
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
    await refreshActiveView(true);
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

  async function loadItems() {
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
    const data = await api(`/api/items?${params.toString()}`);
    renderItems(data);
  }

  function renderItems(data) {
    const items = Array.isArray(data.items) ? data.items : [];
    const total = typeof data.total === "number" ? data.total : items.length;
    setText(dom.itemsTotal, `Showing ${items.length} of ${total} items`);
    const start = items.length === 0 ? 0 : state.itemsOffset + 1;
    const end = state.itemsOffset + items.length;
    setText(dom.itemsPageInfo, total === 0 ? "0" : `${start}–${end} of ${total}`);
    dom.itemsPrevBtn.disabled = state.itemsOffset <= 0;
    dom.itemsNextBtn.disabled = state.itemsOffset + ITEMS_PAGE_SIZE >= total;

    if (items.length === 0) {
      emptyTable(dom.itemsTbody, 8, "No items match the filter.");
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
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          open();
        }
      });
      return row;
    });
    dom.itemsTbody.replaceChildren(...rows);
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

  function renderDetail(data) {
    const item = data.item;
    if (!item) {
      return;
    }
    state.detailKey = item.item_key;
    state.detailItem = item;
    setText(dom.detailTitle, item.title);
    renderDetailFields(item);
    renderDetailFiles(Array.isArray(data.files) ? data.files : []);
    renderDetailActions(Array.isArray(data.actions) ? data.actions : []);
    dom.itemDetail.classList.remove("hidden");
    updateItemButtons();
  }

  function renderDetailFields(item) {
    const fields = [
      ["Item key", item.item_key],
      ["Instance", item.instance],
      ["Kind", item.kind],
      ["Media ID", item.media_id],
      ["Title", item.title],
      ["Episode", item.episode_label],
      ["Path", item.path],
      ["State", `${stateLabel(item.state)} (${item.state})`],
      ["Verdict", item.verdict],
      ["Reason", item.reason],
      ["Evidence source", item.evidence_source],
      [
        "Expected",
        Array.isArray(item.expected) && item.expected.length > 0 ? item.expected.join(", ") : null,
      ],
      ["Check mode", item.check_mode],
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
      ["Updated", formatTime(item.updated_at)],
    ];
    const nodes = [];
    for (const [label, value] of fields) {
      nodes.push(make("dt", "", label));
      nodes.push(make("dd", "", formatValue(value)));
    }
    dom.detailFields.replaceChildren(...nodes);
  }

  function renderDetailFiles(files) {
    if (files.length === 0) {
      dom.detailFiles.replaceChildren(make("p", "muted", "No file checks recorded."));
      return;
    }
    const table = document.createElement("table");
    const thead = document.createElement("thead");
    const headRow = document.createElement("tr");
    for (const label of ["Fingerprint", "Verdict", "Reason", "Source", "Corroboration", "Time"]) {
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
  }

  function setItemBusy(busy) {
    state.actionBusy = busy;
    updateItemButtons();
  }

  function notificationSummary(prefix, notifications) {
    if (!Array.isArray(notifications) || notifications.length === 0) {
      return `${prefix} No notifications.`;
    }
    const parts = notifications.map((entry) => {
      const actions =
        Array.isArray(entry.actions) && entry.actions.length > 0
          ? ` [${entry.actions.join(", ")}]`
          : "";
      const reason = entry.reason ? ` (${entry.reason})` : "";
      return `${entry.event}: ${entry.state}${reason}${actions}`;
    });
    return `${prefix} ${parts.join("; ")}`;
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

    dom.itemsFilterForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      state.itemsOffset = 0;
      clearBanner();
      await refreshActiveView(true);
    });

    dom.filterResetBtn.addEventListener("click", async () => {
      dom.filterInstance.value = "";
      dom.filterState.value = "";
      dom.filterVerdict.value = "";
      state.itemsOffset = 0;
      clearBanner();
      await refreshActiveView(true);
    });

    dom.itemsPrevBtn.addEventListener("click", async () => {
      if (state.itemsOffset <= 0) {
        return;
      }
      state.itemsOffset = Math.max(0, state.itemsOffset - ITEMS_PAGE_SIZE);
      clearBanner();
      await refreshActiveView(true);
    });

    dom.itemsNextBtn.addEventListener("click", async () => {
      state.itemsOffset += ITEMS_PAGE_SIZE;
      clearBanner();
      await refreshActiveView(true);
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
