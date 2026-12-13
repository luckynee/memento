use std::collections::HashSet;

use crate::protocol::Kind;

pub const RESTATEMENT_FUNCTION_WORDS: &[&str] = &[
    "a", "an", "the", "is", "are", "be", "been", "being", "will", "and", "also", "then",
];

const EDGE_PUNCTUATION: &[char] = &[
    '.', ',', ';', ':', '!', '?', '"', '\'', '(', ')', '[', ']', '{', '}', '*', '`',
];

const THOUSANDS_GROUP_DIGITS: usize = 3;

pub fn surface_tokens(text: &str) -> Vec<String> {
    let normalized = remove_thousands_separators(&text.to_lowercase()).replace('%', " percent ");
    let mut tokens = Vec::new();
    for raw in normalized.split_whitespace() {
        let token = raw.trim_matches(EDGE_PUNCTUATION);
        if token.is_empty() {
            continue;
        }
        match split_number_with_unit(token) {
            Some((number, unit)) => {
                tokens.push(number.to_owned());
                tokens.push(unit.to_owned());
            }
            None => tokens.push(token.to_owned()),
        }
    }
    tokens
}

pub fn content_tokens(text: &str) -> Vec<String> {
    surface_tokens(text)
        .into_iter()
        .filter(|token| !RESTATEMENT_FUNCTION_WORDS.contains(&token.as_str()))
        .collect()
}

pub fn is_restatement(kind: Kind, left: &str, right: &str) -> bool {
    restatement_tokens(kind, left) == restatement_tokens(kind, right)
}

pub fn restatement_tokens(kind: Kind, text: &str) -> Vec<String> {
    match kind {
        Kind::Decision | Kind::Constraint => surface_tokens(text),
        _ => content_tokens(text),
    }
}

pub const SHINGLE_WORDS: usize = 3;

pub fn shingle_words(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

pub fn shingle_jaccard(left: &str, right: &str) -> f32 {
    let shingles = |text: &str| -> HashSet<Vec<String>> {
        shingle_words(text)
            .windows(SHINGLE_WORDS)
            .map(<[String]>::to_vec)
            .collect()
    };
    let left = shingles(left);
    let right = shingles(right);
    let union = left.union(&right).count();
    if union == 0 {
        return 0.0;
    }
    left.intersection(&right).count() as f32 / union as f32
}

fn remove_thousands_separators(text: &str) -> String {
    let characters = text.chars().collect::<Vec<_>>();
    characters
        .iter()
        .enumerate()
        .filter(|(index, character)| {
            **character != ',' || !is_thousands_separator(&characters, *index)
        })
        .map(|(_, character)| *character)
        .collect()
}

fn is_thousands_separator(characters: &[char], comma_index: usize) -> bool {
    let Some(previous_index) = comma_index.checked_sub(1) else {
        return false;
    };
    let group_end = comma_index + 1 + THOUSANDS_GROUP_DIGITS;
    let preceded_by_digit = characters[previous_index].is_ascii_digit();
    let group_is_digits = characters
        .get(comma_index + 1..group_end)
        .is_some_and(|group| group.iter().all(char::is_ascii_digit));
    let group_is_closed = characters
        .get(group_end)
        .is_none_or(|next| !next.is_ascii_digit());
    preceded_by_digit && group_is_digits && group_is_closed
}

fn split_number_with_unit(token: &str) -> Option<(&str, &str)> {
    let bytes = token.as_bytes();
    let mut position = usize::from(bytes.first() == Some(&b'-'));
    let integer_start = position;
    position += count_ascii_digits(&bytes[position..]);
    if position == integer_start {
        return None;
    }
    if bytes.get(position) == Some(&b'.') {
        let fraction_digits = count_ascii_digits(&bytes[position + 1..]);
        if fraction_digits > 0 {
            position += 1 + fraction_digits;
        }
    }
    let unit = &bytes[position..];
    let unit_is_letters = !unit.is_empty() && unit.iter().all(u8::is_ascii_lowercase);
    unit_is_letters.then(|| token.split_at(position))
}

fn count_ascii_digits(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn surface_tokens_normalize_separators_percent_and_units() {
        assert_eq!(
            surface_tokens("Limit: 1,000,000 rows, 50% of \"5MB\" (-2.5x) v2!"),
            tokens(&[
                "limit", "1000000", "rows", "50", "percent", "of", "5", "mb", "-2.5", "x", "v2"
            ])
        );
        assert_eq!(
            surface_tokens("1,0000 and 12,34"),
            tokens(&["1,0000", "and", "12,34"])
        );
        assert_eq!(surface_tokens("1.x 1.2.3mb"), tokens(&["1.x", "1.2.3mb"]));
        assert_eq!(surface_tokens(" ** ... "), Vec::<String>::new());
    }

    #[test]
    fn content_tokens_drop_only_function_words() {
        assert_eq!(
            content_tokens("The cache will also be cleared and then rebuilt"),
            tokens(&["cache", "cleared", "rebuilt"])
        );
    }

    #[test]
    fn material_changes_are_not_restatements() {
        let pairs = [
            ("Batch size is 64 items.", "Batch size is 128 items."),
            ("Coverage must reach 80%.", "Coverage must reach 90%."),
            (
                "Release ships on 2026-03-01.",
                "Release ships on 2026-03-02.",
            ),
            ("Pin serde to 1.0.210.", "Pin serde to 1.0.211."),
            ("Set verbose to true.", "Set verbose to false."),
            ("Telemetry is enabled.", "Telemetry is disabled."),
            ("Workers must retry.", "Workers must not retry."),
            ("Don't cache responses.", "Do cache responses."),
            ("Edit src/main.rs first.", "Edit src/lib.rs first."),
            ("Call parse_config next.", "Call parse_settings next."),
            ("Deploy to staging.", "Deploy to production."),
            ("Reject when x > 5.", "Reject when x < 5."),
            ("Port the module to C++.", "Port the module to C."),
            ("Offset is -5.", "Offset is 5."),
        ];
        for kind in [Kind::AssistantNote, Kind::Decision] {
            for (left, right) in pairs {
                assert!(
                    !is_restatement(kind, left, right),
                    "{kind:?}: {left} | {right}"
                );
            }
        }
    }

    #[test]
    fn surface_variants_are_restatements() {
        let pairs = [
            ("Use SQLite for storage.", "use sqlite   for storage"),
            (
                "Keep the limit at 1,000 rows",
                "Keep the limit at 1000 rows.",
            ),
            ("Coverage must reach 50%", "Coverage must reach 50 percent"),
            ("Cap uploads at 5 MB", "Cap uploads at 5MB"),
        ];
        for kind in [Kind::AssistantNote, Kind::Decision, Kind::Task] {
            for (left, right) in pairs {
                assert!(
                    is_restatement(kind, left, right),
                    "{kind:?}: {left} | {right}"
                );
            }
        }
    }

    #[test]
    fn function_words_matter_only_for_decisions_and_constraints() {
        let left = "Cache is cleared before rebuild";
        let right = "The cache will also be cleared before the rebuild";
        assert!(is_restatement(Kind::AssistantNote, left, right));
        assert!(is_restatement(Kind::UserRequest, left, right));
        assert!(is_restatement(Kind::Task, left, right));
        assert!(!is_restatement(Kind::Decision, left, right));
        assert!(!is_restatement(Kind::Constraint, left, right));
    }

    #[test]
    fn duplicate_shingles_are_normalized_and_need_three_words() {
        assert_eq!(
            shingle_jaccard("One, TWO three four", "one two THREE four"),
            1.0
        );
        assert_eq!(shingle_jaccard("one two", "one two"), 0.0);
        assert_eq!(shingle_jaccard("one two three", "different two three"), 0.0);
        assert_eq!(
            shingle_jaccard("alpha beta gamma delta", "alpha beta gamma epsilon"),
            1.0 / 3.0
        );
    }

    #[test]
    fn todo_lists_with_one_changed_status_are_not_restatements() {
        let before =
            "- [completed] Audit ingest\n- [in_progress] Write suite\n- [pending] Benchmark";
        let after = "- [completed] Audit ingest\n- [completed] Write suite\n- [pending] Benchmark";
        assert!(!is_restatement(Kind::Task, before, after));
        assert!(is_restatement(Kind::Task, before, before));
    }
}
