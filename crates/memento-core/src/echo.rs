use std::collections::HashSet;

use crate::policy::EchoPolicy;

pub(crate) const STOPWORDS: &[&str] = &[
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

pub fn echo_token_set(text: &str) -> HashSet<String> {
    echo_token_set_with_policy(text, &EchoPolicy::default())
}

pub fn echo_token_set_with_policy(text: &str, policy: &EchoPolicy) -> HashSet<String> {
    let lowered = text.to_ascii_lowercase();
    lowered
        .split(|character: char| {
            !(character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_')
        })
        .filter(|token| token.len() >= policy.min_token_length && !policy.stopwords.contains(token))
        .map(str::to_owned)
        .collect()
}

pub fn is_recall_echo(item: &str, recalled: &str) -> bool {
    is_recall_echo_with_policy(item, recalled, &EchoPolicy::default())
}

pub fn is_recall_echo_with_policy(item: &str, recalled: &str, policy: &EchoPolicy) -> bool {
    let item_tokens = echo_token_set_with_policy(item, policy);
    is_recall_echo_from_tokens_with_policy(
        &item_tokens,
        &echo_token_set_with_policy(recalled, policy),
        policy,
    )
}

pub fn is_recall_echo_with_memory_policy(
    item: &str,
    recalled: &str,
    policy: &crate::policy::MemoryPolicy,
) -> bool {
    is_recall_echo_with_policy(item, recalled, &policy.echo)
}

pub(crate) fn is_recall_echo_from_tokens_with_policy(
    item: &HashSet<String>,
    recalled: &HashSet<String>,
    policy: &EchoPolicy,
) -> bool {
    item.len() < policy.short_item_tokens
        || item.intersection(recalled).count() as f64 / item.len() as f64
            >= policy.overlap_threshold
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
