CREATE TABLE IF NOT EXISTS gui_instances (
  name TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  base_url TEXT NOT NULL,
  url_base TEXT NOT NULL DEFAULT '',
  api_key TEXT NOT NULL,
  default_languages_json TEXT,
  check_mode TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
