use std::cmp::Ordering;

use memento_core::protocol::Kind;

use super::*;

pub(super) const LEXICAL_LIMIT: usize = 50;
const LEXICAL_CANDIDATE_FLOOR: usize = 200;
const LEXICAL_CANDIDATE_MULTIPLIER: usize = 4;
const TOOL_RECORD_LEXICAL_WEIGHT: f32 = 1.25;

pub(super) fn lexical_candidate_cap(limit: usize) -> usize {
    LEXICAL_CANDIDATE_FLOOR.max(limit.saturating_mul(LEXICAL_CANDIDATE_MULTIPLIER))
}

pub(super) fn in_scope_lexical_query(condition: &str) -> String {
    format!(
        "SELECT segments.rowid, segments.id FROM segments WHERE segments.rowid IN (SELECT value FROM json_each(?)) AND {condition}"
    )
}

pub(super) fn lexical_score(kind: Kind, rank: usize) -> f32 {
    let weight = if is_tool_record(kind) {
        TOOL_RECORD_LEXICAL_WEIGHT
    } else {
        1.0
    };
    weight / (rank + 2) as f32
}

impl SqliteConnection {
    pub(super) fn lexical_candidates(
        &mut self,
        lexical_query: &str,
        filter: &ScopeFilter,
    ) -> Result<(u64, Vec<Uuid>)> {
        self.ensure_dense_cache()?;
        let generation = self.cache_generation;
        let ids = self.query_lexical_ids(lexical_query, filter)?;
        Ok((generation, ids))
    }

    pub(super) fn query_lexical_ids(
        &self,
        lexical_query: &str,
        filter: &ScopeFilter,
    ) -> Result<Vec<Uuid>> {
        if lexical_query.is_empty() {
            return Ok(Vec::new());
        }
        let candidate_cap = lexical_candidate_cap(LEXICAL_LIMIT);
        if let Some(ids) =
            self.ranked_lexical_prefix(lexical_query, filter, LEXICAL_LIMIT, candidate_cap)?
        {
            return Ok(ids);
        }
        self.full_lexical_ids(lexical_query, filter, LEXICAL_LIMIT)
    }

    pub(super) fn full_lexical_ids(
        &self,
        lexical_query: &str,
        filter: &ScopeFilter,
        limit: usize,
    ) -> Result<Vec<Uuid>> {
        let (condition, mut values) = sql_filter(filter)?;
        values.insert(0, Value::Text(lexical_query.to_owned()));
        let sql = format!(
            "SELECT segments.id FROM segments_fts CROSS JOIN segments ON segments.rowid=segments_fts.rowid WHERE segments_fts MATCH ? AND {condition} ORDER BY bm25(segments_fts), segments.id LIMIT {limit}"
        );
        let mut statement = self.connection.prepare(&sql)?;
        statement
            .query_map(params_from_iter(values), |row| row.get::<_, String>(0))?
            .map(|id| Ok(Uuid::parse_str(&id?)?))
            .collect()
    }

    pub(super) fn ranked_lexical_prefix(
        &self,
        lexical_query: &str,
        filter: &ScopeFilter,
        limit: usize,
        candidate_cap: usize,
    ) -> Result<Option<Vec<Uuid>>> {
        let Some(ranked) = self.top_fts_matches(lexical_query, candidate_cap)? else {
            return Ok(None);
        };
        let truncated = ranked.len() >= candidate_cap;
        let complete = match (truncated, ranked.last()) {
            (true, Some(&(_, boundary))) => ranked
                .iter()
                .copied()
                .filter(|(_, score)| *score < boundary)
                .collect(),
            _ => ranked,
        };
        let in_scope_ids = self.in_scope_ids(&complete, filter)?;
        let mut ordered = complete
            .into_iter()
            .filter_map(|(rowid, score)| in_scope_ids.get(&rowid).map(|id| (score, id)))
            .collect::<Vec<_>>();
        if truncated && ordered.len() < limit {
            return Ok(None);
        }
        ordered.sort_by(|(left_score, left_id), (right_score, right_id)| {
            left_score
                .partial_cmp(right_score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| left_id.cmp(right_id))
        });
        ordered
            .into_iter()
            .take(limit)
            .map(|(_, id)| Uuid::parse_str(id).context("parsing lexical segment id"))
            .collect::<Result<Vec<_>>>()
            .map(Some)
    }

    fn top_fts_matches(
        &self,
        lexical_query: &str,
        candidate_cap: usize,
    ) -> Result<Option<Vec<(i64, f64)>>> {
        let mut statement = self.connection.prepare(
            "SELECT rowid, bm25(segments_fts) FROM segments_fts WHERE segments_fts MATCH ?1 ORDER BY bm25(segments_fts) LIMIT ?2",
        )?;
        let cap = i64::try_from(candidate_cap).context("lexical candidate cap overflow")?;
        let rows = statement
            .query_map(params![lexical_query, cap], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Option<f64>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(rowid, score)| {
                score
                    .filter(|score| score.is_finite())
                    .map(|score| (rowid, score))
            })
            .collect())
    }

    fn in_scope_ids(
        &self,
        candidates: &[(i64, f64)],
        filter: &ScopeFilter,
    ) -> Result<HashMap<i64, String>> {
        if candidates.is_empty() {
            return Ok(HashMap::new());
        }
        let (condition, mut values) = sql_filter(filter)?;
        let rowids = candidates
            .iter()
            .map(|(rowid, _)| *rowid)
            .collect::<Vec<_>>();
        values.insert(0, Value::Text(serde_json::to_string(&rowids)?));
        let mut statement = self
            .connection
            .prepare(&in_scope_lexical_query(&condition))?;
        statement
            .query_map(params_from_iter(values), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()
            .context("reading in-scope lexical candidates")
    }

    pub(super) fn score_candidates(
        &mut self,
        vector: &[f32],
        filter: &ScopeFilter,
        model_id: &str,
        lexical_query: &str,
        lexical: (u64, Vec<Uuid>),
        limit: u64,
    ) -> Result<Vec<(Segment, f32, Vec<f32>)>> {
        self.ensure_dense_cache()?;
        let lexical_ids = if self.cache_generation == lexical.0 {
            lexical.1
        } else {
            self.query_lexical_ids(lexical_query, filter)?
        };
        let candidates = self.dense_cache.as_deref().unwrap_or_default();
        let query_norm = vector_norm(vector);
        let mut dense = Vec::new();
        for candidate in candidates {
            if matches_filter(&candidate.segment, filter)
                && candidate.vector_model == model_id
                && candidate.vector.len() == vector.len()
            {
                dense.push((
                    candidate,
                    cosine_with_norms(vector, &candidate.vector, query_norm, candidate.vector_norm),
                ));
            }
        }
        let comparator = |a: &(&StoredSegment, f32), b: &(&StoredSegment, f32)| {
            b.1.total_cmp(&a.1)
                .then(a.0.segment.id.cmp(&b.0.segment.id))
        };
        if dense.len() > 50 {
            dense.select_nth_unstable_by(49, comparator);
            dense.truncate(50);
        }
        dense.sort_by(comparator);
        let mut scores = HashMap::<Uuid, (Segment, f32, Vec<f32>)>::new();
        for (rank, (candidate, _)) in dense.into_iter().enumerate() {
            scores.insert(
                candidate.segment.id,
                (
                    candidate.segment.clone(),
                    1.0 / (rank + 2) as f32,
                    candidate.vector.clone(),
                ),
            );
        }
        for (rank, id) in lexical_ids.into_iter().enumerate() {
            if let Some((segment, score, _)) = scores.get_mut(&id) {
                *score += lexical_score(segment.kind, rank);
            } else {
                let candidate_index = candidates
                    .binary_search_by_key(&id, |candidate| candidate.segment.id)
                    .map_err(|_| anyhow!("missing lexical segment"))?;
                let candidate = &candidates[candidate_index];
                ensure!(
                    matches_filter(&candidate.segment, filter),
                    "missing lexical segment"
                );
                scores.insert(
                    id,
                    (
                        candidate.segment.clone(),
                        lexical_score(candidate.segment.kind, rank),
                        candidate.vector.clone(),
                    ),
                );
            }
        }
        let mut result: Vec<_> = scores.into_values().collect();
        result.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
        result.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(result)
    }
}

impl SqliteStore {
    pub async fn keyed_segments(
        &self,
        project: &str,
        keys: Option<&[String]>,
    ) -> Result<Vec<Segment>> {
        if keys.is_some_and(<[String]>::is_empty) {
            return Ok(Vec::new());
        }
        let project = project.to_owned();
        let keys = keys.map(<[String]>::to_vec);
        self.run(move |connection| {
            let mut values = vec![Value::Text(project)];
            let condition = match &keys {
                Some(keys) => {
                    values.extend(keys.iter().cloned().map(Value::Text));
                    format!(
                        "project = ? AND key IN ({})",
                        vec!["?"; keys.len()].join(",")
                    )
                }
                None => "project = ? AND key IS NOT NULL".to_owned(),
            };
            Ok(load_segments_where(connection, &condition, values)?
                .into_iter()
                .map(|item| item.segment)
                .collect())
        })
        .await
    }

    pub async fn latest_by_keys(
        &self,
        project: &str,
        keys: &[String],
    ) -> Result<HashMap<String, memento_core::key::KeyLatest>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        Ok(memento_core::key::latest_per_key(
            &self.keyed_segments(project, Some(keys)).await?,
        ))
    }

    pub async fn mark_recalled(&self, ids: &[Uuid]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids = ids.to_vec();
        self.run(move |connection| {
            let transaction = connection
                .transaction()
                .context("starting SQLite recalled update")?;
            for id in &ids {
                transaction
                    .execute(
                        "UPDATE segments SET recalled=1 WHERE id=?1 AND recalled=0",
                        [id.to_string()],
                    )
                    .context("marking SQLite segment recalled")?;
            }
            transaction
                .commit()
                .context("committing SQLite recalled update")?;
            for id in ids {
                connection.mark_dense_cache_recalled(id);
            }
            Ok(())
        })
        .await
    }

    pub async fn delete_stale_chunks(
        &self,
        harness: &str,
        session: &str,
        source_id: &str,
        count: u32,
    ) -> Result<()> {
        let values = (harness.to_owned(), session.to_owned(), source_id.to_owned());
        self.run(move |connection| {
            connection.execute("DELETE FROM segments WHERE harness=?1 AND session=?2 AND source_id=?3 AND chunk_index>=?4", params![values.0, values.1, values.2, count])?;
            connection.remove_stale_dense_cache_chunks(&values.0, &values.1, &values.2, count);
            Ok(())
        }).await
    }

    pub async fn hybrid_candidates(
        &self,
        query: &str,
        filter: &ScopeFilter,
        limit: u64,
    ) -> Result<Vec<(Segment, f32, Vec<f32>)>> {
        validate_filter(filter)?;
        let filter = filter.clone();
        let lexical_query = fts_query(query);
        let model_id = self.embedder.model_id().to_owned();
        let (embedding, lexical) = tokio::join!(
            self.embedder.embed_query(query.to_owned()),
            self.run({
                let filter = filter.clone();
                let lexical_query = lexical_query.clone();
                move |connection| connection.lexical_candidates(&lexical_query, &filter)
            })
        );
        let vector = embedding.context("embedding query")?;
        ensure!(
            vector.len() == self.dimensions(),
            "embedder returned incorrect vector dimensions"
        );
        let lexical = lexical?;
        self.run(move |connection| {
            connection.score_candidates(&vector, &filter, &model_id, &lexical_query, lexical, limit)
        })
        .await
    }

    pub async fn scroll_segments(&self, filter: &ScopeFilter) -> Result<Vec<Segment>> {
        let filter = filter.clone();
        self.run(move |connection| {
            Ok(load_segments(connection, &filter)?
                .into_iter()
                .map(|item| item.segment)
                .collect())
        })
        .await
    }

    pub async fn count_segments(&self, filter: &ScopeFilter) -> Result<u64> {
        let filter = filter.clone();
        self.run(move |connection| {
            let (condition, values) = sql_filter(&filter)?;
            let count: i64 = connection
                .query_row(
                    &format!("SELECT count(*) FROM segments WHERE {condition}"),
                    params_from_iter(values),
                    |row| row.get(0),
                )
                .context("counting SQLite segments")?;
            u64::try_from(count).context("invalid SQLite segment count")
        })
        .await
    }

    pub async fn delete_segments(&self, filter: &ScopeFilter) -> Result<u64> {
        let filter = filter.clone();
        self.run(move |connection| {
            connection.invalidate_dense_cache();
            let (condition, values) = sql_filter(&filter)?;
            Ok(connection.execute(
                &format!("DELETE FROM segments WHERE {condition}"),
                params_from_iter(values),
            )? as u64)
        })
        .await
    }

    pub async fn delete_sessions(&self, filter: &ScopeFilter) -> Result<()> {
        let filter = filter.clone();
        self.run(move |connection| {
            let (condition, values) = sql_filter(&filter)?;
            connection.execute(
                &format!("DELETE FROM sessions WHERE {condition}"),
                params_from_iter(values),
            )?;
            Ok(())
        })
        .await
    }

    pub async fn count_by_kind(&self, filter: &ScopeFilter) -> Result<BTreeMap<String, u64>> {
        let mut counts = BTreeMap::new();
        for segment in self.scroll_segments(filter).await? {
            *counts.entry(kind_name(&segment.kind)?).or_insert(0) += 1;
        }
        Ok(counts)
    }
}
