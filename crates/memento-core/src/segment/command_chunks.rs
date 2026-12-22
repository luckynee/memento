use crate::chunk::chunk_text;
use crate::protocol::Kind;

use super::SegmentPolicy;

const COMMAND_LABEL_MAX_CHARS: usize = 100;
const COMMAND_HEADER_PREFIX: &str = "[command: ";

pub(super) fn command_chunks(command: &str, text: &str, policy: &SegmentPolicy) -> Vec<String> {
    if command.is_empty() {
        return chunk_text(text, policy.chunk_max_chars, policy.chunk_overlap_chars);
    }
    let header = format!("{COMMAND_HEADER_PREFIX}{}]\n", command_label(command));
    let header_chars = header.chars().count();
    if policy.chunk_max_chars <= header_chars {
        return chunk_text(text, policy.chunk_max_chars, policy.chunk_overlap_chars);
    }
    if text.chars().count() <= policy.chunk_max_chars {
        return chunk_text(text, policy.chunk_max_chars, policy.chunk_overlap_chars);
    }
    chunk_text(
        text,
        policy.chunk_max_chars - header_chars,
        policy.chunk_overlap_chars,
    )
    .into_iter()
    .enumerate()
    .map(|(index, chunk)| {
        if index == 0 {
            chunk
        } else {
            format!("{header}{chunk}")
        }
    })
    .collect()
}

fn command_label(command: &str) -> String {
    let mut parts = Vec::new();
    for line in command.lines() {
        for part in line.split("; ").flat_map(|part| part.split(" && ")) {
            let part = part.trim().trim_end_matches(';');
            if !part.starts_with("cd ")
                && !part.starts_with("set ")
                && !part.is_empty()
                && !part.starts_with('#')
            {
                parts.push(part);
            }
        }
    }
    let label = if parts.is_empty() {
        command.trim().to_owned()
    } else {
        parts.join("; ")
    };
    label
        .chars()
        .take(COMMAND_LABEL_MAX_CHARS)
        .collect::<String>()
        .replace('\n', " ")
}

pub fn strip_command_header(kind: Kind, chunk_index: u32, text: &str) -> &str {
    if kind != Kind::Command || chunk_index == 0 {
        return text;
    }
    let Some((header, remainder)) = text.split_once('\n') else {
        return text;
    };
    if header.starts_with(COMMAND_HEADER_PREFIX) && header.ends_with(']') {
        remainder
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segment::SegmentPolicy;

    #[test]
    fn command_label_skips_directory_setup_and_comment_parts() {
        assert_eq!(
            command_label("cd /tmp; set -e && # ignored\ncargo test; printf done"),
            "cargo test; printf done"
        );
    }

    #[test]
    fn command_label_falls_back_when_every_part_is_filtered() {
        assert_eq!(
            command_label("cd /workspace; set -e && # no command"),
            "cd /workspace; set -e && # no command"
        );
    }

    #[test]
    fn command_chunks_round_trip_after_header_removal() {
        let policy = SegmentPolicy {
            chunk_max_chars: 180,
            chunk_overlap_chars: 20,
            ..SegmentPolicy::default()
        };
        let command = "cd /workspace; set -e && # ignored\ncargo test";
        let text = format!("cargo test\n{}", "result line ".repeat(60));
        let chunks = command_chunks(command, &text, &policy);
        assert!(chunks.len() > 1);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.chars().count() <= policy.chunk_max_chars)
        );
        assert!(text.starts_with(&chunks[0]));
        let stripped = chunks
            .iter()
            .zip(0_u32..)
            .map(|(chunk, index)| strip_command_header(Kind::Command, index, chunk))
            .collect::<Vec<_>>();
        assert_eq!(
            crate::digest::merge_chunks(&stripped, policy.chunk_overlap_chars),
            text
        );
    }

    #[test]
    fn command_chunk_header_falls_back_when_header_does_not_fit() {
        let policy = SegmentPolicy {
            chunk_max_chars: 5,
            chunk_overlap_chars: 0,
            ..SegmentPolicy::default()
        };
        let chunks = command_chunks("cargo test", "0123456789", &policy);
        assert_eq!(chunks, ["01234", "56789"]);
    }
}
