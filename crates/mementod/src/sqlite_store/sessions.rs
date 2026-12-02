use super::*;

impl SqliteStore {
    pub async fn upsert_session(&self, session: SessionRecord) -> Result<()> {
        self.run(move |connection| {
            let id = Uuid::new_v5(
                &SESSION_NAMESPACE,
                format!("{}/{}", session.harness, session.session).as_bytes(),
            )
            .to_string();
            let payload = serde_json::to_string(&session)?;
            connection.execute("INSERT INTO sessions(id,harness,project,session,payload) VALUES (?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET harness=excluded.harness,project=excluded.project,session=excluded.session,payload=excluded.payload", params![id, session.harness, session.project, session.session, payload])?;
            Ok(())
        }).await
    }

    pub async fn get_session(&self, harness: &str, session: &str) -> Result<Option<SessionRecord>> {
        let sessions = self
            .list_sessions_filtered(ScopeFilter {
                sessions: Some(vec![SessionKey {
                    harness: harness.into(),
                    session: session.into(),
                }]),
                ..Default::default()
            })
            .await?;
        ensure!(sessions.len() <= 1, "duplicate session records");
        Ok(sessions.into_iter().next())
    }

    pub async fn list_sessions(
        &self,
        harness: &str,
        project: Option<&str>,
    ) -> Result<Vec<SessionRecord>> {
        self.list_sessions_filtered(ScopeFilter {
            harness: Some(harness.into()),
            project: project.map(str::to_owned),
            ..Default::default()
        })
        .await
    }

    pub async fn session_links(&self) -> Result<Vec<(SessionKey, Option<SessionKey>)>> {
        Ok(self
            .list_sessions_filtered(ScopeFilter::default())
            .await?
            .into_iter()
            .map(|session| {
                let parent = session.parent.map(|parent| SessionKey {
                    harness: session
                        .parent_harness
                        .unwrap_or_else(|| session.harness.clone()),
                    session: parent,
                });
                (
                    SessionKey {
                        harness: session.harness,
                        session: session.session,
                    },
                    parent,
                )
            })
            .collect())
    }

    pub async fn upsert_continuation(&self, record: ContinuationRecord) -> Result<()> {
        let id = Uuid::new_v5(
            &CONTINUATION_NAMESPACE,
            format!(
                "{}\0{}",
                record.project,
                record.target_harness.as_deref().unwrap_or_default()
            )
            .as_bytes(),
        );
        self.write_continuation(id.to_string(), record).await
    }

    pub async fn write_continuation(&self, id: String, record: ContinuationRecord) -> Result<()> {
        self.run(move |connection| {
            let payload = serde_json::to_string(&record)?;
            connection.execute("INSERT INTO continuations(id,project,payload) VALUES (?1,?2,?3) ON CONFLICT(id) DO UPDATE SET project=excluded.project,payload=excluded.payload", params![id, record.project, payload])?;
            Ok(())
        }).await
    }

    pub async fn list_continuations(
        &self,
        project: &str,
    ) -> Result<Vec<(String, ContinuationRecord)>> {
        let project = project.to_owned();
        self.run(move |connection| {
            let mut statement = connection
                .prepare("SELECT id,payload FROM continuations WHERE project=?1 ORDER BY id")?;
            let rows = statement.query_map([project], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            rows.map(|row| {
                let (id, payload) = row?;
                Ok((
                    id,
                    serde_json::from_str(&payload).context("decoding SQLite continuation")?,
                ))
            })
            .collect()
        })
        .await
    }

    pub async fn delete_continuation(&self, id: String) -> Result<()> {
        self.run(move |connection| {
            connection.execute("DELETE FROM continuations WHERE id=?1", [id])?;
            Ok(())
        })
        .await
    }

    pub async fn delete_project_continuations(&self, project: &str) -> Result<()> {
        let project = project.to_owned();
        self.run(move |connection| {
            connection.execute("DELETE FROM continuations WHERE project=?1", [project])?;
            Ok(())
        })
        .await
    }

    pub async fn list_sessions_filtered(&self, filter: ScopeFilter) -> Result<Vec<SessionRecord>> {
        self.run(move |connection| {
            let (condition, values) = sql_filter(&filter)?;
            let mut statement = connection.prepare(&format!(
                "SELECT payload FROM sessions WHERE {condition} ORDER BY id"
            ))?;
            let rows =
                statement.query_map(params_from_iter(values), |row| row.get::<_, String>(0))?;
            rows.map(|row| serde_json::from_str(&row?).context("decoding SQLite session"))
                .collect()
        })
        .await
    }
}
