use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{Context, Result};
use memento_core::{
    lineage::SessionKey,
    protocol::{Kind, Role},
};
use uuid::Uuid;

pub(crate) const SESSION_NAMESPACE: Uuid = Uuid::from_u128(0x2c450e36_854d_5a3c_aab2_743e57e955b8);
pub(crate) const CONTINUATION_NAMESPACE: Uuid =
    Uuid::from_u128(0x8bcc899f_a24d_53d6_83e1_80669ad0e156);

#[derive(Debug, Clone, Default)]
pub struct ScopeFilter {
    pub harness: Option<String>,
    pub project: Option<String>,
    pub session: Option<String>,
    pub sessions: Option<Vec<SessionKey>>,
    pub lineage: Option<Vec<memento_core::lineage::Ancestor>>,
    pub kinds: Option<Vec<Kind>>,
    pub hidden_sessions: BTreeMap<String, BTreeSet<String>>,
}

pub type Store = crate::sqlite_store::SqliteStore;

pub(crate) fn prose_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::UserRequest | Kind::AssistantNote | Kind::Decision | Kind::Constraint | Kind::Task
    )
}

pub(crate) fn role_name(role: Option<Role>) -> &'static str {
    match role {
        Some(Role::User) => "user",
        Some(Role::Assistant) => "assistant",
        Some(Role::Tool) => "tool",
        None => "unknown",
    }
}

pub(crate) fn shingle_jaccard(left: &str, right: &str) -> f32 {
    fn shingles(text: &str) -> HashSet<Vec<String>> {
        let words = text
            .split(|character: char| !character.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>();
        words.windows(3).map(<[String]>::to_vec).collect()
    }
    let left = shingles(left);
    let right = shingles(right);
    let union = left.union(&right).count();
    if union == 0 {
        return 0.0;
    }
    left.intersection(&right).count() as f32 / union as f32
}

pub(crate) fn kind_name(kind: &Kind) -> Result<String> {
    serde_json::to_value(kind)?
        .as_str()
        .map(str::to_owned)
        .context("kind is not a string")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_shingles_are_normalized_and_need_three_words() {
        assert_eq!(
            shingle_jaccard("One, TWO three four", "one two THREE four"),
            1.0
        );
        assert_eq!(shingle_jaccard("one two", "one two"), 0.0);
        assert_eq!(shingle_jaccard("one two three", "different two three"), 0.0);
        assert!(prose_kind(Kind::Decision));
        assert!(!prose_kind(Kind::FileChange));
    }
}
