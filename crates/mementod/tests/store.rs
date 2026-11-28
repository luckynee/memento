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
use qdrant_client::{Qdrant, qdrant::DeleteCollectionBuilder};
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
async fn qdrant_storage_round_trip() {
    let Ok(url) = std::env::var("MEMENTO_TEST_QDRANT_URL") else {
        eprintln!("skipping Qdrant integration test: MEMENTO_TEST_QDRANT_URL is unset");
        return;
    };
    let client = Qdrant::from_url(&url).build().unwrap();
    let prefix = format!(
        "memento_test_{}",
        Uuid::new_v5(
            &Uuid::NAMESPACE_OID,
            format!("{:?}", std::time::SystemTime::now()).as_bytes()
        )
        .simple()
    );
    let store = Store::new(client.clone(), &prefix, Arc::new(FakeEmbedder));
    let result = run_test(&store).await;
    for collection in [
        format!("{prefix}_segments"),
        format!("{prefix}_sessions"),
        format!("{prefix}_continuations"),
    ] {
        if client.collection_exists(&collection).await.unwrap() {
            client
                .delete_collection(DeleteCollectionBuilder::new(collection))
                .await
                .unwrap();
        }
    }
    result.unwrap();
}

#[tokio::test]
async fn qdrant_backfill_reembeds_legacy_points() {
    use qdrant_client::qdrant::{DeletePayloadPointsBuilder, PointId, PointsIdsList};
    let Ok(url) = std::env::var("MEMENTO_TEST_QDRANT_URL") else {
        return;
    };
    let client = Qdrant::from_url(&url).build().unwrap();
    let prefix = format!("memento_reembed_{}", test_id().simple());
    let store = Store::new(client.clone(), &prefix, Arc::new(FakeEmbedder));
    store.ensure_schema().await.unwrap();
    let segment = Segment {
        id: test_id(),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::FileRef,
        text: "distinctive lexicalneedle".into(),
        source_id: "source".into(),
        chunk_index: 0,
        ts: "2026-11-18T10:00:00Z".parse().unwrap(),
        tool: None,
        recalled: false,
        path: None,
        paths: vec![],
    };
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    client
        .delete_payload(
            DeletePayloadPointsBuilder::new(
                format!("{prefix}_segments"),
                vec!["vector_model".into()],
            )
            .points_selector(PointsIdsList {
                ids: vec![PointId::from(segment.id.to_string())],
            })
            .wait(true),
        )
        .await
        .unwrap();
    assert_eq!(store.reembed_pending().await.unwrap(), 1);
    assert!(
        store
            .hybrid_candidates("absenttoken", &ScopeFilter::default(), 50)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .hybrid_candidates("lexicalneedle", &ScopeFilter::default(), 50)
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
            .hybrid_candidates("absenttoken", &ScopeFilter::default(), 50)
            .await
            .unwrap()
            .len(),
        1
    );
    for collection in ["segments", "sessions", "continuations"] {
        client
            .delete_collection(DeleteCollectionBuilder::new(format!(
                "{prefix}_{collection}"
            )))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn sqlite_storage_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("store.db");
    let store = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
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
            .0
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
            .0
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
        path: None,
        paths: vec![],
    };
    store
        .upsert_segments(std::slice::from_ref(&segment))
        .await
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP INDEX segments_vector_model;
         ALTER TABLE segments DROP COLUMN vector_model;
         ALTER TABLE segments DROP COLUMN recalled;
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
        "DROP INDEX segments_vector_model;
         ALTER TABLE segments DROP COLUMN vector_model;
         ALTER TABLE segments DROP COLUMN recalled;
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
    assert_eq!(version, 3);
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
        mementod::embed::DIMENSIONS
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
            .ingest_segments(&[first], &roles, &lineage, 0.95, 0.8)
            .await
            .unwrap(),
        (1, 0)
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE segments SET vector_model='legacy'", [])
        .unwrap();
    assert_eq!(
        store
            .ingest_segments(&[second], &roles, &lineage, 0.95, 0.8)
            .await
            .unwrap(),
        (1, 0)
    );
    assert_eq!(
        store
            .ingest_segments(&[third], &roles, &lineage, 0.95, 0.8)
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
    assert!(hits.iter().any(|(segment, _)| segment.id == lexical.id));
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
    assert!(hits.iter().any(|(segment, _)| segment.id == semantic.id));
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
        mementod::embed::DIMENSIONS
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
                .ingest_segments(&segments, &roles, &lineage, 0.95, 0.9)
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
        path: None,
        paths: vec![],
    };
    let plain = Segment {
        id: uuid::Uuid::from_u128(77),
        source_id: "plain".into(),
        recalled: false,
        ..flagged.clone()
    };
    flagged.recalled = true;
    store
        .upsert_segments(&[flagged.clone(), plain.clone()])
        .await
        .unwrap();
    drop(store);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "ALTER TABLE segments DROP COLUMN recalled;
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
        3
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
