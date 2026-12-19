use crate::policy::NarrationPolicy;

pub(crate) const PROGRESS_TRIGGERS: &[&str] = &[
    "i'll",
    "i will",
    "i am going to",
    "i'm going to",
    "let me",
    "now i",
    "next i",
    "checking",
    "running",
    "looking",
    "reading",
    "starting",
];
pub(crate) const DECISION_VETO_PREFIX: &str = "decid";
pub(crate) const VETO_WORDS: &[&str] = &["chose", "chosen", "choosing", "because"];
pub(crate) const MEASUREMENT_UNITS: &[&str] = &[
    "ms", "s", "second", "seconds", "minute", "minutes", "hour", "hours", "day", "days", "kb",
    "mb", "gb", "mib", "gib",
];
const FILLER_WORDS: &[&str] = &[
    "great",
    "sounds",
    "good",
    "welcome",
    "back",
    "noted",
    "okay",
    "ok",
    "done",
    "changed",
    "updated",
    "got",
    "it",
    "thanks",
    "sure",
    "understood",
    "makes",
    "sense",
    "perfect",
    "i'll",
    "committed",
    "thank",
    "you",
    "you're",
    "the",
    "file",
    "i",
    "are",
];

pub(crate) fn is_bare_assistant_acknowledgement(text: &str) -> bool {
    let text = text.trim();
    if text.chars().count() > 40 || text.ends_with('?') || text.chars().any(char::is_numeric) {
        return false;
    }
    let normalized = text.replace('’', "'").to_lowercase();
    let words: Vec<&str> = normalized
        .split(|character: char| {
            character.is_whitespace() || ['.', ',', '!', ';'].contains(&character)
        })
        .filter(|word| !word.is_empty())
        .collect();
    !words.is_empty() && words.len() <= 6 && words.iter().all(|word| FILLER_WORDS.contains(word))
}

pub fn is_progress_narration(text: &str) -> bool {
    is_progress_narration_with_policy(text, &NarrationPolicy::default())
}

pub fn is_progress_narration_with_policy(text: &str, policy: &NarrationPolicy) -> bool {
    let text = text.trim();
    if text.chars().count() >= policy.max_characters {
        return false;
    }

    let text = text.replace('’', "'").to_lowercase();
    let starts_with_trigger = policy.progress_triggers.iter().any(|trigger| {
        text.strip_prefix(trigger)
            .is_some_and(|rest| rest.chars().next().is_none_or(|ch| !is_word_character(ch)))
    });

    starts_with_trigger && !has_keep_veto(&text, policy)
}

pub fn is_tool_preamble(text: &str) -> bool {
    is_tool_preamble_with_policy(text, &NarrationPolicy::default())
}

pub(crate) fn is_tool_preamble_with_policy(text: &str, policy: &NarrationPolicy) -> bool {
    let text = text.trim();
    text.chars().count() < policy.max_characters
        && text.ends_with(':')
        && !text.contains(['\n', '\r'])
        && !has_keep_veto(&text.to_lowercase(), policy)
}

pub fn is_progress_narration_with_memory_policy(
    text: &str,
    policy: &crate::policy::MemoryPolicy,
) -> bool {
    is_progress_narration_with_policy(text, &policy.narration)
}

fn is_word_character(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn has_keep_veto(text: &str, policy: &NarrationPolicy) -> bool {
    if text.split(|ch: char| !is_word_character(ch)).any(|word| {
        word.starts_with(policy.decision_veto_prefix) || policy.veto_words.contains(&word)
    }) {
        return true;
    }

    let characters: Vec<char> = text.chars().collect();
    for start in 0..characters.len() {
        if !characters[start].is_numeric() || start > 0 && is_word_character(characters[start - 1])
        {
            continue;
        }
        let mut end = start;
        while end < characters.len() && characters[end].is_numeric() {
            end += 1;
        }
        if end + 1 < characters.len() && characters[end] == '.' && characters[end + 1].is_numeric()
        {
            end += 1;
            while end < characters.len() && characters[end].is_numeric() {
                end += 1;
            }
        }
        while end < characters.len() && characters[end].is_whitespace() {
            end += 1;
        }
        if characters.get(end) == Some(&'%') {
            return true;
        }
        let unit_start = end;
        while end < characters.len() && is_word_character(characters[end]) {
            end += 1;
        }
        let unit: String = characters[unit_start..end].iter().collect();
        if policy.measurement_units.contains(&unit.as_str()) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{is_bare_assistant_acknowledgement, is_progress_narration, is_tool_preamble};

    #[test]
    fn recognizes_short_notes_made_only_of_filler_words() {
        for text in [
            "Got it.",
            "got it!",
            "GOT IT",
            "Committed.",
            "Thanks!",
            "Thank you.",
            "You’re welcome.",
            "You are welcome.",
            "Great.",
            "Sounds good.",
            "Welcome back.",
            "Makes sense, noted.",
            "Updated the file.",
            "I got it.",
            " Great!!!Okay;noted,thanks. ",
        ] {
            assert!(is_bare_assistant_acknowledgement(text), "{text}");
        }
        for text in [
            "No problem.",
            "Done. The fix is in src/main.rs.",
            "The logs are clean.",
            "Pushed to main.",
            "Committed the fix.",
            "The task is done.",
            "Use port 7377.",
            "Sure, I will check.",
            "/tmp/output",
            "Done?",
            "Yes.",
            "No.",
            "great 12",
            "...",
        ] {
            assert!(!is_bare_assistant_acknowledgement(text), "{text}");
        }
    }

    #[test]
    fn filler_limits_count_characters_and_words_independently() {
        let note = "You’re welcome; perfect, thanks! Got it.";
        assert_eq!(note.chars().count(), 40);
        assert!(is_bare_assistant_acknowledgement(note));
        assert!(!is_bare_assistant_acknowledgement(&format!("{note}!")));
        assert!(!is_bare_assistant_acknowledgement("Ok ok ok ok ok ok ok"));
    }

    #[test]
    fn identifies_conservative_tool_preambles() {
        for text in ["Reflowing them:", "Updating the test:"] {
            assert!(is_tool_preamble(text), "{text}");
        }
        for text in [
            "Decided to use SQLite:",
            "First line:\nsecond line:",
            &format!("{}:", "x".repeat(200)),
            "Updating the test",
        ] {
            assert!(!is_tool_preamble(text), "{text}");
        }
    }

    #[test]
    fn recognizes_short_progress_narration() {
        for text in [
            "I'll check the logs and rebuild.",
            "I’ll check the logs and rebuild.",
            "Let me look at the config",
            "Checking whether the daemon is up.",
            "Checking the decision",
            "Now I update the map",
            "I will check.",
            "I am going to check.",
            "I'm going to check.",
            "Next I check.",
            "Running tests.",
            "Looking at logs.",
            "Reading the config.",
            "Starting the build.",
            "  CHECKING!  ",
        ] {
            assert!(is_progress_narration(text), "{text}");
        }
    }

    #[test]
    fn retains_decisions_measurements_and_non_narration() {
        for text in [
            "I'll use port 7377 because the other is taken",
            "Running it took 12 ms",
            "I decided to keep k=2",
            "Checking: 95% done",
            "Checking what we chose",
            "Checking the chosen value",
            "Checking while choosing",
            "Readings show the result",
            "Lettuce",
            "- [pending] Check logs",
            "The daemon is up.",
        ] {
            assert!(!is_progress_narration(text), "{text}");
        }
        let long = format!("Checking {}", "x".repeat(191));
        assert_eq!(long.chars().count(), 200);
        assert!(!is_progress_narration(&long));
    }

    #[test]
    fn measurement_veto_obeys_word_boundaries() {
        for unit in [
            "ms", "s", "second", "seconds", "minute", "minutes", "hour", "hours", "day", "days",
            "%", "kb", "mb", "gb", "mib", "gib",
        ] {
            for separator in ["", " "] {
                let text = format!("Checking 12.5{separator}{unit}.");
                assert!(!is_progress_narration(&text), "{text}");
            }
        }
        for text in [
            "Checking x12ms",
            "Checking 12ms_extra",
            "Checking 12msec",
            "Checking undecided",
            "Checking becauseful",
        ] {
            assert!(is_progress_narration(text), "{text}");
        }
        for text in ["Checking_thing", "I'll2 check"] {
            assert!(!is_progress_narration(text), "{text}");
        }
    }
}
