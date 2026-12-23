use std::collections::HashSet;

use crate::segment::Segment;

use super::score::{contains_identifier, is_identifier};

pub const PLAIN_SIMILARITY_WEIGHT: f32 = 0.19;
pub const DENSE_RANK_WEIGHT: f32 = 17.7;
pub const LEXICAL_STRENGTH_WEIGHT: f32 = 0.85;
pub const LEXICAL_RANK_WEIGHT: f32 = 23.7;
pub const TERM_COVERAGE_WEIGHT: f32 = 3.94;
pub const IDENTIFIER_WEIGHT: f32 = 0.95;
pub const LENGTH_WEIGHT: f32 = -0.31;
pub const LATER_CHUNK_WEIGHT: f32 = -0.7;
const RANK_OFFSET: usize = 10;
const MIN_SIMILARITY_SPREAD: f32 = 1e-4;

pub const LEXICAL_STOPWORDS: &[&str] = &[
    "a", "an", "the", "is", "are", "was", "were", "be", "been", "being", "am", "do", "does", "did",
    "done", "have", "has", "had", "having", "will", "would", "shall", "should", "can", "could",
    "may", "might", "must", "of", "in", "on", "at", "to", "for", "from", "by", "with", "about",
    "into", "over", "after", "before", "between", "through", "during", "without", "within", "than",
    "then", "that", "this", "these", "those", "there", "here", "it", "its", "they", "them",
    "their", "we", "our", "you", "your", "i", "me", "my", "he", "she", "his", "her", "what",
    "which", "who", "whom", "whose", "when", "where", "why", "how", "whether", "if", "or", "and",
    "but", "not", "no", "nor", "so", "as", "also", "any", "all", "each", "every", "some", "such",
    "only", "just", "very", "more", "most", "other", "same", "both", "few", "many", "much", "own",
];

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CandidateSignals {
    pub plain_similarity: f32,
    pub dense_rank: Option<usize>,
    pub lexical_strength: Option<f32>,
    pub lexical_rank: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuerySignals {
    dense_mean: f32,
    dense_spread: f32,
    strongest_lexical: f32,
    term_weights: Vec<(String, f32)>,
    identifiers: Vec<String>,
}

impl QuerySignals {
    pub fn new(
        query: &str,
        dense_similarities: &[f32],
        lexical_strengths: &[f32],
        term_weights: Vec<(String, f32)>,
    ) -> Self {
        let (dense_mean, dense_spread) = mean_and_spread(dense_similarities);
        Self {
            dense_mean,
            dense_spread,
            strongest_lexical: lexical_strengths.iter().copied().fold(0.0, f32::max),
            term_weights,
            identifiers: query_identifiers(query).map(ToOwned::to_owned).collect(),
        }
    }

    pub fn relevance(
        &self,
        segment: &Segment,
        opening: Option<&str>,
        signals: &CandidateSignals,
    ) -> f32 {
        let searchable_text = searchable_text(segment, opening);
        let similarity = (signals.plain_similarity - self.dense_mean) / self.dense_spread;
        let lexical_share = match signals.lexical_strength {
            Some(strength) if self.strongest_lexical > 0.0 => strength / self.strongest_lexical,
            _ => 0.0,
        };
        let length = (searchable_text.chars().count() as f32 + 1.0).ln();
        let later_chunk = if segment.chunk_index > 0 { 1.0 } else { 0.0 };
        PLAIN_SIMILARITY_WEIGHT * similarity
            + DENSE_RANK_WEIGHT * rank_share(signals.dense_rank)
            + LEXICAL_STRENGTH_WEIGHT * lexical_share
            + LEXICAL_RANK_WEIGHT * rank_share(signals.lexical_rank)
            + TERM_COVERAGE_WEIGHT * self.term_coverage(&searchable_text)
            + IDENTIFIER_WEIGHT * self.identifier_share(segment, &searchable_text)
            + LENGTH_WEIGHT * length
            + LATER_CHUNK_WEIGHT * later_chunk
    }

    pub fn coverage(&self, segment: &Segment, opening: Option<&str>) -> f32 {
        self.term_coverage(&searchable_text(segment, opening))
    }

    fn term_coverage(&self, text: &str) -> f32 {
        let total: f32 = self.term_weights.iter().map(|(_, weight)| weight).sum();
        if total <= 0.0 {
            return 0.0;
        }
        let lowered = text.to_lowercase();
        let words = alphanumeric_runs(&lowered).collect::<HashSet<_>>();
        let found: f32 = self
            .term_weights
            .iter()
            .filter(|(term, _)| words.contains(term.as_str()))
            .map(|(_, weight)| weight)
            .sum();
        found / total
    }

    fn identifier_share(&self, segment: &Segment, searchable_text: &str) -> f32 {
        if self.identifiers.is_empty() {
            return 0.0;
        }
        let matched = self
            .identifiers
            .iter()
            .filter(|identifier| segment_mentions(segment, searchable_text, identifier))
            .count();
        matched as f32 / self.identifiers.len() as f32
    }
}

fn searchable_text(segment: &Segment, opening: Option<&str>) -> String {
    opening.map_or_else(
        || segment.text.clone(),
        |opening| format!("{}\n{opening}", segment.text),
    )
}

pub fn query_terms(query: &str) -> Vec<String> {
    let lowered = query.to_lowercase();
    let mut seen = HashSet::new();
    alphanumeric_runs(&lowered)
        .filter(|term| !LEXICAL_STOPWORDS.contains(term) && seen.insert(*term))
        .map(ToOwned::to_owned)
        .collect()
}

pub fn term_weight(total_segments: usize, matching_segments: usize) -> f32 {
    let missing = total_segments.saturating_sub(matching_segments) as f32;
    (1.0 + (missing + 0.5) / (matching_segments as f32 + 0.5)).ln()
}

fn alphanumeric_runs(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|run| !run.is_empty())
}

fn query_identifiers(query: &str) -> impl Iterator<Item = &str> {
    query
        .split_whitespace()
        .map(|token| token.trim_matches(|character: char| !character.is_alphanumeric()))
        .filter(|token| is_identifier(token))
}

fn segment_mentions(segment: &Segment, text: &str, identifier: &str) -> bool {
    contains_identifier(text, identifier)
        || segment
            .path
            .as_deref()
            .is_some_and(|path| contains_identifier(path, identifier))
}

fn rank_share(rank: Option<usize>) -> f32 {
    rank.map_or(0.0, |rank| 1.0 / (rank + RANK_OFFSET) as f32)
}

fn mean_and_spread(similarities: &[f32]) -> (f32, f32) {
    let count = similarities.len() as f32;
    if similarities.is_empty() {
        return (0.0, 1.0);
    }
    let mean = similarities.iter().sum::<f32>() / count;
    if similarities.len() == 1 {
        return (mean, 1.0);
    }
    let variance = similarities
        .iter()
        .map(|similarity| (similarity - mean).powi(2))
        .sum::<f32>()
        / (count - 1.0);
    (mean, variance.sqrt().max(MIN_SIMILARITY_SPREAD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Kind;

    const TOLERANCE: f32 = 1e-4;

    fn segment(text: &str) -> Segment {
        Segment {
            id: uuid::Uuid::nil(),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind: Kind::AssistantNote,
            text: text.into(),
            source_id: "source".into(),
            chunk_index: 0,
            ts: chrono::DateTime::UNIX_EPOCH,
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: Vec::new(),
        }
    }

    fn length_part(text: &str) -> f32 {
        LENGTH_WEIGHT * (text.chars().count() as f32 + 1.0).ln()
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < TOLERANCE,
            "{actual} != {expected}"
        );
    }

    #[test]
    fn missing_signals_leave_only_the_length_part() {
        let query = QuerySignals::new("plain words", &[], &[], Vec::new());
        assert_close(
            query.relevance(&segment("some text"), None, &CandidateSignals::default()),
            length_part("some text"),
        );
    }

    #[test]
    fn ranks_and_lexical_strength_add_their_weighted_parts() {
        let query = QuerySignals::new("plain words", &[], &[4.0, 8.0], Vec::new());
        let signals = CandidateSignals {
            plain_similarity: 0.0,
            dense_rank: Some(0),
            lexical_strength: Some(4.0),
            lexical_rank: Some(10),
        };
        assert_close(
            query.relevance(&segment("text"), None, &signals),
            length_part("text")
                + DENSE_RANK_WEIGHT / 10.0
                + LEXICAL_STRENGTH_WEIGHT / 2.0
                + LEXICAL_RANK_WEIGHT / 20.0,
        );
    }

    #[test]
    fn similarity_is_measured_in_spreads_above_the_dense_mean() {
        let query = QuerySignals::new("plain words", &[0.8, 0.6, 0.4], &[], Vec::new());
        let signals = CandidateSignals {
            plain_similarity: 1.0,
            ..CandidateSignals::default()
        };
        assert_close(
            query.relevance(&segment("text"), None, &signals),
            length_part("text") + PLAIN_SIMILARITY_WEIGHT * 2.0,
        );
    }

    #[test]
    fn degenerate_similarity_lists_stay_finite() {
        assert_eq!(mean_and_spread(&[]), (0.0, 1.0));
        assert_eq!(mean_and_spread(&[0.5]), (0.5, 1.0));
        assert_eq!(mean_and_spread(&[0.5, 0.5]), (0.5, MIN_SIMILARITY_SPREAD));
        let query = QuerySignals::new("words", &[0.5, 0.5], &[-1.0], Vec::new());
        let signals = CandidateSignals {
            plain_similarity: 0.5,
            lexical_strength: Some(-1.0),
            ..CandidateSignals::default()
        };
        assert_close(
            query.relevance(&segment("text"), None, &signals),
            length_part("text"),
        );
    }

    #[test]
    fn coverage_counts_whole_words_by_weight() {
        let weights = vec![("rare".to_owned(), 3.0), ("common".to_owned(), 1.0)];
        let query = QuerySignals::new("rare common", &[], &[], weights);
        let score = |text: &str| {
            query.relevance(&segment(text), None, &CandidateSignals::default()) - length_part(text)
        };
        assert_close(score("a RARE_value"), TERM_COVERAGE_WEIGHT * 0.75);
        assert_close(score("common rare"), TERM_COVERAGE_WEIGHT);
        assert_close(score("rarely uncommon"), 0.0);
    }

    #[test]
    fn opening_contributes_to_searchable_term_coverage() {
        let query = QuerySignals::new(
            "openingword",
            &[],
            &[],
            vec![("openingword".to_owned(), 1.0)],
        );
        let segment = segment("unrelated body");
        let without_opening = query.relevance(&segment, None, &CandidateSignals::default());
        let with_opening =
            query.relevance(&segment, Some("openingword"), &CandidateSignals::default());
        assert!(with_opening > without_opening);
    }

    #[test]
    fn identifiers_count_in_text_or_path_in_proportion() {
        let query = QuerySignals::new("alpha_repo and store.rs", &[], &[], Vec::new());
        let score = |segment: &Segment| {
            query.relevance(segment, None, &CandidateSignals::default())
                - length_part(&segment.text)
        };
        assert_close(score(&segment("alpha_repo notes")), IDENTIFIER_WEIGHT / 2.0);
        let mut edited = segment("alpha_repo edited");
        edited.path = Some("src/store.rs".into());
        assert_close(score(&edited), IDENTIFIER_WEIGHT);
        assert_close(score(&segment("alpha_repository")), 0.0);
    }

    #[test]
    fn later_chunks_pay_a_fixed_cost() {
        let query = QuerySignals::new("words", &[], &[], Vec::new());
        let mut later = segment("text");
        later.chunk_index = 3;
        assert_close(
            query.relevance(&later, None, &CandidateSignals::default()),
            length_part("text") + LATER_CHUNK_WEIGHT,
        );
    }

    #[test]
    fn query_terms_split_identifiers_and_drop_stopwords_and_repeats() {
        assert_eq!(
            query_terms("Why did INGEST_TIMEOUT_MS change the ingest timeout?"),
            ["ingest", "timeout", "ms", "change"]
        );
        assert!(query_terms("what is it").is_empty());
    }

    #[test]
    fn rarer_terms_weigh_more_and_counts_never_underflow() {
        assert!(term_weight(100, 1) > term_weight(100, 50));
        assert!(term_weight(1, 5) > 0.0);
    }
}
