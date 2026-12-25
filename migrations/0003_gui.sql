CREATE TABLE IF NOT EXISTS gui_settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS gui_overrides (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  scope TEXT NOT NULL,            -- 'global' | 'instance'
  instance TEXT NOT NULL DEFAULT '',  -- '' for global; configured name for instance
  kind TEXT NOT NULL,             -- 'sonarr' | 'radarr'
  match_type TEXT NOT NULL,       -- 'id' | 'title'
  match_value TEXT NOT NULL,      -- digit id for 'id'; title for 'title'
  languages_json TEXT,            -- JSON array of normalised codes, or NULL
  check_mode TEXT,                -- 'audio'|'subtitles'|'any'|'all' or NULL
  updated_at INTEGER NOT NULL,
  UNIQUE(scope, instance, kind, match_type, match_value)
);
