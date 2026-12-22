use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::chunk::chunk_text;
use crate::ids::point_id;
use crate::narration::is_bare_assistant_acknowledgement;
use crate::policy::MemoryPolicy;
use crate::protocol::{IngestItem, IngestRequest, Kind, Role};

mod classify;
mod command_chunks;
mod decision_lines;
mod policy;
mod scaffold;
mod tool_render;

pub use command_chunks::strip_command_header;
pub use decision_lines::DECISION_SOURCE_MARKER;
pub use policy::SegmentPolicy;
pub use scaffold::strip_default_scaffolding;
pub use scaffold::strip_scaffolding;
pub(crate) use tool_render::command_exit_header;
use tool_render::{RenderedItem, render_item};
#[cfg(test)]
use tool_render::{reports_nonzero_exit, truncate_prefix};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub id: Uuid,
    pub harness: String,
    pub project: String,
    pub session: String,
    pub kind: Kind,
    pub text: String,
    pub source_id: String,
    pub chunk_index: u32,
    pub ts: DateTime<Utc>,
    pub tool: Option<String>,
    pub recalled: bool,
    pub key: Option<String>,
    pub path: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SegmentOutcome {
    pub segments: Vec<Segment>,
    pub skipped: usize,
}

pub fn segment_items(request: &IngestRequest, policy: &SegmentPolicy) -> SegmentOutcome {
    segment_items_with_segment_policy(request, policy)
}

pub fn segment_items_with_policy(request: &IngestRequest, policy: &MemoryPolicy) -> SegmentOutcome {
    segment_items_with_segment_policy(request, &policy.segment)
}

fn segment_items_with_segment_policy(
    request: &IngestRequest,
    policy: &SegmentPolicy,
) -> SegmentOutcome {
    let mut outcome = SegmentOutcome::default();
    for item in &request.items {
        if item.injected {
            outcome.skipped += 1;
            continue;
        }
        let Some(mut rendered) = render_item(item, policy) else {
            outcome.skipped += 1;
            continue;
        };
        if item.role == Role::Assistant
            && item.key.is_none()
            && matches!(rendered.kind, Kind::AssistantNote | Kind::Reasoning)
            && is_bare_assistant_acknowledgement(&rendered.text)
        {
            outcome.skipped += 1;
            continue;
        }
        let mut decisions = Vec::new();
        if item.role == Role::User && item.key.is_none() {
            let (remaining, extracted) = decision_lines::extract_decision_lines(&rendered.text);
            if !extracted.is_empty() {
                rendered.text = remaining;
                decisions = extracted;
            }
        }
        for (index, decision) in decisions.iter().enumerate() {
            let decision_item = RenderedItem {
                kind: Kind::Decision,
                text: format!("decision {}: {}", decision.key, decision.value),
                tool: None,
                path: None,
                paths: Vec::new(),
            };
            let source_id = format!("{}{DECISION_SOURCE_MARKER}{index}", item.source_id);
            push_chunks(
                &mut outcome,
                request,
                policy,
                item,
                &source_id,
                &decision_item,
                Some(decision.key.clone()),
            );
        }
        if rendered.text.trim().is_empty() {
            if decisions.is_empty() {
                outcome.skipped += 1;
            }
            continue;
        }
        let key = (item.role != Role::Tool)
            .then(|| item.key.clone())
            .flatten();
        if !push_chunks(
            &mut outcome,
            request,
            policy,
            item,
            &item.source_id,
            &rendered,
            key,
        ) && decisions.is_empty()
        {
            outcome.skipped += 1;
        }
    }
    outcome
}

pub fn base_source_id(source_id: &str) -> &str {
    source_id
        .rsplit_once(DECISION_SOURCE_MARKER)
        .filter(|(_, index)| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(source_id, |(base, _)| base)
}

fn push_chunks(
    outcome: &mut SegmentOutcome,
    request: &IngestRequest,
    policy: &SegmentPolicy,
    item: &IngestItem,
    source_id: &str,
    rendered: &RenderedItem,
    key: Option<String>,
) -> bool {
    let chunks = if rendered.kind == Kind::Command {
        let command = item
            .tool
            .as_ref()
            .and_then(|tool| tool.input.get("command"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        command_chunks::command_chunks(command, &rendered.text, policy)
    } else {
        chunk_text(
            &rendered.text,
            policy.chunk_max_chars,
            policy.chunk_overlap_chars,
        )
    };
    if chunks.is_empty() {
        return false;
    }
    let Some(last_chunk_index) = chunks
        .len()
        .checked_sub(1)
        .and_then(|last_index| u32::try_from(last_index).ok())
    else {
        return false;
    };
    for (chunk_index, text) in (0..=last_chunk_index).zip(chunks) {
        outcome.segments.push(Segment {
            id: point_id(&request.harness, &request.session, source_id, chunk_index),
            harness: request.harness.clone(),
            project: request.project.clone(),
            session: request.session.clone(),
            kind: rendered.kind,
            text,
            source_id: source_id.to_owned(),
            chunk_index,
            ts: item.ts,
            tool: rendered.tool.clone(),
            recalled: item.role == Role::Assistant && item.recalled,
            key: key.clone(),
            path: rendered.path.clone(),
            paths: rendered.paths.clone(),
        });
    }
    true
}

#[cfg(test)]
mod tests;
