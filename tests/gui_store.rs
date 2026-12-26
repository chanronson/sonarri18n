use sonarri18n::config::InstanceKind;
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::store::{
    ActionOutcome, FileCheckRow, GuiOverrideWrite, ItemFilter, ItemSeed, ItemState, NewAction,
    Store,
};
use std::collections::BTreeMap;
use std::path::Path;

fn seed(
    item_key: &str,
    instance: &str,
    kind: InstanceKind,
    media_id: i64,
    title: &str,
    state: ItemState,
    verdict: Option<Verdict>,
) -> ItemSeed {
    ItemSeed {
        item_key: item_key.to_string(),
        instance: instance.to_string(),
        kind,
        media_id,
        title: title.to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids_json: "[1]".to_string(),
        file_id: Some(42),
        download_id: Some("dl-1".to_string()),
        history_id: Some(7),
        path: Some("/media/file.mkv".to_string()),
        size: Some(100),
        mtime_ns: Some(111),
        inode: Some(222),
        ctime_ns: Some(333),
        file_fingerprint: Some(format!("L|{item_key}")),
        expected_json: "[\"en\"]".to_string(),
        check_mode: CheckMode::Any,
        verdict,
        reason: None,
        evidence_source: None,
        corroboration_json: None,
        state,
        next_action_at: None,
        annotation: None,
        cache_incomplete: false,
    }
}

async fn raw_pool(path: &Path) -> sqlx::SqlitePool {
    let url = format!("sqlite://{}", path.display());
    sqlx::SqlitePool::connect(&url).await.unwrap()
}

#[tokio::test]
async fn migration_0003_idempotent_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let now = 1_700_000_000_000;

    {
        let store = Store::open(&path).await.unwrap();
        let raw = raw_pool(&path).await;
        for table in ["gui_settings", "gui_overrides"] {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?",
            )
            .bind(table)
            .fetch_one(&raw)
            .await
            .unwrap();
            assert_eq!(count, 1, "missing table {table}");
        }
        store
            .set_gui_setting("engine_mode", Some("enforce"), now)
            .await
            .unwrap();
        store
            .upsert_gui_override(
                &GuiOverrideWrite {
                    scope: "global".to_string(),
                    instance: String::new(),
                    kind: "sonarr".to_string(),
                    match_type: "id".to_string(),
                    match_value: "42".to_string(),
                    languages_json: Some("[\"en\"]".to_string()),
                    check_mode: Some("audio".to_string()),
                },
                now,
            )
            .await
            .unwrap();
        raw.close().await;
    }

    // Re-opening an existing ledger must not fail on the GUI migration.
    let reopened = Store::open(&path).await.unwrap();
    assert_eq!(
        reopened
            .get_gui_setting("engine_mode")
            .await
            .unwrap()
            .as_deref(),
        Some("enforce")
    );
    let overrides = reopened.list_gui_overrides().await.unwrap();
    assert_eq!(overrides.len(), 1);
    assert_eq!(overrides[0].match_value, "42");
}

#[tokio::test]
async fn gui_settings_roundtrip_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now = 1_700_000_000_000;

    assert_eq!(store.get_gui_setting("engine_mode").await.unwrap(), None);
    store
        .set_gui_setting("engine_mode", Some("enforce"), now)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_gui_setting("engine_mode")
            .await
            .unwrap()
            .as_deref(),
        Some("enforce")
    );
    let raw = raw_pool(&path).await;
    let updated_at: i64 =
        sqlx::query_scalar("SELECT updated_at FROM gui_settings WHERE key='engine_mode'")
            .fetch_one(&raw)
            .await
            .unwrap();
    assert_eq!(updated_at, now);
    raw.close().await;

    store
        .set_gui_setting("engine_mode", Some("dry_run"), now + 5)
        .await
        .unwrap();
    assert_eq!(
        store
            .get_gui_setting("engine_mode")
            .await
            .unwrap()
            .as_deref(),
        Some("dry_run")
    );

    // None deletes the row; deleting a missing row is a no-op.
    store
        .set_gui_setting("engine_mode", None, now + 10)
        .await
        .unwrap();
    assert_eq!(store.get_gui_setting("engine_mode").await.unwrap(), None);
    store
        .set_gui_setting("engine_mode", None, now + 11)
        .await
        .unwrap();
    assert_eq!(store.get_gui_setting("engine_mode").await.unwrap(), None);
}

#[tokio::test]
async fn gui_override_upsert_unique_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();

    let first = store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "sonarr".to_string(),
                match_type: "id".to_string(),
                match_value: "123".to_string(),
                languages_json: Some("[\"en\"]".to_string()),
                check_mode: Some("audio".to_string()),
            },
            1_000,
        )
        .await
        .unwrap();
    assert!(first.id > 0);
    assert_eq!(first.scope, "global");
    assert_eq!(first.instance, "");
    assert_eq!(first.kind, "sonarr");
    assert_eq!(first.match_type, "id");
    assert_eq!(first.match_value, "123");
    assert_eq!(first.languages_json.as_deref(), Some("[\"en\"]"));
    assert_eq!(first.check_mode.as_deref(), Some("audio"));
    assert_eq!(first.updated_at, 1_000);

    // Same unique key updates optional fields and updated_at in place.
    let updated = store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "sonarr".to_string(),
                match_type: "id".to_string(),
                match_value: "123".to_string(),
                languages_json: None,
                check_mode: Some("subtitles".to_string()),
            },
            2_000,
        )
        .await
        .unwrap();
    assert_eq!(updated.id, first.id);
    assert_eq!(updated.languages_json, None);
    assert_eq!(updated.check_mode.as_deref(), Some("subtitles"));
    assert_eq!(updated.updated_at, 2_000);

    let updated_again = store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "global".to_string(),
                instance: String::new(),
                kind: "sonarr".to_string(),
                match_type: "id".to_string(),
                match_value: "123".to_string(),
                languages_json: Some("[\"de\",\"en\"]".to_string()),
                check_mode: None,
            },
            3_000,
        )
        .await
        .unwrap();
    assert_eq!(updated_again.id, first.id);
    assert_eq!(
        updated_again.languages_json.as_deref(),
        Some("[\"de\",\"en\"]")
    );
    assert_eq!(updated_again.check_mode, None);
    assert_eq!(updated_again.updated_at, 3_000);
    assert_eq!(store.list_gui_overrides().await.unwrap().len(), 1);

    let second = store
        .upsert_gui_override(
            &GuiOverrideWrite {
                scope: "instance".to_string(),
                instance: "radarr-main".to_string(),
                kind: "radarr".to_string(),
                match_type: "title".to_string(),
                match_value: "Some Movie".to_string(),
                languages_json: None,
                check_mode: Some("any".to_string()),
            },
            4_000,
        )
        .await
        .unwrap();
    assert_ne!(second.id, first.id);
    let rows = store.list_gui_overrides().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, first.id);
    assert_eq!(rows[1].id, second.id);

    assert!(store.delete_gui_override(first.id).await.unwrap());
    assert!(!store.delete_gui_override(first.id).await.unwrap());
    let remaining = store.list_gui_overrides().await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, second.id);
}

#[tokio::test]
async fn list_items_filtered_and_counts() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();
    let now = 1_700_000_000_000;

    let items = [
        seed(
            "a",
            "sonarr-main",
            InstanceKind::Sonarr,
            1,
            "A",
            ItemState::DonePass,
            Some(Verdict::Pass),
        ),
        seed(
            "b",
            "sonarr-main",
            InstanceKind::Sonarr,
            2,
            "B",
            ItemState::DoneUnknown,
            Some(Verdict::Unknown),
        ),
        seed(
            "c",
            "sonarr-main",
            InstanceKind::Sonarr,
            3,
            "C",
            ItemState::Pending,
            None,
        ),
        seed(
            "d",
            "radarr-main",
            InstanceKind::Radarr,
            4,
            "D",
            ItemState::WouldRemediate,
            Some(Verdict::Fail),
        ),
        seed(
            "e",
            "sonarr-main",
            InstanceKind::Sonarr,
            5,
            "E",
            ItemState::DonePass,
            Some(Verdict::Pass),
        ),
    ];
    for item in &items {
        store.upsert_item(item, now).await.unwrap();
    }

    let all = ItemFilter {
        instance: None,
        state: None,
        verdict: None,
        limit: 100,
        offset: 0,
    };
    let (rows, total) = store.list_items_filtered(&all).await.unwrap();
    assert_eq!(total, 5);
    assert_eq!(rows.len(), 5);
    assert_eq!(
        rows.iter().map(|r| r.item_key.as_str()).collect::<Vec<_>>(),
        vec!["a", "b", "c", "d", "e"]
    );

    let by_instance = ItemFilter {
        instance: Some("sonarr-main".to_string()),
        ..all.clone()
    };
    let (rows, total) = store.list_items_filtered(&by_instance).await.unwrap();
    assert_eq!(total, 4);
    assert_eq!(rows.len(), 4);

    let by_state = ItemFilter {
        state: Some("DonePass".to_string()),
        ..all.clone()
    };
    let (rows, total) = store.list_items_filtered(&by_state).await.unwrap();
    assert_eq!(total, 2);
    assert_eq!(
        rows.iter().map(|r| r.item_key.as_str()).collect::<Vec<_>>(),
        vec!["a", "e"]
    );

    let by_verdict = ItemFilter {
        verdict: Some("Pass".to_string()),
        ..all.clone()
    };
    let (rows, total) = store.list_items_filtered(&by_verdict).await.unwrap();
    assert_eq!(total, 2);
    assert_eq!(rows.len(), 2);

    let combined = ItemFilter {
        instance: Some("radarr-main".to_string()),
        state: Some("WouldRemediate".to_string()),
        verdict: Some("Fail".to_string()),
        limit: 100,
        offset: 0,
    };
    let (rows, total) = store.list_items_filtered(&combined).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(rows[0].item_key, "d");
    assert_eq!(rows[0].kind, InstanceKind::Radarr);

    let page = ItemFilter {
        limit: 2,
        offset: 1,
        ..all.clone()
    };
    let (rows, total) = store.list_items_filtered(&page).await.unwrap();
    assert_eq!(total, 5, "total is filtered count without limit");
    assert_eq!(
        rows.iter().map(|r| r.item_key.as_str()).collect::<Vec<_>>(),
        vec!["b", "c"]
    );

    let past_end = ItemFilter {
        offset: 50,
        ..all.clone()
    };
    let (rows, total) = store.list_items_filtered(&past_end).await.unwrap();
    assert_eq!(total, 5);
    assert!(rows.is_empty());

    let default_limit = ItemFilter {
        limit: 0,
        offset: 0,
        ..all.clone()
    };
    let (rows, total) = store.list_items_filtered(&default_limit).await.unwrap();
    assert_eq!(total, 5);
    assert_eq!(rows.len(), 5);

    let huge_limit = ItemFilter {
        limit: 50_000,
        offset: 0,
        ..all
    };
    let (rows, total) = store.list_items_filtered(&huge_limit).await.unwrap();
    assert_eq!(total, 5);
    assert_eq!(rows.len(), 5);

    let counts = store.state_counts().await.unwrap();
    let mut expected = BTreeMap::new();
    expected.insert("DonePass".to_string(), 2);
    expected.insert("DoneUnknown".to_string(), 1);
    expected.insert("Pending".to_string(), 1);
    expected.insert("WouldRemediate".to_string(), 1);
    assert_eq!(counts, expected);
}

#[tokio::test]
async fn list_file_checks_and_recent_actions() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();
    let now = 1_700_000_000_000;

    let item_a = store
        .upsert_item(
            &seed(
                "a-key",
                "sonarr-main",
                InstanceKind::Sonarr,
                10,
                "Show A",
                ItemState::InProgress,
                Some(Verdict::Pass),
            ),
            now,
        )
        .await
        .unwrap();
    let item_b = store
        .upsert_item(
            &seed(
                "b-key",
                "radarr-main",
                InstanceKind::Radarr,
                20,
                "Movie B",
                ItemState::DonePass,
                Some(Verdict::Pass),
            ),
            now,
        )
        .await
        .unwrap();

    let check = |fp: &str, item_pk: i64, at: i64| FileCheckRow {
        file_fingerprint: fp.to_string(),
        item_pk,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: Some("{\"ok\":true}".to_string()),
        audio_json: "[]".to_string(),
        subtitles_json: "[]".to_string(),
        at,
    };
    store
        .record_file_check(&check("fp-2", item_a.pk, 200))
        .await
        .unwrap();
    store
        .record_file_check(&check("fp-1", item_a.pk, 100))
        .await
        .unwrap();
    store
        .record_file_check(&check("fp-3", item_b.pk, 150))
        .await
        .unwrap();

    let checks_a = store.list_file_checks(item_a.pk).await.unwrap();
    assert_eq!(checks_a.len(), 2);
    for row in &checks_a {
        assert_eq!(row.item_pk, item_a.pk);
        assert_eq!(row.verdict, Some(Verdict::Pass));
        assert_eq!(row.reason, Some(ReasonCode::Ok));
        assert_eq!(row.evidence_source, Some(EvidenceSource::Probe));
        assert_eq!(row.corroboration_json.as_deref(), Some("{\"ok\":true}"));
    }
    let mut fps: Vec<&str> = checks_a
        .iter()
        .map(|row| row.file_fingerprint.as_str())
        .collect();
    fps.sort_unstable();
    assert_eq!(fps, vec!["fp-1", "fp-2"]);
    let checks_b = store.list_file_checks(item_b.pk).await.unwrap();
    assert_eq!(checks_b.len(), 1);
    assert_eq!(checks_b[0].file_fingerprint, "fp-3");
    assert!(store.list_file_checks(999_999).await.unwrap().is_empty());

    let action_id_1 = store
        .insert_action(&NewAction {
            item_pk: item_a.pk,
            attempt_no: 1,
            step: "arr_search".to_string(),
            outcome: ActionOutcome::Success,
            detail_json: "{}".to_string(),
            at: 1_000,
        })
        .await
        .unwrap();
    let action_id_2 = store
        .insert_action(&NewAction {
            item_pk: item_b.pk,
            attempt_no: 1,
            step: "delete_file".to_string(),
            outcome: ActionOutcome::NoOp,
            detail_json: "{\"source\":\"gui\"}".to_string(),
            at: 2_000,
        })
        .await
        .unwrap();
    let action_id_3 = store
        .insert_action(&NewAction {
            item_pk: item_a.pk,
            attempt_no: 2,
            step: "hydra_push".to_string(),
            outcome: ActionOutcome::Intent,
            detail_json: "{\"dry_run\":true}".to_string(),
            at: 2_000,
        })
        .await
        .unwrap();
    let _action_id_4 = store
        .insert_action(&NewAction {
            item_pk: item_a.pk,
            attempt_no: 1,
            step: "mark_failed".to_string(),
            outcome: ActionOutcome::Error,
            detail_json: "{}".to_string(),
            at: 500,
        })
        .await
        .unwrap();

    let recent = store.list_recent_actions(10).await.unwrap();
    assert_eq!(recent.len(), 4);
    assert_eq!(recent[0].action.id, action_id_3);
    assert_eq!(recent[1].action.id, action_id_2);
    assert_eq!(recent[2].action.id, action_id_1);
    assert_eq!(recent[3].action.step, "mark_failed");
    assert_eq!(recent[0].item_key, "a-key");
    assert_eq!(recent[0].title, "Show A");
    assert_eq!(recent[0].kind, "sonarr");
    assert_eq!(recent[0].instance, "sonarr-main");
    assert_eq!(recent[0].action.step, "hydra_push");
    assert_eq!(recent[0].action.outcome, ActionOutcome::Intent);
    assert_eq!(recent[0].action.attempt_no, 2);
    assert_eq!(recent[0].action.at, 2_000);
    assert_eq!(recent[1].item_key, "b-key");
    assert_eq!(recent[1].title, "Movie B");
    assert_eq!(recent[1].kind, "radarr");
    assert_eq!(recent[1].instance, "radarr-main");

    let limited = store.list_recent_actions(2).await.unwrap();
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[0].action.id, action_id_3);
    assert_eq!(limited[1].action.id, action_id_2);
}
