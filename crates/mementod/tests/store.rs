#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use memento_core::{
    lineage::SessionKey,
    protocol::{Kind, Retention, SessionRecord},
    segment::Segment,
};
use mementod::{
    embed::{Embedder, FakeEmbedder},
    store::{ScopeFilter, Store},
};
use uuid::Uuid;

fn test_id() -> Uuid {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        format!(
            "{:?}-{}",
            std::time::SystemTime::now(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
        .as_bytes(),
    )
}

#[tokio::test]
async fn sqlite_storage_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    run_test(&store).await.unwrap();
    drop(store);
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    assert_eq!(
        store.count_segments(&ScopeFilter::default()).await.unwrap(),
        1
    );
    drop(store);
}

#[tokio::test]
async fn sqlite_mark_recalled_updates_cached_search_idempotently() {
    let store = Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let segment = Segment {
        id: test_id(),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::UserRequest,
        text: "What was the answer?".into(),
        source_id: "question".into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: vec![],
    };
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    let filter = ScopeFilter::default();
    assert!(
        !store
            .hybrid_candidates("answer", &filter, 50)
            .await
            .unwrap()[0]
            .segment
            .recalled
    );
    store.mark_recalled(&[segment.id]).await.unwrap();
    store.mark_recalled(&[segment.id]).await.unwrap();
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    assert!(store.scroll_segments(&filter).await.unwrap()[0].recalled);
    assert!(
        store
            .hybrid_candidates("answer", &filter, 50)
            .await
            .unwrap()[0]
            .segment
            .recalled
    );
}

#[tokio::test]
async fn sqlite_model_upgrade_and_backfill_preserve_lexical_search() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("model.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let segment = Segment {
        id: test_id(),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::FileRef,
        text: "unusual lexicalneedle".into(),
        source_id: "source".into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: vec![],
    };
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP INDEX segments_key;
         DROP INDEX segments_vector_model;
         ALTER TABLE segments DROP COLUMN vector_model;
         ALTER TABLE segments DROP COLUMN recalled;
         ALTER TABLE segments DROP COLUMN key;
         ALTER TABLE segments DROP COLUMN edit_superseded;
         ALTER TABLE segments DROP COLUMN embed_context;
         ALTER TABLE segments DROP COLUMN plain_vector;
         PRAGMA user_version=1;",
    )
    .unwrap();
    drop(db);
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v1-backup");
    let backup = std::path::PathBuf::from(backup);
    std::fs::write(&backup, b"stale backup from an earlier upgrade").unwrap();
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    assert!(backup.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let backup_db = rusqlite::Connection::open(&backup).unwrap();
    assert_eq!(
        backup_db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        backup_db
            .query_row("SELECT count(*) FROM segments", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(backup_db);
    assert_eq!(store.reembed_pending().await.unwrap(), 1);
    let filter = ScopeFilter::default();
    assert!(
        store
            .hybrid_candidates("absenttoken", &filter, 50)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .hybrid_candidates("lexicalneedle", &filter, 50)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.reembed_batch(4).await.unwrap(), 1);
    assert_eq!(store.reembed_pending().await.unwrap(), 0);
    assert_eq!(store.reembed_batch(4).await.unwrap(), 0);
    assert_eq!(
        store
            .hybrid_candidates("absenttoken", &filter, 50)
            .await
            .unwrap()
            .len(),
        1
    );
    let later_segment = Segment {
        id: test_id(),
        source_id: "later source".into(),
        ..segment.clone()
    };
    store
        .upsert_segments(std::slice::from_ref(&later_segment))
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP INDEX segments_key;
         DROP INDEX segments_vector_model;
         ALTER TABLE segments DROP COLUMN vector_model;
         ALTER TABLE segments DROP COLUMN recalled;
         ALTER TABLE segments DROP COLUMN key;
         ALTER TABLE segments DROP COLUMN edit_superseded;
         ALTER TABLE segments DROP COLUMN embed_context;
         ALTER TABLE segments DROP COLUMN plain_vector;
         PRAGMA user_version=1;",
    )
    .unwrap();
    drop(db);
    drop(store);
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let refreshed_backup = rusqlite::Connection::open(&backup).unwrap();
    assert_eq!(
        refreshed_backup
            .query_row("SELECT count(*) FROM segments", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    drop(refreshed_backup);
    let db = rusqlite::Connection::open(&path).unwrap();
    let version: u32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 10);
    let model: String = db
        .query_row("SELECT vector_model FROM segments", [], |row| row.get(0))
        .unwrap();
    assert_eq!(model, mementod::embed::LEGACY_EMBEDDING_MODEL);
    db.execute_batch("INSERT INTO segments_fts(segments_fts) VALUES('integrity-check')")
        .unwrap();
    drop(db);
    store.ensure_schema().await.unwrap();
    drop(store);
}

struct BlockingEmbedder {
    started: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl mementod::embed::Embedder for BlockingEmbedder {
    fn model_id(&self) -> &str {
        "memento/blocking-test"
    }

    fn dimensions(&self) -> usize {
        mementod::embed::DEFAULT_DIMENSIONS
    }

    async fn embed_documents(&self, texts: Vec<String>) -> anyhow::Result<Vec<Vec<f32>>> {
        self.started.notify_one();
        self.resume.notified().await;
        FakeEmbedder.embed_documents(texts).await
    }
}

#[tokio::test]
async fn sqlite_backfill_skips_changed_and_deleted_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("guard.db");
    let initial = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    initial.ensure_schema().await.unwrap();
    let segment = |source: &str| Segment {
        id: test_id(),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::FileRef,
        text: source.into(),
        source_id: source.into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: vec![],
    };
    let changed = segment("changed");
    let deleted = segment("deleted");
    initial
        .upsert_segments(&[changed.clone(), deleted.clone()])
        .await
        .unwrap();
    drop(initial);
    let embedder = Arc::new(BlockingEmbedder {
        started: tokio::sync::Notify::new(),
        resume: tokio::sync::Notify::new(),
    });
    let store = Arc::new(Store::sqlite(path.clone(), embedder.clone()).await.unwrap());
    let task = tokio::spawn({
        let store = store.clone();
        async move { store.reembed_batch(4).await }
    });
    embedder.started.notified().await;
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE segments SET text='updated' WHERE id=?1",
        [changed.id.to_string()],
    )
    .unwrap();
    db.execute("DELETE FROM segments WHERE id=?1", [deleted.id.to_string()])
        .unwrap();
    embedder.resume.notify_one();
    assert_eq!(task.await.unwrap().unwrap(), 0);
    let model: String = db
        .query_row("SELECT vector_model FROM segments", [], |row| row.get(0))
        .unwrap();
    assert_eq!(model, FakeEmbedder.model_id());
    assert_eq!(store.reembed_pending().await.unwrap(), 1);
    drop(db);
    drop(store);
}

#[tokio::test]
async fn sqlite_dedup_only_uses_current_model() {
    use memento_core::{lineage::Ancestor, protocol::Role};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dedup-model.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let segment = |source: &str| Segment {
        id: test_id(),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::AssistantNote,
        text: "identical matching text with enough words".into(),
        source_id: source.into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: vec![],
    };
    let lineage = [Ancestor {
        key: SessionKey {
            harness: "h".into(),
            session: "s".into(),
        },
        cutoff: None,
    }];
    let first = segment("first");
    let second = segment("second");
    let third = segment("third");
    let roles = [
        ("first".to_owned(), Role::Assistant),
        ("second".to_owned(), Role::Assistant),
        ("third".to_owned(), Role::Assistant),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        store
            .ingest_segments(
                &[first],
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (1, 0)
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE segments SET vector_model='legacy'", [])
        .unwrap();
    assert_eq!(
        store
            .ingest_segments(
                &[second],
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (1, 0)
    );
    assert_eq!(
        store
            .ingest_segments(
                &[third],
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (0, 1)
    );
    drop(db);
    drop(store);
}

async fn run_test(store: &Store) -> anyhow::Result<()> {
    store.ensure_schema().await?;
    store.ensure_schema().await?;
    let segment = |source: &str, session: &str, text: &str| Segment {
        id: Uuid::new_v5(&Uuid::NAMESPACE_OID, source.as_bytes()),
        harness: "h".into(),
        project: "p".into(),
        session: session.into(),
        kind: Kind::FileRef,
        text: text.into(),
        source_id: source.into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: Some("read".into()),
        recalled: false,
        key: None,
        path: None,
        paths: Vec::new(),
    };
    let lexical = segment("lexical", "s1", "read src/segment.rs");
    let semantic = segment("semantic", "s2", "semantic memory vector embedding");
    store
        .upsert_segments(&[lexical.clone(), semantic.clone()])
        .await?;
    let all = ScopeFilter {
        harness: Some("h".into()),
        project: Some("p".into()),
        ..Default::default()
    };
    let hits = store.hybrid_candidates("segment.rs", &all, 50).await?;
    assert!(
        hits.iter()
            .any(|candidate| candidate.segment.id == lexical.id)
    );
    store.mark_recalled(&[lexical.id]).await?;
    store.mark_recalled(&[lexical.id]).await?;
    assert!(
        store
            .scroll_segments(&all)
            .await?
            .iter()
            .any(|segment| segment.id == lexical.id && segment.recalled)
    );
    let hits = store
        .hybrid_candidates("semantic memory vector embedding", &all, 50)
        .await?;
    assert!(
        hits.iter()
            .any(|candidate| candidate.segment.id == semantic.id)
    );
    assert_eq!(store.scroll_segments(&all).await?.len(), 2);
    assert_eq!(store.count_by_kind(&all).await?.get("file_ref"), Some(&2));
    let session = SessionRecord {
        harness: "h".into(),
        project: "p".into(),
        session: "s1".into(),
        parent: Some("parent".into()),
        parent_harness: None,
        parent_cutoff: Some("2026-11-18T10:00:00Z".parse().unwrap()),
        retention: Retention::Keep,
        title: Some("title".into()),
        created: Some("2026-11-18T10:00:00Z".parse().unwrap()),
        last_active_at: None,
        deleted_at: None,
        deleted_reason: None,
        collected_at: None,
    };
    store.upsert_session(session.clone()).await?;
    assert_eq!(store.get_session("h", "s1").await?, Some(session.clone()));
    assert_eq!(store.list_sessions("h", Some("p")).await?, vec![session]);
    assert_eq!(
        store.session_links().await?,
        vec![(
            SessionKey {
                harness: "h".into(),
                session: "s1".into()
            },
            Some(SessionKey {
                harness: "h".into(),
                session: "parent".into()
            })
        )]
    );
    let filtered = ScopeFilter {
        sessions: Some(vec![SessionKey {
            harness: "h".into(),
            session: "s1".into(),
        }]),
        ..all.clone()
    };
    assert_eq!(store.delete_segments(&filtered).await?, 1);
    assert_eq!(store.scroll_segments(&all).await?, vec![semantic]);
    Ok(())
}

struct BatchSlowEmbedder;

#[async_trait::async_trait]
impl mementod::embed::Embedder for BatchSlowEmbedder {
    fn model_id(&self) -> &str {
        "memento/batch-slow-test"
    }

    fn dimensions(&self) -> usize {
        mementod::embed::DEFAULT_DIMENSIONS
    }

    async fn embed_documents(&self, texts: Vec<String>) -> anyhow::Result<Vec<Vec<f32>>> {
        if texts.len() > 1 {
            tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
        }
        FakeEmbedder.embed_documents(texts).await
    }
}

#[tokio::test]
async fn sqlite_search_completes_while_a_large_ingest_is_embedding() {
    use memento_core::{lineage::Ancestor, protocol::Role};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("ingest-search.db");
    let store = Arc::new(
        Store::sqlite(path.clone(), Arc::new(BatchSlowEmbedder))
            .await
            .unwrap(),
    );
    store.ensure_schema().await.unwrap();
    let segments: Vec<Segment> = (0..128)
        .map(|index| Segment {
            id: Uuid::new_v5(
                &Uuid::NAMESPACE_OID,
                format!("ingest-search-{index}").as_bytes(),
            ),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::UserRequest,
            text: format!("request number {index} about topic{index} widget{index}"),
            source_id: format!("m{index}"),
            chunk_index: 0,
            ts: "2026-11-18T10:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: Vec::new(),
        })
        .collect();
    let roles = segments
        .iter()
        .map(|segment| (segment.source_id.clone(), Role::User))
        .collect();
    let lineage = vec![Ancestor {
        key: SessionKey {
            harness: "h".into(),
            session: "s".into(),
        },
        cutoff: None,
    }];
    let ingesting = {
        let store = Arc::clone(&store);
        tokio::spawn(async move {
            store
                .ingest_segments(
                    &segments,
                    &std::collections::HashMap::new(),
                    &roles,
                    &lineage,
                    0.95,
                    0.9,
                )
                .await
                .unwrap()
        })
    };
    let filter = ScopeFilter {
        harness: Some("h".into()),
        project: Some("p".into()),
        ..Default::default()
    };
    let mut latencies = Vec::new();
    while !ingesting.is_finished() {
        let started = std::time::Instant::now();
        store
            .hybrid_candidates("topic7 widget7", &filter, 10)
            .await
            .unwrap();
        latencies.push(started.elapsed());
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (written, _) = ingesting.await.unwrap();
    assert_eq!(written, 128);
    assert!(
        latencies.len() >= 4,
        "only {} searches ran",
        latencies.len()
    );
    let slowest = latencies.iter().max().unwrap();
    assert!(
        *slowest < std::time::Duration::from_millis(1000),
        "search blocked for {slowest:?} during ingest"
    );
    drop(store);
}

#[tokio::test]
async fn schema_v2_upgrades_to_v3_with_backup_and_keeps_recalled_flag() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("memento.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let mut flagged = Segment {
        id: test_id(),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::AssistantNote,
        text: "restated answer".into(),
        source_id: "flagged".into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: true,
        key: None,
        path: None,
        paths: vec![],
    };
    let plain = Segment {
        id: uuid::Uuid::from_u128(77),
        source_id: "plain".into(),
        recalled: false,
        key: None,
        ..flagged.clone()
    };
    flagged.recalled = true;
    store
        .upsert_segments(&[flagged.clone(), plain.clone()])
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP INDEX segments_key;
         ALTER TABLE segments DROP COLUMN recalled;
         ALTER TABLE segments DROP COLUMN key;
         ALTER TABLE segments DROP COLUMN edit_superseded;
         ALTER TABLE segments DROP COLUMN embed_context;
         ALTER TABLE segments DROP COLUMN plain_vector;
         PRAGMA user_version=2;",
    )
    .unwrap();
    drop(db);
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v2-backup");
    let backup_db = rusqlite::Connection::open(std::path::PathBuf::from(backup)).unwrap();
    assert_eq!(
        backup_db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        2
    );
    drop(backup_db);
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    assert_eq!(
        db.query_row("SELECT sum(recalled) FROM segments", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(db);
    store
        .upsert_segments(std::slice::from_ref(&flagged))
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT recalled FROM segments WHERE source_id='flagged'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    store.ensure_schema().await.unwrap();
}

fn keyed_segment(
    project: &str,
    source: &str,
    key: Option<&str>,
    seconds: i64,
    id: u128,
    kind: Kind,
) -> Segment {
    Segment {
        id: Uuid::from_u128(id),
        harness: "h".into(),
        project: project.into(),
        session: "s".into(),
        kind,
        text: format!("text of {source}"),
        source_id: source.into(),
        chunk_index: 0,
        ts: chrono::DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap(),
        tool: None,
        recalled: false,
        key: key.map(str::to_owned),
        path: None,
        paths: vec![],
    }
}

async fn run_key_scenarios(store: &Store) -> anyhow::Result<()> {
    store.ensure_schema().await?;
    store
        .upsert_segments(&[
            keyed_segment(
                "p",
                "newest",
                Some("release.codename"),
                30,
                1,
                Kind::Constraint,
            ),
            keyed_segment(
                "p",
                "oldest",
                Some("release.codename"),
                10,
                9,
                Kind::Decision,
            ),
            keyed_segment(
                "p",
                "middle",
                Some("release.codename"),
                20,
                5,
                Kind::Decision,
            ),
            keyed_segment("p", "tie-low", Some("db.engine"), 5, 3, Kind::Decision),
            keyed_segment("p", "tie-high", Some("db.engine"), 5, 4, Kind::Decision),
            keyed_segment("p", "plain", None, 99, 7, Kind::Decision),
            keyed_segment(
                "other",
                "foreign",
                Some("release.codename"),
                99,
                8,
                Kind::Decision,
            ),
        ])
        .await?;
    let keys = vec![
        "release.codename".to_owned(),
        "db.engine".to_owned(),
        "absent".to_owned(),
    ];
    let latest = store.latest_by_keys("p", &keys).await?;
    anyhow::ensure!(latest.len() == 2, "unexpected latest keys {latest:?}");
    anyhow::ensure!(latest["release.codename"].source_id == "newest");
    anyhow::ensure!(latest["release.codename"].id == Uuid::from_u128(1));
    anyhow::ensure!(latest["db.engine"].source_id == "tie-high");
    anyhow::ensure!(
        store.latest_by_keys("other", &keys).await?["release.codename"].source_id == "foreign"
    );
    anyhow::ensure!(store.latest_by_keys("p", &[]).await?.is_empty());
    anyhow::ensure!(store.keyed_segments("p", Some(&[])).await?.is_empty());
    let all = store.keyed_segments("p", None).await?;
    anyhow::ensure!(
        all.len() == 5,
        "expected 5 keyed segments, got {}",
        all.len()
    );
    anyhow::ensure!(
        all.iter()
            .all(|segment| segment.key.is_some() && segment.project == "p")
    );
    let one = store
        .keyed_segments("p", Some(&["db.engine".to_owned()]))
        .await?;
    anyhow::ensure!(one.len() == 2);
    store
        .upsert_segments(&[keyed_segment(
            "p",
            "late-arrival",
            Some("release.codename"),
            15,
            2,
            Kind::Decision,
        )])
        .await?;
    let after = store.latest_by_keys("p", &keys).await?;
    anyhow::ensure!(
        after["release.codename"].source_id == "newest",
        "out-of-order ingest changed the latest note"
    );
    store
        .upsert_segments(&[keyed_segment("p", "newest", None, 30, 1, Kind::Constraint)])
        .await?;
    let cleared = store.latest_by_keys("p", &keys).await?;
    anyhow::ensure!(cleared["release.codename"].source_id == "middle");
    Ok(())
}

#[tokio::test]
async fn sqlite_latest_by_keys_orders_by_timestamp_then_id() {
    let store = Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    run_key_scenarios(&store).await.unwrap();
}

#[tokio::test]
async fn schema_v3_upgrades_to_v4_with_backup_and_keeps_existing_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("memento.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    store
        .upsert_segments(&[keyed_segment("p", "old", None, 1, 11, Kind::Decision)])
        .await
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP INDEX segments_key;
         ALTER TABLE segments DROP COLUMN key;
         ALTER TABLE segments DROP COLUMN edit_superseded;
         ALTER TABLE segments DROP COLUMN embed_context;
         ALTER TABLE segments DROP COLUMN plain_vector;
         PRAGMA user_version=3;",
    )
    .unwrap();
    drop(db);
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v3-backup");
    let backup = std::path::PathBuf::from(backup);
    let backup_db = rusqlite::Connection::open(&backup).unwrap();
    assert_eq!(
        backup_db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        3
    );
    assert_eq!(
        backup_db
            .query_row("SELECT count(*) FROM segments", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(backup_db);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM segments WHERE key IS NULL",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    drop(db);
    store
        .upsert_segments(&[keyed_segment(
            "p",
            "new",
            Some("a.b"),
            2,
            12,
            Kind::Decision,
        )])
        .await
        .unwrap();
    let latest = store
        .latest_by_keys("p", &["a.b".to_owned()])
        .await
        .unwrap();
    assert_eq!(latest["a.b"].source_id, "new");
    store.ensure_schema().await.unwrap();
}

struct CountingEmbedder {
    model: &'static str,
    embedded: std::sync::Mutex<Vec<String>>,
}

impl CountingEmbedder {
    fn new(model: &'static str) -> Arc<Self> {
        Arc::new(Self {
            model,
            embedded: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn take_embedded(&self) -> Vec<String> {
        std::mem::take(&mut *self.embedded.lock().unwrap())
    }
}

#[async_trait::async_trait]
impl mementod::embed::Embedder for CountingEmbedder {
    fn model_id(&self) -> &str {
        self.model
    }

    fn dimensions(&self) -> usize {
        mementod::embed::DEFAULT_DIMENSIONS
    }

    async fn embed_documents(&self, texts: Vec<String>) -> anyhow::Result<Vec<Vec<f32>>> {
        self.embedded.lock().unwrap().extend(texts.iter().cloned());
        FakeEmbedder.embed_documents(texts).await
    }
}

fn assistant_chunk(source: &str, chunk_index: u32, text: &str) -> Segment {
    Segment {
        id: Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            format!("reuse-{source}-{chunk_index}").as_bytes(),
        ),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::AssistantNote,
        text: text.into(),
        source_id: source.into(),
        chunk_index,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: vec![],
    }
}

fn reuse_lineage() -> Vec<memento_core::lineage::Ancestor> {
    vec![memento_core::lineage::Ancestor {
        key: SessionKey {
            harness: "h".into(),
            session: "s".into(),
        },
        cutoff: None,
    }]
}

fn assistant_roles(
    segments: &[Segment],
) -> std::collections::HashMap<String, memento_core::protocol::Role> {
    segments
        .iter()
        .map(|segment| {
            (
                segment.source_id.clone(),
                memento_core::protocol::Role::Assistant,
            )
        })
        .collect()
}

fn stored_vector(path: &std::path::Path, id: Uuid) -> (Vec<f32>, String) {
    let db = rusqlite::Connection::open(path).unwrap();
    let (bytes, model): (Vec<u8>, String) = db
        .query_row(
            "SELECT vector,vector_model FROM segments WHERE id=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let vector = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    (vector, model)
}

async fn fake_vector(text: &str) -> Vec<f32> {
    FakeEmbedder
        .embed_documents(vec![text.to_owned()])
        .await
        .unwrap()
        .pop()
        .unwrap()
}

#[tokio::test]
async fn sqlite_plain_vectors_embed_only_texts_without_a_stored_vector() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("plain-vectors.db");
    let embedder = CountingEmbedder::new("memento/counting-test");
    let store = Store::sqlite(path, embedder.clone()).await.unwrap();
    store.ensure_schema().await.unwrap();
    let plain = assistant_chunk("plain", 0, "a note without a question");
    let answer = assistant_chunk("answer", 0, "a note after a question");
    let unsaved = assistant_chunk("unsaved", 0, "a note that is not stored yet");
    let stored = vec![plain.clone(), answer.clone()];
    let questions = std::collections::HashMap::from([(answer.id, "which note?".to_owned())]);
    store
        .ingest_segments(
            &stored,
            &questions,
            &assistant_roles(&stored),
            &reuse_lineage(),
            0.95,
            0.8,
        )
        .await
        .unwrap();
    embedder.take_embedded();

    let compared = [unsaved, plain, answer];
    let vectors = store.plain_vectors(&compared).await.unwrap();

    assert_eq!(
        embedder.take_embedded(),
        vec!["a note that is not stored yet"]
    );
    let texts = compared
        .iter()
        .map(|segment| segment.text.clone())
        .collect();
    assert_eq!(vectors, FakeEmbedder.embed_documents(texts).await.unwrap());
}

#[tokio::test]
async fn sqlite_ingest_reuses_stored_vectors_for_unchanged_chunks() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("reuse-ingest.db");
    let embedder = CountingEmbedder::new("memento/counting-test");
    let store = Store::sqlite(path.clone(), embedder.clone()).await.unwrap();
    store.ensure_schema().await.unwrap();
    let chunks = vec![
        assistant_chunk("reply", 0, "first paragraph about alphatopic"),
        assistant_chunk("reply", 1, "second paragraph about betatopic"),
        assistant_chunk("reply", 2, "partial third paragraph"),
    ];
    let roles = assistant_roles(&chunks);
    let lineage = reuse_lineage();
    assert_eq!(
        store
            .ingest_segments(
                &chunks,
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (3, 0)
    );
    assert_eq!(embedder.take_embedded().len(), 3);
    assert_eq!(
        store
            .ingest_segments(
                &chunks,
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (3, 0)
    );
    assert!(embedder.take_embedded().is_empty());
    let filter = ScopeFilter::default();
    assert_eq!(
        store
            .hybrid_candidates("alphatopic", &filter, 50)
            .await
            .unwrap()[0]
            .segment
            .id,
        chunks[0].id
    );
    assert_eq!(embedder.take_embedded(), vec!["alphatopic".to_owned()]);
    let mut retried = chunks.clone();
    retried[2].text = "partial third paragraph completed with gammatopic".into();
    retried[1].recalled = true;
    retried[0].ts = "2026-11-18T11:00:00Z".parse().unwrap();
    assert_eq!(
        store
            .ingest_segments(
                &retried,
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (3, 0)
    );
    assert_eq!(embedder.take_embedded(), vec![retried[2].text.clone()]);
    let mut stored = store.scroll_segments(&filter).await.unwrap();
    stored.sort_by_key(|segment| segment.chunk_index);
    assert_eq!(stored, retried);
    for segment in &retried {
        let (vector, model) = stored_vector(&path, segment.id);
        assert_eq!(vector, fake_vector(&segment.text).await);
        assert_eq!(model, "memento/counting-test");
    }
    let hits = store
        .hybrid_candidates("gammatopic", &filter, 50)
        .await
        .unwrap();
    assert_eq!(hits[0].segment.id, retried[2].id);
    let cached = store
        .hybrid_candidates("betatopic", &filter, 50)
        .await
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.segment.id == retried[1].id)
        .unwrap();
    assert!(cached.segment.recalled);
}

#[tokio::test]
async fn sqlite_upsert_embeds_only_changed_missing_and_invalid_vectors_in_order() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("reuse-upsert.db");
    let embedder = CountingEmbedder::new("memento/counting-test");
    let store = Store::sqlite(path.clone(), embedder.clone()).await.unwrap();
    store.ensure_schema().await.unwrap();
    let kept = assistant_chunk("kept", 0, "kept text stays identical");
    let changed = assistant_chunk("changed", 0, "changed text before edit");
    let corrupted = assistant_chunk("corrupted", 0, "corrupted vector text");
    store
        .upsert_segments(&[kept.clone(), changed.clone(), corrupted.clone()])
        .await
        .unwrap();
    assert_eq!(embedder.take_embedded().len(), 3);
    store
        .upsert_segments(&[kept.clone(), changed.clone(), corrupted.clone()])
        .await
        .unwrap();
    assert!(embedder.take_embedded().is_empty());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE segments SET vector=x'00010203' WHERE id=?1",
        [corrupted.id.to_string()],
    )
    .unwrap();
    drop(db);
    let added = assistant_chunk("added", 0, "added text never stored");
    let edited = Segment {
        text: "changed text after edit".into(),
        ..changed.clone()
    };
    let batch = vec![
        kept.clone(),
        added.clone(),
        edited.clone(),
        corrupted.clone(),
        kept.clone(),
    ];
    store.upsert_segments(&batch).await.unwrap();
    assert_eq!(
        embedder.take_embedded(),
        vec![
            added.text.clone(),
            edited.text.clone(),
            corrupted.text.clone()
        ]
    );
    for segment in [&kept, &added, &edited, &corrupted] {
        assert_eq!(
            stored_vector(&path, segment.id).0,
            fake_vector(&segment.text).await
        );
    }
    assert_eq!(
        store.count_segments(&ScopeFilter::default()).await.unwrap(),
        4
    );
}

#[tokio::test]
async fn sqlite_same_id_batch_embeds_each_new_text_and_keeps_last_write() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("reuse-same-id.db");
    let embedder = CountingEmbedder::new("memento/counting-test");
    let store = Store::sqlite(path.clone(), embedder.clone()).await.unwrap();
    store.ensure_schema().await.unwrap();
    let original = assistant_chunk("reply", 0, "original stored text");
    store
        .upsert_segments(std::slice::from_ref(&original))
        .await
        .unwrap();
    embedder.take_embedded();
    let rewritten = Segment {
        text: "rewritten text in the same batch".into(),
        ..original.clone()
    };
    let roles = assistant_roles(std::slice::from_ref(&original));
    store
        .ingest_segments(
            &[original.clone(), rewritten.clone()],
            &std::collections::HashMap::new(),
            &roles,
            &reuse_lineage(),
            0.95,
            0.8,
        )
        .await
        .unwrap();
    assert_eq!(embedder.take_embedded(), vec![rewritten.text.clone()]);
    assert_eq!(
        store
            .scroll_segments(&ScopeFilter::default())
            .await
            .unwrap(),
        vec![rewritten.clone()]
    );
    assert_eq!(
        stored_vector(&path, rewritten.id).0,
        fake_vector(&rewritten.text).await
    );
}

#[tokio::test]
async fn sqlite_model_change_reembeds_and_duplicate_retries_keep_counts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("reuse-model.db");
    let first_model = CountingEmbedder::new("memento/counting-test");
    let store = Store::sqlite(path.clone(), first_model.clone())
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let original = assistant_chunk("original", 0, "identical matching text with enough words");
    let repeated = assistant_chunk("repeated", 0, "identical matching text with enough words");
    let batch = [original.clone(), repeated.clone()];
    let roles = assistant_roles(&batch);
    let lineage = reuse_lineage();
    assert_eq!(
        store
            .ingest_segments(
                &batch,
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (1, 1)
    );
    assert_eq!(first_model.take_embedded().len(), 2);
    assert_eq!(
        store
            .ingest_segments(
                &batch,
                &std::collections::HashMap::new(),
                &roles,
                &lineage,
                0.95,
                0.8
            )
            .await
            .unwrap(),
        (1, 1)
    );
    assert_eq!(first_model.take_embedded(), vec![repeated.text.clone()]);
    drop(store);
    let second_model = CountingEmbedder::new("memento/counting-test-v2");
    let store = Store::sqlite(path.clone(), second_model.clone())
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    store
        .upsert_segments(std::slice::from_ref(&original))
        .await
        .unwrap();
    assert_eq!(second_model.take_embedded(), vec![original.text.clone()]);
    assert_eq!(
        stored_vector(&path, original.id).1,
        "memento/counting-test-v2"
    );
    store
        .upsert_segments(std::slice::from_ref(&original))
        .await
        .unwrap();
    assert!(second_model.take_embedded().is_empty());
}

fn stored_question(path: &std::path::Path, id: Uuid) -> (Option<String>, Option<Vec<f32>>) {
    let db = rusqlite::Connection::open(path).unwrap();
    let (question, bytes): (Option<String>, Option<Vec<u8>>) = db
        .query_row(
            "SELECT embed_context,plain_vector FROM segments WHERE id=?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let plain_vector = bytes.map(|bytes| {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect()
    });
    (question, plain_vector)
}

#[tokio::test]
async fn sqlite_replies_embed_their_question_and_dedupe_on_plain_text() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("reply-question.db");
    let first_model = CountingEmbedder::new("memento/counting-test");
    let store = Store::sqlite(path.clone(), first_model.clone())
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let original = assistant_chunk("original", 0, "identical matching text with enough words");
    let repeated = assistant_chunk("repeated", 0, "identical matching text with enough words");
    let questions = std::collections::HashMap::from([
        (original.id, "Which cache do we use?".to_owned()),
        (repeated.id, "What did we pick for caching?".to_owned()),
    ]);
    let original_search_text = format!("User asked: Which cache do we use?\n{}", original.text);
    let repeated_search_text = format!(
        "User asked: What did we pick for caching?\n{}",
        repeated.text
    );
    let batch = [original.clone(), repeated.clone()];
    let roles = assistant_roles(&batch);
    let lineage = reuse_lineage();
    for expected_embeds in [
        vec![
            original_search_text.clone(),
            original.text.clone(),
            repeated_search_text.clone(),
            repeated.text.clone(),
        ],
        vec![repeated_search_text, repeated.text.clone()],
    ] {
        assert_eq!(
            store
                .ingest_segments(&batch, &questions, &roles, &lineage, 0.95, 0.8)
                .await
                .unwrap(),
            (1, 1)
        );
        assert_eq!(first_model.take_embedded(), expected_embeds);
    }
    assert_eq!(
        stored_vector(&path, original.id).0,
        fake_vector(&original_search_text).await
    );
    assert_eq!(
        stored_question(&path, original.id),
        (
            Some("Which cache do we use?".to_owned()),
            Some(fake_vector(&original.text).await)
        )
    );
    drop(store);
    let second_model = CountingEmbedder::new("memento/counting-test-v2");
    let store = Store::sqlite(path.clone(), second_model.clone())
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    assert_eq!(store.reembed_batch(64).await.unwrap(), 1);
    assert_eq!(
        second_model.take_embedded(),
        vec![original_search_text.clone(), original.text.clone()]
    );
    assert_eq!(
        stored_vector(&path, original.id),
        (
            fake_vector(&original_search_text).await,
            "memento/counting-test-v2".to_owned()
        )
    );
    assert_eq!(
        stored_question(&path, original.id).1,
        Some(fake_vector(&original.text).await)
    );
}

#[tokio::test]
async fn sqlite_latest_user_question_ignores_later_turns_and_other_sessions() {
    let store = Store::sqlite(":memory:".into(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let user_turn = |source: &str, session: &str, text: &str, ts: &str| Segment {
        kind: Kind::UserRequest,
        session: session.into(),
        ts: ts.parse().unwrap(),
        ..assistant_chunk(source, 0, text)
    };
    let segments = [
        user_turn("first", "s", "first question", "2026-11-18T10:00:00Z"),
        Segment {
            kind: Kind::Decision,
            source_id: "second#decision-0".into(),
            text: "decision release.name: v2".into(),
            ..user_turn(
                "second#decision-0",
                "s",
                "decision release.name: v2",
                "2026-11-18T10:05:00Z",
            )
        },
        user_turn("second", "s", "second question", "2026-11-18T10:05:00Z"),
        user_turn(
            "other",
            "other",
            "other session question",
            "2026-11-18T10:03:00Z",
        ),
        user_turn("later", "s", "later question", "2026-11-18T10:10:00Z"),
    ];
    let roles = segments
        .iter()
        .map(|segment| {
            (
                segment.source_id.clone(),
                memento_core::protocol::Role::User,
            )
        })
        .collect();
    store
        .ingest_segments(
            &segments,
            &std::collections::HashMap::new(),
            &roles,
            &reuse_lineage(),
            0.95,
            0.8,
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .latest_user_question("h", "s", "2026-11-18T10:06:00Z".parse().unwrap())
            .await
            .unwrap(),
        Some("second question".to_owned())
    );
    assert_eq!(
        store
            .latest_user_question("h", "s", "2026-11-18T09:00:00Z".parse().unwrap())
            .await
            .unwrap(),
        None
    );
}

#[tokio::test]
async fn schema_v5_upgrades_to_v7_with_backup_and_keeps_reply_vectors() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("memento.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let segment = assistant_chunk("kept", 0, "kept reply vector survives edit upgrade");
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let plain_vector = fake_vector(&segment.text)
        .await
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    db.execute(
        "UPDATE segments SET embed_context='Which reply?', plain_vector=?1 WHERE id=?2",
        rusqlite::params![plain_vector, segment.id.to_string()],
    )
    .unwrap();
    db.execute_batch("ALTER TABLE segments DROP COLUMN edit_superseded;")
        .unwrap();
    db.pragma_update(None, "user_version", 5).unwrap();
    drop(db);
    drop(store);
    let migration_store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    migration_store.ensure_schema().await.unwrap();
    drop(migration_store);
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v5-backup");
    let backup_db = rusqlite::Connection::open(std::path::PathBuf::from(backup)).unwrap();
    assert_eq!(
        backup_db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        5
    );
    drop(backup_db);
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    assert_eq!(
        db.query_row(
            "SELECT edit_superseded,embed_context,plain_vector IS NOT NULL FROM segments WHERE id=?1",
            [segment.id.to_string()],
            |row| Ok((
                row.get::<_, bool>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, bool>(2)?
            ))
        )
        .unwrap(),
        (false, Some("Which reply?".to_owned()), true)
    );
    let indexes: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type='index' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(indexes.iter().any(|name| name == "segments_edit_path_ts"));
    assert!(indexes.iter().any(|name| name == "segments_edit_turn_ts"));
}

#[tokio::test]
async fn schema_v4_upgrade_keeps_both_backups() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("memento.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let version = rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
        .unwrap();
    assert_eq!(version, 10);
    drop(store);
}

#[tokio::test]
async fn schema_v4_upgrades_to_v7_with_backup_and_keeps_existing_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("memento.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let segment = assistant_chunk("kept", 0, "kept text survives the upgrade");
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "ALTER TABLE segments DROP COLUMN edit_superseded;
         ALTER TABLE segments DROP COLUMN embed_context;
         ALTER TABLE segments DROP COLUMN plain_vector;
         PRAGMA user_version=4;",
    )
    .unwrap();
    drop(db);
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    drop(store);
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v4-backup");
    let backup_db = rusqlite::Connection::open(std::path::PathBuf::from(backup)).unwrap();
    assert_eq!(
        backup_db
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        4
    );
    drop(backup_db);
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    assert_eq!(
        db.query_row("SELECT text,edit_superseded FROM segments", [], |row| Ok((
            row.get::<_, String>(0)?,
            row.get::<_, bool>(1)?
        )))
        .unwrap(),
        ("kept text survives the upgrade".to_owned(), false)
    );
    assert_eq!(stored_question(&path, segment.id), (None, None));
    assert_eq!(
        stored_vector(&path, segment.id).0,
        fake_vector(&segment.text).await
    );
}

#[tokio::test]
async fn schema_v6_moves_tool_record_vectors_and_preserves_other_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v6.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let command = Segment {
        kind: Kind::Command,
        ..assistant_chunk("command", 0, "cargo test output")
    };
    let file_change = Segment {
        kind: Kind::FileChange,
        ..assistant_chunk("file-change", 0, "write src/lib.rs")
    };
    let prose = assistant_chunk("prose", 0, "the assistant reply");
    store
        .upsert_segments(&[command.clone(), file_change.clone(), prose.clone()])
        .await
        .unwrap();
    drop(store);

    let db = rusqlite::Connection::open(&path).unwrap();
    let command_plain = fake_vector("plain command")
        .await
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    let file_plain = fake_vector("plain edit")
        .await
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    let prose_plain = fake_vector(&prose.text)
        .await
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect::<Vec<_>>();
    for (segment, context, plain) in [
        (&command, "question command", command_plain),
        (&file_change, "question edit", file_plain),
        (&prose, "question prose", prose_plain),
    ] {
        db.execute(
            "UPDATE segments SET embed_context=?1,plain_vector=?2 WHERE id=?3",
            rusqlite::params![context, plain, segment.id.to_string()],
        )
        .unwrap();
    }
    db.pragma_update(None, "user_version", 6).unwrap();
    drop(db);

    let migrated = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    migrated.ensure_schema().await.unwrap();
    drop(migrated);
    let mut backup_path = path.as_os_str().to_os_string();
    backup_path.push(".v6-backup");
    assert!(std::path::PathBuf::from(&backup_path).is_file());

    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    for segment in [&command, &file_change] {
        let (vector, plain, context): (Vec<u8>, Option<Vec<u8>>, Option<String>) = db
            .query_row(
                "SELECT vector,plain_vector,embed_context FROM segments WHERE id=?1",
                [segment.id.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(plain.is_none());
        assert!(context.is_none());
        assert_eq!(
            vector,
            if segment.kind == Kind::Command {
                fake_vector("plain command").await
            } else {
                fake_vector("plain edit").await
            }
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
        );
    }
    let (prose_vector, prose_plain, prose_context): (Vec<u8>, Option<Vec<u8>>, Option<String>) = db
        .query_row(
            "SELECT vector,plain_vector,embed_context FROM segments WHERE id=?1",
            [prose.id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(prose_vector, prose_plain.unwrap());
    assert_eq!(prose_context.as_deref(), Some("question prose"));
    drop(db);

    let store = Store::sqlite(path, Arc::new(FakeEmbedder)).await.unwrap();
    store.ensure_schema().await.unwrap();
    drop(store);
}

#[tokio::test]
async fn schema_v7_upgrade_backfills_command_openings_and_rebuilds_fts() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v7.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let first = Segment {
        kind: Kind::Command,
        ..assistant_chunk("command", 0, "commandopening word")
    };
    let later = Segment {
        kind: Kind::Command,
        chunk_index: 1,
        text: "later output text".into(),
        ..assistant_chunk("command", 1, "later output text")
    };
    store
        .upsert_segments(&[first.clone(), later.clone()])
        .await
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute(
        "UPDATE segments SET opening=NULL WHERE id=?1",
        [later.id.to_string()],
    )
    .unwrap();
    db.pragma_update(None, "user_version", 7).unwrap();
    let original_text: String = db
        .query_row(
            "SELECT text FROM segments WHERE id=?1",
            [later.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let original_vector: Vec<u8> = db
        .query_row(
            "SELECT vector FROM segments WHERE id=?1",
            [later.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    drop(db);
    Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap()
        .ensure_schema()
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let opening: Option<String> = db
        .query_row(
            "SELECT opening FROM segments WHERE id=?1",
            [later.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(opening.as_deref(), Some(first.text.as_str()));
    assert_eq!(
        db.query_row(
            "SELECT text,vector FROM segments WHERE id=?1",
            [later.id.to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
        .unwrap(),
        (original_text, original_vector)
    );
    db.execute(
        "INSERT INTO segments_fts(segments_fts, rank) VALUES('integrity-check', 1)",
        [],
    )
    .unwrap();
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v7-backup");
    assert!(std::path::PathBuf::from(backup).is_file());
}

#[tokio::test]
async fn schema_v8_upgrade_rebuilds_the_keyword_index_and_keeps_openings_and_vectors() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v8.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let command = |chunk_index, text| Segment {
        kind: Kind::Command,
        ..assistant_chunk("command", chunk_index, text)
    };
    store
        .upsert_segments(&[command(0, "openingword run"), command(1, "later output")])
        .await
        .unwrap();
    drop(store);
    let rows = |db: &rusqlite::Connection| {
        db.prepare("SELECT id,text,opening,vector FROM segments ORDER BY id")
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA user_version=8;").unwrap();
    let before = rows(&db);
    drop(db);
    let reopened = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    reopened.ensure_schema().await.unwrap();
    reopened.ensure_schema().await.unwrap();
    drop(reopened);
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(rows(&db), before);
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH 'opening:openingword'",
            [],
            |row| row.get::<_, u32>(0),
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH 'text:later'",
            [],
            |row| row.get::<_, u32>(0),
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH 'marmosetonly'",
            [],
            |row| row.get::<_, u32>(0),
        )
        .unwrap(),
        0
    );
    db.execute(
        "INSERT INTO segments_fts(segments_fts, rank) VALUES('integrity-check', 1)",
        [],
    )
    .unwrap();
    let has_summary: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('segments') WHERE name='summary')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!has_summary);
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v8-backup");
    assert!(std::path::PathBuf::from(backup).is_file());
}

#[tokio::test]
async fn schema_v9_upgrade_drops_summaries_and_preserves_search_data() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("v9.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    let command = |chunk_index, text| Segment {
        kind: Kind::Command,
        ..assistant_chunk("command", chunk_index, text)
    };
    store
        .upsert_segments(&[
            command(0, "openingword build"),
            command(1, "later output needlevalue"),
        ])
        .await
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "ALTER TABLE segments ADD COLUMN summary TEXT;
         DROP TRIGGER segments_insert; DROP TRIGGER segments_delete; DROP TRIGGER segments_update;
         DROP TABLE segments_fts;
         CREATE VIRTUAL TABLE segments_fts USING fts5(text, opening, summary, content='segments', content_rowid='rowid', tokenize='porter unicode61');
         CREATE TRIGGER segments_insert AFTER INSERT ON segments BEGIN
             INSERT INTO segments_fts(rowid, text, opening, summary) VALUES (new.rowid, new.text, new.opening, new.summary);
         END;
         CREATE TRIGGER segments_delete AFTER DELETE ON segments BEGIN
             INSERT INTO segments_fts(segments_fts, rowid, text, opening, summary) VALUES ('delete', old.rowid, old.text, old.opening, old.summary);
         END;
         CREATE TRIGGER segments_update AFTER UPDATE OF text, opening, summary ON segments BEGIN
             INSERT INTO segments_fts(segments_fts, rowid, text, opening, summary) VALUES ('delete', old.rowid, old.text, old.opening, old.summary);
             INSERT INTO segments_fts(rowid, text, opening, summary) VALUES (new.rowid, new.text, new.opening, new.summary);
         END;
         INSERT INTO segments_fts(segments_fts) VALUES('rebuild');
         UPDATE segments SET summary='marmosetonly word' WHERE chunk_index=1;
         PRAGMA user_version=9;",
    )
    .unwrap();
    let before = {
        let mut statement = db
            .prepare("SELECT id,text,opening,vector FROM segments ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    drop(db);
    let upgraded = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    upgraded.ensure_schema().await.unwrap();
    drop(upgraded);
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut statement = db
        .prepare("SELECT id,text,opening,vector FROM segments ORDER BY id")
        .unwrap();
    let after = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Vec<u8>>(3)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(after, before);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH 'opening:openingword'",
            [],
            |row| row.get::<_, u32>(0),
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH 'text:later'",
            [],
            |row| row.get::<_, u32>(0),
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH 'marmosetonly'",
            [],
            |row| row.get::<_, u32>(0),
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
            .unwrap(),
        10
    );
    let has_summary: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('segments') WHERE name='summary')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!has_summary);
    db.execute(
        "INSERT INTO segments_fts(segments_fts, rank) VALUES('integrity-check', 1)",
        [],
    )
    .unwrap();
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".v9-backup");
    assert!(std::path::PathBuf::from(backup).is_file());
}
