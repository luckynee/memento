use std::collections::{HashMap, HashSet};

use crate::{protocol::Kind, segment::Segment};

pub type LatestKeys = std::collections::HashMap<(String, String), crate::key::KeyLatest>;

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
