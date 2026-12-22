use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::absence::is_absence_statement;
use crate::policy::{DigestPolicy, MemoryPolicy};
use crate::protocol::Kind;
use crate::segment::{Segment, SegmentPolicy, strip_command_header, strip_scaffolding};

mod sections;
mod select;
pub use select::{
    render_digest, render_digest_with_digest_policy, render_digest_with_memory_policy,
    render_digest_with_policy, render_digest_with_profile,
    render_digest_with_profile_and_digest_policy, render_digest_with_profile_and_policy,
};

#[cfg(test)]
use sections::command_item_with_default as command_item;

#[derive(Debug, Clone)]
pub struct DigestInput {
    pub harness: String,
    pub project: String,
    pub lineage: Vec<String>,
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DigestProfile {
    #[default]
    Default,
    Subagent,
}

pub fn merge_chunks(chunks: &[&str], max_overlap_chars: usize) -> String {
    let mut merged = String::new();
    for chunk in chunks {
        let suffix: Vec<char> = merged.chars().rev().take(max_overlap_chars).collect();
        let prefix: Vec<char> = chunk.chars().take(max_overlap_chars).collect();
        let overlap = (1..=suffix.len().min(prefix.len()))
            .rev()
            .find(|&length| suffix[..length].iter().rev().eq(prefix[..length].iter()))
            .unwrap_or(0);
        merged.extend(chunk.chars().skip(overlap));
    }
    merged
}

pub fn merge_chunks_with_memory_policy(chunks: &[&str], policy: &MemoryPolicy) -> String {
    merge_chunks(chunks, policy.digest.chunk_merge_overlap_chars)
}

pub(super) struct Entry {
    pub(super) ts: DateTime<Utc>,
    pub(super) source_id: String,
    pub(super) chunk_index: u32,
    pub(super) harness: String,
    pub(super) session: String,
    pub(super) kind: Kind,
    pub(super) text: String,
    pub(super) id: Uuid,
    pub(super) key: Option<String>,
}

fn kind_order(kind: Kind) -> u8 {
    match kind {
        Kind::UserRequest => 0,
        Kind::AssistantNote | Kind::Reasoning => 1,
        Kind::Decision => 2,
        Kind::Constraint => 3,
        Kind::Task => 4,
        Kind::FileChange => 5,
        Kind::Command => 6,
        Kind::FileRef => 7,
    }
}

pub(super) fn entries(segments: &[Segment], policy: &DigestPolicy) -> Vec<Entry> {
    let mut groups: BTreeMap<(&str, &str, &str), Vec<&Segment>> = BTreeMap::new();
    for segment in segments {
        if segment.kind == Kind::Reasoning {
            continue;
        }
        if segment.tool.as_deref().is_some_and(|name| {
            !matches!(segment.kind, Kind::Command | Kind::FileRef)
                && (segment.kind != Kind::Task || !name.eq_ignore_ascii_case("todowrite"))
        }) {
            continue;
        }
        groups
            .entry((&segment.harness, &segment.session, &segment.source_id))
            .or_default()
            .push(segment);
    }
    let mut result = Vec::new();
    let segment_policy = SegmentPolicy::default();
    for ((harness, session, source_id), mut chunks) in groups {
        chunks.sort_by(|left, right| {
            left.chunk_index
                .cmp(&right.chunk_index)
                .then_with(|| left.ts.cmp(&right.ts))
                .then_with(|| left.id.cmp(&right.id))
                .then_with(|| kind_order(left.kind).cmp(&kind_order(right.kind)))
                .then_with(|| left.text.cmp(&right.text))
        });
        let first = chunks[0];
        let text = strip_scaffolding(
            &merge_chunks(
                &chunks
                    .iter()
                    .map(|chunk| strip_command_header(chunk.kind, chunk.chunk_index, &chunk.text))
                    .collect::<Vec<_>>(),
                policy.chunk_merge_overlap_chars,
            ),
            &segment_policy,
        );
        let text = text.trim_start_matches('\n').to_string();
        if text.trim().is_empty() {
            continue;
        }
        if matches!(
            first.kind,
            Kind::AssistantNote | Kind::Decision | Kind::Constraint
        ) && is_absence_statement(&text)
        {
            continue;
        }
        result.push(Entry {
            ts: first.ts,
            source_id: source_id.to_owned(),
            chunk_index: first.chunk_index,
            harness: harness.to_owned(),
            session: session.to_owned(),
            kind: first.kind,
            text,
            id: first.id,
            key: first.key.clone(),
        });
    }
    result.sort_by(|left, right| {
        left.ts
            .cmp(&right.ts)
            .then_with(|| left.source_id.cmp(&right.source_id))
            .then_with(|| left.chunk_index.cmp(&right.chunk_index))
            .then_with(|| left.session.cmp(&right.session))
            .then_with(|| left.harness.cmp(&right.harness))
    });
    result
}

#[cfg(test)]
mod tests;
