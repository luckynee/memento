use std::collections::{HashMap, HashSet};

use crate::{protocol::Kind, segment::Segment};

pub type LatestKeys = std::collections::HashMap<(String, String), crate::key::KeyLatest>;

const TASK_NOUNS: &[&str] = &[
    "task",
    "tasks",
    "todo",
    "todos",
    "to-do",
    "to-dos",
    "backlog",
    "backlogs",
    "checklist",
    "checklists",
];
const PENDING_STATES: &[&str] = &["pending", "outstanding", "unfinished"];
const HISTORICAL_MARKERS: &[&str] = &[
    "previous",
    "previously",
    "earlier",
    "prior",
    "older",
    "former",
    "historical",
    "history",
    "yesterday",
];
const PAST_STATE_VERBS: &[&str] = &["remained"];
const CURRENT_MARKERS: &[&str] = &["current", "currently", "latest", "newest", "now"];
const PAST_COPULAS: &[&str] = &["was", "were"];
const STATE_ADVERBS: &[&str] = &["still", "already"];
const LIST_DETERMINERS: &[&str] = &[
    "the", "a", "an", "my", "our", "your", "their", "this", "that",
];
const PAST_PERIODS: &[&str] = &["week", "month", "year"];
const PAST_STATES: &[&str] = &[
    "pending",
    "outstanding",
    "unfinished",
    "incomplete",
    "open",
    "remaining",
    "left",
    "blocked",
    "done",
    "finished",
    "completed",
];
const PAST_AUXILIARIES: &[&str] = &["was", "were", "had"];
const WIDENED_STATES: &[&str] = &[
    "progress",
    "marked",
    "checked",
    "unchecked",
    "active",
    "listed",
    "tracked",
];
const LIST_NOUNS: &[&str] = &[
    "list",
    "lists",
    "item",
    "items",
    "step",
    "steps",
    "checklist",
    "checklists",
    "subtask",
    "subtasks",
];

pub(super) fn has_task_snapshots_to_collapse<T>(ordered: &[(T, Segment)]) -> bool {
    ordered
        .iter()
        .filter(|(_, segment)| segment.kind == Kind::Task)
        .nth(1)
        .is_some()
}

fn query_words(lowered: &str) -> Vec<&str> {
    lowered
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '-'))
        .map(|word| word.trim_matches('-'))
        .filter(|word| !word.is_empty())
        .collect()
}

pub(super) fn is_widened_historical_task_query(query: &str) -> bool {
    if is_historical_task_query(query) {
        return true;
    }
    let lowered = query.to_lowercase();
    let words = query_words(&lowered);
    let contains_any = |list: &[&str]| words.iter().any(|word| list.contains(word));
    if contains_any(CURRENT_MARKERS) || !contains_any(PAST_AUXILIARIES) {
        return false;
    }
    contains_any(PAST_STATES)
        || contains_any(WIDENED_STATES)
        || contains_any(LIST_NOUNS)
        || contains_any(TASK_NOUNS)
        || contains_any(PENDING_STATES)
}

pub(super) fn is_historical_task_query(query: &str) -> bool {
    let lowered = query.to_ascii_lowercase();
    let words = query_words(&lowered);
    let contains_any = |list: &[&str]| words.iter().any(|word| list.contains(word));
    if !(contains_any(TASK_NOUNS) || contains_any(PENDING_STATES)) || contains_any(CURRENT_MARKERS)
    {
        return false;
    }
    contains_any(HISTORICAL_MARKERS)
        || contains_any(PAST_STATE_VERBS)
        || has_past_state_phrase(&words)
        || has_past_list_phrase(&words)
        || has_last_period_phrase(&words)
}

fn has_past_list_phrase(words: &[&str]) -> bool {
    words.iter().enumerate().any(|(index, word)| {
        if !PAST_COPULAS.contains(word) || words.get(index + 1) != Some(&"on") {
            return false;
        }
        let after_on = &words[index + 2..];
        let list_noun = match after_on.first() {
            Some(determiner) if LIST_DETERMINERS.contains(determiner) => after_on.get(1),
            first => first,
        };
        list_noun.is_some_and(|noun| TASK_NOUNS.contains(noun))
    })
}

fn has_last_period_phrase(words: &[&str]) -> bool {
    words
        .windows(2)
        .any(|pair| pair[0] == "last" && PAST_PERIODS.contains(&pair[1]))
}

fn has_past_state_phrase(words: &[&str]) -> bool {
    words.iter().enumerate().any(|(index, word)| {
        PAST_COPULAS.contains(word)
            && words[index + 1..]
                .iter()
                .find(|next| !STATE_ADVERBS.contains(*next))
                .is_some_and(|state| PAST_STATES.contains(state))
    })
}

pub(super) fn is_superseded(segment: &Segment, latest: &LatestKeys) -> bool {
    segment.key.as_ref().is_some_and(|key| {
        latest
            .get(&(segment.project.clone(), key.clone()))
            .is_some_and(|current| !current.is_same_note(segment))
    })
}

pub(super) fn group_of(segment: &Segment, latest: &LatestKeys) -> Option<(String, String)> {
    let key = segment.key.as_ref()?;
    let group = (segment.project.clone(), key.clone());
    latest.contains_key(&group).then_some(group)
}

pub(super) fn arrange_keyed<T: Copy>(
    ordered: Vec<(T, Segment)>,
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
) -> Vec<(T, Segment)> {
    if latest.is_empty() {
        return ordered;
    }
    let mut groups: HashMap<(String, String), (bool, Option<usize>)> = HashMap::new();
    for (index, (_, segment)) in ordered.iter().enumerate() {
        let Some(group) = group_of(segment, latest) else {
            continue;
        };
        let entry = groups.entry(group).or_insert((false, None));
        if !is_superseded(segment, latest) {
            entry.0 = true;
        } else {
            let newer = match entry.1 {
                None => true,
                Some(best) => {
                    let best = &ordered[best].1;
                    (segment.ts, segment.id) > (best.ts, best.id)
                }
            };
            if newer {
                entry.1 = Some(index);
            }
        }
    }
    let promoted = promoted_copy_slots(&ordered, latest, currents);
    let mut placed: HashSet<(String, String)> = HashSet::new();
    let mut arranged = Vec::with_capacity(ordered.len());
    let mut tail = Vec::new();
    for (index, (score, segment)) in ordered.iter().enumerate() {
        let Some(group) = group_of(segment, latest).or_else(|| promoted.get(&index).cloned())
        else {
            arranged.push((*score, segment.clone()));
            continue;
        };
        let (current_is_candidate, newest_superseded) = groups[&group];
        let current_known = current_is_candidate || currents.contains_key(&group);
        if !current_known {
            if is_superseded(segment, latest) {
                tail.push((*score, segment.clone()));
            } else {
                arranged.push((*score, segment.clone()));
            }
            continue;
        }
        if placed.insert(group.clone()) {
            let current = ordered
                .iter()
                .find(|(_, candidate)| {
                    group_of(candidate, latest).as_ref() == Some(&group)
                        && !is_superseded(candidate, latest)
                })
                .map(|(current_score, candidate)| (*current_score, candidate.clone()))
                .or_else(|| {
                    currents
                        .get(&group)
                        .map(|fetched| (*score, fetched.clone()))
                });
            if let Some(current) = current {
                arranged.push(current);
            }
            if let Some(superseded_index) = newest_superseded {
                let (superseded_score, superseded) = &ordered[superseded_index];
                arranged.push((*superseded_score, superseded.clone()));
            }
        }
        if segment.key.is_none() {
            arranged.push((*score, segment.clone()));
        }
        if is_superseded(segment, latest) && newest_superseded != Some(index) {
            tail.push((*score, segment.clone()));
        }
    }
    arranged.extend(tail);
    arranged
}

fn promoted_copy_slots(
    ordered: &[(impl Copy, Segment)],
    latest: &LatestKeys,
    currents: &HashMap<(String, String), Segment>,
) -> HashMap<usize, (String, String)> {
    let mut promotions = HashMap::new();
    for (copy_index, (_, copy)) in ordered.iter().enumerate() {
        if copy.key.is_some()
            || !matches!(
                copy.kind,
                Kind::UserRequest | Kind::AssistantNote | Kind::Decision | Kind::Constraint
            )
            || copy.tool.is_some()
            || copy.recalled
            || copy.text.split_whitespace().nth(2).is_none()
        {
            continue;
        }
        let text = copy.text.trim();
        let mut matched_group = None;
        let mut ambiguous = false;
        for (_, candidate) in ordered {
            if candidate.key.is_none()
                || candidate.tool.is_some()
                || candidate.recalled
                || candidate.project != copy.project
                || candidate.harness != copy.harness
                || candidate.session != copy.session
                || candidate.text.trim() != text
                || copy.ts > candidate.ts
                || !is_superseded(candidate, latest)
            {
                continue;
            }
            let Some(group) = group_of(candidate, latest) else {
                continue;
            };
            let Some(current) = latest.get(&group) else {
                continue;
            };
            if candidate.ts >= current.ts
                || matched_group.as_ref().is_some_and(|found| found != &group)
            {
                ambiguous = true;
                break;
            }
            matched_group = Some(group);
        }
        if ambiguous {
            continue;
        }
        if let Some(group) = matched_group {
            let has_current_copy = ordered.iter().any(|(_, candidate)| {
                candidate.key.is_some()
                    && candidate.project == copy.project
                    && !is_superseded(candidate, latest)
                    && candidate.text.trim() == text
            }) || currents
                .values()
                .any(|current| current.project == copy.project && current.text.trim() == text);
            if !has_current_copy {
                promotions.insert(copy_index, group);
            }
        }
    }
    promotions
}

pub(super) fn arrange_tasks<T: Copy>(ordered: Vec<(T, Segment)>) -> Vec<(T, Segment)> {
    let mut newest_by_session = HashMap::new();
    for (index, (_, segment)) in ordered.iter().enumerate() {
        if segment.kind != Kind::Task {
            continue;
        }
        let key = (segment.harness.clone(), segment.session.clone());
        let newest = newest_by_session.get(&key).copied().is_none_or(|current| {
            let current: usize = current;
            (segment.ts, segment.id) > (ordered[current].1.ts, ordered[current].1.id)
        });
        if newest {
            newest_by_session.insert(key, index);
        }
    }
    if newest_by_session.is_empty() {
        return ordered;
    }
    let mut kept_tasks = HashSet::new();
    let mut arranged = Vec::with_capacity(ordered.len());
    let mut older_tasks = Vec::new();
    for (index, (score, segment)) in ordered.iter().enumerate() {
        if segment.kind != Kind::Task {
            arranged.push((*score, segment.clone()));
            continue;
        }
        let key = (segment.harness.clone(), segment.session.clone());
        if newest_by_session.get(&key) == Some(&index) && kept_tasks.insert(key) {
            arranged.push((*score, segment.clone()));
        } else {
            older_tasks.push((*score, segment.clone()));
        }
    }
    arranged.extend(older_tasks);
    arranged
}

pub(super) fn arrange_tasks_grouped<T: Copy>(
    ordered: Vec<(T, Segment)>,
    keep_older: usize,
) -> Vec<(T, Segment)> {
    if keep_older == 0 {
        return arrange_tasks(ordered);
    }
    let mut snapshots_by_session: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (index, (_, segment)) in ordered.iter().enumerate() {
        if segment.kind == Kind::Task {
            snapshots_by_session
                .entry((segment.harness.clone(), segment.session.clone()))
                .or_default()
                .push(index);
        }
    }
    let mut emitted_sessions = HashSet::new();
    let mut arranged = Vec::with_capacity(ordered.len());
    let mut older_tasks = Vec::new();
    for (index, (score, segment)) in ordered.iter().enumerate() {
        if segment.kind != Kind::Task {
            arranged.push((*score, segment.clone()));
            continue;
        }
        let key = (segment.harness.clone(), segment.session.clone());
        if !emitted_sessions.insert(key.clone()) {
            continue;
        }
        let snapshots = &snapshots_by_session[&key];
        let newest = newest_snapshot(&ordered, index, snapshots);
        arranged.push(ordered[newest].clone());
        let older = snapshots.iter().filter(|snapshot| **snapshot != newest);
        for (rank, older_index) in older.enumerate() {
            if rank < keep_older {
                arranged.push(ordered[*older_index].clone());
            } else {
                older_tasks.push(ordered[*older_index].clone());
            }
        }
    }
    arranged.extend(older_tasks);
    arranged
}

fn newest_snapshot<T>(ordered: &[(T, Segment)], first: usize, snapshots: &[usize]) -> usize {
    snapshots.iter().copied().fold(first, |newest, index| {
        let candidate = &ordered[index].1;
        let current = &ordered[newest].1;
        if (candidate.ts, candidate.id) > (current.ts, current.id) {
            index
        } else {
            newest
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Duration, Utc};
    use uuid::Uuid;

    fn segment(id: u128, key: Option<&str>, text: &str, kind: Kind, hours: i64) -> Segment {
        Segment {
            id: Uuid::from_u128(id),
            harness: "h".into(),
            project: "p".into(),
            session: "s".into(),
            kind,
            text: text.into(),
            source_id: id.to_string(),
            chunk_index: 0,
            ts: "2026-01-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap() + Duration::hours(hours),
            tool: None,
            recalled: false,
            key: key.map(str::to_owned),
            path: None,
            paths: Vec::new(),
        }
    }

    fn fixture() -> (Segment, Segment, Segment, LatestKeys) {
        let old = segment(
            1,
            Some("decision"),
            "Use the stable blue release",
            Kind::Decision,
            1,
        );
        let current = segment(
            2,
            Some("decision"),
            "Use the stable green release",
            Kind::Decision,
            3,
        );
        let copy = segment(
            3,
            None,
            "  Use the stable blue release  ",
            Kind::UserRequest,
            0,
        );
        let mut latest = LatestKeys::new();
        latest.insert(
            ("p".into(), "decision".into()),
            crate::key::KeyLatest::from_segment(&current),
        );
        (old, current, copy, latest)
    }

    #[test]
    fn matching_copy_promotes_current_and_newest_version_but_keeps_copy() {
        let (old, current, copy, latest) = fixture();
        let ordered = vec![(9, copy.clone()), (1, old.clone()), (0, current.clone())];
        let arranged = arrange_keyed(ordered, &latest, &HashMap::new());
        assert_eq!(
            arranged
                .iter()
                .map(|(_, segment)| segment.id)
                .collect::<Vec<_>>(),
            [current.id, old.id, copy.id]
        );
        assert_eq!(arranged[0].0, 0);
        assert_eq!(arranged[1].0, 1);
    }

    #[test]
    fn promotion_works_with_current_outside_candidate_pool_and_first_hit() {
        let (old, current, copy, latest) = fixture();
        let arranged = arrange_keyed(
            vec![(9, copy.clone()), (1, old.clone())],
            &latest,
            &HashMap::from([(("p".into(), "decision".into()), current.clone())]),
        );
        assert_eq!(arranged[0].1.key.as_deref(), Some("decision"));
        assert_eq!(arranged[0].1.ts, current.ts);
        assert_eq!(arranged[0].0, 9);
        assert_eq!(arranged[1].1.id, old.id);
        assert_eq!(arranged[2].1.id, copy.id);
    }

    #[test]
    fn promotion_rejects_ambiguous_keys_and_later_raw_reassertions() {
        let (old, current, copy, latest) = fixture();
        let other_key = segment(4, Some("other"), old.text.as_str(), Kind::Decision, 1);
        let mut ambiguous_latest = latest.clone();
        ambiguous_latest.insert(
            ("p".into(), "other".into()),
            crate::key::KeyLatest::from_segment(&segment(
                5,
                Some("other"),
                "another current note here",
                Kind::Decision,
                4,
            )),
        );
        let ambiguous = arrange_keyed(
            vec![
                (9, copy.clone()),
                (1, old.clone()),
                (2, other_key),
                (0, current.clone()),
            ],
            &ambiguous_latest,
            &HashMap::new(),
        );
        assert_eq!(ambiguous[0].1.id, copy.id);

        let later_copy = segment(
            6,
            None,
            "Use the stable blue release",
            Kind::AssistantNote,
            2,
        );
        let protected = arrange_keyed(
            vec![(9, later_copy.clone()), (1, old.clone())],
            &latest,
            &HashMap::from([(("p".into(), "decision".into()), current.clone())]),
        );
        assert_eq!(protected[0].1.id, later_copy.id);
        assert_eq!(protected[1].1.id, current.id);
        assert_eq!(protected[2].1.id, old.id);
    }

    #[test]
    fn promotion_rejects_matching_current_copy_and_tool_or_recalled_candidates() {
        let (old, current, copy, latest) = fixture();
        let mut matching_current =
            segment(7, Some("decision"), copy.text.trim(), Kind::Decision, 3);
        matching_current.source_id = current.source_id.clone();
        let current_copy = arrange_keyed(
            vec![(9, copy.clone()), (1, old.clone()), (0, matching_current)],
            &latest,
            &HashMap::new(),
        );
        assert_eq!(current_copy[0].1.id, copy.id);

        let mut tool_copy = copy.clone();
        tool_copy.tool = Some("shell".into());
        let no_tool_promotion = arrange_keyed(
            vec![(9, tool_copy.clone()), (1, old.clone())],
            &latest,
            &HashMap::from([(("p".into(), "decision".into()), current.clone())]),
        );
        assert_eq!(no_tool_promotion[0].1.id, tool_copy.id);

        let mut recalled_old = old;
        recalled_old.recalled = true;
        let no_recalled_match = arrange_keyed(
            vec![(9, copy.clone()), (1, recalled_old)],
            &latest,
            &HashMap::from([(("p".into(), "decision".into()), current)]),
        );
        assert_eq!(no_recalled_match[0].1.id, copy.id);
    }
}
