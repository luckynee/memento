    use super::*;
    use crate::embed::{Embedder, FakeEmbedder};
    use memento_core::protocol::Kind;
    use rusqlite::Connection;

    #[tokio::test]
    async fn command_openings_are_indexed_without_changing_segment_text() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let make_segment = |source: &str, kind: Kind, chunk_index, text: &str| Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{source}:{chunk_index}").as_bytes()),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind,
            text: text.into(),
            source_id: source.into(),
            chunk_index,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        let command_opening = make_segment("command", Kind::Command, 0, "openingneedle command");
        let command_later = make_segment("command", Kind::Command, 1, "later output");
        let note_opening = make_segment("note", Kind::AssistantNote, 0, "ordinary note");
        let note_later = make_segment("note", Kind::AssistantNote, 1, "later note");
        store
            .upsert_segments(&[
                command_opening.clone(),
                command_later.clone(),
                note_opening,
                note_later.clone(),
            ])
            .await
            .unwrap();
        let command_later_id = command_later.id.to_string();
        let note_later_id = note_later.id.to_string();
        let found = store
            .run(move |connection| {
                let result = connection.query_lexical_ids(
                    &fts_query("openingneedle"),
                    &ScopeFilter::default(),
                )?;
                let opening: Option<String> = connection.query_row(
                    "SELECT opening FROM segments WHERE id=?1",
                    [command_later_id],
                    |row| row.get(0),
                )?;
                let note_opening: Option<String> = connection.query_row(
                    "SELECT opening FROM segments WHERE id=?1",
                    [note_later_id],
                    |row| row.get(0),
                )?;
                Ok((result, opening, note_opening))
            })
            .await
            .unwrap();
        assert!(found.0.iter().any(|(id, _)| *id == command_later.id));
        assert_eq!(found.1.as_deref(), Some(command_opening.text.as_str()));
        assert_eq!(found.2, None);
        store
            .upsert_segments(&[command_opening, command_later.clone()])
            .await
            .unwrap();
        let opening: Option<String> = store
            .run(move |connection| {
                connection.query_row(
                    "SELECT opening FROM segments WHERE id=?1",
                    [command_later.id.to_string()],
                    |row| row.get(0),
                )
                .map_err(anyhow::Error::from)
            })
            .await
            .unwrap();
        assert_eq!(opening.as_deref(), Some("openingneedle command"));
    }

    fn command_chunk(session: &str, source: &str, chunk_index: u32, day: u32, text: &str) -> Segment {
        Segment {
            id: Uuid::new_v5(
                &Uuid::NAMESPACE_OID,
                format!("{session}:{source}:{chunk_index}").as_bytes(),
            ),
            harness: "h".into(),
            project: "p".into(),
            session: session.into(),
            kind: Kind::Command,
            text: text.into(),
            source_id: source.into(),
            chunk_index,
            ts: format!("2026-01-{day:02}T00:00:00Z").parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        }
    }

    fn pending_filter(limit: usize) -> PendingCommandFilter {
        PendingCommandFilter {
            harness: "h".into(),
            project: "p".into(),
            since: None,
            limit,
            excluded: HashSet::new(),
        }
    }

    fn summary_item(session: &str, source: &str, summary: &str) -> CommandSummaryItem {
        CommandSummaryItem {
            session: session.into(),
            source_id: source.into(),
            summary: summary.into(),
        }
    }

    async fn pending_sources(store: &SqliteStore) -> Vec<String> {
        store
            .pending_commands(pending_filter(50))
            .await
            .unwrap()
            .commands
            .into_iter()
            .map(|command| command.source_id)
            .collect()
    }

    async fn command_store(segments: &[Segment]) -> SqliteStore {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        store.upsert_segments(segments).await.unwrap();
        store
    }

    #[tokio::test]
    async fn pending_commands_are_newest_first_with_since_limit_and_exclusions() {
        let mut note = command_chunk("s", "note", 0, 9, "a note");
        note.kind = Kind::AssistantNote;
        let mut other_project = command_chunk("s2", "elsewhere", 0, 9, "make");
        other_project.project = "q".into();
        let mut other_harness = command_chunk("s3", "foreign", 0, 9, "make");
        other_harness.harness = "other".into();
        let store = command_store(&[
            command_chunk("s", "old", 0, 1, "ls (exit: 0)"),
            command_chunk("s", "middle", 0, 2, "cargo test alpha"),
            command_chunk("s", "middle", 1, 2, "[command: cargo test]\nalpha beta"),
            command_chunk("s", "new", 0, 3, "git status"),
            command_chunk("s", "headless", 1, 4, "output without a command"),
            note,
            other_project,
            other_harness,
        ])
        .await;
        assert_eq!(pending_sources(&store).await, ["new", "middle", "old"]);

        let first = store.pending_commands(pending_filter(2)).await.unwrap();
        assert_eq!(first.remaining, 1);
        assert_eq!(first.commands[0].text, "git status");
        assert_eq!(first.commands[1].text, "cargo test alpha beta");

        let recent = store
            .pending_commands(PendingCommandFilter {
                since: Some("2026-01-02T00:00:00Z".parse().unwrap()),
                excluded: HashSet::from([("s".to_owned(), "new".to_owned())]),
                ..pending_filter(50)
            })
            .await
            .unwrap();
        assert_eq!(recent.commands.len(), 1);
        assert_eq!(recent.commands[0].source_id, "middle");
        assert_eq!(recent.remaining, 0);
    }

    #[tokio::test]
    async fn pending_command_text_keeps_both_ends_of_long_items() {
        let text = format!("start{}end", "x".repeat(9_000));
        let store = command_store(&[command_chunk("s", "long", 0, 1, &text)]).await;
        let pending = store.pending_commands(pending_filter(1)).await.unwrap();
        let shown = &pending.commands[0].text;
        assert_eq!(shown.chars().count(), 4_505);
        assert!(shown.starts_with("start") && shown.ends_with("end"));
        assert!(shown.contains("x\n...\nx"));
    }

    #[tokio::test]
    async fn command_summaries_make_every_chunk_of_the_command_searchable() {
        let segments = [
            command_chunk("s", "bench", 0, 1, "python bench.py"),
            command_chunk("s", "bench", 1, 1, "[command: python bench.py]\n81.4 ms"),
            command_chunk("s", "plain", 0, 2, "ls"),
        ];
        let mut foreign = command_chunk("s", "foreign", 0, 3, "python bench.py");
        foreign.project = "q".into();
        let store = command_store(&segments).await;
        store.upsert_segments(&[foreign]).await.unwrap();
        store
            .run(SqliteConnection::ensure_dense_cache)
            .await
            .unwrap();
        let long_summary = format!("  Measured\n marmoset   latency {}", "y".repeat(500));
        let stored = store
            .store_command_summaries(
                "h".into(),
                "p".into(),
                vec![
                    summary_item("s", "bench", &long_summary),
                    summary_item("s", "plain", ""),
                    summary_item("s", "foreign", "marmoset"),
                    summary_item("s", "missing", "marmoset"),
                ],
            )
            .await
            .unwrap();
        assert_eq!(stored, 2);
        assert_dense_cache_matches_reload(&store).await;
        assert!(pending_sources(&store).await.is_empty());

        let (matches, summary) = store
            .run(|connection| {
                Ok((
                    connection.query_lexical_ids(&fts_query("marmoset"), &ScopeFilter::default())?,
                    connection.query_row(
                        "SELECT summary FROM segments WHERE source_id='bench' AND chunk_index=1",
                        [],
                        |row| row.get::<_, String>(0),
                    )?,
                ))
            })
            .await
            .unwrap();
        let mut found = matches.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        found.sort();
        let mut expected = vec![segments[0].id, segments[1].id];
        expected.sort();
        assert_eq!(found, expected);
        assert!(summary.starts_with("Measured marmoset latency y"));
        assert_eq!(summary.chars().count(), 400);
    }

    #[tokio::test]
    async fn command_summaries_survive_unchanged_writes_and_clear_on_new_text() {
        let original = command_chunk("s", "build", 0, 1, "make build");
        let store = command_store(std::slice::from_ref(&original)).await;
        store
            .store_command_summaries(
                "h".into(),
                "p".into(),
                vec![summary_item("s", "build", "marmoset build")],
            )
            .await
            .unwrap();
        store
            .run(SqliteConnection::ensure_dense_cache)
            .await
            .unwrap();
        store.upsert_segments(&[original]).await.unwrap();
        assert_dense_cache_matches_reload(&store).await;
        assert!(pending_sources(&store).await.is_empty());

        store
            .upsert_segments(&[command_chunk("s", "build", 0, 1, "make build failed")])
            .await
            .unwrap();
        assert_dense_cache_matches_reload(&store).await;
        assert_eq!(pending_sources(&store).await, ["build"]);
        let matches = store
            .run(|connection| {
                connection.query_lexical_ids(&fts_query("marmoset"), &ScopeFilter::default())
            })
            .await
            .unwrap();
        assert!(matches.is_empty());
    }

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
            "\"foo\" OR \"NEAR bar baz\" OR \"NEAR\" OR \"bar\" OR \"baz\""
        );
        assert!(fts_query("* : \"").is_empty());
        assert_eq!(
            fts_query("what was the parquet validation result"),
            "\"parquet\" OR \"validation\" OR \"result\""
        );
        assert_eq!(fts_query("the and or"), "\"the\" OR \"and\" OR \"or\"");
        assert_eq!(
            fts_query("train/README.md"),
            "\"train README md\" OR \"train\" OR \"README\" OR \"md\""
        );
        assert_eq!(
            fts_query("sh_2884c"),
            "\"sh 2884c\" * OR \"sh\" OR \"2884c\""
        );
        assert_eq!(fts_query("alpha alpha ALPHA beta"), "\"alpha\" OR \"beta\"");
    }

    #[tokio::test]
    async fn reasoning_kind_round_trips_and_filters_in_search() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = Segment {
            id: Uuid::new_v5(&Uuid::NAMESPACE_OID, b"reasoning"),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::Reasoning,
            text: "Only the reasoning record mentions this retrieval token.".into(),
            source_id: "reasoning".into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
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
        let loaded = store.scroll_segments(&ScopeFilter::default()).await.unwrap();
        assert_eq!(loaded, vec![segment]);
        let hits = store
            .hybrid_candidates(
                "reasoning record",
                &ScopeFilter {
                    kinds: Some(vec![Kind::Reasoning]),
                    ..Default::default()
                },
                10,
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.kind, Kind::Reasoning);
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
                    assert_eq!(cached.plain_vector, loaded.plain_vector);
                    assert_eq!(cached.opening, loaded.opening);
                    assert_eq!(cached.summary, loaded.summary);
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
            .ingest_segments(&[first], &HashMap::new(), &HashMap::new(), &lineage, 0.95, 0.8)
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
                &HashMap::new(),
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

    #[tokio::test]
    async fn ingest_reuses_warm_cache_and_refreshes_after_external_writer() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ingest-cache-reuse.db");
        let store = SqliteStore::open(path.clone(), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let original = prose_segment(
            "cache-original",
            Kind::AssistantNote,
            "The nightly ingest stores the current project decision for later retrieval.",
            "2026-01-01T00:00:00Z",
        );
        let repeated = prose_segment(
            "cache-repeated",
            Kind::AssistantNote,
            &original.text,
            "2026-01-02T00:00:00Z",
        );
        let roles = HashMap::from([
            (original.source_id.clone(), Role::Assistant),
            (repeated.source_id.clone(), Role::Assistant),
        ]);
        let questions = HashMap::from([
            (original.id, "What is the ingest decision?".to_owned()),
            (repeated.id, "What is the ingest decision?".to_owned()),
        ]);
        let lineage = [Ancestor {
            key: SessionKey {
                harness: "h".into(),
                session: "s".into(),
            },
            cutoff: None,
        }];
        assert_eq!(
            store
                .ingest_segments(
                    std::slice::from_ref(&original),
                    &questions,
                    &roles,
                    &lineage,
                    0.95,
                    0.8,
                )
                .await
                .unwrap(),
            (1, 0)
        );
        assert_dense_cache_matches_reload(&store).await;
        assert_eq!(
            store
                .ingest_segments(
                    std::slice::from_ref(&repeated),
                    &questions,
                    &roles,
                    &lineage,
                    0.95,
                    0.8,
                )
                .await
                .unwrap(),
            (0, 1)
        );
        assert_dense_cache_matches_reload(&store).await;
        store
            .run(|connection| {
                connection.execute(
                    "UPDATE segments SET vector_model='legacy', plain_vector=zeroblob(length(plain_vector)) WHERE embed_context IS NOT NULL",
                    [],
                )?;
                connection.invalidate_dense_cache();
                connection.ensure_dense_cache()
            })
            .await
            .unwrap();
        assert_eq!(store.reembed_batch(1).await.unwrap(), 1);
        assert_dense_cache_matches_reload(&store).await;
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE segments SET source_role='user' WHERE id=?1",
                [original.id.to_string()],
            )
            .unwrap();
        let external_repeat = prose_segment(
            "cache-external-repeat",
            Kind::AssistantNote,
            &original.text,
            "2026-01-03T00:00:00Z",
        );
        let external_roles = HashMap::from([(external_repeat.source_id.clone(), Role::Assistant)]);
        assert_eq!(
            store
                .ingest_segments(
                    std::slice::from_ref(&external_repeat),
                    &questions,
                    &external_roles,
                    &lineage,
                    0.95,
                    0.8,
                )
                .await
                .unwrap(),
            (1, 0)
        );
        assert_dense_cache_matches_reload(&store).await;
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
                    .ingest_segments(std::slice::from_ref(segment), &HashMap::new(), &roles, &lineage, 0.95, 0.8)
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
            .ingest_segments(std::slice::from_ref(&repeat), &HashMap::new(), &roles, &lineage, 0.95, 0.8)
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
                    opening: None,
                    summary: None,
                    vector: vec![0.0; 384],
                    vector_norm: 0.0,
                    source_role: None,
                    provenance: None,
                    vector_model: FakeEmbedder.model_id().to_owned(),
                    plain_vector: None,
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
                &HashMap::new(), &HashMap::new(),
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
        let lexical_query = "shared interleaving token".to_owned();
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
                let (opening, summary) = write_segment(
                    connection,
                    &inserted,
                    &vector,
                    None,
                    None,
                    FakeEmbedder.model_id(),
                )?;
                connection.upsert_dense_cache(StoredSegment {
                    segment: inserted,
                    opening,
                    summary,
                    vector_norm: vector_norm(&vector),
                    vector,
                    source_role: None,
                    provenance: None,
                    vector_model: FakeEmbedder.model_id().to_owned(),
                    plain_vector: None,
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
        assert!(actual
            .iter()
            .any(|(candidate, _, _)| candidate.id == inserted_id));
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

    fn next_random(state: &mut u64) -> u64 {
        *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = *state;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn random_index(state: &mut u64, bound: usize) -> usize {
        usize::try_from(next_random(state) % bound as u64).unwrap()
    }

    fn lexical_fixture_segment(state: &mut u64, index: usize, vocabulary: &[&str]) -> Segment {
        const PROJECT_WEIGHTS: [(&str, usize); 4] = [("big", 12), ("mid", 5), ("small", 2), ("tiny", 1)];
        const KINDS: [Kind; 3] = [Kind::FileRef, Kind::UserRequest, Kind::Command];
        let total_weight: usize = PROJECT_WEIGHTS.iter().map(|(_, weight)| weight).sum();
        let mut draw = random_index(state, total_weight);
        let project = PROJECT_WEIGHTS
            .iter()
            .find(|(_, weight)| {
                let found = draw < *weight;
                draw = draw.saturating_sub(*weight);
                found
            })
            .map(|(name, _)| *name)
            .unwrap_or("big");
        let text = if random_index(state, 3) == 0 {
            vocabulary[random_index(state, vocabulary.len().min(3))].to_owned()
        } else {
            (0..1 + random_index(state, 5))
                .map(|_| vocabulary[random_index(state, vocabulary.len())])
                .collect::<Vec<_>>()
                .join(" ")
        };
        Segment {
            id: Uuid::from_u128(u128::from(next_random(state)) << 64 | index as u128),
            harness: format!("h{}", random_index(state, 2)),
            project: project.into(),
            session: format!("s{}", random_index(state, 6)),
            kind: KINDS[random_index(state, KINDS.len())],
            text,
            source_id: format!("source-{index}"),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        }
    }

    fn lexical_fixture_filters() -> Vec<ScopeFilter> {
        let hidden = |pairs: &[(&str, &str)]| {
            let mut hidden_sessions = BTreeMap::<String, std::collections::BTreeSet<String>>::new();
            for (harness, session) in pairs {
                hidden_sessions.entry((*harness).into()).or_default().insert((*session).into());
            }
            hidden_sessions
        };
        vec![
            ScopeFilter::default(),
            ScopeFilter { project: Some("big".into()), ..Default::default() },
            ScopeFilter { project: Some("mid".into()), ..Default::default() },
            ScopeFilter { project: Some("tiny".into()), ..Default::default() },
            ScopeFilter { project: Some("absent".into()), ..Default::default() },
            ScopeFilter {
                project: Some("big".into()),
                hidden_sessions: hidden(&[("h0", "s1"), ("h1", "s2"), ("h1", "s3")]),
                ..Default::default()
            },
            ScopeFilter { hidden_sessions: hidden(&[("h0", "s0"), ("h0", "s4")]), ..Default::default() },
            ScopeFilter { harness: Some("h1".into()), session: Some("s5".into()), ..Default::default() },
            ScopeFilter {
                sessions: Some(vec![
                    SessionKey { harness: "h0".into(), session: "s2".into() },
                    SessionKey { harness: "h1".into(), session: "s0".into() },
                ]),
                kinds: Some(vec![Kind::FileRef, Kind::Command]),
                ..Default::default()
            },
        ]
    }

    fn cosine(left: &[f32], right: &[f32]) -> f32 {
        cosine_with_norms(left, right, vector_norm(left), vector_norm(right))
    }

    #[tokio::test]
    async fn hybrid_scores_match_signals_computed_directly_from_the_tables() {
        use memento_core::rerank::relevance::{CandidateSignals, QuerySignals, query_terms, term_weight};

        const VOCABULARY: [&str; 6] = ["alpha", "beta", "gamma", "delta", "omega", "kappa"];
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let mut state = 23_u64;
        let segments = (0..180)
            .map(|index| lexical_fixture_segment(&mut state, index, &VOCABULARY))
            .collect::<Vec<_>>();
        store.upsert_segments(&segments).await.unwrap();
        for query in ["alpha kappa", "the omega_value", "missing", "is it"] {
            let vector = FakeEmbedder.embed_query(query.into()).await.unwrap();
            let actual = store
                .hybrid_candidates(query, &ScopeFilter::default(), 100)
                .await
                .unwrap();
            let expected = store
                .run(move |connection| {
                    let matches = connection.full_lexical_ids(&fts_query(query), &ScopeFilter::default(), 50)?;
                    let mut weights = Vec::new();
                    for term in query_terms(query) {
                        let count: i64 = connection.query_row(
                            "SELECT count(*) FROM segments_fts WHERE segments_fts MATCH ?1",
                            [format!("\"{term}\"")],
                            |row| row.get(0),
                        )?;
                        weights.push((term, term_weight(180, usize::try_from(count).unwrap())));
                    }
                    let stored = connection.dense_cache.as_ref().unwrap();
                    let mut dense = stored
                        .iter()
                        .map(|item| (item.segment.id, cosine(&vector, &item.vector)))
                        .collect::<Vec<_>>();
                    dense.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
                    dense.truncate(50);
                    let similarities = dense.iter().map(|(_, value)| *value).collect::<Vec<_>>();
                    let strengths = matches.iter().map(|(_, score)| search::lexical_strength(*score)).collect::<Vec<_>>();
                    let signals = QuerySignals::new(query, &similarities, &strengths, weights);
                    let mut scored = stored
                        .iter()
                        .filter_map(|item| {
                            let id = item.segment.id;
                            let dense_rank = dense.iter().position(|(candidate, _)| *candidate == id);
                            let lexical_rank = matches.iter().position(|(candidate, _)| *candidate == id);
                            if dense_rank.is_none() && lexical_rank.is_none() {
                                return None;
                            }
                            let plain = item.plain_vector.as_ref().unwrap_or(&item.vector);
                            let candidate = CandidateSignals {
                                plain_similarity: cosine(&vector, plain),
                                dense_rank,
                                lexical_strength: lexical_rank.map(|rank| strengths[rank]),
                                lexical_rank,
                            };
                            Some((id, signals.relevance(&item.segment, item.opening.as_deref(), &candidate)))
                        })
                        .collect::<Vec<_>>();
                    scored.sort_by(|left, right| right.1.total_cmp(&left.1).then(left.0.cmp(&right.0)));
                    Ok(scored)
                })
                .await
                .unwrap();
            assert_eq!(
                actual.iter().map(|(segment, _, _)| segment.id).collect::<Vec<_>>(),
                expected.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
                "{query}"
            );
            assert_eq!(actual[0].1, 1.0);
            for ((_, score, _), (_, relevance)) in actual.iter().zip(&expected) {
                assert_eq!(*score, (relevance - expected[0].1).exp(), "{query}");
                assert!(*score > 0.0 && *score <= 1.0);
            }
        }
    }

    #[tokio::test]
    async fn ranked_lexical_prefix_matches_full_query_exactly() {
        const VOCABULARY: [&str; 9] = ["alpha", "beta", "gamma", "delta", "omega", "kappa", "sigma", "theta", "zeta"];
        let mut state = 7_u64;
        let mut fast_paths = 0_usize;
        let mut fallbacks = 0_usize;
        for (corpus, size) in [40_usize, 260, 700].into_iter().enumerate() {
            let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
                .await
                .unwrap();
            store.ensure_schema().await.unwrap();
            let segments = (0..size)
                .map(|index| lexical_fixture_segment(&mut state, corpus * 10_000 + index, &VOCABULARY))
                .collect::<Vec<_>>();
            store.upsert_segments(&segments).await.unwrap();
            let deleted = segments.iter().step_by(11).map(|segment| segment.id.to_string()).collect::<Vec<_>>();
            store
                .run(move |connection| {
                    for id in deleted {
                        connection.execute("DELETE FROM segments WHERE id=?1", [id])?;
                    }
                    connection.invalidate_dense_cache();
                    Ok(())
                })
                .await
                .unwrap();
            let mut queries = vec![fts_query("alpha"), fts_query("missing"), fts_query(&VOCABULARY.join(" "))];
            for _ in 0..25 {
                let words = (0..1 + random_index(&mut state, 3))
                    .map(|_| VOCABULARY[random_index(&mut state, VOCABULARY.len())])
                    .collect::<Vec<_>>();
                queries.push(fts_query(&words.join(" ")));
            }
            let outcome = store
                .run(move |connection| {
                    let mut fast_paths = 0_usize;
                    let mut fallbacks = 0_usize;
                    for filter in lexical_fixture_filters() {
                        for query in &queries {
                            for limit in [1_usize, 3, 10, 50] {
                                let expected = connection.full_lexical_ids(query, &filter, limit)?;
                                for cap in [1_usize, 2, 5, 20, 60, search::lexical_candidate_cap(limit)] {
                                    match connection.ranked_lexical_prefix(query, &filter, limit, cap)? {
                                        Some(actual) => {
                                            assert_eq!(actual, expected, "{query} {filter:?} limit {limit} cap {cap}");
                                            fast_paths += 1;
                                        }
                                        None => fallbacks += 1,
                                    }
                                }
                            }
                            assert_eq!(
                                connection.query_lexical_ids(query, &filter)?,
                                connection.full_lexical_ids(query, &filter, search::LEXICAL_LIMIT)?
                            );
                        }
                    }
                    Ok((fast_paths, fallbacks))
                })
                .await
                .unwrap();
            fast_paths += outcome.0;
            fallbacks += outcome.1;
        }
        assert!(fast_paths > 1000, "{fast_paths}");
        assert!(fallbacks > 1000, "{fallbacks}");
    }

    #[tokio::test]
    async fn ranked_lexical_prefix_has_bm25_ties_at_candidate_boundary() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let mut state = 11_u64;
        let segments = (0..30)
            .map(|index| Segment {
                text: "tied".into(),
                project: if index % 3 == 0 { "kept".into() } else { "other".into() },
                ..lexical_fixture_segment(&mut state, index, &["tied"])
            })
            .collect::<Vec<_>>();
        store.upsert_segments(&segments).await.unwrap();
        let mut expected = segments
            .iter()
            .filter(|segment| segment.project == "kept")
            .map(|segment| segment.id)
            .collect::<Vec<_>>();
        expected.sort();
        let outcome = store
            .run(|connection| {
                let filter = ScopeFilter { project: Some("kept".into()), ..Default::default() };
                let query = fts_query("tied");
                Ok((
                    connection.full_lexical_ids(&query, &filter, 50)?,
                    connection.ranked_lexical_prefix(&query, &filter, 5, 10)?,
                    connection.ranked_lexical_prefix(&query, &filter, 5, 30)?,
                    connection.ranked_lexical_prefix(&query, &filter, 50, 31)?,
                ))
            })
            .await
            .unwrap();
        let matched_ids = |matches: &[(Uuid, f64)]| matches.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        assert_eq!(matched_ids(&outcome.0), expected);
        assert_eq!(outcome.1, None);
        assert_eq!(outcome.2, None);
        assert_eq!(outcome.3, Some(outcome.0));
    }

    #[tokio::test]
    async fn in_scope_lexical_lookup_probes_rowids() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let plan = store
            .run(|connection| {
                let (condition, values) = sql_filter(&ScopeFilter { project: Some("p".into()), ..Default::default() })?;
                let sql = format!("EXPLAIN QUERY PLAN {}", search::in_scope_lexical_query(&condition));
                let mut statement = connection.prepare(&sql)?;
                let mut parameters = vec![Value::Text("[1,2]".into())];
                parameters.extend(values);
                let details = statement
                    .query_map(params_from_iter(parameters), |row| row.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(details)
            })
            .await
            .unwrap();
        assert!(
            plan.iter().any(|detail| detail.starts_with("SEARCH segments") && detail.contains("rowid=?")),
            "{plan:?}"
        );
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

    #[tokio::test]
    async fn edit_supersession_needs_new_text_from_an_earlier_turn() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = |source: &str, kind: Kind, path: Option<&str>, text: &str, ts: &str| Segment {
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
            path: path.map(str::to_owned),
            paths: path.map(str::to_owned).into_iter().collect(),
        };
        let first_ask = segment(
            "first-ask",
            Kind::UserRequest,
            None,
            "set alpha",
            "2026-01-01T00:00:00Z",
        );
        let first_edit = segment(
            "first-edit",
            Kind::FileChange,
            Some("a.go"),
            "edit a.go\n--- old\nalpha = 1\n+++ new\nalpha = 2",
            "2026-01-01T00:00:01Z",
        );
        let first_write = segment(
            "first-write",
            Kind::FileChange,
            Some("b.go"),
            "write b.go\npackage b\nbeta equals one",
            "2026-01-01T00:00:02Z",
        );
        let second_ask = segment(
            "second-ask",
            Kind::UserRequest,
            None,
            "change it again",
            "2026-01-01T00:10:00Z",
        );
        let segments = [
            first_ask.clone(),
            first_edit.clone(),
            first_write.clone(),
            second_ask.clone(),
        ];
        let roles = HashMap::from([
            ("first-ask".to_owned(), Role::User),
            ("first-edit".to_owned(), Role::Tool),
            ("first-write".to_owned(), Role::Tool),
            ("second-ask".to_owned(), Role::User),
        ]);
        store
            .ingest_segments(
                &segments,
                &HashMap::new(),
                &roles,
                &[Ancestor {
                    key: SessionKey {
                        harness: "h".into(),
                        session: "s".into(),
                    },
                    cutoff: None,
                }],
                0.95,
                0.8,
            )
            .await
            .unwrap();
        let edit = |path: &str, replaced: &str, ts: &str| edits::FileEdit {
            path: path.into(),
            replaced_text: replaced.into(),
            ts: ts.parse().unwrap(),
        };
        for (edits, marked) in [
            (vec![edit("a.go", "alpha = 1", "2026-01-01T00:10:01Z")], 0),
            (vec![edit("a.go", "alpha = 2", "2026-01-01T00:00:03Z")], 0),
            (vec![edit("c.go", "alpha = 2", "2026-01-01T00:10:01Z")], 0),
            (vec![edit("b.go", " beta equals one\n", "2026-01-01T00:10:01Z")], 3),
            (vec![edit("a.go", "alpha = 2", "2026-01-01T00:10:02Z")], 0),
        ] {
            assert_eq!(
                store.supersede_edited_turns("h", "s", edits).await.unwrap(),
                marked
            );
        }
        let superseded = store
            .edit_superseded_ids(segments.iter().map(|segment| segment.id).collect())
            .await
            .unwrap();
        assert_eq!(
            superseded,
            std::collections::HashSet::from([first_ask.id, first_edit.id, first_write.id])
        );
    }

    #[tokio::test]
    async fn edit_supersession_ignores_short_text_and_flags_only_latest_writer() {
        let store = SqliteStore::open(PathBuf::from(":memory:"), Arc::new(FakeEmbedder))
            .await
            .unwrap();
        store.ensure_schema().await.unwrap();
        let segment = |source: &str, kind: Kind, path: Option<&str>, text: &str, ts: &str| Segment {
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
            path: path.map(str::to_owned),
            paths: path.map(str::to_owned).into_iter().collect(),
        };
        let first_request = segment(
            "first-request",
            Kind::UserRequest,
            None,
            "first request",
            "2026-01-01T00:00:00Z",
        );
        let first_write = segment(
            "first-write",
            Kind::FileChange,
            Some("a.go"),
            "write a.go\npackage shared phrase repeated across versions",
            "2026-01-01T00:00:01Z",
        );
        let second_request = segment(
            "second-request",
            Kind::UserRequest,
            None,
            "second request",
            "2026-01-01T00:10:00Z",
        );
        let second_write = segment(
            "second-write",
            Kind::FileChange,
            Some("a.go"),
            "write a.go\npackage shared phrase repeated across versions",
            "2026-01-01T00:10:01Z",
        );
        let third_request = segment(
            "third-request",
            Kind::UserRequest,
            None,
            "third request",
            "2026-01-01T00:20:00Z",
        );
        let segments = [
            first_request.clone(),
            first_write.clone(),
            second_request.clone(),
            second_write.clone(),
            third_request,
        ];
        let roles = HashMap::from([
            ("first-request".to_owned(), Role::User),
            ("first-write".to_owned(), Role::Tool),
            ("second-request".to_owned(), Role::User),
            ("second-write".to_owned(), Role::Tool),
            ("third-request".to_owned(), Role::User),
        ]);
        store
            .ingest_segments(
                &segments,
                &HashMap::new(),
                &roles,
                &[Ancestor {
                    key: SessionKey {
                        harness: "h".into(),
                        session: "s".into(),
                    },
                    cutoff: None,
                }],
                0.95,
                0.8,
            )
            .await
            .unwrap();
        let edit = |replaced_text: &str| edits::FileEdit {
            path: "a.go".into(),
            replaced_text: replaced_text.into(),
            ts: "2026-01-01T00:20:01Z".parse().unwrap(),
        };
        assert_eq!(
            store
                .supersede_edited_turns("h", "s", vec![edit("package")])
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .supersede_edited_turns(
                    "h",
                    "s",
                    vec![edit("package shared phrase repeated across versions")],
                )
                .await
                .unwrap(),
            2
        );
        let superseded = store
            .edit_superseded_ids(segments.iter().map(|segment| segment.id).collect())
            .await
            .unwrap();
        assert_eq!(
            superseded,
            std::collections::HashSet::from([second_request.id, second_write.id])
        );
    }
