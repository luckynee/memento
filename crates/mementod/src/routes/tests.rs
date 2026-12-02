    use super::ingest::recalled_question_ids;
    use super::sessions::{collectible, refresh_activity, session_key, stale_sessions};
    use super::*;

    #[test]
    fn recalled_question_selection_uses_window_kind_and_question_mark() {
        let recalled_at: DateTime<Utc> = "2026-01-01T00:30:00Z".parse().unwrap();
        let segment = Segment {
            id: uuid::Uuid::from_u128(1),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::UserRequest,
            text: "What happened?".into(),
            source_id: "q".into(),
            chunk_index: 0,
            ts: recalled_at - Duration::minutes(30),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: vec![],
        };
        assert_eq!(
            recalled_question_ids(std::slice::from_ref(&segment), recalled_at),
            vec![segment.id]
        );
        let mut non_question = segment.clone();
        non_question.text = "A plain instruction".into();
        assert!(recalled_question_ids(&[non_question], recalled_at).is_empty());
        let mut old = segment.clone();
        old.ts -= Duration::nanoseconds(1);
        assert!(recalled_question_ids(&[old], recalled_at).is_empty());
        let mut decision = segment.clone();
        decision.kind = Kind::Decision;
        assert!(recalled_question_ids(&[decision], recalled_at).is_empty());
        let mut future = segment;
        future.ts = recalled_at + Duration::nanoseconds(1);
        assert!(recalled_question_ids(&[future], recalled_at).is_empty());
    }

    #[tokio::test]
    async fn stale_sweep_stops_after_cancellation() {
        let state = RouterState::new(AppState {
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
                stale_secs: 1,
                stale_sweep_secs: 3600,
                idle_exit_secs: 0,
                lock_path: None,
            },
            policy: Default::default(),
            rerank: Default::default(),
        });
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
        assert_eq!(
            validate_link(&key(64), &key(63), &links)
                .err()
                .unwrap()
                .code,
            "too_deep"
        );
        links.remove(&key(63));
        assert!(validate_link(&key(63), &key(62), &links).is_ok());
        links.insert(key(63), Some(key(62)));
        assert_eq!(
            validate_link(&key(0), &key(64), &links).err().unwrap().code,
            "too_deep"
        );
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
