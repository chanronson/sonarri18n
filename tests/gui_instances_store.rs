use sonarri18n::store::{GuiInstanceRow, GuiInstanceSeed, GuiInstanceWrite, Store, StoreError};
use std::path::Path;

fn seed(name: &str, kind: &str, key: &str) -> GuiInstanceSeed {
    GuiInstanceSeed {
        name: name.to_string(),
        kind: kind.to_string(),
        base_url: format!("http://{name}:8989"),
        url_base: String::new(),
        api_key: key.to_string(),
        default_languages_json: None,
        check_mode: None,
    }
}

fn write(name: &str, kind: &str, key: Option<&str>) -> GuiInstanceWrite {
    GuiInstanceWrite {
        name: name.to_string(),
        kind: kind.to_string(),
        base_url: format!("http://{name}:7878"),
        url_base: "/base".to_string(),
        api_key: key.map(str::to_string),
        default_languages_json: Some("[\"en\"]".to_string()),
        check_mode: Some("audio".to_string()),
    }
}

async fn raw_pool(path: &Path) -> sqlx::SqlitePool {
    let url = format!("sqlite://{}", path.display());
    sqlx::SqlitePool::connect(&url).await.unwrap()
}

fn expected_row(name: &str, kind: &str, key: &str, now: i64) -> GuiInstanceRow {
    GuiInstanceRow {
        name: name.to_string(),
        kind: kind.to_string(),
        base_url: format!("http://{name}:8989"),
        url_base: String::new(),
        api_key: key.to_string(),
        default_languages_json: None,
        check_mode: None,
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn migration_0004_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let now = 1_700_000_000_000;

    {
        let store = Store::open(&path).await.unwrap();
        let raw = raw_pool(&path).await;
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?")
                .bind("gui_instances")
                .fetch_one(&raw)
                .await
                .unwrap();
        assert_eq!(count, 1, "missing gui_instances table");
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('gui_instances')")
                .fetch_all(&raw)
                .await
                .unwrap();
        for column in [
            "name",
            "kind",
            "base_url",
            "url_base",
            "api_key",
            "default_languages_json",
            "check_mode",
            "created_at",
            "updated_at",
        ] {
            assert!(
                columns.iter().any(|c| c == column),
                "missing column {column}"
            );
        }
        raw.close().await;
        store
            .upsert_gui_instance(&write("sonarr-main", "sonarr", Some("key-1")), now)
            .await
            .unwrap();
    }

    let reopened = Store::open(&path).await.unwrap();
    let row = reopened.get_gui_instance("sonarr-main").await.unwrap();
    assert_eq!(row, Some(write_row("sonarr-main", "sonarr", "key-1", now)));
}

fn write_row(name: &str, kind: &str, key: &str, now: i64) -> GuiInstanceRow {
    GuiInstanceRow {
        name: name.to_string(),
        kind: kind.to_string(),
        base_url: format!("http://{name}:7878"),
        url_base: "/base".to_string(),
        api_key: key.to_string(),
        default_languages_json: Some("[\"en\"]".to_string()),
        check_mode: Some("audio".to_string()),
        created_at: now,
        updated_at: now,
    }
}

#[tokio::test]
async fn seed_inserts_once_then_ignores_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now = 1_700_000_000_000;

    let seeds = vec![
        seed("sonarr-main", "sonarr", "s-key"),
        seed("radarr-main", "radarr", "r-key"),
    ];
    assert!(store
        .seed_gui_instances_if_needed(&seeds, now)
        .await
        .unwrap());
    assert_eq!(
        store.list_gui_instances().await.unwrap(),
        vec![
            expected_row("radarr-main", "radarr", "r-key", now),
            expected_row("sonarr-main", "sonarr", "s-key", now),
        ]
    );
    assert_eq!(
        store.get_meta("instances_seeded").await.unwrap().as_deref(),
        Some("1")
    );

    let changed = vec![
        seed("other", "sonarr", "new-key"),
        seed("sonarr-main", "sonarr", "changed-key"),
    ];
    assert!(!store
        .seed_gui_instances_if_needed(&changed, now + 1000)
        .await
        .unwrap());
    assert_eq!(
        store.list_gui_instances().await.unwrap(),
        vec![
            expected_row("radarr-main", "radarr", "r-key", now),
            expected_row("sonarr-main", "sonarr", "s-key", now),
        ]
    );
    assert_eq!(
        store.get_meta("instances_seeded").await.unwrap().as_deref(),
        Some("1")
    );
}

#[tokio::test]
async fn seeding_runs_once_even_after_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now = 1_700_000_000_000;

    assert!(store
        .seed_gui_instances_if_needed(&[seed("sonarr-main", "sonarr", "s-key")], now)
        .await
        .unwrap());
    assert!(store.delete_gui_instance("sonarr-main").await.unwrap());
    assert!(store.list_gui_instances().await.unwrap().is_empty());

    // Seeding must not run again once the marker is set, even when empty.
    assert!(!store
        .seed_gui_instances_if_needed(&[seed("sonarr-main", "sonarr", "s-key")], now + 1)
        .await
        .unwrap());
    assert!(store.list_gui_instances().await.unwrap().is_empty());
    assert_eq!(
        store.get_meta("instances_seeded").await.unwrap().as_deref(),
        Some("1")
    );
}

#[tokio::test]
async fn upsert_create_update_keeps_key_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now = 1_700_000_000_000;

    let created = store
        .upsert_gui_instance(&write("sonarr-main", "sonarr", Some("key-1")), now)
        .await
        .unwrap();
    assert_eq!(created, write_row("sonarr-main", "sonarr", "key-1", now));

    // Update with omitted key keeps the stored key and created_at.
    let mut update = write("sonarr-main", "radarr", None);
    update.base_url = "http://changed:7878".to_string();
    update.url_base = "/changed".to_string();
    update.default_languages_json = Some("[\"ja\"]".to_string());
    update.check_mode = Some("all".to_string());
    let updated = store.upsert_gui_instance(&update, now + 100).await.unwrap();
    assert_eq!(updated.api_key, "key-1");
    assert_eq!(updated.kind, "radarr");
    assert_eq!(updated.base_url, "http://changed:7878");
    assert_eq!(updated.url_base, "/changed");
    assert_eq!(updated.default_languages_json.as_deref(), Some("[\"ja\"]"));
    assert_eq!(updated.check_mode.as_deref(), Some("all"));
    assert_eq!(updated.created_at, now);
    assert_eq!(updated.updated_at, now + 100);

    // Update with empty key also keeps the stored key.
    let mut empty_key = write("sonarr-main", "radarr", Some(""));
    empty_key.default_languages_json = None;
    empty_key.check_mode = None;
    let kept = store
        .upsert_gui_instance(&empty_key, now + 200)
        .await
        .unwrap();
    assert_eq!(kept.api_key, "key-1");
    assert_eq!(kept.default_languages_json, None);
    assert_eq!(kept.check_mode, None);
    assert_eq!(kept.created_at, now);
    assert_eq!(kept.updated_at, now + 200);

    // Update with a non-empty key replaces the stored key.
    let replaced = store
        .upsert_gui_instance(&write("sonarr-main", "radarr", Some("key-2")), now + 300)
        .await
        .unwrap();
    assert_eq!(replaced.api_key, "key-2");
    assert_eq!(replaced.created_at, now);
    assert_eq!(replaced.updated_at, now + 300);

    assert_eq!(
        store.get_gui_instance("sonarr-main").await.unwrap(),
        Some(replaced)
    );
    assert_eq!(store.get_gui_instance("missing").await.unwrap(), None);

    assert!(store.delete_gui_instance("sonarr-main").await.unwrap());
    assert!(!store.delete_gui_instance("sonarr-main").await.unwrap());
    assert_eq!(store.get_gui_instance("sonarr-main").await.unwrap(), None);
    assert!(store.list_gui_instances().await.unwrap().is_empty());
}

#[tokio::test]
async fn upsert_create_requires_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now = 1_700_000_000_000;

    for write_input in [
        write("sonarr-main", "sonarr", None),
        write("sonarr-main", "sonarr", Some("")),
    ] {
        let err = store
            .upsert_gui_instance(&write_input, now)
            .await
            .unwrap_err();
        assert!(matches!(err, StoreError::Invalid(_)), "got {err:?}");
    }
    assert!(store.list_gui_instances().await.unwrap().is_empty());

    // Update of a missing row without a key also fails as Invalid.
    let err = store
        .upsert_gui_instance(&write("missing", "sonarr", None), now)
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Invalid(_)), "got {err:?}");
}
