use std::collections::HashMap;

use super::SegmentPolicy;

struct ScaffoldTag<'a> {
    name: &'a str,
    closing: bool,
    end: usize,
}

fn scaffold_tag(text: &str, start: usize) -> Option<ScaffoldTag<'_>> {
    let rest = text.get(start + 1..)?;
    let (closing, rest) = match rest.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let name_end = rest
        .bytes()
        .position(|byte| !byte.is_ascii_alphanumeric() && byte != b'-' && byte != b'_')
        .unwrap_or(rest.len());
    if name_end == 0 {
        return None;
    }
    let name = &rest[..name_end];
    let after_name = &rest[name_end..];
    if !after_name.starts_with('>') && !after_name.starts_with(char::is_whitespace) {
        return None;
    }
    let mut quote = None;
    for (offset, character) in after_name.char_indices() {
        match (quote, character) {
            (Some(expected), found) if expected == found => quote = None,
            (None, '\'' | '"') => quote = Some(character),
            (None, '>') => {
                let end = text.len() - after_name.len() + offset + 1;
                return Some(ScaffoldTag { name, closing, end });
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn strip_scaffolding(text: &str, policy: &SegmentPolicy) -> String {
    let mut output = String::new();
    let mut position = 0;
    let mut tags = Vec::new();
    while let Some(relative) = text[position..].find('<') {
        let start = position + relative;
        if let Some(tag) = scaffold_tag(text, start) {
            position = tag.end;
            tags.push((start, tag));
        } else {
            position = start + 1;
        }
    }
    let mut matching_ends = vec![None; tags.len()];
    let mut openings = HashMap::<String, Vec<usize>>::new();
    for (index, (_, tag)) in tags.iter().enumerate() {
        let name = tag.name.to_ascii_lowercase();
        if policy.scaffold_strip_tags.contains(&name) {
            if tag.closing {
                if let Some(opening) = openings.get_mut(&name).and_then(Vec::pop) {
                    matching_ends[opening] = Some(tag.end);
                }
            } else {
                openings.entry(name).or_default().push(index);
            }
        }
    }
    position = 0;
    for (index, (start, tag)) in tags.iter().enumerate() {
        if *start < position {
            continue;
        }
        output.push_str(&text[position..*start]);
        let name = tag.name.to_ascii_lowercase();
        if let Some(end) = matching_ends[index] {
            position = end;
        } else {
            if !policy.scaffold_unwrap_tags.contains(&name)
                || policy.scaffold_strip_tags.contains(&name)
            {
                output.push_str(&text[*start..tag.end]);
            }
            position = tag.end;
        }
    }
    output.push_str(&text[position..]);
    if output == text {
        output
    } else {
        output.trim().to_string()
    }
}

pub fn strip_default_scaffolding(text: &str) -> String {
    strip_scaffolding(text, &SegmentPolicy::default())
}
