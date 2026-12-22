use std::{cell::OnceCell, collections::HashMap};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    echo::{echo_token_set_with_policy, is_recall_echo_from_tokens_with_policy},
    lineage::SessionKey,
    policy::EchoPolicy,
};

pub const DEFAULT_SEARCH_LIMIT: usize = 8;
pub const MAX_SEARCH_LIMIT: usize = 50;
pub const DEFAULT_DIGEST_BUDGET: usize = 12_000;
pub const MIN_DIGEST_BUDGET: usize = 1_000;
pub const MAX_DIGEST_BUDGET: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCommandsRequest {
    pub harness: String,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCommand {
    pub session: String,
    pub source_id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingCommandsResponse {
    pub commands: Vec<PendingCommand>,
    pub remaining: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSummaryItem {
    pub session: String,
    pub source_id: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreCommandSummariesRequest {
    pub harness: String,
    pub project: String,
    pub summaries: Vec<CommandSummaryItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreCommandSummariesResponse {
    pub stored: usize,
}

pub fn resolve_digest_budget(budget: Option<usize>) -> usize {
    budget
        .unwrap_or(DEFAULT_DIGEST_BUDGET)
        .clamp(MIN_DIGEST_BUDGET, MAX_DIGEST_BUDGET)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestRequest {
    pub harness: String,
    pub project: String,
    pub session: String,
    pub items: Vec<IngestItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestWithRecall {
    #[serde(flatten)]
    pub request: IngestRequest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recall: Vec<RecallReference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallReference {
    pub source_ids: Vec<String>,
    pub text: String,
}

impl IngestWithRecall {
    pub fn into_classified_request(self) -> IngestRequest {
        self.into_classified_request_with_policy(&EchoPolicy::default())
    }

    pub fn into_classified_request_with_policy(mut self, policy: &EchoPolicy) -> IngestRequest {
        let mut references_by_source: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, reference) in self.recall.iter().enumerate() {
            for source_id in &reference.source_ids {
                references_by_source
                    .entry(source_id)
                    .or_default()
                    .push(index);
            }
        }
        let reference_tokens = vec![OnceCell::new(); self.recall.len()];
        for item in &mut self.request.items {
            if item.role != Role::Assistant || item.recalled {
                continue;
            }
            let Some(references) = references_by_source.get(item.source_id.as_str()) else {
                continue;
            };
            let item_tokens = OnceCell::new();
            item.recalled = references.iter().any(|&index| {
                let text = &self.recall[index].text;
                text.trim().is_empty()
                    || is_recall_echo_from_tokens_with_policy(
                        item_tokens.get_or_init(|| echo_token_set_with_policy(&item.text, policy)),
                        reference_tokens[index]
                            .get_or_init(|| echo_token_set_with_policy(text, policy)),
                        policy,
                    )
            });
        }
        self.request
    }

    pub fn into_classified_request_with_memory_policy(
        self,
        policy: &crate::policy::MemoryPolicy,
    ) -> IngestRequest {
        self.into_classified_request_with_policy(&policy.echo)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IngestItem {
    pub source_id: String,
    pub ts: DateTime<Utc>,
    pub role: Role,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub injected: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recalled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub kind_hint: Option<Kind>,
    pub tool: Option<ToolCall>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    UserRequest,
    AssistantNote,
    Reasoning,
    Decision,
    Constraint,
    Task,
    FileChange,
    Command,
    FileRef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub name: String,
    pub input: Value,
    pub output: Option<String>,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestResponse {
    pub segments: usize,
    pub skipped: usize,
    #[serde(default)]
    pub duplicates: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<KeyedNote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyedNote {
    pub key: String,
    pub replaced: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub similar: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub possible_previous: Option<PossiblePrevious>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PossiblePrevious {
    pub key: String,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub harness: String,
    pub project: String,
    pub session: String,
    pub parent: Option<String>,
    pub parent_harness: Option<String>,
    #[serde(default)]
    pub parent_cutoff: Option<DateTime<Utc>>,
    #[serde(default)]
    pub retention: Retention,
    pub title: Option<String>,
    pub created: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_active_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub deleted_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub deleted_reason: Option<String>,
    #[serde(default)]
    pub collected_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseRequest {
    pub harness: String,
    pub project: String,
    pub session: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepRequest {
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SweepResponse {
    pub stale: Vec<SessionKey>,
    pub removed: Vec<SessionKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseResponse {
    pub released: bool,
    pub removed: Vec<SessionKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuationRequest {
    pub project: String,
    pub parent_harness: String,
    pub parent_session: String,
    pub target_harness: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContinuationRecord {
    pub project: String,
    pub parent_harness: String,
    pub parent_session: String,
    pub target_harness: Option<String>,
    pub created: DateTime<Utc>,
    #[serde(default)]
    pub claimed_by: Option<SessionKey>,
    #[serde(default)]
    pub claimed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRequest {
    pub project: String,
    pub harness: String,
    pub session: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimResponse {
    pub claimed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_harness: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retention {
    #[default]
    Continuation,
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRequest {
    pub harness: String,
    pub project: String,
    pub session: String,
    pub query: String,
    #[serde(default)]
    pub scope: Scope,
    #[serde(default = "default_search_limit")]
    pub k: usize,
    pub kinds: Option<Vec<Kind>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explain: bool,
}

fn default_search_limit() -> usize {
    DEFAULT_SEARCH_LIMIT
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Session,
    #[default]
    Lineage,
    Project,
    Global,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: Uuid,
    pub score: f32,
    pub kind: Kind,
    pub text: String,
    #[serde(default)]
    pub harness: String,
    pub session: String,
    pub ts: DateTime<Utc>,
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<HitExplanation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HitExplanation {
    pub fused_score: f32,
    pub normalized_fused_score: f32,
    pub question_factor: f32,
    pub absence_factor: f32,
    pub prose_command_factor: f32,
    pub recency: f32,
    pub identifier_bonus: f32,
    pub final_score: f32,
    pub recalled_demoted: bool,
    pub keyed_group: bool,
    pub narration_dropped: usize,
    pub duplicates_removed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestResponse {
    pub text: String,
    pub segments: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetRequest {
    pub harness: String,
    pub project: Option<String>,
    pub session: Option<String>,
    pub scope: ForgetScope,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgetScope {
    Session,
    Lineage,
    Project,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetResponse {
    pub deleted: usize,
    #[serde(default)]
    pub would_delete: usize,
    #[serde(default)]
    pub sessions: Vec<SessionKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub qdrant: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ingest_example_round_trips() {
        let example = json!({
            "harness": "opencode",
            "project": "proj_123",
            "session": "ses_abc",
            "items": [
                {
                    "source_id": "msg_1",
                    "ts": "2026-11-18T10:00:00Z",
                    "role": "user",
                    "text": "...",
                    "injected": false,
                    "kind_hint": null,
                    "tool": null
                },
                {
                    "source_id": "msg_2:tool:call_7",
                    "ts": "2026-11-18T10:00:05Z",
                    "role": "tool",
                    "text": "",
                    "injected": false,
                    "kind_hint": null,
                    "tool": {
                        "name": "edit",
                        "input": { "filePath": "src/a.rs" },
                        "output": "...",
                        "ok": true
                    }
                }
            ]
        });
        let request: IngestRequest = serde_json::from_value(example.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), example);
    }

    #[test]
    fn defaults_are_applied_when_fields_are_absent() {
        let search: SearchRequest = serde_json::from_value(json!({
            "harness": "h", "project": "p", "session": "s", "query": "q"
        }))
        .unwrap();
        assert_eq!(search.scope, Scope::Lineage);
        assert_eq!(search.k, DEFAULT_SEARCH_LIMIT);
        assert!(search.exclude_sources.is_empty());
        let session: SessionRecord = serde_json::from_value(json!({
            "harness": "h", "project": "p", "session": "s"
        }))
        .unwrap();
        assert_eq!(session.retention, Retention::Continuation);
        let item: IngestItem = serde_json::from_value(json!({
            "source_id": "s", "ts": "2026-11-18T10:00:00Z", "role": "user"
        }))
        .unwrap();
        assert!(item.text.is_empty());
        assert!(!item.injected);
        let hit: SearchHit = serde_json::from_value(json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "score": 1.0, "kind": "decision", "text": "text",
            "session": "s", "ts": "2026-11-18T10:00:00Z", "path": null
        }))
        .unwrap();
        assert!(hit.harness.is_empty());
        let ingest: IngestResponse =
            serde_json::from_value(json!({"segments": 1, "skipped": 0})).unwrap();
        assert_eq!(ingest.duplicates, 0);
        let continuation: ContinuationRecord = serde_json::from_value(json!({
            "project": "p", "parent_harness": "h", "parent_session": "s",
            "target_harness": null, "created": "2026-11-18T10:00:00Z"
        }))
        .unwrap();
        assert_eq!(continuation.claimed_by, None);
        assert_eq!(continuation.claimed_at, None);
    }

    #[test]
    fn digest_budget_uses_default_and_clamps_explicit_values() {
        assert_eq!(resolve_digest_budget(None), DEFAULT_DIGEST_BUDGET);
        assert_eq!(resolve_digest_budget(Some(0)), MIN_DIGEST_BUDGET);
        assert_eq!(
            resolve_digest_budget(Some(MIN_DIGEST_BUDGET)),
            MIN_DIGEST_BUDGET
        );
        assert_eq!(
            resolve_digest_budget(Some(MAX_DIGEST_BUDGET)),
            MAX_DIGEST_BUDGET
        );
        assert_eq!(resolve_digest_budget(Some(usize::MAX)), MAX_DIGEST_BUDGET);
    }

    #[test]
    fn enums_use_snake_case_and_roles_reject_reasoning() {
        assert_eq!(
            serde_json::to_value(Kind::FileChange).unwrap(),
            "file_change"
        );
        assert_eq!(serde_json::to_value(Kind::Reasoning).unwrap(), "reasoning");
        assert_eq!(
            serde_json::from_str::<Kind>("\"reasoning\"").unwrap(),
            Kind::Reasoning
        );
        assert_eq!(serde_json::to_value(Scope::Global).unwrap(), "global");
        assert_eq!(serde_json::to_value(Retention::Keep).unwrap(), "keep");
        assert!(serde_json::from_str::<Role>("\"reasoning\"").is_err());
    }

    #[test]
    fn key_fields_are_optional_and_omitted_when_absent() {
        let without = json!({
            "source_id": "m", "ts": "2026-11-18T10:00:00Z", "role": "assistant",
            "text": "t", "kind_hint": null, "tool": null
        });
        let parsed: IngestItem = serde_json::from_value(without).unwrap();
        assert_eq!(parsed.key, None);
        assert!(serde_json::to_value(&parsed).unwrap().get("key").is_none());
        let with = json!({
            "source_id": "m", "ts": "2026-11-18T10:00:00Z", "role": "assistant",
            "text": "t", "key": "release.codename", "kind_hint": "decision", "tool": null
        });
        let parsed: IngestItem = serde_json::from_value(with).unwrap();
        assert_eq!(parsed.key.as_deref(), Some("release.codename"));
        let response: IngestResponse =
            serde_json::from_value(json!({"segments": 1, "skipped": 0})).unwrap();
        assert!(response.keys.is_empty());
        assert!(
            serde_json::to_value(&response)
                .unwrap()
                .get("keys")
                .is_none()
        );
        let hit: SearchHit = serde_json::from_value(json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "score": 1.0, "kind": "decision", "text": "text",
            "session": "s", "ts": "2026-11-18T10:00:00Z", "path": null
        }))
        .unwrap();
        assert_eq!(hit.key, None);
        assert!(!hit.superseded);
        let value = serde_json::to_value(&hit).unwrap();
        assert!(value.get("key").is_none() && value.get("superseded").is_none());
    }

    #[test]
    fn recalled_field_is_optional_and_omitted_when_false() {
        let without = json!({
            "source_id": "m", "ts": "2026-11-18T10:00:00Z", "role": "assistant",
            "text": "t", "kind_hint": null, "tool": null
        });
        let parsed: IngestItem = serde_json::from_value(without).unwrap();
        assert!(!parsed.recalled);
        assert!(
            serde_json::to_value(&parsed)
                .unwrap()
                .get("recalled")
                .is_none()
        );
        let with = json!({
            "source_id": "m", "ts": "2026-11-18T10:00:00Z", "role": "assistant",
            "text": "t", "recalled": true, "kind_hint": null, "tool": null
        });
        let parsed: IngestItem = serde_json::from_value(with).unwrap();
        assert!(parsed.recalled);
        assert_eq!(serde_json::to_value(&parsed).unwrap()["recalled"], true);
    }

    #[test]
    fn reasoning_field_is_optional_and_omitted_when_false() {
        let without = json!({
            "source_id": "m", "ts": "2026-11-18T10:00:00Z", "role": "assistant",
            "text": "t", "kind_hint": null, "tool": null
        });
        let parsed: IngestItem = serde_json::from_value(without).unwrap();
        assert!(!parsed.reasoning);
        assert!(
            serde_json::to_value(&parsed)
                .unwrap()
                .get("reasoning")
                .is_none()
        );
        let with: IngestItem = serde_json::from_value(json!({
            "source_id": "m", "ts": "2026-11-18T10:00:00Z", "role": "assistant",
            "text": "t", "reasoning": true, "kind_hint": null, "tool": null
        }))
        .unwrap();
        assert!(with.reasoning);
    }

    #[test]
    fn ingest_item_without_reasoning_keeps_legacy_serialization() {
        let item = IngestItem {
            source_id: "m".into(),
            ts: "2026-11-18T10:00:00Z".parse().unwrap(),
            role: Role::Assistant,
            text: "t".into(),
            injected: false,
            recalled: false,
            reasoning: false,
            key: None,
            kind_hint: None,
            tool: None,
        };
        let value = serde_json::to_value(item).unwrap();
        assert!(value.get("reasoning").is_none());
        assert_eq!(
            serde_json::to_string(&value).unwrap(),
            r#"{"injected":false,"kind_hint":null,"role":"assistant","source_id":"m","text":"t","tool":null,"ts":"2026-11-18T10:00:00Z"}"#
        );
    }

    #[test]
    fn ingest_with_recall_flattens_legacy_request_and_defaults_recall() {
        let value = json!({
            "harness": "h",
            "project": "p",
            "session": "s",
            "items": [],
            "recall": [{ "source_ids": ["u"], "text": "reference" }]
        });
        let request: IngestWithRecall = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&request).unwrap(), value);
        let legacy: IngestWithRecall = serde_json::from_value(json!({
            "harness": "h", "project": "p", "session": "s", "items": []
        }))
        .unwrap();
        assert!(legacy.recall.is_empty());
    }

    #[test]
    fn recall_classification_is_per_assistant_and_ors_independent_references() {
        let mut request: IngestWithRecall = serde_json::from_value(json!({
            "harness": "h",
            "project": "p",
            "session": "s",
            "items": [
                {"source_id":"u","ts":"2026-11-18T10:00:00Z","role":"user","text":"question","kind_hint":null,"tool":null},
                {"source_id":"a1","ts":"2026-11-18T10:00:01Z","role":"assistant","text":"SQLite is the native backend and Docker uses legacy migration preserving keyed decisions and provenance.","kind_hint":null,"tool":null},
                {"source_id":"a2","ts":"2026-11-18T10:00:02Z","role":"assistant","text":"A totally unrelated long implementation about benchmark parsing and fixture validation across adapters.","kind_hint":null,"tool":null},
                {"source_id":"a3","ts":"2026-11-18T10:00:03Z","role":"assistant","text":"short","recalled":true,"kind_hint":null,"tool":null},
                {"source_id":"t","ts":"2026-11-18T10:00:04Z","role":"tool","text":"SQLite is the native backend","kind_hint":null,"tool":null},
                {"source_id":"a4","ts":"2026-11-18T10:00:05Z","role":"assistant","text":"unmatched short text"}
            ],
            "recall": [
                {"source_ids":["a1","a2"],"text":"OpenCode supports verified echo provenance and request batching."},
                {"source_ids":["a1","a2"],"text":"SQLite is the native backend and Docker uses legacy migration preserving keyed decisions and provenance."}
            ]
        }))
        .unwrap();
        let classified = request.clone().into_classified_request();
        assert!(classified.items[1].recalled);
        assert!(!classified.items[2].recalled);
        assert!(classified.items[3].recalled);
        assert!(!classified.items[0].recalled);
        assert!(!classified.items[4].recalled);
        assert!(!classified.items[5].recalled);
        assert_eq!(
            classified
                .items
                .iter()
                .map(|item| item.source_id.as_str())
                .collect::<Vec<_>>(),
            ["u", "a1", "a2", "a3", "t", "a4"]
        );

        request.recall = vec![RecallReference {
            source_ids: vec!["u".into(), "a2".into(), "t".into()],
            text: "  ".into(),
        }];
        let fallback = request.into_classified_request();
        assert!(!fallback.items[1].recalled);
        assert!(fallback.items[2].recalled);
        assert!(fallback.items[3].recalled);
        assert!(!fallback.items[0].recalled);
        assert!(!fallback.items[4].recalled);
        assert!(!fallback.items[5].recalled);
    }

    #[test]
    fn command_summary_requests_round_trip_with_optional_fields() {
        let minimal = json!({"harness": "h", "project": "p"});
        let parsed: PendingCommandsRequest = serde_json::from_value(minimal.clone()).unwrap();
        assert_eq!((parsed.since, parsed.limit), (None, None));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), minimal);
        let summaries = json!({
            "harness": "h", "project": "p",
            "summaries": [{"session": "s", "source_id": "c", "summary": "text"}]
        });
        let parsed: StoreCommandSummariesRequest =
            serde_json::from_value(summaries.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), summaries);
    }
}
