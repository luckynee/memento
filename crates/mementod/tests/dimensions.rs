#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{collections::HashMap, path::Path, sync::Arc};

use memento_core::{
    lineage::{Ancestor, SessionKey},
    protocol::Kind,
    segment::Segment,
};
use mementod::{
    embed::{DEFAULT_DIMENSIONS, Embedder, FAKE_EMBEDDING_MODEL, FakeEmbedder, SizedFakeEmbedder},
    store::{ScopeFilter, Store},
};
use uuid::Uuid;

const NARROW_DIMENSIONS: usize = 256;
const NARROW_MODEL: &str = "memento/fake-embedder-256";
const UNMATCHED_QUERY: &str = "zzzunmatched";

fn segment(id: u128, source: &str, text: &str, ts: &str) -> Segment {
    Segment {
        id: Uuid::from_u128(id),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind: Kind::Decision,
        text: text.into(),
        source_id: source.into(),
        chunk_index: 0,
        ts: ts.parse().unwrap(),
        tool: None,
        recalled: false,
        key: None,
        path: None,
        paths: vec![],
    }
}

async fn write_default_dimension_rows(path: &Path) {
    let store = Store::sqlite(path.to_path_buf(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    store.ensure_schema().await.unwrap();
    store
        .upsert_segments(&[
            segment(
                1,
                "a",
                "alpha decision about caching",
                "2026-12-01T10:00:00Z",
            ),
            segment(
                2,
                "b",
                "beta decision about retries",
                "2026-12-01T11:00:00Z",
            ),
        ])
        .await
        .unwrap();
}

fn stored_blob_lengths(path: &Path) -> Vec<i64> {
    let connection = rusqlite::Connection::open(path).unwrap();
    let mut statement = connection
        .prepare("SELECT length(vector) FROM segments ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| row.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

async fn search_ids(store: &Store, query: &str) -> Vec<Uuid> {
    store
        .hybrid_candidates(query, &ScopeFilter::default(), 10)
        .await
        .unwrap()
        .into_iter()
        .map(|candidate| candidate.segment.id)
        .collect()
}

#[tokio::test]
async fn store_with_other_dimension_ingests_searches_and_reembeds_older_rows() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dimensions.db");
    write_default_dimension_rows(&path).await;
    let embedder = Arc::new(SizedFakeEmbedder::new(NARROW_MODEL, NARROW_DIMENSIONS));
    let store = Store::sqlite(path.clone(), embedder).await.unwrap();
    store.ensure_schema().await.unwrap();
    assert_eq!(store.dimensions(), NARROW_DIMENSIONS);
    assert_eq!(store.reembed_pending().await.unwrap(), 2);
    assert_eq!(
        search_ids(&store, "caching").await,
        vec![Uuid::from_u128(1)]
    );
    assert!(search_ids(&store, UNMATCHED_QUERY).await.is_empty());
    let lineage = [Ancestor {
        key: SessionKey {
            harness: "h".into(),
            session: "s".into(),
        },
        cutoff: None,
    }];
    let counts = store
        .ingest_segments(
            &[segment(
                3,
                "c",
                "alpha decision about caching",
                "2026-12-01T12:00:00Z",
            )],
            &HashMap::new(),
            &HashMap::new(),
            &lineage,
            0.95,
            0.8,
        )
        .await
        .unwrap();
    assert_eq!(counts, (1, 0));
    assert_eq!(store.reembed_pending().await.unwrap(), 2);
    assert_eq!(store.reembed_batch(64).await.unwrap(), 2);
    assert_eq!(store.reembed_pending().await.unwrap(), 0);
    assert_eq!(search_ids(&store, UNMATCHED_QUERY).await.len(), 3);
    drop(store);
    assert_eq!(
        stored_blob_lengths(&path),
        vec![(NARROW_DIMENSIONS * std::mem::size_of::<f32>()) as i64; 3]
    );
}

#[tokio::test]
async fn same_model_marker_with_other_dimension_is_skipped_and_reembedded() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("marker.db");
    write_default_dimension_rows(&path).await;
    let embedder = Arc::new(SizedFakeEmbedder::new(
        FAKE_EMBEDDING_MODEL,
        NARROW_DIMENSIONS,
    ));
    assert_eq!(embedder.model_id(), FakeEmbedder.model_id());
    let store = Store::sqlite(path.clone(), embedder).await.unwrap();
    store.ensure_schema().await.unwrap();
    assert_eq!(store.reembed_pending().await.unwrap(), 2);
    assert!(search_ids(&store, UNMATCHED_QUERY).await.is_empty());
    assert_eq!(store.reembed_batch(64).await.unwrap(), 2);
    assert_eq!(store.reembed_pending().await.unwrap(), 0);
    assert_eq!(search_ids(&store, UNMATCHED_QUERY).await.len(), 2);
    drop(store);
    let reopened = Store::sqlite(path.clone(), Arc::new(FakeEmbedder))
        .await
        .unwrap();
    assert_eq!(reopened.reembed_pending().await.unwrap(), 2);
    assert!(search_ids(&reopened, UNMATCHED_QUERY).await.is_empty());
    assert_eq!(reopened.dimensions(), DEFAULT_DIMENSIONS);
}

#[tokio::test]
async fn store_rejects_zero_dimension_embedder() {
    let embedder = Arc::new(SizedFakeEmbedder::new(NARROW_MODEL, 0));
    assert!(Store::sqlite(":memory:".into(), embedder).await.is_err());
}
