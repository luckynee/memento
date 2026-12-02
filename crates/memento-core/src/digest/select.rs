use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::policy::{DigestPolicy, MemoryPolicy};
use crate::protocol::{DigestResponse, Kind};
use crate::segment::{Segment, SegmentPolicy, strip_scaffolding};

use super::sections::{
    CommandStatus, append_list_section, command_item, command_status, decision_excerpt,
    is_bare_acknowledgement, list_item, neutralize_wrappers_with_policy, truncate_request,
};
use super::{DigestInput, DigestProfile, entries};

pub fn render_digest(input: &DigestInput, budget_chars: usize) -> DigestResponse {
    render_digest_with_profile_and_policy(
        input,
        budget_chars,
        DigestProfile::Default,
        &MemoryPolicy::default(),
    )
}

pub fn render_digest_with_policy(
    input: &DigestInput,
    budget_chars: usize,
    policy: &DigestPolicy,
) -> DigestResponse {
    render_digest_with_profile_and_policy(
        input,
        budget_chars,
        DigestProfile::Default,
        &MemoryPolicy {
            digest: policy.clone(),
            ..MemoryPolicy::default()
        },
    )
}

pub fn render_digest_with_memory_policy(
    input: &DigestInput,
    budget_chars: usize,
    policy: &MemoryPolicy,
) -> DigestResponse {
    render_digest_with_profile_and_memory_policy(
        input,
        budget_chars,
        DigestProfile::Default,
        policy,
    )
}

pub fn render_digest_with_profile_and_digest_policy(
    input: &DigestInput,
    budget_chars: usize,
    profile: DigestProfile,
    policy: &DigestPolicy,
) -> DigestResponse {
    render_digest_with_profile_and_memory_policy(
        input,
        budget_chars,
        profile,
        &MemoryPolicy {
            digest: policy.clone(),
            ..MemoryPolicy::default()
        },
    )
}

pub fn render_digest_with_profile(
    input: &DigestInput,
    budget_chars: usize,
    profile: DigestProfile,
) -> DigestResponse {
    render_digest_with_profile_and_memory_policy(
        input,
        budget_chars,
        profile,
        &MemoryPolicy::default(),
    )
}

pub fn render_digest_with_profile_and_policy(
    input: &DigestInput,
    budget_chars: usize,
    profile: DigestProfile,
    policy: &MemoryPolicy,
) -> DigestResponse {
    render_digest_with_profile_and_memory_policy(input, budget_chars, profile, policy)
}

pub fn render_digest_with_digest_policy(
    input: &DigestInput,
    budget_chars: usize,
    policy: &DigestPolicy,
) -> DigestResponse {
    render_digest_with_profile_and_digest_policy(
        input,
        budget_chars,
        DigestProfile::Default,
        policy,
    )
}

fn render_digest_with_profile_and_memory_policy(
    input: &DigestInput,
    budget_chars: usize,
    profile: DigestProfile,
    policy: &MemoryPolicy,
) -> DigestResponse {
    let mut text = render_header(input, profile, &policy.digest);
    let remaining = budget_chars.saturating_sub(text.chars().count());
    let budgets = section_budgets(remaining, &policy.digest.section_shares);
    let entries = entries(&input.segments, &policy.digest);
    let latest_by_key = latest_key_orders(&entries);
    let segments = render_sections(
        &mut text,
        input,
        &entries,
        profile,
        &latest_by_key,
        budgets,
        &policy.digest,
    );
    DigestResponse { text, segments }
}

fn render_header(input: &DigestInput, profile: DigestProfile, policy: &DigestPolicy) -> String {
    let framing = match profile {
        DigestProfile::Default => policy.session_framing,
        DigestProfile::Subagent => policy.subagent_framing,
    };
    format!(
        "# Session memory (memento)\nharness: {} | project: {} | lineage: {}\n{framing}\n",
        neutralize_wrappers_with_policy(&input.harness, policy),
        neutralize_wrappers_with_policy(&input.project, policy),
        neutralize_wrappers_with_policy(&input.lineage.join(" <- "), policy)
    )
}

fn section_budgets(remaining: usize, shares: &[usize; 7]) -> [usize; 7] {
    let mut allocated = 0;
    let mut budgets = [0; 7];
    for (index, share) in shares.iter().copied().enumerate() {
        let next = remaining / 100 * share + remaining % 100 * share / 100;
        budgets[index] = next;
        allocated += next;
    }
    budgets[6] += remaining - allocated;
    budgets
}

fn newest_request_index(entries: &[super::Entry], profile: DigestProfile) -> Option<usize> {
    (profile == DigestProfile::Subagent)
        .then(|| {
            entries
                .iter()
                .rposition(|entry| entry.kind == Kind::UserRequest)
        })
        .flatten()
}

fn latest_key_orders(entries: &[super::Entry]) -> HashMap<&str, (DateTime<Utc>, Uuid)> {
    let mut latest_by_key: HashMap<&str, (DateTime<Utc>, Uuid)> = HashMap::new();
    for entry in entries {
        if let Some(key) = entry.key.as_deref() {
            let order = (entry.ts, entry.id);
            latest_by_key
                .entry(key)
                .and_modify(|current| *current = (*current).max(order))
                .or_insert(order);
        }
    }
    latest_by_key
}

fn render_sections(
    text: &mut String,
    input: &DigestInput,
    entries: &[super::Entry],
    profile: DigestProfile,
    latest_by_key: &HashMap<&str, (DateTime<Utc>, Uuid)>,
    budgets: [usize; 7],
    policy: &DigestPolicy,
) -> usize {
    let newest_request = newest_request_index(entries, profile);
    let mut rendered = 0;
    let (used, count) = render_decisions(text, entries, latest_by_key, budgets[0], policy);
    rendered += count;
    let mut carry = budgets[0] - used;
    let (used, count) = render_current_task(text, entries, budgets[1] + carry, policy);
    rendered += count;
    carry = budgets[1] + carry - used;
    let (used, count) = render_recent_notes(text, entries, profile, budgets[2] + carry, policy);
    rendered += count;
    carry = budgets[2] + carry - used;
    let (used, count) =
        render_user_requests(text, entries, newest_request, budgets[3] + carry, policy);
    rendered += count;
    carry = budgets[3] + carry - used;
    let changed_paths = collected_changed_paths(&input.segments);
    let (used, count) = render_changed_paths(text, &changed_paths, budgets[4] + carry, policy);
    rendered += count;
    carry = budgets[4] + carry - used;
    let (used, count) = render_recent_commands(text, entries, budgets[5] + carry, policy);
    rendered += count;
    carry = budgets[5] + carry - used;
    let (_, count) = render_inspected_paths(
        text,
        &input.segments,
        &changed_paths,
        budgets[6] + carry,
        policy,
    );
    rendered + count
}

fn render_decisions(
    text: &mut String,
    entries: &[super::Entry],
    latest_by_key: &HashMap<&str, (DateTime<Utc>, Uuid)>,
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let (used, count) = append_list_section(
        text,
        policy.section_headings[0],
        entries.iter().rev().filter_map(|entry| {
            let label = match entry.kind {
                Kind::Constraint => "constraint",
                Kind::Decision => "decision",
                _ => return None,
            };
            if is_bare_acknowledgement(&entry.text, policy) {
                return None;
            }
            let key_tag = match entry.key.as_deref() {
                Some(key) => {
                    if latest_by_key.get(key) != Some(&(entry.ts, entry.id)) {
                        return None;
                    }
                    format!(" [key: {}]", neutralize_wrappers_with_policy(key, policy))
                }
                None => String::new(),
            };
            Some(list_item(&format!(
                "[{label}]{key_tag} {}",
                neutralize_wrappers_with_policy(&decision_excerpt(&entry.text, policy), policy)
            )))
        }),
        budget,
        true,
        policy,
    );
    (used, count)
}

fn render_current_task(
    text: &mut String,
    entries: &[super::Entry],
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let heading = format!(
        "{}{}{}",
        policy.heading_prefix, policy.section_headings[1], policy.heading_suffix
    );
    let mut used = 0;
    if let Some(task) = entries.iter().rev().find(|entry| entry.kind == Kind::Task) {
        let heading_len = heading.chars().count();
        let available = budget.saturating_sub(heading_len + 1);
        if available > 0 {
            let content: String = neutralize_wrappers_with_policy(&task.text, policy)
                .chars()
                .take(available)
                .collect();
            text.push_str(&heading);
            text.push_str(&content);
            text.push('\n');
            used = heading_len + content.chars().count() + 1;
        }
    }
    (used, usize::from(used > 0))
}

fn render_recent_notes(
    text: &mut String,
    entries: &[super::Entry],
    profile: DigestProfile,
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let (used, count) = append_list_section(
        text,
        policy.section_headings[2],
        entries
            .iter()
            .rev()
            .filter(|entry| entry.kind == Kind::AssistantNote)
            .filter(|entry| {
                profile != DigestProfile::Subagent
                    || entry.text.trim().chars().count() >= policy.subagent_note_min_chars
            })
            .map(|entry| list_item(&neutralize_wrappers_with_policy(&entry.text, policy))),
        budget,
        true,
        policy,
    );
    (used, count)
}

fn render_user_requests(
    text: &mut String,
    entries: &[super::Entry],
    newest_request: Option<usize>,
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let (used, count) = append_list_section(
        text,
        policy.section_headings[3],
        entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(index, entry)| {
                entry.kind == Kind::UserRequest && Some(*index) != newest_request
            })
            .map(|(_, entry)| {
                list_item(&truncate_request(
                    &neutralize_wrappers_with_policy(&entry.text, policy),
                    policy,
                ))
            }),
        budget,
        true,
        policy,
    );
    (used, count)
}

fn collected_changed_paths(segments: &[Segment]) -> Vec<String> {
    let mut files: Vec<&Segment> = segments
        .iter()
        .filter(|segment| segment.kind == Kind::FileChange)
        .collect();
    files.sort_by(|left, right| {
        right
            .ts
            .cmp(&left.ts)
            .then_with(|| right.source_id.cmp(&left.source_id))
            .then_with(|| right.chunk_index.cmp(&left.chunk_index))
            .then_with(|| left.session.cmp(&right.session))
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.paths.cmp(&right.paths))
    });
    let mut seen = HashSet::new();
    files
        .into_iter()
        .flat_map(|segment| segment.paths.iter())
        .filter(|path| seen.insert(*path))
        .cloned()
        .collect()
}

fn render_changed_paths(
    text: &mut String,
    paths: &[String],
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let file_items = paths
        .iter()
        .map(|path| list_item(&neutralize_wrappers_with_policy(path, policy)));
    append_list_section(
        text,
        policy.section_headings[4],
        file_items,
        budget,
        false,
        policy,
    )
}

fn render_recent_commands(
    text: &mut String,
    entries: &[super::Entry],
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let commands: Vec<_> = entries
        .iter()
        .rev()
        .filter(|entry| entry.kind == Kind::Command)
        .collect();
    let mut selected = Vec::new();
    let heading_len = format!(
        "{}{}{}",
        policy.heading_prefix, policy.section_headings[5], policy.heading_suffix
    )
    .chars()
    .count();
    let mut available = budget.saturating_sub(heading_len);
    for entry in commands
        .iter()
        .filter(|entry| {
            command_status(&entry.text).is_some_and(|status| status != CommandStatus::Code(0))
        })
        .chain(commands.iter().filter(|entry| {
            !command_status(&entry.text).is_some_and(|status| status != CommandStatus::Code(0))
        }))
    {
        let item = command_item(&entry.text, policy);
        let length = item.chars().count();
        if selected.len() < policy.command_max_count && length <= available && budget >= heading_len
        {
            available -= length;
            selected.push((entry.ts, &entry.source_id, entry.chunk_index, item));
        }
    }
    selected.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(left.1))
            .then_with(|| right.2.cmp(&left.2))
    });
    append_list_section(
        text,
        policy.section_headings[5],
        selected.into_iter().map(|(_, _, _, item)| item),
        budget,
        false,
        policy,
    )
}

fn render_inspected_paths(
    text: &mut String,
    segments: &[Segment],
    changed_paths: &[String],
    budget: usize,
    policy: &DigestPolicy,
) -> (usize, usize) {
    let mut inspected: Vec<_> = segments
        .iter()
        .filter(|segment| segment.kind == Kind::FileRef)
        .collect();
    inspected.sort_by(|left, right| {
        right
            .ts
            .cmp(&left.ts)
            .then_with(|| right.source_id.cmp(&left.source_id))
            .then_with(|| right.chunk_index.cmp(&left.chunk_index))
            .then_with(|| left.session.cmp(&right.session))
            .then_with(|| left.harness.cmp(&right.harness))
            .then_with(|| left.paths.cmp(&right.paths))
            .then_with(|| left.path.cmp(&right.path))
    });
    let mut seen = HashSet::new();
    let paths = inspected
        .into_iter()
        .flat_map(|segment| {
            segment
                .paths
                .iter()
                .chain(segment.path.iter().filter(|_| segment.paths.is_empty()))
        })
        .filter(|path| seen.insert(*path))
        .filter(|path| !changed_paths.iter().any(|changed| changed == *path))
        .filter_map(|path| {
            let path = strip_scaffolding(path, &SegmentPolicy::default());
            (!path.trim().is_empty())
                .then(|| list_item(&neutralize_wrappers_with_policy(&path, policy)))
        });
    append_list_section(
        text,
        policy.section_headings[6],
        paths,
        budget,
        false,
        policy,
    )
}
