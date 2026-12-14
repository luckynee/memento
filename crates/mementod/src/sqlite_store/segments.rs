use super::*;
use memento_core::equivalence::is_restatement;

const DUPLICATE_CANDIDATE_LIMIT: usize = 3;

impl SqliteStore {
    async fn batch_vectors(&self, batch: &[Segment]) -> Result<Vec<Vec<f32>>> {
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
        let mut vectors = batch
            .iter()
            .map(|segment| {
                stored
                    .get(&segment.id)
                    .filter(|(text, _)| *text == segment.text)
                    .map(|(_, vector)| vector.clone())
            })
            .collect::<Vec<_>>();
        let (missing_indices, missing_texts): (Vec<usize>, Vec<String>) = batch
            .iter()
            .zip(&vectors)
            .enumerate()
            .filter(|(_, (_, vector))| vector.is_none())
            .map(|(index, (segment, _))| (index, segment.text.clone()))
            .unzip();
        if !missing_texts.is_empty() {
            let embedded = self
                .embedder
                .embed_documents(missing_texts)
                .await
                .context("embedding segment batch")?;
            ensure!(
                embedded.len() == missing_indices.len(),
                "embedder returned incorrect vector count"
            );
            for (index, vector) in missing_indices.into_iter().zip(embedded) {
                if let Some(slot) = vectors.get_mut(index) {
                    *slot = Some(vector);
                }
            }
        }
        vectors
            .into_iter()
            .map(|vector| {
                let vector = vector.context("segment vector was not resolved")?;
                ensure!(
                    vector.len() == dimensions,
                    "embedder returned incorrect vector dimensions"
                );
                Ok(vector)
            })
            .collect()
    }

    pub async fn upsert_segments(&self, segments: &[Segment]) -> Result<()> {
        for batch in segments.chunks(64) {
            let vectors = self.batch_vectors(batch).await?;
            let batch = batch.to_vec();
            let model_id = self.embedder.model_id().to_owned();
            self.run(move |connection| {
                let transaction = connection.transaction()?;
                let mut patched = Vec::with_capacity(batch.len());
                for (segment, vector) in batch.iter().zip(vectors) {
                    write_segment(&transaction, segment, &vector, None, &model_id)?;
                    patched.push(StoredSegment {
                        segment: segment.clone(),
                        vector_norm: vector_norm(&vector),
                        vector,
                        source_role: None,
                        provenance: None,
                        vector_model: model_id.clone(),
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
            let vectors = self.batch_vectors(batch).await?;
            let batch = batch.to_vec();
            let roles = roles.clone();
            let filter = filter.clone();
            let model_id = self.embedder.model_id().to_owned();
            let result = self
                .run(move |connection| {
                    let transaction = connection
                        .transaction()
                        .context("starting SQLite ingest batch")?;
                    let mut counts = (0, 0);
                    let mut loaded: Option<Vec<StoredSegment>> = None;
                    let mut patches = Vec::with_capacity(batch.len());
                    for (segment, vector) in batch.iter().zip(vectors) {
                        let role = roles.get(&segment.source_id).copied();
                        let duplicate = if prose_kind(segment.kind) && segment.key.is_none() {
                            if loaded.is_none() {
                                loaded = Some(load_segments(&transaction, &filter)?);
                            }
                            let Some(candidates) = loaded.as_ref() else {
                                return Err(anyhow!("segments were not loaded"));
                            };
                            let candidates = candidates
                                .iter()
                                .filter(|candidate| {
                                    candidate.segment.project == segment.project
                                        && candidate.vector_model == model_id
                                        && candidate.vector.len() == vector.len()
                                        && candidate.segment.kind == segment.kind
                                        && candidate.source_role.as_deref() == Some(role_name(role))
                                        && candidate.provenance.as_deref()
                                            == Some(segment.tool.as_deref().unwrap_or_default())
                                        && candidate.segment.source_id != segment.source_id
                                        && candidate.segment.ts <= segment.ts
                                })
                                .collect::<Vec<_>>();
                            let mut scored = candidates
                                .iter()
                                .map(|candidate| (cosine(&vector, &candidate.vector), *candidate))
                                .collect::<Vec<_>>();
                            scored.sort_by(|(left_score, left), (right_score, right)| {
                                right_score
                                    .total_cmp(left_score)
                                    .then(left.segment.id.cmp(&right.segment.id))
                            });
                            restates_current_candidate(
                                segment,
                                &scored[..scored.len().min(DUPLICATE_CANDIDATE_LIMIT)],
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
                            if let Some(candidates) = loaded.as_mut() {
                                candidates.retain(|candidate| candidate.segment.id != segment.id);
                            }
                            patches.push((segment.id, None));
                            counts.1 += 1;
                        } else {
                            write_segment(
                                &transaction,
                                segment,
                                &vector,
                                Some(role_name(role)),
                                &model_id,
                            )?;
                            let stored = StoredSegment {
                                segment: segment.clone(),
                                vector_norm: vector_norm(&vector),
                                vector: vector.clone(),
                                source_role: Some(role_name(role).to_owned()),
                                provenance: Some(segment.tool.clone().unwrap_or_default()),
                                vector_model: model_id.clone(),
                            };
                            if let Some(candidates) = loaded.as_mut() {
                                candidates.retain(|candidate| candidate.segment.id != segment.id);
                                candidates.push(StoredSegment {
                                    segment: stored.segment.clone(),
                                    vector: stored.vector.clone(),
                                    vector_norm: stored.vector_norm,
                                    source_role: stored.source_role.clone(),
                                    provenance: stored.provenance.clone(),
                                    vector_model: stored.vector_model.clone(),
                                });
                            }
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
        "SELECT id,text,vector,vector_model FROM segments WHERE id IN ({})",
        vec!["?"; id_count].join(",")
    )
}

fn stored_vectors(
    connection: &Connection,
    ids: &[String],
    model_id: &str,
    dimensions: usize,
) -> Result<HashMap<Uuid, (String, Vec<f32>)>> {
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
        ))
    })?;
    let mut stored = HashMap::new();
    for row in rows {
        let (id, text, blob, vector_model) = row.context("reading stored vector")?;
        if vector_model != model_id {
            continue;
        }
        if let Some(vector) = decode_stored_vector(&blob, dimensions) {
            let id = Uuid::parse_str(&id).context("parsing stored segment id")?;
            stored.insert(id, (text, vector));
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
