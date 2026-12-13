    use super::*;
    use crate::embed::{Embedder, FakeEmbedder};
    use memento_core::protocol::Kind;
    use rusqlite::Connection;

    #[tokio::test]
    async fn fts_sanitizes_operators_and_empty_queries() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        for query in [
            "\"quoted\"",
            "AND OR NOT",
            "NEAR(alpha beta)",
            "*",
            "field:value",
            "",
        ] {
            store
                .hybrid_candidates(query, &ScopeFilter::default(), 50)
                .await
                .unwrap();
        }
        assert_eq!(
            fts_query("\"foo\" AND NEAR(bar)*:baz"),
            "\"foo\" OR \"AND\" OR \"NEAR\" OR \"bar\" OR \"baz\""
        );
        assert!(fts_query("* : \"").is_empty());
    }

    #[tokio::test]
    async fn lineage_cutoff_is_inclusive_and_subsecond_precise() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = |id: &str, timestamp: &str| Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, id.as_bytes()),
            harness: "h".into(),
            project: "p".into(),
            session: "parent".into(),
            kind: Kind::FileRef,
            text: id.into(),
            source_id: id.into(),
            chunk_index: 0,
            ts: timestamp.parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        let boundary = segment("boundary", "2026-01-01T00:00:00.500Z");
        let after = segment("after", "2026-01-01T00:00:00.501Z");
        store
            .upsert_segments(&[boundary.clone(), after])
            .await
            .unwrap();
        let filter = ScopeFilter {
            lineage: Some(vec![Ancestor {
                key: SessionKey {
                    harness: "h".into(),
                    session: "parent".into(),
                },
                cutoff: Some("2026-01-01T00:00:00.500Z".parse().unwrap()),
            }]),
            ..Default::default()
        };
        assert_eq!(
            store.scroll_segments(&filter).await.unwrap(),
            vec![boundary]
        );
    }

    async fn assert_cached_search_matches_reload(store: &SqliteStore, filters: &[ScopeFilter]) {
        for filter in filters {
            for query in ["alpha", "beta file", "*"] {
                let cached = store.hybrid_candidates(query, filter, 50).await.unwrap();
                store
                    .run(|connection| {
                        connection.invalidate_dense_cache();
                        Ok(())
                    })
                    .await
                    .unwrap();
                let reloaded = store.hybrid_candidates(query, filter, 50).await.unwrap();
                assert_eq!(cached, reloaded);
                let sql_ids: Vec<_> = store
                    .scroll_segments(filter)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|segment| segment.id)
                    .collect();
                let filter = filter.clone();
                let cached_ids = store
                    .run(move |connection| {
                        connection.ensure_dense_cache()?;
                        Ok(connection
                            .dense_cache
                            .as_ref()
                            .unwrap()
                            .iter()
                            .filter(|candidate| matches_filter(&candidate.segment, &filter))
                            .map(|candidate| candidate.segment.id)
                            .collect::<Vec<_>>())
                    })
                    .await
                    .unwrap();
                assert_eq!(sql_ids, cached_ids);
            }
        }
    }

    async fn assert_dense_cache_matches_reload(store: &SqliteStore) {
        store
            .run(move |connection| {
                connection.ensure_dense_cache()?;
                let cached = connection.dense_cache.as_ref().unwrap();
                let loaded = load_segments(&connection.connection, &ScopeFilter::default())?;
                assert_eq!(cached.len(), loaded.len());
                for (cached, loaded) in cached.iter().zip(loaded) {
                    assert_eq!(cached.segment, loaded.segment);
                    assert_eq!(cached.vector, loaded.vector);
                    assert_eq!(cached.vector_norm.to_bits(), vector_norm(&cached.vector).to_bits());
                    assert_eq!(cached.source_role, loaded.source_role);
                    assert_eq!(cached.provenance, loaded.provenance);
                    assert_eq!(cached.vector_model, loaded.vector_model);
                }
                Ok(())
            })
            .await
            .unwrap();
        assert_cached_search_matches_reload(store, &[ScopeFilter::default()]).await;
    }

    async fn assert_cached_norms_are_consistent(store: &SqliteStore) {
        store
            .run(move |connection| {
                connection.ensure_dense_cache()?;
                for cached in connection.dense_cache.as_ref().unwrap() {
                    assert_eq!(
                        cached.vector_norm.to_bits(),
                        vector_norm(&cached.vector).to_bits()
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dense_cache_matches_reload_after_mixed_mutations() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = |source: &str, project: &str, session: &str, chunk: u32| Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{source}-{chunk}").as_bytes()),
            harness: "h".into(),
            project: project.into(),
            session: session.into(),
            kind: Kind::FileRef,
            text: format!("alpha {source} {chunk}"),
            source_id: source.into(),
            chunk_index: chunk,
            ts: format!("2026-01-01T00:00:0{chunk}.500Z").parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        let first = segment("one", "p", "parent", 0);
        let second = segment("one", "p", "parent", 1);
        let other = segment("two", "other", "child", 0);
        let filters = vec![
            ScopeFilter::default(),
            ScopeFilter {
                project: Some("p".into()),
                kinds: Some(vec![Kind::FileRef]),
                ..Default::default()
            },
            ScopeFilter {
                sessions: Some(vec![SessionKey {
                    harness: "h".into(),
                    session: "parent".into(),
                }]),
                lineage: Some(vec![Ancestor {
                    key: SessionKey {
                        harness: "h".into(),
                        session: "parent".into(),
                    },
                    cutoff: Some("2026-01-01T00:00:00.500Z".parse().unwrap()),
                }]),
                ..Default::default()
            },
        ];
        store
            .upsert_segments(&[first.clone(), second.clone(), other.clone()])
            .await
            .unwrap();
        assert_cached_norms_are_consistent(&store).await;
        assert_dense_cache_matches_reload(&store).await;
        let mut updated = first.clone();
        updated.text = "beta replacement".into();
        store.upsert_segments(&[updated]).await.unwrap();
        assert_cached_norms_are_consistent(&store).await;
        assert_dense_cache_matches_reload(&store).await;
        store
            .delete_stale_chunks("h", "parent", "one", 1)
            .await
            .unwrap();
        assert_dense_cache_matches_reload(&store).await;
        store
            .upsert_segments(std::slice::from_ref(&second))
            .await
            .unwrap();
        assert_dense_cache_matches_reload(&store).await;
        let lineage = vec![Ancestor {
            key: SessionKey {
                harness: "h".into(),
                session: "parent".into(),
            },
            cutoff: None,
        }];
        store
            .ingest_segments(&[first], &HashMap::new(), &lineage, 0.95, 0.8)
            .await
            .unwrap();
        assert_cached_norms_are_consistent(&store).await;
        assert_dense_cache_matches_reload(&store).await;
        store.mark_recalled(&[second.id]).await.unwrap();
        assert_dense_cache_matches_reload(&store).await;
        store
            .delete_segments(&ScopeFilter {
                project: Some("other".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_cached_search_matches_reload(&store, &filters).await;
    }

    #[tokio::test]
    async fn ingest_detects_duplicates_added_earlier_in_the_batch() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = |source: &str, text: &str| Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, source.as_bytes()),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::AssistantNote,
            text: text.into(),
            source_id: source.into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        let first = segment("first", "shared stable words");
        let duplicate = segment("duplicate", "shared stable words");
        let later = segment("later", "unrelated prose to trigger initial load");
        let roles = HashMap::from([
            ("first".to_owned(), Role::Assistant),
            ("duplicate".to_owned(), Role::Assistant),
            ("later".to_owned(), Role::Assistant),
        ]);
        let (stored, duplicates) = store
            .ingest_segments(
                &[later, first, duplicate.clone()],
                &roles,
                &[Ancestor {
                    key: SessionKey {
                        harness: "h".into(),
                        session: "s".into(),
                    },
                    cutoff: None,
                }],
                0.99,
                0.5,
            )
            .await
            .unwrap();
        assert_eq!(duplicates, 1);
        assert_eq!(stored, 2);
        let segments = store.scroll_segments(&ScopeFilter::default()).await.unwrap();
        assert!(!segments.iter().any(|segment| segment.id == duplicate.id));
        assert_eq!(segments.len(), 2);
    }

    const LONG_NOTE_PREFIX: &str = "The nightly ingest job reads every exported session transcript, \
        splits the prose into segments, embeds each segment with the frozen model, and writes \
        the vectors into the local database before the morning digest runs for every project \
        with a batch size of";

    fn long_note(batch_size: &str) -> String {
        format!("{LONG_NOTE_PREFIX} {batch_size} items per transaction.")
    }

    fn long_decision(text: &str) -> String {
        format!(
            "{text} because the storage layer must keep every changed fact, the retrieval layer \
             ranks current facts first, and the operators reviewed the replay evidence together \
             with the synthetic suite before approving this policy for every project."
        )
    }

    fn todo_snapshot(write_suite_status: &str) -> String {
        [
            "- [completed] Audit the ingest pipeline and storage paths",
            "- [completed] Reproduce the calibration stress results locally",
            &format!("- [{write_suite_status}] Write the extended synthetic duplicate suite"),
            "- [pending] Compare duplicate policies on the synthetic suite",
            "- [pending] Implement the conservative ingest rule with tests",
            "- [pending] Evaluate retrieval time near duplicate suppression",
            "- [pending] Run the isolated retrieval and latency benchmarks",
            "- [pending] Update the design map and benchmark documents",
        ]
        .join("\n")
    }

    fn prose_segment(source: &str, kind: Kind, text: &str, ts: &str) -> Segment {
        Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, source.as_bytes()),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind,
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

    async fn passes_semantic_gate(left: &str, right: &str) -> bool {
        let vectors = FakeEmbedder
            .embed_documents(vec![left.to_owned(), right.to_owned()])
            .await
            .unwrap();
        cosine(&vectors[0], &vectors[1]) >= 0.95 && shingle_jaccard(left, right) >= 0.8
    }

    async fn ingest_in_order(segments: &[Segment]) -> (SqliteStore, Vec<(usize, usize)>) {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let lineage = [Ancestor {
            key: SessionKey {
                harness: "h".into(),
                session: "s".into(),
            },
            cutoff: None,
        }];
        let roles = segments
            .iter()
            .map(|segment| (segment.source_id.clone(), Role::Assistant))
            .collect::<HashMap<_, _>>();
        let mut counts = Vec::with_capacity(segments.len());
        for segment in segments {
            counts.push(
                store
                    .ingest_segments(std::slice::from_ref(segment), &roles, &lineage, 0.95, 0.8)
                    .await
                    .unwrap(),
            );
        }
        (store, counts)
    }

    async fn stored_sources(store: &SqliteStore) -> Vec<String> {
        let mut sources = store
            .scroll_segments(&ScopeFilter::default())
            .await
            .unwrap()
            .into_iter()
            .map(|segment| segment.source_id)
            .collect::<Vec<_>>();
        sources.sort();
        sources
    }

    #[tokio::test]
    async fn ingest_keeps_near_duplicate_with_changed_number() {
        let original = long_note("64");
        let changed = long_note("128");
        assert!(original.split_whitespace().count() >= 40);
        assert!(passes_semantic_gate(&original, &changed).await);
        let (store, counts) = ingest_in_order(&[
            prose_segment("original", Kind::AssistantNote, &original, "2026-01-01T00:00:00Z"),
            prose_segment("changed", Kind::AssistantNote, &changed, "2026-01-01T00:00:01Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (1, 0)]);
        assert_eq!(stored_sources(&store).await, ["changed", "original"]);
    }

    #[tokio::test]
    async fn ingest_discards_exact_repeat_from_another_source() {
        let note = long_note("64");
        let (store, counts) = ingest_in_order(&[
            prose_segment("original", Kind::AssistantNote, &note, "2026-01-01T00:00:00Z"),
            prose_segment("repeat", Kind::AssistantNote, &note, "2026-01-01T00:00:01Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (0, 1)]);
        assert_eq!(stored_sources(&store).await, ["original"]);
    }

    #[tokio::test]
    async fn ingest_keeps_reassertion_after_newer_change() {
        let original = long_note("64");
        let changed = long_note("128");
        let (store, counts) = ingest_in_order(&[
            prose_segment("first", Kind::AssistantNote, &original, "2026-01-01T00:00:00Z"),
            prose_segment("changed", Kind::AssistantNote, &changed, "2026-01-01T00:00:01Z"),
            prose_segment("reasserted", Kind::AssistantNote, &original, "2026-01-01T00:00:02Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (1, 0), (1, 0)]);
        assert_eq!(
            stored_sources(&store).await,
            ["changed", "first", "reasserted"]
        );
    }

    #[tokio::test]
    async fn ingest_discards_repeat_when_change_is_older_than_restated_original() {
        let original = long_note("64");
        let changed = long_note("128");
        let (store, counts) = ingest_in_order(&[
            prose_segment("changed", Kind::AssistantNote, &changed, "2026-01-01T00:00:00Z"),
            prose_segment("first", Kind::AssistantNote, &original, "2026-01-01T00:00:01Z"),
            prose_segment("repeat", Kind::AssistantNote, &original, "2026-01-01T00:00:02Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (1, 0), (0, 1)]);
        assert_eq!(stored_sources(&store).await, ["changed", "first"]);
    }

    #[tokio::test]
    async fn retried_repeat_stays_discarded_after_a_later_change() {
        let original = long_note("64");
        let changed = long_note("128");
        let repeat = prose_segment("repeat", Kind::AssistantNote, &original, "2026-01-01T00:00:01Z");
        let (store, counts) = ingest_in_order(&[
            prose_segment("first", Kind::AssistantNote, &original, "2026-01-01T00:00:00Z"),
            repeat.clone(),
            prose_segment("changed", Kind::AssistantNote, &changed, "2026-01-01T00:00:02Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (0, 1), (1, 0)]);
        let lineage = [Ancestor {
            key: SessionKey {
                harness: "h".into(),
                session: "s".into(),
            },
            cutoff: None,
        }];
        let roles = HashMap::from([("repeat".to_owned(), Role::Assistant)]);
        let retried = store
            .ingest_segments(std::slice::from_ref(&repeat), &roles, &lineage, 0.95, 0.8)
            .await
            .unwrap();
        assert_eq!(retried, (0, 1));
        assert_eq!(stored_sources(&store).await, ["changed", "first"]);
    }

    #[tokio::test]
    async fn ingest_keeps_todo_snapshots_with_changed_status() {
        let before = todo_snapshot("in_progress");
        let after = todo_snapshot("completed");
        assert!(passes_semantic_gate(&before, &after).await);
        let (store, counts) = ingest_in_order(&[
            prose_segment("before", Kind::Task, &before, "2026-01-01T00:00:00Z"),
            prose_segment("after", Kind::Task, &after, "2026-01-01T00:00:01Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (1, 0)]);
        assert_eq!(stored_sources(&store).await, ["after", "before"]);
    }

    #[tokio::test]
    async fn ingest_discards_decision_restated_with_case_and_punctuation_only() {
        let original = long_decision("Store conservatively and retrieve selectively");
        let restated = original.to_uppercase().replace(',', "").replace('.', "!");
        let (store, counts) = ingest_in_order(&[
            prose_segment("original", Kind::Decision, &original, "2026-01-01T00:00:00Z"),
            prose_segment("restated", Kind::Decision, &restated, "2026-01-01T00:00:01Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (0, 1)]);
        assert_eq!(stored_sources(&store).await, ["original"]);
    }

    #[tokio::test]
    async fn ingest_keeps_decision_with_added_function_word() {
        let original = long_decision("Store conservatively and retrieve selectively");
        let extended = long_decision("Store conservatively and also retrieve selectively");
        assert!(passes_semantic_gate(&original, &extended).await);
        let (store, counts) = ingest_in_order(&[
            prose_segment("original", Kind::Decision, &original, "2026-01-01T00:00:00Z"),
            prose_segment("extended", Kind::Decision, &extended, "2026-01-01T00:00:01Z"),
        ])
        .await;
        assert_eq!(counts, vec![(1, 0), (1, 0)]);
        assert_eq!(stored_sources(&store).await, ["extended", "original"]);
    }

    #[tokio::test]
    async fn dense_cache_mutation_patches_are_noops_without_loaded_cache() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, b"unloaded-cache"),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::FileRef,
            text: "unloaded cache".into(),
            source_id: "source".into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00.123456789Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        store.upsert_segments(std::slice::from_ref(&segment)).await.unwrap();
        let cached_segment = segment.clone();
        store
            .run(move |connection| {
                assert!(connection.dense_cache.is_none());
                let generation = connection.cache_generation;
                connection.invalidate_dense_cache();
                assert_eq!(connection.cache_generation, generation + 1);
                connection.upsert_dense_cache(StoredSegment {
                    segment: cached_segment,
                    vector: vec![0.0; 384],
                    vector_norm: 0.0,
                    source_role: None,
                    provenance: None,
                    vector_model: FakeEmbedder.model_id().to_owned(),
                });
                assert_eq!(connection.cache_generation, generation + 2);
                connection.remove_dense_cache(segment.id);
                assert_eq!(connection.cache_generation, generation + 3);
                connection.mark_dense_cache_recalled(segment.id);
                assert_eq!(connection.cache_generation, generation + 4);
                connection.remove_stale_dense_cache_chunks("h", "s", "source", 0);
                assert_eq!(connection.cache_generation, generation + 5);
                Ok(())
            })
            .await
            .unwrap();
        store
            .ingest_segments(
                std::slice::from_ref(&segment),
                &HashMap::new(),
                &[Ancestor {
                    key: SessionKey {
                        harness: "h".into(),
                        session: "s".into(),
                    },
                    cutoff: None,
                }],
                1.0,
                1.0,
            )
            .await
            .unwrap();
        store.mark_recalled(&[segment.id]).await.unwrap();
        store.delete_stale_chunks("h", "s", "source", 0).await.unwrap();
        store
            .run(|connection| {
                assert!(connection.dense_cache.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn hybrid_search_retries_fts_after_cache_changes_between_phases() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = |source: &str, text: &str| Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, source.as_bytes()),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::FileRef,
            text: text.into(),
            source_id: source.into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        let original = segment("original", "shared interleaving token");
        store.upsert_segments(std::slice::from_ref(&original)).await.unwrap();
        let filter = ScopeFilter::default();
        let lexical_query = fts_query("shared interleaving token");
        let lexical = store
            .run({
                let filter = filter.clone();
                let lexical_query = lexical_query.clone();
                move |connection| connection.lexical_candidates(&lexical_query, &filter)
            })
            .await
            .unwrap();
        let generation = lexical.0;
        let stale_ids = lexical.1.clone();
        let inserted = segment("inserted", "shared interleaving token");
        let inserted_id = inserted.id;
        store
            .run(move |connection| {
                connection.execute("DELETE FROM segments WHERE id=?1", [original.id.to_string()])?;
                connection.remove_dense_cache(original.id);
                let vector = vec![1.0; 384];
                write_segment(
                    connection,
                    &inserted,
                    &vector,
                    None,
                    FakeEmbedder.model_id(),
                )?;
                connection.upsert_dense_cache(StoredSegment {
                    segment: inserted,
                    vector_norm: vector_norm(&vector),
                    vector,
                    source_role: None,
                    provenance: None,
                    vector_model: FakeEmbedder.model_id().to_owned(),
                });
                Ok(())
            })
            .await
            .unwrap();
        let vector = FakeEmbedder
            .embed_query("shared interleaving token".into())
            .await
            .unwrap();
        let actual = store
            .run({
                let filter = filter.clone();
                let model_id = store.model_id().to_owned();
                let lexical_query = lexical_query.clone();
                let vector = vector.clone();
                move |connection| {
                    connection.score_candidates(
                        &vector,
                        &filter,
                        &model_id,
                        &lexical_query,
                        (generation, stale_ids),
                        50,
                    )
                }
            })
            .await
            .unwrap();
        let expected = store
            .run({
                let filter = filter.clone();
                let model_id = store.model_id().to_owned();
                let lexical_query = lexical_query.clone();
                let vector = vector.clone();
                move |connection| {
                    let lexical = connection.lexical_candidates(&lexical_query, &filter)?;
                    connection.score_candidates(
                        &vector,
                        &filter,
                        &model_id,
                        &lexical_query,
                        lexical,
                        50,
                    )
                }
            })
            .await
            .unwrap();
        assert_eq!(actual, expected);
        assert!(actual.iter().any(|(candidate, _)| candidate.id == inserted_id));
        let unchanged = store
            .run({
                let filter = filter.clone();
                let lexical_query = lexical_query.clone();
                move |connection| {
                    let lexical = connection.lexical_candidates(&lexical_query, &filter)?;
                    Ok((lexical.0, connection.cache_generation))
                }
            })
            .await
            .unwrap();
        assert_eq!(unchanged.0, unchanged.1);
        store
            .run(|connection| {
                assert!(connection.cache_generation > 0);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dense_cache_reload_and_reembed_advance_generation() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, b"generation-reembed"),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::FileRef,
            text: "generation reembed".into(),
            source_id: "source".into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        store.upsert_segments(std::slice::from_ref(&segment)).await.unwrap();
        let before_reload = store
            .run(|connection| {
                let generation = connection.cache_generation;
                connection.invalidate_dense_cache();
                connection.ensure_dense_cache()?;
                assert!(connection.cache_generation > generation);
                Ok(connection.cache_generation)
            })
            .await
            .unwrap();
        store
            .run(|connection| {
                connection.execute("UPDATE segments SET vector_model='legacy'", [])?;
                connection.ensure_dense_cache()
            })
            .await
            .unwrap();
        assert_eq!(store.reembed_batch(1).await.unwrap(), 1);
        store
            .run(move |connection| {
                assert!(connection.cache_generation > before_reload);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dense_cache_refreshes_after_external_commit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.db");
        let first = SqliteStore::open(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        first.ensure_schema().await.unwrap();
        let second = SqliteStore::open(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        let segment = Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, b"external"),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::FileRef,
            text: "external alpha".into(),
            source_id: "external".into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        assert!(
            first
                .hybrid_candidates("alpha", &ScopeFilter::default(), 50)
                .await
                .unwrap()
                .is_empty()
        );
        second
            .upsert_segments(std::slice::from_ref(&segment))
            .await
            .unwrap();
        assert_eq!(
            first
                .hybrid_candidates("alpha", &ScopeFilter::default(), 50)
                .await
                .unwrap()[0]
                .0,
            segment
        );
        drop(first);
        drop(second);
    }

    #[tokio::test]
    async fn reembedding_updates_current_cache_and_invalidates_stale_cache() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("reembed-cache.db");
        let store = SqliteStore::open(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, b"reembed-cache"),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::FileRef,
            text: "cached alpha".into(),
            source_id: "source".into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        store.upsert_segments(&[segment]).await.unwrap();
        assert_cached_norms_are_consistent(&store).await;
        store
            .run(|connection| {
                connection.execute("UPDATE segments SET vector_model='legacy'", [])?;
                connection.ensure_dense_cache()
            })
            .await
            .unwrap();
        assert_eq!(store.reembed_batch(1).await.unwrap(), 1);
        assert_cached_norms_are_consistent(&store).await;
        store
            .run(|connection| {
                let cache = connection.dense_cache.as_ref().unwrap();
                assert_eq!(cache[0].vector_model, FakeEmbedder.model_id());
                assert_eq!(cache[0].vector_norm.to_bits(), vector_norm(&cache[0].vector).to_bits());
                connection.execute("UPDATE segments SET vector_model='legacy'", [])?;
                connection.ensure_dense_cache()?;
                Ok(())
            })
            .await
            .unwrap();
        let external = Connection::open(&path).unwrap();
        external
            .execute("UPDATE segments SET text='external beta'", [])
            .unwrap();
        assert_eq!(store.reembed_batch(1).await.unwrap(), 1);
        store
            .run(|connection| {
                assert!(connection.dense_cache.is_none());
                Ok(())
            })
            .await
            .unwrap();
        assert_cached_search_matches_reload(&store, &[ScopeFilter::default()]).await;
        drop(external);
        drop(store);
    }

    #[tokio::test]
    async fn cached_norm_scoring_matches_cosine_bit_for_bit() {
        let mut vectors = vec![vec![0.0; 384]];
        for seed in 0..64_u32 {
            let text = format!("fake embedding vector {seed}");
            vectors.push(
                FakeEmbedder
                    .embed_documents(vec![text])
                    .await
                    .unwrap()
                    .remove(0),
            );
            vectors.push((0..384).map(|index| {
                let value = seed.wrapping_mul(31).wrapping_add(index * 17) % 1009;
                (value as f32 - 504.0) / 1009.0
            }).collect());
        }
        for query in &vectors {
            let query_norm = vector_norm(query);
            for candidate in &vectors {
                let score = cosine_with_norms(
                    query,
                    candidate,
                    query_norm,
                    vector_norm(candidate),
                );
                assert_eq!(score.to_bits(), cosine(query, candidate).to_bits());
            }
        }
    }

    #[tokio::test]
    async fn stored_vector_lookup_searches_only_requested_ids() {
        const LOOKUP_BATCH: usize = 64;
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let ids = (0..LOOKUP_BATCH)
            .map(|index| Uuid::from_u128(index as u128).to_string())
            .collect::<Vec<_>>();
        let plan = store
            .run(move |connection| {
                let sql = format!(
                    "EXPLAIN QUERY PLAN {}",
                    segments::stored_vector_query(ids.len())
                );
                let mut statement = connection.prepare(&sql)?;
                let details = statement
                    .query_map(params_from_iter(&ids), |row| row.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(details)
            })
            .await
            .unwrap();
        assert!(!plan.is_empty());
        assert!(
            plan.iter()
                .all(|detail| detail.contains("(id=?)") && !detail.contains("vector_model")),
            "{plan:?}"
        );
    }
