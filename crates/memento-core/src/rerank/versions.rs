use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::equivalence::{SHINGLE_WORDS, restatement_tokens, shingle_words};
use crate::key::cosine_similarity;
use crate::protocol::Kind;
use crate::segment::Segment;

pub(super) fn defer_restatements<T>(ordered: Vec<(T, Segment)>) -> Vec<(T, Segment)> {
    let mut kept: Vec<(T, Segment)> = Vec::with_capacity(ordered.len());
    let mut kept_by_wording: HashMap<(Kind, Vec<String>), Vec<usize>> = HashMap::new();
    let mut deferred = Vec::new();
    for (parts, segment) in ordered {
        if segment.key.is_some() {
            kept.push((parts, segment));
            continue;
        }
        let wording = (
            segment.kind,
            restatement_tokens(segment.kind, &segment.text),
        );
        let same_wording = kept_by_wording.entry(wording).or_default();
        let restates_earlier = same_wording
            .iter()
            .any(|kept_index| !same_source(&kept[*kept_index].1, &segment));
        if restates_earlier {
            deferred.push((parts, segment));
        } else {
            same_wording.push(kept.len());
            kept.push((parts, segment));
        }
    }
    kept.extend(deferred);
    kept
}

pub(super) fn order_versions_newest_first<T>(
    ordered: Vec<(T, Segment)>,
    similarity: f32,
    vector_similarity: f32,
    window: usize,
    vectors: &HashMap<uuid::Uuid, Option<Arc<[f32]>>>,
) -> Vec<(T, Segment)> {
    let window_len = ordered.len().min(window);
    let groups = version_groups(
        &ordered[..window_len],
        similarity,
        vector_similarity,
        vectors,
    );
    let mut source_for_position: Vec<usize> = (0..ordered.len()).collect();
    for positions in groups {
        let mut newest_first = positions.clone();
        newest_first.sort_by(|left, right| ordered[*right].1.ts.cmp(&ordered[*left].1.ts));
        for (slot, source) in positions.into_iter().zip(newest_first) {
            source_for_position[slot] = source;
        }
    }
    let mut taken = ordered.into_iter().map(Some).collect::<Vec<_>>();
    source_for_position
        .into_iter()
        .filter_map(|source| taken[source].take())
        .collect()
}

type ShingleIds = Vec<[usize; SHINGLE_WORDS]>;

fn version_groups<T>(
    window: &[(T, Segment)],
    similarity: f32,
    vector_similarity: f32,
    vectors: &HashMap<uuid::Uuid, Option<Arc<[f32]>>>,
) -> Vec<Vec<usize>> {
    let mut vocabulary = HashMap::new();
    let eligible: Vec<(usize, ShingleIds)> = window
        .iter()
        .enumerate()
        .filter(|(_, (_, segment))| is_version_eligible(segment))
        .map(|(position, (_, segment))| (position, shingle_ids(&segment.text, &mut vocabulary)))
        .collect();
    let mut parents: Vec<usize> = (0..eligible.len()).collect();
    for (left_index, (left_position, left_shingles)) in eligible.iter().enumerate() {
        let left = &window[*left_position].1;
        for (right_offset, (right_position, right_shingles)) in
            eligible[left_index + 1..].iter().enumerate()
        {
            let right = &window[*right_position].1;
            if left.kind == right.kind
                && !same_source(left, right)
                && sorted_jaccard(left_shingles, right_shingles) >= similarity
            {
                union(&mut parents, left_index, left_index + 1 + right_offset);
            }
        }
    }
    let mut groups = BTreeMap::<usize, Vec<usize>>::new();
    for index in 0..eligible.len() {
        let root = find(&mut parents, index);
        groups.entry(root).or_default().push(index);
    }
    let mut groups = groups.into_values().collect::<Vec<_>>();
    let mut group_index = 0;
    while group_index < groups.len() {
        let mut later_index = group_index + 1;
        while later_index < groups.len() {
            let complete_link = groups[group_index].iter().all(|left_index| {
                groups[later_index].iter().all(|right_index| {
                    let (left_position, left_shingles) = &eligible[*left_index];
                    let (right_position, right_shingles) = &eligible[*right_index];
                    linked_versions(
                        &window[*left_position].1,
                        left_shingles,
                        &window[*right_position].1,
                        right_shingles,
                        similarity,
                        vector_similarity,
                        vectors,
                    )
                })
            });
            if complete_link {
                let members = groups.remove(later_index);
                groups[group_index].extend(members);
            } else {
                later_index += 1;
            }
        }
        group_index += 1;
    }
    groups
        .into_iter()
        .filter(|members| members.len() > 1)
        .map(|members| members.into_iter().map(|index| eligible[index].0).collect())
        .collect()
}

fn linked_versions(
    left: &Segment,
    left_shingles: &[[usize; SHINGLE_WORDS]],
    right: &Segment,
    right_shingles: &[[usize; SHINGLE_WORDS]],
    similarity: f32,
    vector_similarity: f32,
    vectors: &HashMap<uuid::Uuid, Option<Arc<[f32]>>>,
) -> bool {
    if left.kind != right.kind || same_source(left, right) {
        return false;
    }
    if sorted_jaccard(left_shingles, right_shingles) >= similarity {
        return true;
    }
    if !is_prose_version_kind(left.kind) {
        return false;
    }
    let (Some(Some(left_vector)), Some(Some(right_vector))) =
        (vectors.get(&left.id), vectors.get(&right.id))
    else {
        return false;
    };
    left_vector.len() == right_vector.len()
        && cosine_similarity(left_vector, right_vector) >= vector_similarity
}

fn shingle_ids(text: &str, vocabulary: &mut HashMap<String, usize>) -> ShingleIds {
    let word_ids = shingle_words(text)
        .into_iter()
        .map(|word| {
            let next_id = vocabulary.len();
            *vocabulary.entry(word).or_insert(next_id)
        })
        .collect::<Vec<_>>();
    let mut shingles = word_ids
        .windows(SHINGLE_WORDS)
        .filter_map(|window| window.try_into().ok())
        .collect::<Vec<_>>();
    shingles.sort_unstable();
    shingles.dedup();
    shingles
}

fn sorted_jaccard(left: &[[usize; SHINGLE_WORDS]], right: &[[usize; SHINGLE_WORDS]]) -> f32 {
    let mut shared = 0;
    let (mut left_index, mut right_index) = (0, 0);
    while left_index < left.len() && right_index < right.len() {
        match left[left_index].cmp(&right[right_index]) {
            Ordering::Less => left_index += 1,
            Ordering::Greater => right_index += 1,
            Ordering::Equal => {
                shared += 1;
                left_index += 1;
                right_index += 1;
            }
        }
    }
    let union = left.len() + right.len() - shared;
    if union == 0 {
        return 0.0;
    }
    shared as f32 / union as f32
}

fn is_prose_version_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::UserRequest
            | Kind::AssistantNote
            | Kind::Reasoning
            | Kind::Decision
            | Kind::Constraint
    )
}

fn is_version_eligible(segment: &Segment) -> bool {
    segment.key.is_none() && segment.kind != Kind::Task && !segment.recalled
}

fn same_source(left: &Segment, right: &Segment) -> bool {
    if left.source_id.is_empty() || right.source_id.is_empty() {
        return left.id == right.id;
    }
    left.harness == right.harness
        && left.session == right.session
        && left.source_id == right.source_id
}

fn find(parents: &mut [usize], index: usize) -> usize {
    let mut root = index;
    while parents[root] != root {
        root = parents[root];
    }
    let mut current = index;
    while parents[current] != root {
        let next = parents[current];
        parents[current] = root;
        current = next;
    }
    root
}

fn union(parents: &mut [usize], left: usize, right: usize) {
    let left_root = find(parents, left);
    let right_root = find(parents, right);
    if left_root != right_root {
        parents[left_root.max(right_root)] = left_root.min(right_root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equivalence::shingle_jaccard;
    use crate::protocol::Kind;
    use chrono::{TimeZone, Utc};
    use uuid::Uuid;

    fn version(id: u128, source: &str, text: &str, hours: i64) -> Segment {
        Segment {
            id: Uuid::from_u128(id),
            harness: "h".into(),
            project: "p".into(),
            session: source.into(),
            kind: Kind::Decision,
            text: text.into(),
            source_id: source.into(),
            chunk_index: 0,
            ts: Utc.timestamp_opt(hours * 3600, 0).single().unwrap(),
            tool: None,
            recalled: false,
            key: None,
            path: None,
            paths: Vec::new(),
        }
    }

    fn vector_links(vectors: &[(u128, &[f32])]) -> HashMap<Uuid, Option<Arc<[f32]>>> {
        vectors
            .iter()
            .map(|(id, vector)| (Uuid::from_u128(*id), Some(Arc::from(*vector))))
            .collect()
    }

    #[test]
    fn interned_shingle_jaccard_matches_string_shingle_jaccard() {
        let pairs = [
            ("One, TWO three four", "one two THREE four"),
            ("one two", "one two"),
            ("one two three", "different two three"),
            ("alpha beta gamma delta", "alpha beta gamma epsilon"),
            (
                "a b c a b c a b c d",
                "Café crème brûlée, a b c a b c then more words",
            ),
            ("", "one two three"),
        ];
        for (left, right) in pairs {
            let mut vocabulary = HashMap::new();
            let left_ids = shingle_ids(left, &mut vocabulary);
            let right_ids = shingle_ids(right, &mut vocabulary);
            assert_eq!(
                sorted_jaccard(&left_ids, &right_ids),
                shingle_jaccard(left, right),
                "{left} | {right}"
            );
        }
    }

    #[test]
    fn vector_similarity_orders_reworded_versions_newest_first() {
        let ordered = vec![
            (
                (),
                version(1, "old", "Within fourteen days of purchase.", 1),
            ),
            ((), version(2, "new", "Up to 21 days after purchase.", 2)),
        ];
        let vectors = vector_links(&[(1, &[1.0, 0.0]), (2, &[0.95, 0.05])]);
        let result = order_versions_newest_first(ordered, 0.8, 0.9, 50, &vectors);
        assert_eq!(
            result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
            [Uuid::from_u128(2), Uuid::from_u128(1)]
        );
    }

    #[test]
    fn only_prose_kinds_group_by_vector() {
        for kind in [Kind::Command, Kind::FileRef, Kind::FileChange] {
            let mut older = version(1, "old", "git commit -m 'first change'", 1);
            let mut newer = version(2, "new", "grep src/other_module.rs", 2);
            older.kind = kind;
            newer.kind = kind;
            let vectors = vector_links(&[(1, &[1.0, 0.0]), (2, &[1.0, 0.0])]);
            let result =
                order_versions_newest_first(vec![((), older), ((), newer)], 0.8, 0.9, 50, &vectors);
            assert_eq!(
                result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
                [Uuid::from_u128(1), Uuid::from_u128(2)],
                "{kind:?}"
            );
        }
        for kind in [
            Kind::UserRequest,
            Kind::AssistantNote,
            Kind::Reasoning,
            Kind::Decision,
            Kind::Constraint,
        ] {
            let mut older = version(1, "old", "Within fourteen days of purchase.", 1);
            let mut newer = version(2, "new", "Up to 21 days after purchase.", 2);
            older.kind = kind;
            newer.kind = kind;
            let vectors = vector_links(&[(1, &[1.0, 0.0]), (2, &[1.0, 0.0])]);
            let result =
                order_versions_newest_first(vec![((), older), ((), newer)], 0.8, 0.9, 50, &vectors);
            assert_eq!(
                result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
                [Uuid::from_u128(2), Uuid::from_u128(1)],
                "{kind:?}"
            );
        }
    }

    #[test]
    fn vectors_below_threshold_leave_pair_order_unchanged() {
        let ordered = vec![
            (
                (),
                version(1, "old", "Within fourteen days of purchase.", 2),
            ),
            ((), version(2, "new", "Up to 21 days after purchase.", 1)),
        ];
        let vectors = vector_links(&[(1, &[1.0, 0.0]), (2, &[0.0, 1.0])]);
        let result = order_versions_newest_first(ordered, 0.8, 0.9, 50, &vectors);
        assert_eq!(
            result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
            [Uuid::from_u128(1), Uuid::from_u128(2)]
        );
    }

    #[test]
    fn vector_version_groups_use_complete_linkage() {
        let ordered = vec![
            ((), version(1, "a", "old alpha bravo charlie", 1)),
            ((), version(2, "b", "middle delta echo foxtrot", 2)),
            ((), version(3, "c", "new golf hotel india", 3)),
        ];
        let vectors = vector_links(&[(1, &[1.0, 0.0]), (2, &[0.9, 0.4358899]), (3, &[0.8, 0.6])]);
        let result = order_versions_newest_first(ordered, 0.8, 0.9, 50, &vectors);
        assert_eq!(
            result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
            [Uuid::from_u128(2), Uuid::from_u128(1), Uuid::from_u128(3)]
        );
    }

    #[test]
    fn keyed_task_recalled_and_same_source_versions_do_not_vector_group() {
        for (id, source, kind, key, recalled) in [
            (2, "new", Kind::Decision, Some("fact.k"), false),
            (3, "new", Kind::Task, None, false),
            (4, "new", Kind::Decision, None, true),
            (5, "old", Kind::Decision, None, false),
        ] {
            let mut first = version(1, "old", "Within fourteen days of purchase.", 1);
            let mut second = version(id, source, "Up to 21 days after purchase.", 2);
            first.kind = kind;
            second.kind = kind;
            second.key = key.map(str::to_owned);
            second.recalled = recalled;
            let ordered = vec![((), first), ((), second)];
            let vectors = vector_links(&[(1, &[1.0, 0.0]), (id, &[0.95, 0.05])]);
            let result = order_versions_newest_first(ordered, 0.8, 0.9, 50, &vectors);
            assert_eq!(
                result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
                [Uuid::from_u128(1), Uuid::from_u128(id)]
            );
        }
    }

    #[test]
    fn missing_vectors_preserve_existing_shingle_only_order() {
        let ordered = vec![
            (
                (),
                version(1, "old", "Within fourteen days of purchase.", 1),
            ),
            ((), version(2, "new", "Up to 21 days after purchase.", 2)),
        ];
        let result = order_versions_newest_first(ordered, 0.8, 0.9, 50, &HashMap::new());
        assert_eq!(
            result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
            [Uuid::from_u128(1), Uuid::from_u128(2)]
        );
    }

    #[test]
    fn vector_groups_preserve_unlinked_slots_and_output_length() {
        let ordered = vec![
            (
                (),
                version(1, "old", "Within fourteen days of purchase.", 1),
            ),
            (
                (),
                version(3, "other", "An unrelated note with no fact overlap.", 3),
            ),
            ((), version(2, "new", "Up to 21 days after purchase.", 2)),
        ];
        let vectors = vector_links(&[(1, &[1.0, 0.0]), (2, &[0.95, 0.05])]);
        let result = order_versions_newest_first(ordered, 0.8, 0.9, 50, &vectors);
        assert_eq!(result.len(), 3);
        assert_eq!(
            result.iter().map(|item| item.1.id).collect::<Vec<_>>(),
            [Uuid::from_u128(2), Uuid::from_u128(3), Uuid::from_u128(1)]
        );
    }
}
