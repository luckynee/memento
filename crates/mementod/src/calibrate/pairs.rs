use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use memento_core::{
    equivalence::restatement_tokens,
    key::cosine_similarity,
    lineage::{Ancestor, SessionKey, ancestors_with_cutoffs},
    protocol::Kind,
};
use uuid::Uuid;

use crate::store::prose_kind;

#[derive(Debug, Clone)]
pub struct CalibrationSegment {
    pub id: Uuid,
    pub harness: String,
    pub project: String,
    pub session: String,
    pub kind: Kind,
    pub text: String,
    pub source_id: String,
    pub chunk_index: u32,
    pub ts: DateTime<Utc>,
    pub key: Option<String>,
    pub source_role: Option<String>,
    pub provenance: Option<String>,
    pub vector: Vec<f32>,
}

impl CalibrationSegment {
    fn session_key(&self) -> SessionKey {
        SessionKey {
            harness: self.harness.clone(),
            session: self.session.clone(),
        }
    }

    fn order(&self) -> (DateTime<Utc>, Uuid) {
        (self.ts, self.id)
    }

    fn is_unkeyed_prose(&self) -> bool {
        self.key.is_none() && prose_kind(self.kind)
    }
}

pub type ParentLinks = HashMap<SessionKey, (SessionKey, Option<DateTime<Utc>>)>;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct EarlierKeyScores {
    pub notes: usize,
    pub positives: Vec<f32>,
    pub negatives: Vec<f32>,
}

pub fn earlier_key_scores(segments: &[CalibrationSegment]) -> EarlierKeyScores {
    let mut first_chunks: BTreeMap<(&str, &str, &str, &str, &str), &CalibrationSegment> =
        BTreeMap::new();
    for segment in segments {
        let Some(key) = segment.key.as_deref() else {
            continue;
        };
        let note = (
            segment.project.as_str(),
            key,
            segment.harness.as_str(),
            segment.session.as_str(),
            segment.source_id.as_str(),
        );
        let entry = first_chunks.entry(note).or_insert(segment);
        if segment.chunk_index < entry.chunk_index {
            *entry = segment;
        }
    }
    let mut by_project: BTreeMap<&str, Vec<&CalibrationSegment>> = BTreeMap::new();
    for note in first_chunks.values() {
        by_project
            .entry(note.project.as_str())
            .or_default()
            .push(note);
    }
    let mut scores = EarlierKeyScores {
        notes: first_chunks.len(),
        ..EarlierKeyScores::default()
    };
    for notes in by_project.values_mut() {
        notes.sort_by_key(|note| note.order());
        score_project_notes(notes, &mut scores);
    }
    scores
}

fn score_project_notes(notes: &[&CalibrationSegment], scores: &mut EarlierKeyScores) {
    let mut current: BTreeMap<&str, &CalibrationSegment> = BTreeMap::new();
    for note in notes {
        let Some(key) = note.key.as_deref() else {
            continue;
        };
        if let Some(previous) = current.get(key) {
            scores
                .positives
                .push(cosine_similarity(&note.vector, &previous.vector));
        }
        let wrong_hint = current
            .iter()
            .filter(|(other_key, _)| **other_key != key)
            .map(|(_, other)| cosine_similarity(&note.vector, &other.vector))
            .max_by(f32::total_cmp);
        if let Some(score) = wrong_hint {
            scores.negatives.push(score);
        }
        current.insert(key, note);
    }
}

type RestatementBucket<'a> = (&'a str, Kind, Option<&'a str>, Option<&'a str>, Vec<String>);

pub fn restatement_pair_scores(
    segments: &[CalibrationSegment],
    parents: &ParentLinks,
) -> Result<Vec<f32>> {
    let mut buckets: HashMap<RestatementBucket<'_>, Vec<&CalibrationSegment>> = HashMap::new();
    for segment in segments.iter().filter(|segment| segment.is_unkeyed_prose()) {
        let bucket = (
            segment.project.as_str(),
            segment.kind,
            segment.source_role.as_deref(),
            segment.provenance.as_deref(),
            restatement_tokens(segment.kind, &segment.text),
        );
        buckets.entry(bucket).or_default().push(segment);
    }
    let mut lineages: HashMap<SessionKey, Vec<Ancestor>> = HashMap::new();
    let mut scores = Vec::new();
    for members in buckets.values_mut().filter(|members| members.len() > 1) {
        members.sort_by_key(|member| member.order());
        for (index, later) in members.iter().enumerate().skip(1) {
            let session = later.session_key();
            if !lineages.contains_key(&session) {
                let lineage = ancestors_with_cutoffs(&session, |key| parents.get(key).cloned())
                    .with_context(|| format!("resolving lineage of session {session}"))?;
                lineages.insert(session.clone(), lineage);
            }
            let lineage = lineages.get(&session).map_or(&[][..], Vec::as_slice);
            let earlier = members[..index].iter().rev().find(|earlier| {
                earlier.source_id != later.source_id
                    && earlier.ts <= later.ts
                    && in_lineage(earlier, lineage)
            });
            if let Some(earlier) = earlier {
                scores.push(cosine_similarity(&later.vector, &earlier.vector));
            }
        }
    }
    Ok(scores)
}

fn in_lineage(segment: &CalibrationSegment, lineage: &[Ancestor]) -> bool {
    lineage.iter().any(|ancestor| {
        ancestor.key.harness == segment.harness
            && ancestor.key.session == segment.session
            && ancestor.cutoff.is_none_or(|cutoff| segment.ts <= cutoff)
    })
}

pub fn random_pair_scores(
    segments: &[CalibrationSegment],
    sample_size: usize,
    seed: u64,
) -> Result<Vec<f32>> {
    let population = segments
        .iter()
        .filter(|segment| segment.is_unkeyed_prose())
        .collect::<Vec<_>>();
    let mut groups: HashMap<(&str, Kind), Vec<usize>> = HashMap::new();
    for (index, segment) in population.iter().enumerate() {
        groups
            .entry((segment.project.as_str(), segment.kind))
            .or_default()
            .push(index);
    }
    let eligible = population
        .iter()
        .enumerate()
        .filter_map(|(index, segment)| {
            groups
                .get(&(segment.project.as_str(), segment.kind))
                .filter(|group| group.len() > 1)
                .map(|group| (index, group))
        })
        .collect::<Vec<_>>();
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    let mut random = SplitMix64(seed);
    let mut scores = Vec::with_capacity(sample_size);
    for _ in 0..sample_size {
        let (left, group) = eligible[random.below(eligible.len())?];
        let position = group
            .iter()
            .position(|member| *member == left)
            .context("sampled segment is missing from its group")?;
        let offset = 1 + random.below(group.len() - 1)?;
        let right = group[(position + offset) % group.len()];
        scores.push(cosine_similarity(
            &population[left].vector,
            &population[right].vector,
        ));
    }
    Ok(scores)
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, bound: usize) -> Result<usize> {
        let bound = u64::try_from(bound).context("sample bound exceeds u64")?;
        usize::try_from(self.next() % bound).context("sample index exceeds usize")
    }
}

#[cfg(test)]
#[path = "pairs_tests.rs"]
mod tests;
