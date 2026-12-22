use std::cmp::Ordering;
use std::collections::hash_map::Entry;

use memento_core::rerank::relevance::{CandidateSignals, QuerySignals, query_terms, term_weight};

use super::*;

pub(super) const LEXICAL_LIMIT: usize = 50;
const LEXICAL_CANDIDATE_FLOOR: usize = 200;
const LEXICAL_CANDIDATE_MULTIPLIER: usize = 4;
const DENSE_LIMIT: usize = 50;

pub(super) type LexicalMatches = Vec<(Uuid, f64)>;

#[derive(Debug, Clone, PartialEq)]
pub(super) struct LexicalSignals {
    pub(super) matches: LexicalMatches,
    pub(super) term_weights: Vec<(String, f32)>,
}

pub(super) fn lexical_candidate_cap(limit: usize) -> usize {
    LEXICAL_CANDIDATE_FLOOR.max(limit.saturating_mul(LEXICAL_CANDIDATE_MULTIPLIER))
}

pub(super) fn in_scope_lexical_query(condition: &str) -> String {
    format!(
        "SELECT segments.rowid, segments.id FROM segments WHERE segments.rowid IN (SELECT value FROM json_each(?)) AND {condition}"
    )
}

impl SqliteConnection {
    pub(super) fn lexical_candidates(
        &mut self,
        query: &str,
        filter: &ScopeFilter,
    ) -> Result<(u64, LexicalSignals)> {
        self.ensure_dense_cache()?;
        let generation = self.cache_generation;
        let signals = self.lexical_signals(query, filter)?;
        Ok((generation, signals))
    }

    fn lexical_signals(&self, query: &str, filter: &ScopeFilter) -> Result<LexicalSignals> {
        Ok(LexicalSignals {
            matches: self.query_lexical_ids(&fts_query(query), filter)?,
            term_weights: self.query_term_weights(query)?,
        })
    }

    pub(super) fn query_term_weights(&self, query: &str) -> Result<Vec<(String, f32)>> {
        let total = self.dense_cache.as_ref().map_or(0, Vec::len);
        let mut statement = self
            .connection
            .prepare_cached("SELECT count(*) FROM segments_fts WHERE segments_fts MATCH ?1")?;
        query_terms(query)
            .into_iter()
            .map(|term| {
                let matching: i64 =
                    statement.query_row([format!("\"{term}\"")], |row| row.get(0))?;
                let weight = term_weight(total, usize::try_from(matching)?);
                Ok((term, weight))
            })
            .collect()
    }

    pub(super) fn query_lexical_ids(
        &self,
        lexical_query: &str,
        filter: &ScopeFilter,
    ) -> Result<LexicalMatches> {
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
    ) -> Result<LexicalMatches> {
        let (condition, mut values) = sql_filter(filter)?;
        values.insert(0, Value::Text(lexical_query.to_owned()));
        let sql = format!(
            "SELECT segments.id, bm25(segments_fts) FROM segments_fts CROSS JOIN segments ON segments.rowid=segments_fts.rowid WHERE segments_fts MATCH ? AND {condition} ORDER BY bm25(segments_fts), segments.id LIMIT {limit}"
        );
        let mut statement = self.connection.prepare(&sql)?;
        statement
            .query_map(params_from_iter(values), |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<f64>>(1)?))
            })?
            .map(|row| {
                let (id, score) = row?;
                Ok((Uuid::parse_str(&id)?, score.unwrap_or_default()))
            })
            .collect()
    }

    pub(super) fn ranked_lexical_prefix(
        &self,
        lexical_query: &str,
        filter: &ScopeFilter,
        limit: usize,
        candidate_cap: usize,
    ) -> Result<Option<LexicalMatches>> {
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
            .map(|(score, id)| {
                let id = Uuid::parse_str(id).context("parsing lexical segment id")?;
                Ok((id, score))
            })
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
        query: &str,
        lexical: (u64, LexicalSignals),
        limit: u64,
    ) -> Result<Vec<(Segment, f32, Vec<f32>)>> {
        self.ensure_dense_cache()?;
        let lexical = if self.cache_generation == lexical.0 {
            lexical.1
        } else {
            self.lexical_signals(query, filter)?
        };
        let stored = self.dense_cache.as_deref().unwrap_or_default();
        let query_norm = vector_norm(vector);
        let dense = nearest_segments(stored, vector, query_norm, filter, model_id);
        let similarities = dense
            .iter()
            .map(|(_, similarity)| *similarity)
            .collect::<Vec<_>>();
        let mut pool = HashMap::<Uuid, (&StoredSegment, CandidateSignals)>::new();
        for (rank, (candidate, _)) in dense.into_iter().enumerate() {
            let signals = CandidateSignals {
                dense_rank: Some(rank),
                ..CandidateSignals::default()
            };
            pool.insert(candidate.segment.id, (candidate, signals));
        }
        let mut strengths = Vec::with_capacity(lexical.matches.len());
        for (rank, (id, score)) in lexical.matches.into_iter().enumerate() {
            let strength = lexical_strength(score);
            strengths.push(strength);
            let (_, signals) = match pool.entry(id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let candidate = stored
                        .binary_search_by_key(&id, |candidate| candidate.segment.id)
                        .map(|index| &stored[index])
                        .map_err(|_| anyhow!("missing lexical segment"))?;
                    ensure!(
                        matches_filter(&candidate.segment, filter),
                        "missing lexical segment"
                    );
                    entry.insert((candidate, CandidateSignals::default()))
                }
            };
            signals.lexical_rank = Some(rank);
            signals.lexical_strength = Some(strength);
        }
        let query = QuerySignals::new(query, &similarities, &strengths, lexical.term_weights);
        let mut scored = pool
            .into_values()
            .map(|(candidate, mut signals)| {
                signals.plain_similarity =
                    plain_similarity(candidate, vector, query_norm, model_id);
                let keyword_context = [candidate.opening.as_deref(), candidate.summary.as_deref()]
                    .into_iter()
                    .flatten()
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                (
                    candidate,
                    query.relevance(
                        &candidate.segment,
                        (!keyword_context.is_empty()).then_some(keyword_context.as_str()),
                        &signals,
                    ),
                )
            })
            .collect::<Vec<_>>();
        scored.sort_by(|left, right| {
            right
                .1
                .total_cmp(&left.1)
                .then_with(|| left.0.segment.id.cmp(&right.0.segment.id))
        });
        scored.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        let highest = scored.first().map_or(0.0, |(_, relevance)| *relevance);
        Ok(scored
            .into_iter()
            .map(|(candidate, relevance)| {
                (
                    candidate.segment.clone(),
                    (relevance - highest).exp(),
                    candidate.vector.clone(),
                )
            })
            .collect())
    }
}

fn nearest_segments<'a>(
    stored: &'a [StoredSegment],
    vector: &[f32],
    query_norm: f32,
    filter: &ScopeFilter,
    model_id: &str,
) -> Vec<(&'a StoredSegment, f32)> {
    let mut nearest = stored
        .iter()
        .filter(|candidate| {
            matches_filter(&candidate.segment, filter)
                && candidate.vector_model == model_id
                && candidate.vector.len() == vector.len()
        })
        .map(|candidate| {
            let similarity =
                cosine_with_norms(vector, &candidate.vector, query_norm, candidate.vector_norm);
            (candidate, similarity)
        })
        .collect::<Vec<_>>();
    let comparator = |left: &(&StoredSegment, f32), right: &(&StoredSegment, f32)| {
        right
            .1
            .total_cmp(&left.1)
            .then_with(|| left.0.segment.id.cmp(&right.0.segment.id))
    };
    if nearest.len() > DENSE_LIMIT {
        nearest.select_nth_unstable_by(DENSE_LIMIT - 1, comparator);
        nearest.truncate(DENSE_LIMIT);
    }
    nearest.sort_by(comparator);
    nearest
}

fn plain_similarity(
    candidate: &StoredSegment,
    vector: &[f32],
    query_norm: f32,
    model_id: &str,
) -> f32 {
    if candidate.vector_model != model_id {
        return 0.0;
    }
    match &candidate.plain_vector {
        Some(plain) if plain.len() == vector.len() => {
            cosine_with_norms(vector, plain, query_norm, vector_norm(plain))
        }
        _ if candidate.vector.len() == vector.len() => {
            cosine_with_norms(vector, &candidate.vector, query_norm, candidate.vector_norm)
        }
        _ => 0.0,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "bm25 magnitudes fit in f32 ranking arithmetic"
)]
pub(super) fn lexical_strength(bm25: f64) -> f32 {
    -bm25 as f32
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
        let query = query.to_owned();
        let model_id = self.embedder.model_id().to_owned();
        let (embedding, lexical) = tokio::join!(
            self.embedder.embed_query(query.clone()),
            self.run({
                let filter = filter.clone();
                let query = query.clone();
                move |connection| connection.lexical_candidates(&query, &filter)
            })
        );
        let vector = embedding.context("embedding query")?;
        ensure!(
            vector.len() == self.dimensions(),
            "embedder returned incorrect vector dimensions"
        );
        let lexical = lexical?;
        self.run(move |connection| {
            connection.score_candidates(&vector, &filter, &model_id, &query, lexical, limit)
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
