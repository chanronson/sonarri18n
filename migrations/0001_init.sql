CREATE TABLE IF NOT EXISTS items (
    pk INTEGER PRIMARY KEY AUTOINCREMENT,
    item_key TEXT NOT NULL UNIQUE,
    instance TEXT NOT NULL,
    kind TEXT NOT NULL,
    media_id INTEGER NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    episode_label TEXT,
    episode_ids_json TEXT NOT NULL DEFAULT '[]',
    file_id INTEGER,
    download_id TEXT,
    history_id INTEGER,
    path TEXT,
    size INTEGER,
    mtime_ns INTEGER,
    inode INTEGER,
    ctime_ns INTEGER,
    file_fingerprint TEXT,
    expected_json TEXT NOT NULL DEFAULT '[]',
    check_mode TEXT NOT NULL DEFAULT 'any',
    verdict TEXT,
    reason TEXT,
    evidence_source TEXT,
    corroboration_json TEXT,
    state TEXT NOT NULL,
    probe_retries INTEGER NOT NULL DEFAULT 0,
    remediation_attempts INTEGER NOT NULL DEFAULT 0,
    guard_stops INTEGER NOT NULL DEFAULT 0,
    next_action_at INTEGER,
    current_step TEXT,
    recheck_next_step TEXT,
    arr_command_id INTEGER,
    arr_search_issued_at INTEGER,
    round_started_at INTEGER,
    annotation TEXT,
    cache_incomplete INTEGER NOT NULL DEFAULT 0,
    lease_owner TEXT,
    lease_expires_at INTEGER,
    first_seen_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS file_checks (
    file_fingerprint TEXT PRIMARY KEY,
    item_pk INTEGER NOT NULL REFERENCES items(pk),
    verdict TEXT,
    reason TEXT,
    evidence_source TEXT,
    corroboration_json TEXT,
    at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_pk INTEGER NOT NULL REFERENCES items(pk),
    attempt_no INTEGER NOT NULL,
    step TEXT NOT NULL,
    outcome TEXT NOT NULL,
    detail_json TEXT NOT NULL DEFAULT '',
    at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS probe_cache (
    cache_key TEXT PRIMARY KEY,
    result_json TEXT NOT NULL,
    ffprobe_version TEXT NOT NULL,
    probed_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS notify_log (
    item_key TEXT NOT NULL,
    state TEXT NOT NULL,
    reason TEXT NOT NULL,
    sent_at INTEGER NOT NULL,
    PRIMARY KEY (item_key, state, reason)
);

CREATE INDEX IF NOT EXISTS idx_items_state_next_action ON items(state, next_action_at);
CREATE INDEX IF NOT EXISTS idx_items_state_lease ON items(state, lease_expires_at);
CREATE INDEX IF NOT EXISTS idx_actions_item_pk ON actions(item_pk, attempt_no, step);
