use std::collections::HashMap;

use uuid::Uuid;

use super::*;
use crate::protocol::{HitExplanation, Kind};
use crate::segment::Segment;

const TOLERANCE: f32 = 0.00001;
const FULL_BONUS: f32 = RerankConfig::DEFAULT_EXACT_MATCH_BONUS;
const HALF_BONUS: f32 = FULL_BONUS / 2.0;

fn candidate(index: u128, kind: Kind, text: &str, path: Option<&str>) -> Candidate {
    Candidate {
        segment: Segment {
            id: Uuid::from_u128(index),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind,
            text: text.into(),
            source_id: format!("source-{index}"),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z"
                .parse::<chrono::DateTime<chrono::Utc>>()
                .unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: path.map(Into::into),
            paths: Vec::new(),
        },
        fused_score: 1.0,
        vector: None,
    }
}

fn note(index: u128, text: &str) -> Candidate {
    candidate(index, Kind::AssistantNote, text, None)
}

fn capped(max_candidate_matches: Option<usize>) -> RerankConfig {
    RerankConfig {
        identifier_max_candidate_matches: max_candidate_matches,
        ..RerankConfig::default()
    }
}

fn explanations(
    query: &str,
    candidates: Vec<Candidate>,
    config: &RerankConfig,
) -> HashMap<String, (f32, HitExplanation)> {
    let policy = MemoryPolicy::default();
    let latest = LatestKeys::new();
    let currents = HashMap::new();
    let count = candidates.len();
    rerank_with(
        query,
        candidates,
        count,
        &RerankOptions {
            config,
            policy: &policy,
            latest: &latest,
            currents: &currents,
            explain: true,
        },
    )
    .into_iter()
    .map(|hit| (hit.text, (hit.score, hit.explain.unwrap())))
    .collect()
}

fn bonus_of(hits: &HashMap<String, (f32, HitExplanation)>, text: &str) -> f32 {
    hits[text].1.identifier_bonus
}

fn shared_and_rare_pool() -> Vec<Candidate> {
    vec![
        note(1, "alpha_repo setup with beta_fn"),
        note(2, "alpha_repo release notes"),
        note(3, "alpha_repo cleanup"),
        note(4, "unrelated budget note"),
    ]
}

#[test]
fn uncapped_identifiers_keep_the_proportional_bonus() {
    let query = "alpha_repo beta_fn";
    let default_hits = explanations(query, shared_and_rare_pool(), &RerankConfig::default());
    let wide_cap_hits = explanations(query, shared_and_rare_pool(), &capped(Some(3)));
    assert!(
        (bonus_of(&default_hits, "alpha_repo setup with beta_fn") - FULL_BONUS).abs() < TOLERANCE
    );
    assert!((bonus_of(&default_hits, "alpha_repo release notes") - HALF_BONUS).abs() < TOLERANCE);
    assert!((bonus_of(&default_hits, "unrelated budget note")).abs() < TOLERANCE);
    for (text, (score, explanation)) in &default_hits {
        let (wide_score, wide_explanation) = &wide_cap_hits[text];
        assert_eq!(score.to_bits(), wide_score.to_bits(), "{text}");
        assert_eq!(explanation, wide_explanation, "{text}");
    }
}

#[test]
fn common_identifiers_are_ignored_and_rare_ones_still_count() {
    let hits = explanations(
        "alpha_repo beta_fn",
        shared_and_rare_pool(),
        &capped(Some(2)),
    );
    assert!((bonus_of(&hits, "alpha_repo setup with beta_fn") - FULL_BONUS).abs() < TOLERANCE);
    assert!((bonus_of(&hits, "alpha_repo release notes")).abs() < TOLERANCE);
    assert!((bonus_of(&hits, "alpha_repo cleanup")).abs() < TOLERANCE);
}

#[test]
fn bonus_denominator_counts_only_remaining_identifiers() {
    let pool = vec![
        note(1, "alpha_repo gamma_fn"),
        note(2, "alpha_repo plain"),
        note(3, "alpha_repo other"),
        note(4, "beta_fn only"),
    ];
    let hits = explanations("alpha_repo beta_fn gamma_fn", pool, &capped(Some(1)));
    assert!((bonus_of(&hits, "beta_fn only") - HALF_BONUS).abs() < TOLERANCE);
    assert!((bonus_of(&hits, "alpha_repo gamma_fn") - HALF_BONUS).abs() < TOLERANCE);
    assert!((bonus_of(&hits, "alpha_repo plain")).abs() < TOLERANCE);
}

#[test]
fn dropping_every_identifier_gives_no_bonus() {
    let hits = explanations("alpha_repo", shared_and_rare_pool(), &capped(Some(1)));
    for (text, (score, explanation)) in &hits {
        assert!(explanation.identifier_bonus.abs() < TOLERANCE, "{text}");
        assert!((score - 1.15).abs() < TOLERANCE, "{text}");
    }
}

#[test]
fn capping_identifiers_keeps_commands_at_full_weight() {
    let pool = vec![
        candidate(1, Kind::Command, "cargo test -p alpha_repo", None),
        note(2, "alpha_repo notes"),
    ];
    let hits = explanations("alpha_repo", pool, &capped(Some(0)));
    let (score, explanation) = &hits["cargo test -p alpha_repo"];
    assert!((explanation.prose_command_factor - 1.0).abs() < TOLERANCE);
    assert!(explanation.identifier_bonus.abs() < TOLERANCE);
    assert!((score - 1.15).abs() < TOLERANCE);
}

#[test]
fn path_matches_count_toward_the_cap() {
    let pool = || {
        vec![
            candidate(1, Kind::FileChange, "edited", Some("src/store.rs")),
            candidate(2, Kind::FileChange, "renamed", Some("lib/store.rs")),
            note(3, "unrelated budget note"),
        ]
    };
    let dropped = explanations("store.rs", pool(), &capped(Some(1)));
    assert!(bonus_of(&dropped, "edited").abs() < TOLERANCE);
    let kept = explanations("store.rs", pool(), &capped(Some(2)));
    assert!((bonus_of(&kept, "edited") - FULL_BONUS).abs() < TOLERANCE);
    assert!((bonus_of(&kept, "renamed") - FULL_BONUS).abs() < TOLERANCE);
}
