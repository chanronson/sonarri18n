use sonarri18n::config::InstanceKind;
use sonarri18n::evidence::{CheckMode, EvidenceSource, ReasonCode, Verdict};
use sonarri18n::probe::{ProbeCache, ProbeCacheKey, ProbeOutcome};
use sonarri18n::store::{
    arr_fingerprint, local_fingerprint, make_item_key, ActionOutcome, FileCheckRow, FileIdentity,
    ItemRow, ItemSeed, ItemState, NewAction, NotifyDedup, ProbeCacheRow, RecheckNextStep,
    RemediationStep, Store,
};
use std::path::Path;
use std::sync::Arc;

fn seed(item_key: &str, media_id: i64, state: ItemState) -> ItemSeed {
    ItemSeed {
        item_key: item_key.to_string(),
        instance: "sonarr-main".to_string(),
        kind: InstanceKind::Sonarr,
        media_id,
        title: "Show".to_string(),
        episode_label: Some("S01E01".to_string()),
        episode_ids_json: "[3,1]".to_string(),
        file_id: Some(42),
        download_id: Some("dl-1".to_string()),
        history_id: Some(7),
        path: Some("/media/show.mkv".to_string()),
        size: Some(100),
        mtime_ns: Some(111),
        inode: Some(222),
        ctime_ns: Some(333),
        file_fingerprint: Some("L|sonarr-main|sonarr|42".to_string()),
        expected_json: "[\"en\"]".to_string(),
        check_mode: CheckMode::Any,
        verdict: None,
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

/// Builds a pre-0005 ledger (0001, 0003, 0004) with an old item and check.
/// 0001 already includes `cache_incomplete`, so 0002 is not applied here.
async fn create_pre_0005_db(path: &Path) {
    std::fs::write(path, b"").unwrap();
    let pool = raw_pool(path).await;
    for sql in [
        include_str!("../migrations/0001_init.sql"),
        include_str!("../migrations/0003_gui.sql"),
        include_str!("../migrations/0004_instances.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    }
    sqlx::query(
        "INSERT INTO items (item_key, instance, kind, media_id, title, \
         expected_json, check_mode, state, first_seen_at, updated_at) \
         VALUES ('old-key','sonarr-main','sonarr',1,'Old Show','[\"en\"]','any','DonePass',1,1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO file_checks (file_fingerprint, item_pk, verdict, reason, \
         evidence_source, corroboration_json, at) \
         VALUES ('L|old-fp',1,'Pass','ok','probe',NULL,2)",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;
}

async fn assert_language_columns(path: &Path) {
    let raw = raw_pool(path).await;
    for (table, column) in [
        ("items", "audio_json"),
        ("items", "subtitles_json"),
        ("file_checks", "audio_json"),
        ("file_checks", "subtitles_json"),
    ] {
        let columns: Vec<String> =
            sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .fetch_all(&raw)
                .await
                .unwrap();
        assert!(
            columns.iter().any(|name| name == column),
            "missing column {table}.{column}"
        );
    }
    raw.close().await;
}

#[tokio::test]
async fn schema_round_trip_and_exact_predicates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    store.ping().await.unwrap();

    let raw = raw_pool(&path).await;
    let journal: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(journal.to_lowercase(), "wal");
    for table in [
        "items",
        "file_checks",
        "actions",
        "probe_cache",
        "meta",
        "notify_log",
    ] {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?")
                .bind(table)
                .fetch_one(&raw)
                .await
                .unwrap();
        assert_eq!(count, 1, "missing table {table}");
    }

    assert_eq!(
        make_item_key("sonarr-main", InstanceKind::Sonarr, 7, &[3, 1, 3]),
        "sonarr-main|sonarr|7|1,3"
    );
    assert_eq!(
        make_item_key("radarr-main", InstanceKind::Radarr, 9, &[]),
        "radarr-main|radarr|9|"
    );
    assert_eq!(
        local_fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/a.mkv",
            100,
            111,
            222,
            333
        ),
        "L|sonarr-main|sonarr|42|/media/a.mkv|100|111|222|333"
    );
    assert_eq!(
        arr_fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/a.mkv",
            Some(100),
            Some(999)
        ),
        "A|sonarr-main|sonarr|42|/media/a.mkv|100|999"
    );
    assert_eq!(
        arr_fingerprint(
            "sonarr-main",
            InstanceKind::Sonarr,
            42,
            "/media/a.mkv",
            Some(100),
            None
        ),
        "A|sonarr-main|sonarr|42|/media/a.mkv|100"
    );

    // Enum serialised forms are exact.
    assert_eq!(
        serde_json::to_string(&ActionOutcome::Success).unwrap(),
        "\"success\""
    );
    assert_eq!(
        serde_json::to_string(&ActionOutcome::Rejected).unwrap(),
        "\"rejected\""
    );
    assert_eq!(
        serde_json::to_string(&ActionOutcome::Error).unwrap(),
        "\"error\""
    );
    assert_eq!(
        serde_json::to_string(&ActionOutcome::NoOp).unwrap(),
        "\"no_op\""
    );
    assert_eq!(
        serde_json::to_string(&ActionOutcome::Intent).unwrap(),
        "\"intent\""
    );
    assert_eq!(
        serde_json::to_string(&ActionOutcome::AllReplacementsWrong).unwrap(),
        "\"all_replacements_wrong\""
    );
    assert_eq!(
        serde_json::to_string(&ActionOutcome::NoGrab).unwrap(),
        "\"no_grab\""
    );
    for (state, text) in [
        (ItemState::Pending, "Pending"),
        (ItemState::InProgress, "InProgress"),
        (ItemState::WaitingAction, "WaitingAction"),
        (ItemState::DonePass, "DonePass"),
        (ItemState::DoneUnknown, "DoneUnknown"),
        (ItemState::DoneExhausted, "DoneExhausted"),
        (ItemState::DoneManual, "DoneManual"),
        (ItemState::DoneGone, "DoneGone"),
        (ItemState::WouldRemediate, "WouldRemediate"),
    ] {
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            format!("\"{text}\"")
        );
        assert_eq!(state.as_str(), text);
    }
    assert_eq!(RemediationStep::MarkFailed.as_str(), "mark_failed");
    assert_eq!(RemediationStep::DeleteFile.as_str(), "delete_file");
    assert_eq!(RemediationStep::ArrSearch.as_str(), "arr_search");
    assert_eq!(RemediationStep::HydraPush.as_str(), "hydra_push");
    assert_eq!(RemediationStep::FinalRecheck.as_str(), "final_recheck");
    assert_eq!(RecheckNextStep::MarkFailed.as_str(), "mark_failed");
    assert_eq!(RecheckNextStep::HydraPush.as_str(), "hydra_push");

    let now: i64 = 1_700_000_000_000;
    let make = |key: &str, id: i64, state: ItemState| seed(key, id, state);

    // A: Pending, unleased.
    let a = store
        .upsert_item(&make("a-key", 1, ItemState::Pending), now)
        .await
        .unwrap();
    // Round-trip nullable resume fields through save_item.
    let mut a_round = store.get_item("a-key").await.unwrap().unwrap();
    assert_eq!(a_round.arr_command_id, None);
    assert_eq!(a_round.recheck_next_step, None);
    assert_eq!(a_round.annotation, None);
    a_round.arr_command_id = Some(9);
    a_round.arr_search_issued_at = Some(now);
    a_round.round_started_at = Some(now - 10);
    a_round.recheck_next_step = Some(RecheckNextStep::ArrSearch);
    a_round.annotation = Some("episodefile_lookup_failed".to_string());
    store.save_item(&a_round, now).await.unwrap();
    let fetched = store.get_item("a-key").await.unwrap().unwrap();
    assert_eq!(fetched.arr_command_id, Some(9));
    assert_eq!(fetched.recheck_next_step, Some(RecheckNextStep::ArrSearch));
    assert_eq!(
        fetched.annotation.as_deref(),
        Some("episodefile_lookup_failed")
    );
    assert_eq!(fetched.arr_search_issued_at, Some(now));
    assert_eq!(fetched.round_started_at, Some(now - 10));
    assert_eq!(fetched.pk, a.pk);
    // Clear back to NULL and verify raw SQL NULL (not "" or "null").
    let mut a_round = fetched;
    a_round.arr_command_id = None;
    a_round.recheck_next_step = None;
    a_round.annotation = None;
    a_round.arr_search_issued_at = None;
    a_round.round_started_at = None;
    store.save_item(&a_round, now).await.unwrap();
    let is_null: i64 = sqlx::query_scalar(
        "SELECT (recheck_next_step IS NULL) AND (arr_command_id IS NULL) FROM items WHERE item_key='a-key'",
    )
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(is_null, 1);
    let by_pk: Option<ItemRow> = store.get_item_by_pk(a.pk).await.unwrap();
    assert_eq!(by_pk.unwrap().item_key, "a-key");

    // B: due WaitingAction; C: future WaitingAction.
    store
        .upsert_item(&make("b-key", 2, ItemState::WaitingAction), now)
        .await
        .unwrap();
    let mut b = store.get_item("b-key").await.unwrap().unwrap();
    b.next_action_at = Some(now - 1);
    b.current_step = Some(RemediationStep::FinalRecheck);
    b.recheck_next_step = Some(RecheckNextStep::HydraPush);
    store.save_item(&b, now).await.unwrap();
    store
        .upsert_item(&make("c-key", 3, ItemState::WaitingAction), now)
        .await
        .unwrap();
    let mut c = store.get_item("c-key").await.unwrap().unwrap();
    c.next_action_at = Some(now + 60_000);
    store.save_item(&c, now).await.unwrap();
    // D: expired InProgress; E: actively leased InProgress.
    store
        .upsert_item(&make("d-key", 4, ItemState::InProgress), now)
        .await
        .unwrap();
    let mut d = store.get_item("d-key").await.unwrap().unwrap();
    d.lease_owner = Some("worker".to_string());
    d.lease_expires_at = Some(now - 1);
    store.save_item(&d, now).await.unwrap();
    store
        .upsert_item(&make("e-key", 5, ItemState::InProgress), now)
        .await
        .unwrap();
    let mut e = store.get_item("e-key").await.unwrap().unwrap();
    e.lease_owner = Some("worker".to_string());
    e.lease_expires_at = Some(now + 60_000);
    store.save_item(&e, now).await.unwrap();
    // F: DonePass unleased; G: DoneManual unleased; H: Pending with current_step set.
    store
        .upsert_item(&make("f-key", 6, ItemState::DonePass), now)
        .await
        .unwrap();
    store
        .upsert_item(&make("g-key", 7, ItemState::DoneManual), now)
        .await
        .unwrap();
    store
        .upsert_item(&make("h-key", 8, ItemState::Pending), now)
        .await
        .unwrap();
    let mut h = store.get_item("h-key").await.unwrap().unwrap();
    h.current_step = Some(RemediationStep::MarkFailed);
    store.save_item(&h, now).await.unwrap();
    // I: Pending with expired lease; J: Pending with active lease.
    store
        .upsert_item(&make("i-key", 9, ItemState::Pending), now)
        .await
        .unwrap();
    let mut i = store.get_item("i-key").await.unwrap().unwrap();
    i.lease_owner = Some("worker".to_string());
    i.lease_expires_at = Some(now - 1);
    store.save_item(&i, now).await.unwrap();
    store
        .upsert_item(&make("j-key", 10, ItemState::Pending), now)
        .await
        .unwrap();
    let mut j = store.get_item("j-key").await.unwrap().unwrap();
    j.lease_owner = Some("worker".to_string());
    j.lease_expires_at = Some(now + 60_000);
    store.save_item(&j, now).await.unwrap();

    let mut due = store.list_due_item_keys(now).await.unwrap();
    due.sort();
    assert_eq!(
        due,
        vec!["a-key", "b-key", "d-key", "h-key", "i-key", "j-key"]
    );

    let mut recon = store.list_reconciliation_item_keys(now).await.unwrap();
    recon.sort();
    assert_eq!(
        recon,
        vec!["a-key", "b-key", "c-key", "d-key", "f-key", "h-key", "i-key"]
    );

    assert!(store.is_done_gone_eligible("a-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("b-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("c-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("d-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("e-key", now).await.unwrap());
    assert!(store.is_done_gone_eligible("f-key", now).await.unwrap());
    assert!(store.is_done_gone_eligible("g-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("h-key", now).await.unwrap());
    assert!(store.is_done_gone_eligible("i-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("j-key", now).await.unwrap());
    assert!(!store.is_done_gone_eligible("missing", now).await.unwrap());

    // claim_item: once, false while leased, true after expiry.
    assert!(store.claim_item("a-key", "w1", now, 120).await.unwrap());
    assert!(!store.claim_item("a-key", "w2", now + 1, 120).await.unwrap());
    let claimed = store.get_item("a-key").await.unwrap().unwrap();
    assert_eq!(claimed.state, ItemState::InProgress);
    assert_eq!(claimed.lease_owner.as_deref(), Some("w1"));
    assert_eq!(claimed.lease_expires_at, Some(now + 120_000));
    assert!(store
        .claim_item("a-key", "w2", now + 120_001, 120)
        .await
        .unwrap());
    // release_lease clears lease and moves InProgress to WaitingAction.
    store.release_lease("a-key", now + 120_002).await.unwrap();
    let released = store.get_item("a-key").await.unwrap().unwrap();
    assert_eq!(released.state, ItemState::WaitingAction);
    assert_eq!(released.lease_owner, None);
    assert_eq!(released.lease_expires_at, None);

    // meta round-trip.
    assert_eq!(store.get_meta("first_run_done").await.unwrap(), None);
    store.set_meta("first_run_done", "1", now).await.unwrap();
    assert_eq!(
        store.get_meta("first_run_done").await.unwrap().as_deref(),
        Some("1")
    );
    store
        .set_meta("first_run_done", "2", now + 1)
        .await
        .unwrap();
    assert_eq!(
        store.get_meta("first_run_done").await.unwrap().as_deref(),
        Some("2")
    );

    raw.close().await;
}

#[tokio::test]
async fn notify_dedup_same_transaction_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let now: i64 = 1_700_000_000_000;
    {
        let store = Store::open(&path).await.unwrap();
        store
            .upsert_item(&seed("n-key", 1, ItemState::Pending), now)
            .await
            .unwrap();
        let mut row = store.get_item("n-key").await.unwrap().unwrap();
        row.state = ItemState::DoneUnknown;
        row.verdict = Some(Verdict::Unknown);
        row.reason = Some(ReasonCode::UndOnly);
        let dedup = NotifyDedup {
            item_key: "n-key".to_string(),
            state: "DoneUnknown".to_string(),
            reason: "und_only".to_string(),
        };
        assert!(store
            .save_item_and_notify(&row, Some(&dedup), now)
            .await
            .unwrap());
        let row2 = store.get_item("n-key").await.unwrap().unwrap();
        assert_eq!(row2.state, ItemState::DoneUnknown);
        assert!(!store
            .save_item_and_notify(&row2, Some(&dedup), now + 1)
            .await
            .unwrap());
        // Absent state/reason stored as '' (never NULL).
        let empty = NotifyDedup {
            item_key: "n-key".to_string(),
            state: String::new(),
            reason: String::new(),
        };
        assert!(store
            .save_item_and_notify(&row2, Some(&empty), now + 2)
            .await
            .unwrap());
    }
    // Reopen preserves rows; duplicate still returns false.
    let store = Store::open(&path).await.unwrap();
    let row = store.get_item("n-key").await.unwrap().unwrap();
    let dedup = NotifyDedup {
        item_key: "n-key".to_string(),
        state: "DoneUnknown".to_string(),
        reason: "und_only".to_string(),
    };
    assert!(!store
        .save_item_and_notify(&row, Some(&dedup), now + 3)
        .await
        .unwrap());
    assert!(!store
        .save_item_and_notify(&row, None, now + 4)
        .await
        .unwrap());

    let raw = raw_pool(&path).await;
    let row_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM notify_log WHERE item_key='n-key'")
            .fetch_one(&raw)
            .await
            .unwrap();
    assert_eq!(row_count, 2);
    let empty_not_null: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notify_log WHERE state='' AND reason='' AND state IS NOT NULL AND reason IS NOT NULL",
    )
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(empty_not_null, 1);
    // notify_log primary key rejects duplicate directly.
    let dup = sqlx::query("INSERT INTO notify_log(item_key,state,reason,sent_at) VALUES('n-key','DoneUnknown','und_only',1)")
        .execute(&raw)
        .await;
    assert!(dup.is_err());

    // file_checks primary key dedups one fingerprint.
    let item_pk = row.pk;
    let check = FileCheckRow {
        file_fingerprint: "L|fp-1".to_string(),
        item_pk,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        audio_json: "[]".to_string(),
        subtitles_json: "[]".to_string(),
        at: now,
    };
    store.record_file_check(&check).await.unwrap();
    store.record_file_check(&check).await.unwrap();
    let fc_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM file_checks WHERE file_fingerprint='L|fp-1'")
            .fetch_one(&raw)
            .await
            .unwrap();
    assert_eq!(fc_count, 1);

    // probe_cache inherent put/get round-trips key/result columns.
    let prow = ProbeCacheRow {
        cache_key: "ck-1".to_string(),
        result_json: "{\"verdict\":\"Pass\"}".to_string(),
        ffprobe_version: "ffprobe 1".to_string(),
        probed_at: now,
    };
    store.probe_cache_put(&prow).await.unwrap();
    let got = store.probe_cache_get("ck-1").await.unwrap().unwrap();
    assert_eq!(got, prow);
    assert_eq!(store.probe_cache_get("missing").await.unwrap(), None);

    // actions: insert / list / success check with pinned outcome strings.
    let mk = |step: &str, outcome: ActionOutcome, detail: &str| NewAction {
        item_pk,
        attempt_no: 1,
        step: step.to_string(),
        outcome,
        detail_json: detail.to_string(),
        at: now,
    };
    let id1 = store
        .insert_action(&mk("arr_search", ActionOutcome::Success, "{}"))
        .await
        .unwrap();
    let id2 = store
        .insert_action(&mk(
            "hydra_push",
            ActionOutcome::NoOp,
            "{\"marker\":\"hydra_no_candidate\"}",
        ))
        .await
        .unwrap();
    let id3 = store
        .insert_action(&mk(
            "final_recheck",
            ActionOutcome::AllReplacementsWrong,
            "{}",
        ))
        .await
        .unwrap();
    let id4 = store
        .insert_action(&mk("final_recheck", ActionOutcome::NoGrab, "{}"))
        .await
        .unwrap();
    let id5 = store
        .insert_action(&mk(
            "hydra_push",
            ActionOutcome::Intent,
            "{\"would_search_hydra\":true,\"dry_run\":true}",
        ))
        .await
        .unwrap();
    assert!(id1 < id2 && id2 < id3 && id3 < id4 && id4 < id5);
    assert!(store
        .has_success_action(item_pk, 1, "arr_search")
        .await
        .unwrap());
    assert!(!store
        .has_success_action(item_pk, 1, "hydra_push")
        .await
        .unwrap());
    assert!(!store
        .has_success_action(item_pk, 2, "arr_search")
        .await
        .unwrap());
    let actions = store.list_actions(item_pk).await.unwrap();
    assert_eq!(actions.len(), 5);
    assert_eq!(actions[0].outcome, ActionOutcome::Success);
    assert_eq!(actions[1].outcome, ActionOutcome::NoOp);
    assert_eq!(
        actions[1].detail_json,
        "{\"marker\":\"hydra_no_candidate\"}"
    );
    assert_eq!(actions[2].outcome, ActionOutcome::AllReplacementsWrong);
    assert_eq!(actions[3].outcome, ActionOutcome::NoGrab);
    assert_eq!(actions[4].outcome, ActionOutcome::Intent);
    assert_eq!(
        actions[4].detail_json,
        "{\"would_search_hydra\":true,\"dry_run\":true}"
    );
    raw.close().await;
}

#[tokio::test]
async fn new_file_identity_resets_file_counters_not_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now: i64 = 1_700_000_000_000;
    let _row = store
        .upsert_item(&seed("r-key", 1, ItemState::DonePass), now)
        .await
        .unwrap();
    let mut row = store.get_item("r-key").await.unwrap().unwrap();
    row.probe_retries = 2;
    row.guard_stops = 1;
    row.remediation_attempts = 2;
    row.current_step = Some(RemediationStep::FinalRecheck);
    row.recheck_next_step = Some(RecheckNextStep::HydraPush);
    row.arr_command_id = Some(5);
    row.arr_search_issued_at = Some(now);
    row.round_started_at = Some(now - 100);
    row.lease_owner = Some("w1".to_string());
    row.lease_expires_at = Some(now + 60_000);
    row.next_action_at = Some(now + 60_000);
    store.save_item(&row, now).await.unwrap();

    let identity = FileIdentity {
        file_id: Some(99),
        download_id: Some("dl-2".to_string()),
        history_id: Some(8),
        path: Some("/media/new.mkv".to_string()),
        size: Some(200),
        mtime_ns: Some(7),
        inode: Some(8),
        ctime_ns: Some(9),
        file_fingerprint: Some("L|new".to_string()),
    };
    let updated = store
        .apply_new_file_identity(row.pk, &identity, now + 1)
        .await
        .unwrap();
    assert_eq!(updated.state, ItemState::Pending);
    assert_eq!(updated.current_step, None);
    assert_eq!(updated.recheck_next_step, None);
    assert_eq!(updated.arr_command_id, None);
    assert_eq!(updated.arr_search_issued_at, None);
    assert_eq!(updated.lease_owner, None);
    assert_eq!(updated.lease_expires_at, None);
    assert_eq!(updated.probe_retries, 0);
    assert_eq!(updated.guard_stops, 0);
    assert_eq!(updated.remediation_attempts, 2);
    assert_eq!(updated.file_fingerprint.as_deref(), Some("L|new"));
    assert_eq!(updated.file_id, Some(99));
    assert_eq!(updated.path.as_deref(), Some("/media/new.mkv"));
    let fetched = store.get_item_by_pk(row.pk).await.unwrap().unwrap();
    assert_eq!(fetched, updated);
}

#[tokio::test]
async fn store_satisfies_probe_cache_port_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let cache: Arc<dyn ProbeCache> = Arc::new(store.clone());
    let key = ProbeCacheKey {
        key: "cache-key-1".to_string(),
        path: "/media/a.mkv".to_string(),
        size: 100,
        mtime_ns: 1,
        inode: 2,
        ctime_ns: 3,
        ffprobe_version: "ffprobe version 1".to_string(),
    };
    let outcome = ProbeOutcome {
        verdict: Verdict::Pass,
        reason: ReasonCode::Ok,
        evidence_source: EvidenceSource::Probe,
        audio: vec!["en".to_string()],
        subtitles: Vec::new(),
        corroboration: None,
    };
    let before = chrono::Utc::now().timestamp_millis();
    cache.probe_cache_put(&key, &outcome).await.unwrap();
    let after = chrono::Utc::now().timestamp_millis();
    let got = cache.probe_cache_get(&key).await.unwrap();
    assert_eq!(got, Some(outcome));

    let mut other = key.clone();
    other.key = "cache-key-2".to_string();
    assert_eq!(cache.probe_cache_get(&other).await.unwrap(), None);

    let row = store.probe_cache_get(key.as_str()).await.unwrap().unwrap();
    assert_eq!(row.cache_key, "cache-key-1");
    assert_eq!(row.ffprobe_version, "ffprobe version 1");
    assert!(row.result_json.contains("Pass"));
    assert!(row.probed_at >= before && row.probed_at <= after);

    store.ping().await.unwrap();
}

#[tokio::test]
async fn concurrent_claims_exactly_one_wins_without_busy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let now: i64 = 1_700_000_000_000;
    // Two independent Store pools on the same DB file, like the
    // webhook handler and the poller racing on `claim_item` (§9.5).
    let store_a = Store::open(&path).await.unwrap();
    let store_b = Store::open(&path).await.unwrap();
    for round in 0..10 {
        let key = format!("race-{round}");
        store_a
            .upsert_item(&seed(&key, 100 + round, ItemState::Pending), now)
            .await
            .unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let b1 = barrier.clone();
        let a_clone = store_a.clone();
        let key1 = key.clone();
        let first = tokio::spawn(async move {
            b1.wait().await;
            a_clone.claim_item(&key1, "worker-a", now, 120).await
        });
        let b2 = barrier.clone();
        let b_clone = store_b.clone();
        let second = tokio::spawn(async move {
            b2.wait().await;
            b_clone.claim_item(&key, "worker-b", now, 120).await
        });
        let first = first.await.unwrap().unwrap();
        let second = second.await.unwrap().unwrap();
        assert_ne!(first, second, "round {round}: exactly one claim must win");
        let row = store_a
            .get_item(&format!("race-{round}"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.state, ItemState::InProgress);
        assert_eq!(row.lease_expires_at, Some(now + 120_000));
    }
}

#[tokio::test]
async fn revive_cache_incomplete_flag_flips_only_flagged_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();
    let now = 1_700_000_000_000;

    // Flagged row ALSO carrying the episodefile annotation: revival must
    // flip it by flag while leaving the annotation lifecycle untouched.
    let mut marked = seed("marked", 1, ItemState::DoneUnknown);
    marked.expected_json = "[]".to_string();
    marked.reason = Some(ReasonCode::NoExpectedLanguage);
    marked.verdict = Some(Verdict::Unknown);
    marked.annotation = Some("episodefile_lookup_failed".to_string());
    marked.cache_incomplete = true;
    store.upsert_item(&marked, now).await.unwrap();
    let mut row = store.get_item("marked").await.unwrap().unwrap();
    assert!(row.cache_incomplete);
    row.probe_retries = 4;
    row.remediation_attempts = 2;
    row.current_step = Some(RemediationStep::MarkFailed);
    store.save_item(&row, now).await.unwrap();

    let mut unmarked = seed("unmarked", 2, ItemState::DoneUnknown);
    unmarked.reason = Some(ReasonCode::NoExpectedLanguage);
    store.upsert_item(&unmarked, now).await.unwrap();

    let mut other = seed("other-instance", 3, ItemState::DoneUnknown);
    other.instance = "radarr-main".to_string();
    other.reason = Some(ReasonCode::NoExpectedLanguage);
    other.cache_incomplete = true;
    store.upsert_item(&other, now).await.unwrap();

    let keys = store
        .list_cache_incomplete_unknown_keys("sonarr-main")
        .await
        .unwrap();
    assert_eq!(keys, vec!["marked".to_string()]);
    assert!(store
        .revive_cache_incomplete_unknown("marked", now + 1_000)
        .await
        .unwrap());
    // Second flip is a no-op (flag already cleared).
    assert!(!store
        .revive_cache_incomplete_unknown("marked", now + 2_000)
        .await
        .unwrap());

    let row = store.get_item("marked").await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::Pending);
    assert!(!row.cache_incomplete);
    assert_eq!(
        row.annotation.as_deref(),
        Some("episodefile_lookup_failed"),
        "annotation is independent of the revival flag"
    );
    assert_eq!(row.probe_retries, 0);
    assert_eq!(row.remediation_attempts, 2, "attempts are kept");
    assert_eq!(row.next_action_at, Some(now + 1_000));
    assert_eq!(row.current_step, None);
    assert_eq!(row.recheck_next_step, None);

    let row = store.get_item("unmarked").await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::DoneUnknown);
    let row = store.get_item("other-instance").await.unwrap().unwrap();
    assert_eq!(row.state, ItemState::DoneUnknown);
    assert!(row.cache_incomplete);
}

#[tokio::test]
async fn language_evidence_round_trip_and_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now: i64 = 1_700_000_000_000;
    store
        .upsert_item(&seed("lang-key", 1, ItemState::DonePass), now)
        .await
        .unwrap();
    let mut row = store.get_item("lang-key").await.unwrap().unwrap();
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");

    row.audio_json = "[\"ja\"]".to_string();
    row.subtitles_json = "[\"en\",\"fr\"]".to_string();
    store.save_item(&row, now + 1).await.unwrap();
    let reloaded = store.get_item("lang-key").await.unwrap().unwrap();
    assert_eq!(reloaded.audio_json, "[\"ja\"]");
    assert_eq!(reloaded.subtitles_json, "[\"en\",\"fr\"]");

    let check = FileCheckRow {
        file_fingerprint: "L|lang-fp".to_string(),
        item_pk: row.pk,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: None,
        audio_json: "[\"ja\"]".to_string(),
        subtitles_json: "[\"en\"]".to_string(),
        at: now + 2,
    };
    store.record_file_check(&check).await.unwrap();
    let checks = store.list_file_checks(row.pk).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].audio_json, "[\"ja\"]");
    assert_eq!(checks[0].subtitles_json, "[\"en\"]");

    drop(store);
    let reopened = Store::open(&path).await.unwrap();
    let persisted = reopened.get_item("lang-key").await.unwrap().unwrap();
    assert_eq!(persisted.audio_json, "[\"ja\"]");
    assert_eq!(persisted.subtitles_json, "[\"en\",\"fr\"]");
    let persisted_checks = reopened.list_file_checks(row.pk).await.unwrap();
    assert_eq!(persisted_checks.len(), 1);
    assert_eq!(persisted_checks[0].audio_json, "[\"ja\"]");
    assert_eq!(persisted_checks[0].subtitles_json, "[\"en\"]");

    let raw = raw_pool(&path).await;
    for (table, column) in [
        ("items", "audio_json"),
        ("items", "subtitles_json"),
        ("file_checks", "audio_json"),
        ("file_checks", "subtitles_json"),
    ] {
        let columns: Vec<String> =
            sqlx::query_scalar(&format!("SELECT name FROM pragma_table_info('{table}')"))
                .fetch_all(&raw)
                .await
                .unwrap();
        assert!(
            columns.iter().any(|name| name == column),
            "missing column {table}.{column}"
        );
    }
    raw.close().await;
}

#[tokio::test]
async fn record_file_check_updates_evidence_on_same_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let store = Store::open(&path).await.unwrap();
    let now: i64 = 1_700_000_000_000;
    let old_item = store
        .upsert_item(&seed("old-check-key", 1, ItemState::DonePass), now)
        .await
        .unwrap();
    let new_item = store
        .upsert_item(&seed("new-check-key", 2, ItemState::DonePass), now)
        .await
        .unwrap();

    let stale = FileCheckRow {
        file_fingerprint: "L|refresh-fp".to_string(),
        item_pk: old_item.pk,
        verdict: Some(Verdict::Fail),
        reason: Some(ReasonCode::Mismatch),
        evidence_source: Some(EvidenceSource::None),
        corroboration_json: Some("{\"stale\":true}".to_string()),
        audio_json: "[]".to_string(),
        subtitles_json: "[]".to_string(),
        at: now,
    };
    store.record_file_check(&stale).await.unwrap();

    let fresh = FileCheckRow {
        file_fingerprint: "L|refresh-fp".to_string(),
        item_pk: new_item.pk,
        verdict: Some(Verdict::Pass),
        reason: Some(ReasonCode::Ok),
        evidence_source: Some(EvidenceSource::Probe),
        corroboration_json: Some("{\"fresh\":true}".to_string()),
        audio_json: "[\"ja\"]".to_string(),
        subtitles_json: "[\"en\"]".to_string(),
        at: now + 50,
    };
    store.record_file_check(&fresh).await.unwrap();

    assert!(store
        .list_file_checks(old_item.pk)
        .await
        .unwrap()
        .is_empty());
    let checks = store.list_file_checks(new_item.pk).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0], fresh);

    let raw = raw_pool(&path).await;
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM file_checks WHERE file_fingerprint='L|refresh-fp'",
    )
    .fetch_one(&raw)
    .await
    .unwrap();
    assert_eq!(count, 1);
    raw.close().await;
}

#[tokio::test]
async fn language_evidence_migrates_pre_0005_ledger_with_old_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    create_pre_0005_db(&path).await;

    let store = Store::open(&path).await.unwrap();
    assert_language_columns(&path).await;
    let row = store.get_item("old-key").await.unwrap().unwrap();
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    let checks = store.list_file_checks(row.pk).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].audio_json, "[]");
    assert_eq!(checks[0].subtitles_json, "[]");
    drop(store);

    // Reopening the migrated ledger stays idempotent.
    let reopened = Store::open(&path).await.unwrap();
    let row = reopened.get_item("old-key").await.unwrap().unwrap();
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    let checks = reopened.list_file_checks(row.pk).await.unwrap();
    assert_eq!(checks[0].audio_json, "[]");
    assert_eq!(checks[0].subtitles_json, "[]");
}

#[tokio::test]
async fn language_evidence_migration_handles_partial_schema_and_concurrent_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("partial.db");
    create_pre_0005_db(&path).await;
    // Simulate an interrupted 0005 migration: two of four columns present.
    let pool = raw_pool(&path).await;
    sqlx::raw_sql(
        "ALTER TABLE items ADD COLUMN audio_json TEXT NOT NULL DEFAULT '[]'; \
         ALTER TABLE file_checks ADD COLUMN subtitles_json TEXT NOT NULL DEFAULT '[]';",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let (first, second) = tokio::join!(Store::open(&path), Store::open(&path));
    first.unwrap().ping().await.unwrap();
    second.unwrap().ping().await.unwrap();
    assert_language_columns(&path).await;
    let reopened = Store::open(&path).await.unwrap();
    let row = reopened.get_item("old-key").await.unwrap().unwrap();
    assert_eq!(row.audio_json, "[]");
    assert_eq!(row.subtitles_json, "[]");
    let checks = reopened.list_file_checks(row.pk).await.unwrap();
    assert_eq!(checks[0].audio_json, "[]");
    assert_eq!(checks[0].subtitles_json, "[]");
}

#[tokio::test]
async fn cache_incomplete_column_survives_reopen_and_migrates_old_ledger() {
    let now = 1_700_000_000_000;
    // Fresh ledger: flag round-trips across reopen.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    {
        let store = Store::open(&path).await.unwrap();
        let mut flagged = seed("flagged", 1, ItemState::DoneUnknown);
        flagged.cache_incomplete = true;
        flagged.reason = Some(ReasonCode::NoExpectedLanguage);
        store.upsert_item(&flagged, now).await.unwrap();
    }
    let store = Store::open(&path).await.unwrap();
    let row = store.get_item("flagged").await.unwrap().unwrap();
    assert!(row.cache_incomplete, "flag preserved across reopen");

    // Pre-0002 ledger (items table without the column): open migrates it.
    let dir2 = tempfile::tempdir().unwrap();
    let path2 = dir2.path().join("old.db");
    let old_ddl = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/migrations/0001_init.sql"
    ))
    .unwrap()
    .replace("    cache_incomplete INTEGER NOT NULL DEFAULT 0,\n", "");
    assert!(!old_ddl.contains("cache_incomplete"));
    std::fs::write(&path2, b"").unwrap();
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path2.display()))
        .await
        .unwrap();
    let items_ddl = old_ddl
        .split("CREATE TABLE IF NOT EXISTS file_checks")
        .next()
        .unwrap();
    sqlx::raw_sql(items_ddl).execute(&pool).await.unwrap();
    drop(pool);
    let migrated = Store::open(&path2).await.unwrap();
    let mut flagged = seed("flagged-old", 1, ItemState::DoneUnknown);
    flagged.cache_incomplete = true;
    migrated.upsert_item(&flagged, now).await.unwrap();
    let row = migrated.get_item("flagged-old").await.unwrap().unwrap();
    assert!(row.cache_incomplete, "migrated ledger carries the flag");
    // Reopen again: migration is idempotent (no duplicate-column error).
    let reopened = Store::open(&path2).await.unwrap();
    assert!(
        reopened
            .get_item("flagged-old")
            .await
            .unwrap()
            .unwrap()
            .cache_incomplete
    );
}

#[tokio::test]
async fn library_scan_rows_skip_poller_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("ledger.db")).await.unwrap();
    let now = 1_700_000_000_000;
    let mut scanned = seed("scan-key", 1, ItemState::Pending);
    scanned.annotation = Some("library_scan".to_string());
    store.upsert_item(&scanned, now).await.unwrap();
    store
        .upsert_item(&seed("normal-key", 2, ItemState::Pending), now)
        .await
        .unwrap();

    let recon = store.list_reconciliation_item_keys(now + 1).await.unwrap();
    assert_eq!(recon, vec!["normal-key".to_string()]);
    let due = store.list_due_item_keys(now + 1).await.unwrap();
    assert_eq!(due, vec!["scan-key".to_string(), "normal-key".to_string()]);
}
