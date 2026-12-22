use std::collections::HashSet;

use chrono::{DateTime, Utc};
use memento_core::{
    digest::merge_chunks_with_memory_policy,
    policy::MemoryPolicy,
    protocol::{CommandSummaryItem, Kind, PendingCommand, PendingCommandsResponse},
    segment::strip_command_header,
};

use super::*;

const COMMAND_SUMMARY_MAX_CHARS: usize = 400;
const PENDING_COMMAND_MAX_CHARS: usize = 4_500;

pub(crate) struct PendingCommandFilter {
    pub harness: String,
    pub project: String,
    pub since: Option<DateTime<Utc>>,
    pub limit: usize,
    pub excluded: HashSet<(String, String)>,
}

impl SqliteStore {
    pub(crate) async fn pending_commands(
        &self,
        filter: PendingCommandFilter,
    ) -> Result<PendingCommandsResponse> {
        self.run(move |connection| {
            let mut statement = connection.prepare(
                "SELECT session, source_id FROM segments
                WHERE harness=?1 AND project=?2 AND kind='command'
                GROUP BY session, source_id
                HAVING MIN(chunk_index)=0 AND COUNT(*)>COUNT(summary) AND (?3 IS NULL OR MAX(ts_seconds)>=?3)
                ORDER BY MAX(ts_seconds) DESC, MAX(ts_nanos) DESC, session, source_id",
            )?;
            let mut items = statement
                .query_map(
                    params![
                        filter.harness,
                        filter.project,
                        filter.since.map(|since| since.timestamp())
                    ],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            items.retain(|item| !filter.excluded.contains(item));
            let remaining = items.len().saturating_sub(filter.limit);
            items.truncate(filter.limit);
            let commands = items
                .into_iter()
                .map(|(session, source_id)| {
                    let text =
                        command_text(connection, &filter.harness, &filter.project, &session, &source_id)?;
                    Ok(PendingCommand {
                        session,
                        source_id,
                        text,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(PendingCommandsResponse {
                commands,
                remaining,
            })
        })
        .await
    }

    pub(crate) async fn store_command_summaries(
        &self,
        harness: String,
        project: String,
        mut summaries: Vec<CommandSummaryItem>,
    ) -> Result<usize> {
        for item in &mut summaries {
            item.summary = normalize_command_summary(&item.summary);
        }
        self.run(move |connection| {
            let transaction = connection.transaction()?;
            let mut stored = Vec::with_capacity(summaries.len());
            for item in summaries {
                let changed = transaction.execute(
                    "UPDATE segments SET summary=?1 WHERE harness=?2 AND project=?3 AND session=?4 AND source_id=?5 AND kind='command'",
                    params![item.summary, harness, project, item.session, item.source_id],
                )?;
                if changed > 0 {
                    stored.push(item);
                }
            }
            transaction.commit()?;
            for item in &stored {
                connection.summarize_dense_cache_command(&harness, &project, item);
            }
            Ok(stored.len())
        })
        .await
    }
}

fn command_text(
    connection: &Connection,
    harness: &str,
    project: &str,
    session: &str,
    source_id: &str,
) -> Result<String> {
    let mut statement = connection.prepare_cached(
        "SELECT chunk_index, text FROM segments WHERE harness=?1 AND project=?2 AND session=?3 AND source_id=?4 AND kind='command' ORDER BY chunk_index",
    )?;
    let chunks = statement
        .query_map(params![harness, project, session, source_id], |row| {
            Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let bodies = chunks
        .iter()
        .map(|(index, text)| strip_command_header(Kind::Command, *index, text))
        .collect::<Vec<_>>();
    Ok(shorten_command(&merge_chunks_with_memory_policy(
        &bodies,
        &MemoryPolicy::default(),
    )))
}

fn normalize_command_summary(summary: &str) -> String {
    let collapsed = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let shortened: String = collapsed.chars().take(COMMAND_SUMMARY_MAX_CHARS).collect();
    shortened.trim_end().to_owned()
}

fn shorten_command(text: &str) -> String {
    let length = text.chars().count();
    if length <= PENDING_COMMAND_MAX_CHARS {
        return text.to_owned();
    }
    let half = PENDING_COMMAND_MAX_CHARS / 2;
    let start: String = text.chars().take(half).collect();
    let end: String = text.chars().skip(length - half).collect();
    format!("{start}\n...\n{end}")
}
