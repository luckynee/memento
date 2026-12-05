use super::*;

impl SqliteStore {
    pub async fn upsert_segments(&self, segments: &[Segment]) -> Result<()> {
        for batch in segments.chunks(64) {
            let vectors = self
                .embedder
                .embed_documents(batch.iter().map(|segment| segment.text.clone()).collect())
                .await
                .context("embedding segment batch")?;
            ensure!(
                vectors.len() == batch.len(),
                "embedder returned incorrect vector count"
            );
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
            let vectors = self
                .embedder
                .embed_documents(batch.iter().map(|segment| segment.text.clone()).collect())
                .await
                .context("embedding segment batch")?;
            ensure!(
                vectors.len() == batch.len(),
                "embedder returned incorrect vector count"
            );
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
                        ensure!(
                            vector.len() == 384,
                            "embedder returned incorrect vector dimensions"
                        );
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
                                        && candidate.segment.kind == segment.kind
                                        && candidate.source_role.as_deref() == Some(role_name(role))
                                        && candidate.provenance.as_deref()
                                            == Some(segment.tool.as_deref().unwrap_or_default())
                                        && candidate.segment.source_id != segment.source_id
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
                            scored.iter().take(3).any(|(score, candidate)| {
                                *score >= cosine_threshold
                                    && shingle_jaccard(&segment.text, &candidate.segment.text)
                                        >= jaccard_threshold
                            })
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
}
