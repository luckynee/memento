use std::collections::{BTreeMap, HashMap, HashSet};

use memento_core::{
    key::{cosine_similarity, latest_per_key, preview, similar_keys},
    protocol::{IngestRequest, IngestResponse, KeyedNote, Kind, PossiblePrevious, Role},
    segment::{Segment, base_source_id, segment_items},
};

use crate::{
    service::{ServiceError, recalled_question_ids},
    sqlite_store::edits::FileEdit,
    store::{ScopeFilter, Store, is_tool_record},
};

pub(crate) struct IngestOutcome {
    pub response: IngestResponse,
}

pub(crate) async fn ingest(
    store: &Store,
    policy: &memento_core::segment::SegmentPolicy,
    config: &crate::config::Config,
    request: IngestRequest,
    lineage: Vec<memento_core::lineage::Ancestor>,
) -> Result<IngestOutcome, ServiceError> {
    let outcome = segment_items(&request, policy);
    let keyed_notes = keyed_note_infos(
        store,
        &request,
        &outcome.segments,
        config.possible_previous_threshold,
    )
    .await?;
    let mut source_roles: HashMap<String, Role> = request
        .items
        .iter()
        .map(|item| (item.source_id.clone(), item.role))
        .collect();
    for segment in &outcome.segments {
        let base = base_source_id(&segment.source_id);
        if base != segment.source_id
            && let Some(role) = source_roles.get(base).copied()
        {
            source_roles.insert(segment.source_id.clone(), role);
        }
    }
    let questions = reply_questions(store, policy, &request, &outcome.segments).await?;
    let (segments, duplicates) = store
        .ingest_segments(
            &outcome.segments,
            &questions,
            &source_roles,
            &lineage,
            config.duplicate_cosine_threshold,
            config.duplicate_jaccard_threshold,
        )
        .await
        .map_err(ServiceError::Store)?;
    delete_stale_ingest_chunks(store, &request, &outcome.segments).await?;
    store
        .supersede_edited_turns(
            &request.harness,
            &request.session,
            file_edits(&request, policy),
        )
        .await
        .map_err(ServiceError::Store)?;
    mark_recalled_question(store, &request).await?;
    Ok(IngestOutcome {
        response: IngestResponse {
            segments,
            skipped: outcome.skipped,
            duplicates,
            keys: keyed_notes,
        },
    })
}

const EDIT_PATH_KEYS: [&str; 3] = ["filePath", "path", "file"];

fn file_edits(
    request: &IngestRequest,
    policy: &memento_core::segment::SegmentPolicy,
) -> Vec<FileEdit> {
    request
        .items
        .iter()
        .filter_map(|item| {
            let tool = item.tool.as_ref().filter(|tool| tool.ok)?;
            if !policy.edit_tools.contains(&tool.name.to_lowercase()) {
                return None;
            }
            let path = EDIT_PATH_KEYS
                .iter()
                .find_map(|key| tool.input.get(key).and_then(serde_json::Value::as_str))?;
            let replaced_text = tool.input.get("oldString")?.as_str()?;
            Some(FileEdit {
                path: path.to_owned(),
                replaced_text: replaced_text.to_owned(),
                ts: item.ts,
            })
        })
        .collect()
}

const REPLY_QUESTION_CHARS: usize = 300;

async fn reply_questions(
    store: &Store,
    policy: &memento_core::segment::SegmentPolicy,
    request: &IngestRequest,
    segments: &[Segment],
) -> Result<HashMap<uuid::Uuid, String>, ServiceError> {
    let asked_questions: Vec<Option<String>> = request
        .items
        .iter()
        .map(|item| asked_question(item, policy))
        .collect();
    let first_reply = request
        .items
        .iter()
        .zip(&asked_questions)
        .take_while(|(_, asked)| asked.is_none())
        .map(|(item, _)| item)
        .find(|item| item.role != Role::User);
    let mut question = match first_reply {
        Some(reply) => store
            .latest_user_question(&request.harness, &request.session, reply.ts)
            .await
            .map_err(ServiceError::Store)?
            .map(|text| truncate_question(&text)),
        None => None,
    };
    let mut questions_by_source = HashMap::new();
    for (item, asked) in request.items.iter().zip(&asked_questions) {
        if let Some(asked) = asked {
            question = Some(asked.clone());
        } else if item.role != Role::User
            && let Some(question) = &question
        {
            questions_by_source.insert(item.source_id.as_str(), question.clone());
        }
    }
    Ok(segments
        .iter()
        .filter(|segment| !is_tool_record(segment.kind))
        .filter_map(|segment| {
            questions_by_source
                .get(base_source_id(&segment.source_id))
                .map(|question| (segment.id, question.clone()))
        })
        .collect())
}

fn asked_question(
    item: &memento_core::protocol::IngestItem,
    policy: &memento_core::segment::SegmentPolicy,
) -> Option<String> {
    if item.role != Role::User || item.injected {
        return None;
    }
    let sanitized_text = memento_core::segment::strip_scaffolding(&item.text, policy);
    (!sanitized_text.trim().is_empty()).then(|| truncate_question(&sanitized_text))
}

fn truncate_question(text: &str) -> String {
    text.chars().take(REPLY_QUESTION_CHARS).collect()
}

pub(crate) async fn ingest_with_state(
    state: &crate::routes::RouterState,
    request: IngestRequest,
    lineage: Vec<memento_core::lineage::Ancestor>,
) -> Result<IngestOutcome, ServiceError> {
    ingest(
        state.store(),
        &state.app_state().policy,
        state.config(),
        request,
        lineage,
    )
    .await
}

pub(crate) fn normalize_ingest_keys(request: &mut IngestRequest) -> Result<(), ServiceError> {
    for item in &mut request.items {
        if let Some(raw) = item.key.take() {
            item.key =
                Some(memento_core::key::normalize_key(&raw).map_err(|_| ServiceError::InvalidKey)?);
        }
    }
    Ok(())
}

async fn delete_stale_ingest_chunks(
    store: &Store,
    request: &IngestRequest,
    segments: &[Segment],
) -> Result<(), ServiceError> {
    let mut source_counts = BTreeMap::new();
    for segment in segments {
        source_counts.insert(&segment.source_id, segment.chunk_index + 1);
    }
    for (source_id, count) in source_counts {
        store
            .delete_stale_chunks(&request.harness, &request.session, source_id, count)
            .await
            .map_err(ServiceError::Store)?;
    }
    Ok(())
}

async fn mark_recalled_question(
    store: &Store,
    request: &IngestRequest,
) -> Result<(), ServiceError> {
    let Some(item) = request
        .items
        .iter()
        .find(|item| item.role == Role::Assistant && item.recalled)
    else {
        return Ok(());
    };
    let stored = store
        .scroll_segments(&ScopeFilter {
            harness: Some(request.harness.clone()),
            project: Some(request.project.clone()),
            session: Some(request.session.clone()),
            kinds: Some(vec![Kind::UserRequest]),
            ..Default::default()
        })
        .await
        .map_err(ServiceError::Store)?;
    let ids = recalled_question_ids(&stored, item.ts);
    store.mark_recalled(&ids).await.map_err(ServiceError::Store)
}

async fn keyed_note_infos(
    store: &Store,
    request: &IngestRequest,
    segments: &[Segment],
    possible_previous_threshold: f32,
) -> Result<Vec<KeyedNote>, ServiceError> {
    let mut written_keys = segments
        .iter()
        .filter_map(|segment| segment.key.as_deref())
        .collect::<Vec<_>>();
    written_keys.sort_unstable();
    written_keys.dedup();
    if written_keys.is_empty() {
        return Ok(Vec::new());
    }
    let project_keyed = store
        .keyed_segments(&request.project, None)
        .await
        .map_err(ServiceError::Store)?;
    let mut all_keys = project_keyed
        .iter()
        .filter_map(|segment| segment.key.clone())
        .collect::<Vec<_>>();
    all_keys.sort();
    all_keys.dedup();
    let written_sources = segments
        .iter()
        .map(|segment| {
            (
                segment.harness.as_str(),
                segment.session.as_str(),
                segment.source_id.as_str(),
            )
        })
        .collect::<HashSet<_>>();
    let mut infos = Vec::new();
    for key in written_keys {
        let earlier = project_keyed
            .iter()
            .filter(|segment| segment.key.as_deref() == Some(key))
            .filter(|segment| {
                !written_sources.contains(&(
                    segment.harness.as_str(),
                    segment.session.as_str(),
                    segment.source_id.as_str(),
                ))
            })
            .collect::<Vec<_>>();
        let replaced = earlier
            .iter()
            .map(|segment| (&segment.harness, &segment.session, &segment.source_id))
            .collect::<HashSet<_>>()
            .len();
        let replaced_preview = latest_note_text(&earlier).map(|text| preview(&text, 80));
        let possible_previous = if earlier.is_empty() {
            possible_previous_note(
                store,
                key,
                segments,
                &project_keyed,
                &written_sources,
                possible_previous_threshold,
            )
            .await?
        } else {
            None
        };
        infos.push(KeyedNote {
            key: key.to_owned(),
            replaced,
            replaced_preview,
            similar: similar_keys(key, &all_keys),
            possible_previous,
        });
    }
    Ok(infos)
}

async fn possible_previous_note(
    store: &Store,
    key: &str,
    written: &[Segment],
    project_keyed: &[Segment],
    written_sources: &HashSet<(&str, &str, &str)>,
    threshold: f32,
) -> Result<Option<PossiblePrevious>, ServiceError> {
    let Some(new_text) = written
        .iter()
        .filter(|segment| segment.key.as_deref() == Some(key))
        .min_by_key(|segment| segment.chunk_index)
        .map(|segment| segment.text.clone())
    else {
        return Ok(None);
    };
    let mut by_key: BTreeMap<&str, Vec<&Segment>> = BTreeMap::new();
    for segment in project_keyed {
        let Some(existing_key) = segment.key.as_deref() else {
            continue;
        };
        let is_written = written_sources.contains(&(
            segment.harness.as_str(),
            segment.session.as_str(),
            segment.source_id.as_str(),
        ));
        if existing_key != key && !is_written {
            by_key.entry(existing_key).or_default().push(segment);
        }
    }
    let candidates = by_key
        .into_iter()
        .filter_map(|(existing_key, group)| {
            latest_note_text(&group).map(|text| (existing_key, text))
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok(None);
    }
    let mut texts = vec![new_text];
    texts.extend(candidates.iter().map(|(_, text)| text.clone()));
    let vectors = store
        .embed_documents(texts)
        .await
        .map_err(ServiceError::Store)?;
    let Some((new_vector, candidate_vectors)) = vectors.split_first() else {
        return Ok(None);
    };
    let mut best: Option<(f32, &str, &str)> = None;
    for ((candidate_key, text), vector) in candidates.iter().zip(candidate_vectors) {
        let score = cosine_similarity(new_vector, vector);
        if score < threshold {
            continue;
        }
        if best.is_none_or(|(best_score, _, _)| score > best_score) {
            best = Some((score, candidate_key, text));
        }
    }
    Ok(best.map(|(_, candidate_key, text)| PossiblePrevious {
        key: candidate_key.to_owned(),
        preview: preview(text, 80),
    }))
}

fn latest_note_text(segments: &[&Segment]) -> Option<String> {
    let latest = latest_per_key(segments.iter().copied())
        .into_values()
        .next()?;
    segments
        .iter()
        .filter(|segment| latest.is_same_note(segment))
        .min_by_key(|segment| segment.chunk_index)
        .map(|segment| segment.text.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_note_text_returns_first_chunk_of_current_version() {
        let base = Segment {
            id: uuid::Uuid::from_u128(1),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::Decision,
            text: "old".into(),
            source_id: "old".into(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse().unwrap(),
            tool: None,
            recalled: false,
            key: Some("release.name".into()),
            path: None,
            paths: Vec::new(),
        };
        let mut latest = base.clone();
        latest.id = uuid::Uuid::from_u128(2);
        latest.source_id = "new".into();
        latest.text = "first chunk".into();
        latest.ts = "2026-01-02T00:00:00Z".parse().unwrap();
        let mut later_chunk = latest.clone();
        later_chunk.id = uuid::Uuid::from_u128(3);
        later_chunk.chunk_index = 1;
        later_chunk.text = "second chunk".into();
        assert_eq!(
            latest_note_text(&[&base, &later_chunk, &latest]).as_deref(),
            Some("first chunk")
        );
    }
}
