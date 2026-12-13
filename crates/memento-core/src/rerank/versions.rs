use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use crate::equivalence::{SHINGLE_WORDS, restatement_tokens, shingle_words};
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
    window: usize,
) -> Vec<(T, Segment)> {
    let window_len = ordered.len().min(window);
    let mut source_for_position: Vec<usize> = (0..ordered.len()).collect();
    for positions in version_groups(&ordered[..window_len], similarity) {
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

fn version_groups<T>(window: &[(T, Segment)], similarity: f32) -> Vec<Vec<usize>> {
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
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, (position, _)) in eligible.iter().enumerate() {
        let root = find(&mut parents, index);
        groups.entry(root).or_default().push(*position);
    }
    groups
        .into_values()
        .filter(|positions| positions.len() > 1)
        .collect()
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
}
