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
    let mut placed: HashSet<(String, String)> = HashSet::new();
    let mut arranged = Vec::with_capacity(ordered.len());
    let mut tail = Vec::new();
    for (index, (score, segment)) in ordered.iter().enumerate() {
        let Some(group) = group_of(segment, latest) else {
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
        if is_superseded(segment, latest) && newest_superseded != Some(index) {
            tail.push((*score, segment.clone()));
        }
    }
    arranged.extend(tail);
    arranged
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
