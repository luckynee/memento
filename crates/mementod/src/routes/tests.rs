    use super::*;
    use crate::service::{
        collectible, refresh_activity, session_key, stale_sessions, validate_link,
    };
    use chrono::Duration;
    use memento_core::protocol::Retention;

    async fn test_state() -> RouterState {
        RouterState::new(AppState {
            store: Arc::new(
                Store::sqlite(":memory:".into(), Arc::new(crate::embed::FakeEmbedder))
                    .await
                    .unwrap(),
            ),
            config: Config {
                bind: "127.0.0.1:0".parse().unwrap(),
                sqlite_path: Default::default(),
                token: None,
                cache_dir: None,
                duplicate_cosine_threshold: 0.95,
                duplicate_jaccard_threshold: 0.8,
                possible_previous_threshold: memento_core::key::POSSIBLE_PREVIOUS_THRESHOLD,
                stale_secs: 1,
                stale_sweep_secs: 3600,
                idle_exit_secs: 0,
                lock_path: None,
            },
            policy: Default::default(),
            rerank: Default::default(),
        })
    }

    #[tokio::test]
    async fn maintenance_waits_for_ingest_without_blocking_search() {
        let state = test_state().await;
        let active_ingest = state.ingest_read().await;
        let mut operation_write = Box::pin(state.operation_write());
        tokio::select! {
            biased;
            result = operation_write.as_mut() => panic!("maintenance unexpectedly acquired locks: {result:?}"),
            () = std::future::ready(()) => {}
        }
        assert!(state.operation_lock().try_read().is_ok());
        assert!(state.ingest_lock.try_read().is_err());
        drop(active_ingest);

        let (ingest_write, operation_write) =
            tokio::time::timeout(std::time::Duration::from_secs(1), operation_write)
                .await
                .unwrap();
        assert!(state.ingest_lock.try_read().is_err());
        assert!(state.operation_lock().try_read().is_err());
        drop(operation_write);
        drop(ingest_write);
        assert!(state.ingest_lock.try_read().is_ok());
        assert!(state.operation_lock().try_read().is_ok());
    }

    #[tokio::test]
    async fn pending_commands_are_leased_until_stored_or_expired() {
        let state = test_state().await;
        state.store().ensure_schema().await.unwrap();
        let segments = ["first", "second"].map(|source| memento_core::segment::Segment {
            id: uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, source.as_bytes()),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: memento_core::protocol::Kind::Command,
            text: format!("echo {source}"),
            source_id: source.into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        });
        state.store().upsert_segments(&segments).await.unwrap();
        let now: DateTime<Utc> = "2026-01-02T00:00:00Z".parse().unwrap();
        let lease = async |limit, now| {
            let request = memento_core::protocol::PendingCommandsRequest {
                harness: "h".into(),
                project: "p".into(),
                since: None,
                limit: Some(limit),
            };
            let Ok(response) = commands::lease_pending(&state, request, now).await else {
                panic!("pending request failed");
            };
            let sources = response
                .commands
                .into_iter()
                .map(|command| command.source_id)
                .collect::<Vec<_>>();
            (sources, response.remaining)
        };
        assert_eq!(lease(1, now).await, (vec!["first".to_owned()], 1));
        assert_eq!(lease(5, now).await, (vec!["second".to_owned()], 0));
        assert_eq!(lease(5, now + Duration::minutes(4)).await, (vec![], 0));

        let stored = commands::store_summaries(
            State(state.clone()),
            Ok(Json(memento_core::protocol::StoreCommandSummariesRequest {
                harness: "h".into(),
                project: "p".into(),
                summaries: vec![memento_core::protocol::CommandSummaryItem {
                    session: "s".into(),
                    source_id: "first".into(),
                    summary: "Printed first".into(),
                }],
            })),
        )
        .await;
        assert!(stored.is_ok_and(|Json(response)| response.stored == 1));
        let expired = now + Duration::minutes(5);
        assert_eq!(lease(5, expired).await, (vec!["second".to_owned()], 0));
    }

    #[tokio::test]
    async fn stale_sweep_stops_after_cancellation() {
        let state = test_state().await;
        let (sender, receiver) = oneshot::channel();
        let sweep = tokio::spawn(run_stale_sweep(state, receiver));
        tokio::task::yield_now().await;
        sender.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), sweep)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn bearer_authentication() {
        assert!(authorized(None, None));
        assert!(!authorized(Some("token"), None));
        assert!(!authorized(Some("token"), Some("Bearer wrong")));
        assert!(!authorized(Some("token"), Some("Basic token")));
        assert!(authorized(Some("token"), Some("Bearer token")));
    }

    #[test]
    fn shutdown_requires_loopback_peer() {
        assert!(shutdown_peer_allowed(Some(
            "127.0.0.1:1234".parse().unwrap()
        )));
        assert!(shutdown_peer_allowed(Some("[::1]:1234".parse().unwrap())));
        assert!(!shutdown_peer_allowed(Some(
            "192.0.2.1:1234".parse().unwrap()
        )));
        assert!(!shutdown_peer_allowed(None));
    }

    #[test]
    fn error_mapping_does_not_expose_details() {
        let error = ApiError::internal("sensitive internal detail");
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.code, "internal");
        assert!(!error.message.contains("sensitive"));
        assert_eq!(ApiError::cycle().status, StatusCode::CONFLICT);
        assert_eq!(ApiError::invalid("bad").status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn link_depth_accounts_for_existing_descendants() {
        let key = |number: usize| SessionKey {
            harness: "h".into(),
            session: number.to_string(),
        };
        let mut links = BTreeMap::new();
        for number in 1..64 {
            links.insert(key(number), Some(key(number - 1)));
        }
        assert!(matches!(
            validate_link(&key(64), &key(63), &links),
            Err(crate::service::ServiceError::TooDeep)
        ));
        links.remove(&key(63));
        assert!(validate_link(&key(63), &key(62), &links).is_ok());
        links.insert(key(63), Some(key(62)));
        assert!(matches!(
            validate_link(&key(0), &key(64), &links),
            Err(crate::service::ServiceError::TooDeep)
        ));
    }

    fn record(harness: &str, session: &str, parent: Option<(&str, &str)>) -> SessionRecord {
        SessionRecord {
            harness: harness.into(),
            project: "project".into(),
            session: session.into(),
            parent: parent.map(|(_, session)| session.into()),
            parent_harness: parent.map(|(harness, _)| harness.into()),
            parent_cutoff: None,
            retention: Retention::Continuation,
            title: None,
            created: Some(Utc::now()),
            last_active_at: None,
            deleted_at: Some(Utc::now()),
            deleted_reason: None,
            collected_at: None,
        }
    }

    #[test]
    fn activity_is_throttled_and_deleted_records_are_untouched() {
        let now = Utc::now();
        let mut session = record("h", "s", None);
        session.deleted_at = None;
        session.last_active_at = Some(now - Duration::minutes(16));
        assert!(refresh_activity(&mut session, now));
        assert_eq!(session.last_active_at, Some(now));
        assert!(!refresh_activity(&mut session, now + Duration::minutes(14)));
        assert!(refresh_activity(&mut session, now + Duration::minutes(15)));
        session.deleted_at = Some(now);
        assert!(!refresh_activity(&mut session, now + Duration::days(1)));
    }

    #[test]
    fn stale_selection_protects_active_descendants_and_pending_slots() {
        let now = Utc::now();
        let mut parent = record("opencode", "parent", None);
        let mut child = record("codex", "child", Some(("opencode", "parent")));
        parent.deleted_at = None;
        child.deleted_at = None;
        parent.last_active_at = Some(now - Duration::days(8));
        child.last_active_at = Some(now);
        let records = vec![parent.clone(), child.clone()];
        assert!(stale_sessions(&records, &[], now, 7 * 86_400).is_empty());
        child.last_active_at = Some(now - Duration::days(8));
        let records = vec![parent.clone(), child.clone()];
        assert_eq!(stale_sessions(&records, &[], now, 7 * 86_400).len(), 2);
        assert!(stale_sessions(&records, &[], now, 0).is_empty());
        let slot = ContinuationRecord {
            project: "project".into(),
            parent_harness: "codex".into(),
            parent_session: "child".into(),
            target_harness: None,
            created: now,
            claimed_by: None,
            claimed_at: None,
        };
        assert!(stale_sessions(&records, &[slot], now, 7 * 86_400).is_empty());
        child.retention = Retention::Keep;
        assert_eq!(
            stale_sessions(&[parent.clone(), child], &[], now, 7 * 86_400),
            vec![session_key(&parent)]
        );
    }

    #[test]
    fn collection_respects_dependents_retention_and_pending_slots() {
        let now = Utc::now();
        let parent = record("opencode", "parent", None);
        let mut child = record("codex", "child", Some(("opencode", "parent")));
        assert!(collectible(
            &parent,
            std::slice::from_ref(&parent),
            &[],
            now
        ));
        child.deleted_at = None;
        assert!(!collectible(
            &parent,
            &[parent.clone(), child.clone()],
            &[],
            now
        ));
        child.deleted_at = Some(now);
        assert!(!collectible(
            &parent,
            &[parent.clone(), child.clone()],
            &[],
            now
        ));
        child.collected_at = Some(now);
        assert!(collectible(&parent, &[parent.clone(), child], &[], now));
        let mut kept = parent.clone();
        kept.retention = Retention::Keep;
        assert!(!collectible(&kept, std::slice::from_ref(&kept), &[], now));
        let slot = ContinuationRecord {
            project: "project".into(),
            parent_harness: "opencode".into(),
            parent_session: "parent".into(),
            target_harness: None,
            created: now,
            claimed_by: None,
            claimed_at: None,
        };
        assert!(!collectible(
            &parent,
            std::slice::from_ref(&parent),
            &[slot],
            now
        ));
    }
