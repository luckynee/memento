use super::*;
use memento_core::equivalence::is_restatement;

const DUPLICATE_CANDIDATE_LIMIT: usize = 3;

fn compare_duplicate_candidates(
    left: &(f32, &StoredSegment),
    right: &(f32, &StoredSegment),
) -> std::cmp::Ordering {
    right
        .0
        .total_cmp(&left.0)
        .then(left.1.segment.id.cmp(&right.1.segment.id))
}

struct SegmentVectors {
    vector: Vec<f32>,
    plain_vector: Option<Vec<f32>>,
}

struct StoredVectors {
    text: String,
    question: Option<String>,
    vector: Vec<f32>,
    plain_vector: Option<Vec<f32>>,
}

enum VectorSlot {
    Search(usize),
    Plain(usize),
}

impl SqliteStore {
    async fn batch_vectors(
        &self,
        batch: &[Segment],
        questions: &HashMap<Uuid, String>,
    ) -> Result<Vec<SegmentVectors>> {
        let model_id = self.embedder.model_id().to_owned();
        let dimensions = self.dimensions();
        let ids = batch
            .iter()
            .map(|segment| segment.id.to_string())
            .collect::<Vec<_>>();
        let stored = self
            .run(move |connection| stored_vectors(connection, &ids, &model_id, dimensions))
            .await
            .context("looking up stored segment vectors")?;
        let mut vectors = Vec::with_capacity(batch.len());
        let mut plain_vectors = Vec::with_capacity(batch.len());
        let mut missing = Vec::new();
        for (index, segment) in batch.iter().enumerate() {
            let question = questions.get(&segment.id);
            let stored = stored
                .get(&segment.id)
                .filter(|stored| stored.text == segment.text);
            let vector = stored.and_then(|stored| match (&stored.question, question) {
                (Some(_), None) => stored.plain_vector.clone(),
                (stored_question, _) => {
                    (stored_question.as_ref() == question).then(|| stored.vector.clone())
                }
            });
            if vector.is_none() {
                let text = match question {
                    Some(question) => question_embedding_text(question, &segment.text),
                    None => segment.text.clone(),
                };
                missing.push((VectorSlot::Search(index), text));
            }
            vectors.push(vector);
            let plain_vector = question.and_then(|_| {
                stored.and_then(|stored| match &stored.question {
                    Some(_) => stored.plain_vector.clone(),
                    None => Some(stored.vector.clone()),
                })
            });
            if question.is_some() && plain_vector.is_none() {
                missing.push((VectorSlot::Plain(index), segment.text.clone()));
            }
            plain_vectors.push(plain_vector);
        }
        if !missing.is_empty() {
            let (slots, texts): (Vec<VectorSlot>, Vec<String>) = missing.into_iter().unzip();
            let embedded = self
                .embedder
                .embed_documents(texts)
                .await
                .context("embedding segment batch")?;
            ensure!(
                embedded.len() == slots.len(),
                "embedder returned incorrect vector count"
            );
            for (slot, vector) in slots.into_iter().zip(embedded) {
                let target = match slot {
                    VectorSlot::Search(index) => vectors.get_mut(index),
                    VectorSlot::Plain(index) => plain_vectors.get_mut(index),
                };
                if let Some(target) = target {
                    *target = Some(vector);
                }
            }
        }
        vectors
            .into_iter()
            .zip(plain_vectors)
            .map(|(vector, plain_vector)| {
                let vector = vector.context("segment vector was not resolved")?;
                ensure!(
                    vector.len() == dimensions
                        && plain_vector
                            .as_ref()
                            .is_none_or(|plain| plain.len() == dimensions),
                    "embedder returned incorrect vector dimensions"
                );
                Ok(SegmentVectors {
                    vector,
                    plain_vector,
                })
            })
            .collect()
    }

    pub async fn plain_vectors(&self, segments: &[Segment]) -> Result<Vec<Vec<f32>>> {
        let mut vectors = Vec::with_capacity(segments.len());
        for batch in segments.chunks(64) {
            vectors.extend(
                self.batch_vectors(batch, &HashMap::new())
                    .await?
                    .into_iter()
                    .map(|resolved| resolved.vector),
            );
        }
        Ok(vectors)
    }

    pub async fn upsert_segments(&self, segments: &[Segment]) -> Result<()> {
        for batch in segments.chunks(64) {
            let vectors = self.batch_vectors(batch, &HashMap::new()).await?;
            let batch = batch.to_vec();
            let model_id = self.embedder.model_id().to_owned();
            self.run(move |connection| {
                let transaction = connection.transaction()?;
                let mut patched = Vec::with_capacity(batch.len());
                for (segment, SegmentVectors { vector, .. }) in batch.iter().zip(vectors) {
                    let opening =
                        write_segment(&transaction, segment, &vector, None, None, &model_id)?;
                    patched.push(StoredSegment {
                        segment: segment.clone(),
                        opening,
                        vector_norm: vector_norm(&vector),
                        vector,
                        source_role: None,
                        provenance: None,
                        vector_model: model_id.clone(),
                        plain_vector: None,
                    });
                }
                transaction
                    .commit()
                    .context("committing SQLite segment batch")?;
                for segment in patched {
                    connection.upsert_dense_cache(segment);
                }
                Ok(())
            })
            .await?;
        }
        Ok(())
    }

    pub async fn ingest_segments(
        &self,
        segments: &[Segment],
        questions: &HashMap<Uuid, String>,
        roles: &HashMap<String, Role>,
        lineage: &[Ancestor],
        cosine_threshold: f32,
        jaccard_threshold: f32,
    ) -> Result<(usize, usize)> {
        let filter = ScopeFilter {
            lineage: Some(lineage.to_vec()),
            ..Default::default()
        };
        validate_filter(&filter)?;
        let mut counts = (0, 0);
        for batch in segments.chunks(64) {
            let vectors = self.batch_vectors(batch, questions).await?;
            let batch = batch.to_vec();
            let questions = batch
                .iter()
                .filter_map(|segment| {
                    questions
                        .get(&segment.id)
                        .map(|question| (segment.id, question.clone()))
                })
                .collect::<HashMap<_, _>>();
            let roles = roles.clone();
            let filter = filter.clone();
            let model_id = self.embedder.model_id().to_owned();
            let result = self
                .run(move |connection| {
                    let needs_candidates = batch
                        .iter()
                        .any(|segment| prose_kind(segment.kind) && segment.key.is_none());
                    let transaction = connection
                        .connection
                        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                        .context("starting SQLite ingest batch")?;
                    if needs_candidates {
                        SqliteConnection::refresh_dense_cache(
                            &mut connection.dense_cache,
                            &mut connection.data_version,
                            &mut connection.cache_generation,
                            &transaction,
                        )?;
                    }
                    let mut counts = (0, 0);
                    let mut overlays = HashMap::<Uuid, usize>::new();
                    let mut patches =
                        Vec::<(Uuid, Option<StoredSegment>)>::with_capacity(batch.len());
                    for (
                        segment,
                        SegmentVectors {
                            vector,
                            plain_vector,
                        },
                    ) in batch.iter().zip(vectors)
                    {
                        let role = roles.get(&segment.source_id).copied();
                        let duplicate = if prose_kind(segment.kind) && segment.key.is_none() {
                            let eligible = |candidate: &&StoredSegment| {
                                matches_filter(&candidate.segment, &filter)
                                    && candidate.segment.project == segment.project
                                    && candidate.vector_model == model_id
                                    && candidate.vector.len() == vector.len()
                                    && candidate.segment.kind == segment.kind
                                    && candidate.source_role.as_deref() == Some(role_name(role))
                                    && candidate.provenance.as_deref()
                                        == Some(segment.tool.as_deref().unwrap_or_default())
                                    && candidate.segment.source_id != segment.source_id
                                    && candidate.segment.ts <= segment.ts
                            };
                            let candidates = connection
                                .dense_cache
                                .as_deref()
                                .unwrap_or_default()
                                .iter()
                                .filter(|candidate| !overlays.contains_key(&candidate.segment.id))
                                .chain(
                                    overlays
                                        .values()
                                        .filter_map(|index| patches[*index].1.as_ref()),
                                )
                                .filter(eligible);
                            let own_vector = plain_vector.as_ref().unwrap_or(&vector);
                            let mut scored = candidates
                                .map(|candidate| {
                                    let candidate_vector = candidate
                                        .plain_vector
                                        .as_ref()
                                        .unwrap_or(&candidate.vector);
                                    (cosine(own_vector, candidate_vector), candidate)
                                })
                                .collect::<Vec<_>>();
                            if scored.len() > DUPLICATE_CANDIDATE_LIMIT {
                                scored.select_nth_unstable_by(
                                    DUPLICATE_CANDIDATE_LIMIT - 1,
                                    compare_duplicate_candidates,
                                );
                                scored.truncate(DUPLICATE_CANDIDATE_LIMIT);
                            }
                            scored.sort_by(compare_duplicate_candidates);
                            restates_current_candidate(
                                segment,
                                &scored,
                                cosine_threshold,
                                jaccard_threshold,
                            )
                        } else {
                            false
                        };
                        if duplicate {
                            transaction.execute(
                                "DELETE FROM segments WHERE id = ?1",
                                [segment.id.to_string()],
                            )?;
                            let index = patches.len();
                            overlays.insert(segment.id, index);
                            patches.push((segment.id, None));
                            counts.1 += 1;
                        } else {
                            let question = questions
                                .get(&segment.id)
                                .zip(plain_vector.as_deref())
                                .map(|(question, plain_vector)| QuestionEmbedding {
                                    question,
                                    plain_vector,
                                });
                            let has_question = question.is_some();
                            let opening = write_segment(
                                &transaction,
                                segment,
                                &vector,
                                question,
                                Some(role_name(role)),
                                &model_id,
                            )?;
                            let plain_vector = if prose_kind(segment.kind) && has_question {
                                plain_vector
                            } else {
                                None
                            };
                            let stored = StoredSegment {
                                segment: segment.clone(),
                                opening,
                                vector_norm: vector_norm(&vector),
                                vector,
                                source_role: Some(role_name(role).to_owned()),
                                provenance: Some(segment.tool.clone().unwrap_or_default()),
                                vector_model: model_id.clone(),
                                plain_vector,
                            };
                            let index = patches.len();
                            overlays.insert(segment.id, index);
                            patches.push((segment.id, Some(stored)));
                            counts.0 += 1;
                        }
                    }
                    transaction
                        .commit()
                        .context("committing SQLite ingest batch")?;
                    for (id, patch) in patches {
                        if let Some(segment) = patch {
                            connection.upsert_dense_cache(segment);
                        } else {
                            connection.remove_dense_cache(id);
                        }
                    }
                    Ok(counts)
                })
                .await?;
            counts.0 += result.0;
            counts.1 += result.1;
        }
        Ok(counts)
    }

    pub async fn latest_user_question(
        &self,
        harness: &str,
        session: &str,
        before: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<String>> {
        let values = (harness.to_owned(), session.to_owned());
        self.run(move |connection| {
            connection
                .query_row(
                    "SELECT text FROM segments WHERE harness=?1 AND session=?2 AND source_role='user' AND kind='user_request' AND (ts_seconds<?3 OR (ts_seconds=?3 AND ts_nanos<=?4)) ORDER BY ts_seconds DESC,ts_nanos DESC,source_id ASC,chunk_index ASC LIMIT 1",
                    params![values.0, values.1, before.timestamp(), before.timestamp_subsec_nanos()],
                    |row| row.get(0),
                )
                .map(Some)
                .or_else(|error| match error {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    error => Err(error),
                })
                .context("looking up the latest user question")
        })
        .await
    }

    pub async fn delete_non_durable_segments(
        &self,
        project: &str,
        session: &SessionKey,
    ) -> Result<u64> {
        let values = [
            project.to_owned(),
            session.harness.clone(),
            session.session.clone(),
            kind_name(&memento_core::protocol::Kind::Decision)?,
            kind_name(&memento_core::protocol::Kind::Constraint)?,
        ];
        self.run(move |connection| {
            connection.invalidate_dense_cache();
            Ok(connection.execute(
                "DELETE FROM segments WHERE project = ?1 AND harness = ?2 AND session = ?3 AND kind NOT IN (?4, ?5) AND key IS NULL",
                params_from_iter(values),
            )? as u64)
        })
        .await
    }
}

fn restates_current_candidate(
    segment: &Segment,
    top_candidates: &[(f32, &StoredSegment)],
    cosine_threshold: f32,
    jaccard_threshold: f32,
) -> bool {
    let restates = |candidate: &StoredSegment| {
        is_restatement(segment.kind, &segment.text, &candidate.segment.text)
    };
    let Some((_, restated)) = top_candidates.iter().find(|(score, candidate)| {
        *score >= cosine_threshold
            && shingle_jaccard(&segment.text, &candidate.segment.text) >= jaccard_threshold
            && restates(candidate)
    }) else {
        return false;
    };
    !top_candidates
        .iter()
        .any(|(_, candidate)| candidate.segment.ts > restated.segment.ts && !restates(candidate))
}

pub(super) fn stored_vector_query(id_count: usize) -> String {
    format!(
        "SELECT id,text,vector,vector_model,embed_context,plain_vector FROM segments WHERE id IN ({})",
        vec!["?"; id_count].join(",")
    )
}

fn stored_vectors(
    connection: &Connection,
    ids: &[String],
    model_id: &str,
    dimensions: usize,
) -> Result<HashMap<Uuid, StoredVectors>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut statement = connection
        .prepare(&stored_vector_query(ids.len()))
        .context("preparing stored vector lookup")?;
    let rows = statement.query_map(params_from_iter(ids), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Value>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Value>(5)?,
        ))
    })?;
    let mut stored = HashMap::new();
    for row in rows {
        let (id, text, blob, vector_model, question, plain_blob) =
            row.context("reading stored vector")?;
        if vector_model != model_id {
            continue;
        }
        if let Some(vector) = decode_stored_vector(&blob, dimensions) {
            let id = Uuid::parse_str(&id).context("parsing stored segment id")?;
            stored.insert(
                id,
                StoredVectors {
                    text,
                    question,
                    vector,
                    plain_vector: decode_stored_vector(&plain_blob, dimensions),
                },
            );
        }
    }
    Ok(stored)
}

fn decode_stored_vector(blob: &Value, dimensions: usize) -> Option<Vec<f32>> {
    let Value::Blob(bytes) = blob else {
        return None;
    };
    if bytes.len() != vector_blob_bytes(dimensions) {
        return None;
    }
    let vector = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect::<Vec<_>>();
    vector
        .iter()
        .all(|value| value.is_finite())
        .then_some(vector)
}
