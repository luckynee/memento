use std::collections::HashSet;

const STOPWORDS: &[&str] = &[
    "a",
    "an",
    "and",
    "are",
    "as",
    "at",
    "be",
    "been",
    "but",
    "by",
    "can",
    "did",
    "do",
    "does",
    "for",
    "from",
    "had",
    "has",
    "have",
    "in",
    "into",
    "is",
    "it",
    "its",
    "of",
    "on",
    "or",
    "our",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "this",
    "to",
    "was",
    "we",
    "were",
    "what",
    "when",
    "which",
    "with",
    "you",
    "your",
    "recalled",
    "earlier",
    "sessions",
    "session",
    "memory",
    "memories",
    "stored",
    "decided",
    "decision",
    "agreed",
    "remains",
    "separately",
    "keep",
    "using",
    "remember",
    "noted",
    "previously",
];

const MIN_TOKEN_LENGTH: usize = 2;
const SHORT_ITEM_TOKENS: usize = 8;
const ECHO_OVERLAP_THRESHOLD: f64 = 0.75;

pub fn echo_token_set(text: &str) -> HashSet<String> {
    let lowered = text.to_ascii_lowercase();
    lowered
        .split(|character: char| {
            !(character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_')
        })
        .filter(|token| token.len() >= MIN_TOKEN_LENGTH && !STOPWORDS.contains(token))
        .map(str::to_owned)
        .collect()
}

pub fn is_recall_echo(item: &str, recalled: &str) -> bool {
    let item_tokens = echo_token_set(item);
    if item_tokens.len() < SHORT_ITEM_TOKENS {
        return true;
    }
    is_recall_echo_from_tokens(&item_tokens, &echo_token_set(recalled))
}

pub(crate) fn is_recall_echo_from_tokens(
    item: &HashSet<String>,
    recalled: &HashSet<String>,
) -> bool {
    item.len() < SHORT_ITEM_TOKENS
        || item.intersection(recalled).count() as f64 / item.len() as f64 >= ECHO_OVERLAP_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Case {
        name: String,
        item: String,
        recalled: String,
        echo: bool,
    }

    #[test]
    fn shared_fixture_cases_match_expected_flags() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../tests/fixtures/recall-echo-cases.json")).unwrap();
        assert!(cases.len() >= 6);
        for case in cases {
            assert_eq!(
                is_recall_echo(&case.item, &case.recalled),
                case.echo,
                "{}",
                case.name
            );
        }
    }

    #[test]
    fn tokenizer_lowercases_ascii_and_splits_on_non_ascii() {
        let tokens = echo_token_set("Alpha_1 beta-gamma caf\u{e9}x the a z");
        let mut sorted: Vec<_> = tokens.into_iter().collect();
        sorted.sort();
        assert_eq!(sorted, ["alpha_1", "beta", "caf", "gamma"]);
    }
}
