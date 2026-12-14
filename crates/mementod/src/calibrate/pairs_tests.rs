#![allow(clippy::unwrap_used)]

use super::*;

fn segment(id: u128, kind: Kind, text: &str, vector: [f32; 2]) -> CalibrationSegment {
    CalibrationSegment {
        id: Uuid::from_u128(id),
        harness: "h".into(),
        project: "p".into(),
        session: "s".into(),
        kind,
        text: text.into(),
        source_id: format!("source-{id}"),
        chunk_index: 0,
        ts: DateTime::from_timestamp(i64::try_from(id).unwrap() * 60, 0).unwrap(),
        key: None,
        source_role: Some("user".into()),
        provenance: Some(String::new()),
        vector: vector.to_vec(),
    }
}

fn keyed(id: u128, key: &str, vector: [f32; 2]) -> CalibrationSegment {
    CalibrationSegment {
        key: Some(key.into()),
        ..segment(id, Kind::Decision, "note", vector)
    }
}

#[test]
fn earlier_key_positives_follow_versions_and_negatives_use_current_other_keys() {
    let segments = vec![
        keyed(1, "db.engine", [1.0, 0.0]),
        keyed(2, "cache.ttl", [0.0, 1.0]),
        keyed(3, "db.engine", [0.6, 0.8]),
        keyed(4, "cache.ttl", [0.8, 0.6]),
    ];
    let scores = earlier_key_scores(&segments);
    assert_eq!(scores.notes, 4);
    assert_eq!(scores.positives.len(), 2);
    assert!(
        scores
            .positives
            .iter()
            .all(|score| (score - 0.6).abs() < 1e-6)
    );
    assert_eq!(scores.negatives.len(), 3);
    assert!((scores.negatives[0] - 0.0).abs() < 1e-6);
    assert!((scores.negatives[1] - 0.8).abs() < 1e-6);
    assert!((scores.negatives[2] - 0.96).abs() < 1e-6);
}

#[test]
fn earlier_key_uses_first_chunk_of_each_note() {
    let first = keyed(1, "db.engine", [1.0, 0.0]);
    let mut second_chunk = keyed(2, "db.engine", [0.0, 1.0]);
    second_chunk.source_id.clone_from(&first.source_id);
    second_chunk.chunk_index = 1;
    let next = keyed(3, "db.engine", [1.0, 0.0]);
    let scores = earlier_key_scores(&[second_chunk, first, next]);
    assert_eq!(scores.notes, 2);
    assert_eq!(scores.positives, vec![1.0]);
}

#[test]
fn earlier_key_keeps_projects_apart() {
    let mut other = keyed(2, "cache.ttl", [1.0, 0.0]);
    other.project = "q".into();
    let scores = earlier_key_scores(&[keyed(1, "db.engine", [1.0, 0.0]), other]);
    assert!(scores.negatives.is_empty());
    assert!(scores.positives.is_empty());
}

#[test]
fn restatements_pair_with_latest_earlier_match_in_lineage() {
    let segments = vec![
        segment(1, Kind::Decision, "Use SQLite.", [1.0, 0.0]),
        segment(2, Kind::Decision, "use sqlite", [0.6, 0.8]),
        segment(3, Kind::Decision, "use SQLITE!", [0.6, 0.8]),
        segment(4, Kind::Decision, "use postgres", [1.0, 0.0]),
    ];
    let mut scores = restatement_pair_scores(&segments, &ParentLinks::new()).unwrap();
    scores.sort_by(f32::total_cmp);
    assert_eq!(scores.len(), 2);
    assert!((scores[0] - 0.6).abs() < 1e-6);
    assert!((scores[1] - 1.0).abs() < 1e-6);
}

#[test]
fn restatements_require_shared_lineage_and_cutoff() {
    let parent = segment(1, Kind::Decision, "use sqlite", [1.0, 0.0]);
    let mut unrelated = segment(2, Kind::Decision, "use sqlite", [1.0, 0.0]);
    unrelated.session = "other".into();
    assert!(
        restatement_pair_scores(&[parent.clone(), unrelated.clone()], &ParentLinks::new())
            .unwrap()
            .is_empty()
    );
    let child = SessionKey {
        harness: "h".into(),
        session: "other".into(),
    };
    let mut parents = ParentLinks::new();
    parents.insert(child.clone(), (parent.session_key(), None));
    assert_eq!(
        restatement_pair_scores(&[parent.clone(), unrelated.clone()], &parents)
            .unwrap()
            .len(),
        1
    );
    let before_parent = DateTime::from_timestamp(0, 0);
    parents.insert(child, (parent.session_key(), before_parent));
    assert!(
        restatement_pair_scores(&[parent, unrelated], &parents)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn restatements_ignore_keyed_non_prose_and_role_changes() {
    let mut keyed_note = segment(1, Kind::Decision, "use sqlite", [1.0, 0.0]);
    keyed_note.key = Some("db".into());
    let file = segment(2, Kind::FileChange, "use sqlite", [1.0, 0.0]);
    let mut assistant = segment(3, Kind::Decision, "use sqlite", [1.0, 0.0]);
    assistant.source_role = Some("assistant".into());
    let user = segment(4, Kind::Decision, "use sqlite", [1.0, 0.0]);
    let scores =
        restatement_pair_scores(&[keyed_note, file, assistant, user], &ParentLinks::new()).unwrap();
    assert!(scores.is_empty());
}

#[test]
fn random_pairs_are_deterministic_and_stay_within_project_and_kind() {
    let mut segments = vec![
        segment(1, Kind::Decision, "a", [1.0, 0.0]),
        segment(2, Kind::Decision, "b", [1.0, 0.0]),
        segment(3, Kind::UserRequest, "c", [0.0, 1.0]),
    ];
    let mut other_project = segment(4, Kind::UserRequest, "d", [1.0, 0.0]);
    other_project.project = "q".into();
    segments.push(other_project);
    let first = random_pair_scores(&segments, 50, 7).unwrap();
    assert_eq!(first, random_pair_scores(&segments, 50, 7).unwrap());
    assert_eq!(first.len(), 50);
    assert!(first.iter().all(|score| (*score - 1.0).abs() < 1e-6));
}

#[test]
fn random_pairs_need_a_group_of_two() {
    let segments = vec![
        segment(1, Kind::Decision, "a", [1.0, 0.0]),
        segment(2, Kind::UserRequest, "b", [1.0, 0.0]),
    ];
    assert!(random_pair_scores(&segments, 10, 7).unwrap().is_empty());
}
