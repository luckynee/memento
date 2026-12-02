use crate::protocol::Kind;

fn classification_prose(text: &str) -> String {
    let mut prose = String::new();
    let mut fence: Option<char> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')
            && trimmed.chars().take_while(|c| *c == marker).count() >= 3
        {
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
            continue;
        }
        if fence.is_some()
            || trimmed.starts_with('>')
            || line.starts_with("    ")
            || line.starts_with('\t')
        {
            continue;
        }
        let mut quote = None;
        let mut inline_code = false;
        for character in line.chars() {
            if character == '`' && quote.is_none() {
                inline_code = !inline_code;
                prose.push(' ');
            } else if !inline_code && matches!(character, '"' | '“' | '”') {
                quote = if quote.is_some() {
                    None
                } else {
                    Some(character)
                };
                prose.push(' ');
            } else if !inline_code && quote.is_none() {
                prose.push(character);
            } else {
                prose.push(' ');
            }
        }
        prose.push('\n');
    }
    prose
}

fn is_recall_framing(text: &str) -> bool {
    [
        "from your memento ",
        "from memento ",
        "using memory",
        "using your memory",
        "do you remember",
        "check memory",
        "check your memory",
        "memory_search",
        "memory_digest",
        "memory_continue",
        "memento search",
        "memento digest",
        "search memory",
        "search your memory",
        "look up in memory",
        "look up in your memory",
        "recall what",
        "remind me",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

fn inside_embedded_question(sentence: &str, phrase: &str) -> bool {
    let Some(position) = sentence.find(phrase) else {
        return false;
    };
    sentence[..position]
        .split(|character: char| !character.is_alphanumeric() && character != '\'')
        .any(|word| matches!(word, "what" | "which" | "whether" | "how" | "why" | "if"))
}

pub(super) fn detect_user_kind(text: &str) -> Option<Kind> {
    let prose = classification_prose(text).to_lowercase();
    if prose
        .trim_start()
        .starts_with("you are a subagent spawned by another session.")
    {
        return None;
    }
    let decision_prefixes = [
        "we decided ",
        "we chose ",
        "we agreed ",
        "decision:",
        "decisions:",
        "decisions (primary),",
        "the user chose:",
    ];
    let mut recall_framing = false;
    for part in prose.split_inclusive(['.', '!', '?', '\n', ';']) {
        let sentence = part.trim_end_matches(['.', '!', '?', '\n', ';']).trim();
        let question = part.ends_with('?');
        recall_framing |= is_recall_framing(sentence);
        if sentence.is_empty()
            || question
            || recall_framing
            || (sentence.contains("decision:") && sentence.contains("for exactly one "))
            || is_question_leading(sentence)
        {
            if part.ends_with(['!', '?', '\n', ';']) {
                recall_framing = false;
            }
            continue;
        }
        if decision_prefixes.iter().any(|prefix| {
            sentence.contains(prefix)
                && !(prefix.starts_with("we ") && inside_embedded_question(sentence, prefix))
        }) || [
            "record these decisions",
            "record this decision",
            "record these agreed decisions",
            "record this agreed decision",
            "record these project decisions",
            "record this project decision",
            "record these agreed project decisions",
            "record this agreed project decision",
        ]
        .iter()
        .any(|phrase| sentence.contains(phrase))
            || sentence.starts_with("decision for the record:")
            || sentence.starts_with("decision correction:")
        {
            return Some(Kind::Decision);
        }
        if part.ends_with(['!', '?', '\n', ';']) {
            recall_framing = false;
        }
    }
    for sentence in prose.split(['.', '!', '?', '\n', ';']) {
        let sentence = sentence.trim();
        if sentence.is_empty() || is_constraint_question_leading(sentence) {
            continue;
        }
        if sentence.contains("must always ")
            || sentence.contains("must never ")
            || (sentence.contains("remember that ")
                && (sentence.contains(" always ") || sentence.contains(" never ")))
            || (sentence.contains("from now on")
                && (sentence.contains(" always ") || sentence.contains(" never ")))
        {
            return Some(Kind::Constraint);
        }
        for verb in ["never modify ", "never change ", "never touch "] {
            if let Some((_, object)) = sentence.split_once(verb) {
                let object = object.trim();
                if [
                    "the legacy ",
                    "the production ",
                    "the public ",
                    "the existing api",
                    "the database schema",
                ]
                .iter()
                .any(|prefix| object.starts_with(prefix))
                {
                    return Some(Kind::Constraint);
                }
            }
        }
    }
    None
}

fn is_question_leading(sentence: &str) -> bool {
    [
        "what ", "why ", "how ", "when ", "where ", "did ", "do ", "can ", "could ", "should ",
        "have ", "is ", "was ",
    ]
    .iter()
    .any(|prefix| sentence.starts_with(prefix))
}

fn is_constraint_question_leading(sentence: &str) -> bool {
    [
        "what ", "why ", "how ", "when ", "where ", "did ", "do ", "can ", "could ", "should ",
        "is ",
    ]
    .iter()
    .any(|prefix| sentence.starts_with(prefix))
}
