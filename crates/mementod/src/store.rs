use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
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
    pub visible_tail: Option<VisibleTail>,
}

#[derive(Debug, Clone)]
pub struct VisibleTail {
    pub key: SessionKey,
    pub since: DateTime<Utc>,
}

pub type Store = crate::sqlite_store::SqliteStore;

pub(crate) fn prose_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::UserRequest
            | Kind::AssistantNote
            | Kind::Reasoning
            | Kind::Decision
            | Kind::Constraint
            | Kind::Task
    )
}

pub(crate) fn is_tool_record(kind: Kind) -> bool {
    matches!(kind, Kind::Command | Kind::FileChange)
}

pub(crate) fn role_name(role: Option<Role>) -> &'static str {
    match role {
        Some(Role::User) => "user",
        Some(Role::Assistant) => "assistant",
        Some(Role::Tool) => "tool",
        None => "unknown",
    }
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
    fn prose_kinds_exclude_file_changes() {
        assert!(prose_kind(Kind::Decision));
        assert!(!prose_kind(Kind::FileChange));
    }
}
