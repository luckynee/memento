use std::collections::{BTreeSet, HashMap, HashSet};

use memento_core::protocol::Kind;

use super::*;

const OLD_TEXT_MARKER: &str = "--- old\n";
const NEW_TEXT_MARKER: &str = "\n+++ new\n";
const WRITE_TOOL: &str = "write";
const MIN_REPLACED_TEXT_CHARS: usize = 8;

type TurnStart = (i64, u32);

pub struct FileEdit {
    pub path: String,
    pub replaced_text: String,
    pub ts: chrono::DateTime<chrono::Utc>,
}

impl SqliteStore {
    pub async fn supersede_edited_turns(
        &self,
        harness: &str,
        session: &str,
        edits: Vec<FileEdit>,
    ) -> Result<usize> {
        if edits.is_empty() {
            return Ok(0);
        }
        let harness = harness.to_owned();
        let session = session.to_owned();
        let file_change = kind_name(&Kind::FileChange)?;
        self.run(move |connection| {
            let transaction = connection
                .transaction()
                .context("starting SQLite edit supersession")?;
            let mut superseded_turns = BTreeSet::new();
            let mut turn_starts = HashMap::new();
            for edit in &edits {
                let replaced = edit.replaced_text.trim();
                if replaced.chars().filter(|character| !character.is_whitespace()).count()
                    < MIN_REPLACED_TEXT_CHARS
                {
                    continue;
                }
                let edited_at = (edit.ts.timestamp(), edit.ts.timestamp_subsec_nanos());
                let current_turn = cached_turn_start(
                    &transaction,
                    &harness,
                    &session,
                    edited_at,
                    &mut turn_starts,
                )?;
                let mut matching_writes = Vec::new();
                for (written_at, written) in written_texts(
                    &transaction,
                    &harness,
                    &session,
                    &file_change,
                    &edit.path,
                    edited_at,
                )? {
                    if !written.iter().any(|text| text.contains(replaced)) {
                        continue;
                    }
                    if let Some(turn) = cached_turn_start(
                        &transaction,
                        &harness,
                        &session,
                        written_at,
                        &mut turn_starts,
                    )? {
                        matching_writes.push((written_at, turn));
                    }
                }
                let latest_written_turn = matching_writes
                    .into_iter()
                    .max_by_key(|(written_at, _)| *written_at)
                    .map(|(_, turn)| turn);
                if let Some(turn) = latest_written_turn
                    && Some(turn) != current_turn
                {
                    superseded_turns.insert(turn);
                }
            }
            let mut marked = 0;
            for turn in superseded_turns {
                let end = next_turn_start(&transaction, &harness, &session, turn)?
                    .unwrap_or((i64::MAX, u32::MAX));
                marked += transaction.execute(
                    "UPDATE segments SET edit_superseded=1 WHERE harness=?1 AND session=?2 AND (ts_seconds,ts_nanos)>=(?3,?4) AND (ts_seconds,ts_nanos)<(?5,?6) AND edit_superseded=0",
                    params![harness, session, turn.0, turn.1, end.0, end.1],
                )?;
            }
            transaction
                .commit()
                .context("committing SQLite edit supersession")?;
            Ok(marked)
        })
        .await
    }

    pub async fn edit_superseded_ids(&self, ids: Vec<Uuid>) -> Result<HashSet<Uuid>> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        self.run(move |connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT id FROM segments WHERE edit_superseded=1 AND id IN ({})",
                vec!["?"; ids.len()].join(",")
            ))?;
            let rows = statement.query_map(
                params_from_iter(ids.iter().map(ToString::to_string)),
                |row| row.get::<_, String>(0),
            )?;
            rows.map(|id| Ok(Uuid::parse_str(&id?)?)).collect()
        })
        .await
    }
}

fn cached_turn_start(
    connection: &Connection,
    harness: &str,
    session: &str,
    at: TurnStart,
    cache: &mut HashMap<TurnStart, Option<TurnStart>>,
) -> Result<Option<TurnStart>> {
    if let Some(turn) = cache.get(&at) {
        return Ok(*turn);
    }
    let turn = turn_start(connection, harness, session, at)?;
    cache.insert(at, turn);
    Ok(turn)
}

fn turn_start(
    connection: &Connection,
    harness: &str,
    session: &str,
    at: TurnStart,
) -> Result<Option<TurnStart>> {
    let mut statement = connection.prepare_cached(
        "SELECT ts_seconds,ts_nanos FROM segments WHERE harness=?1 AND session=?2 AND source_role='user' AND (ts_seconds,ts_nanos)<=(?3,?4) ORDER BY ts_seconds DESC,ts_nanos DESC LIMIT 1",
    )?;
    let mut rows = statement.query(params![harness, session, at.0, at.1])?;
    rows.next()?
        .map(|row| Ok((row.get(0)?, row.get(1)?)))
        .transpose()
}

fn next_turn_start(
    connection: &Connection,
    harness: &str,
    session: &str,
    after: TurnStart,
) -> Result<Option<TurnStart>> {
    let mut statement = connection.prepare_cached(
        "SELECT ts_seconds,ts_nanos FROM segments WHERE harness=?1 AND session=?2 AND source_role='user' AND (ts_seconds,ts_nanos)>(?3,?4) ORDER BY ts_seconds,ts_nanos LIMIT 1",
    )?;
    let mut rows = statement.query(params![harness, session, after.0, after.1])?;
    rows.next()?
        .map(|row| Ok((row.get(0)?, row.get(1)?)))
        .transpose()
}

fn written_texts(
    connection: &Connection,
    harness: &str,
    session: &str,
    file_change: &str,
    path: &str,
    before: TurnStart,
) -> Result<Vec<(TurnStart, Vec<String>)>> {
    let mut statement = connection.prepare_cached(
        "SELECT source_id,text,ts_seconds,ts_nanos FROM segments WHERE harness=?1 AND session=?2 AND kind=?3 AND path=?4 AND (ts_seconds,ts_nanos)<(?5,?6) ORDER BY source_id,chunk_index",
    )?;
    let rows = statement
        .query_map(
            params![harness, session, file_change, path, before.0, before.1],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    (row.get::<_, i64>(2)?, row.get::<_, u32>(3)?),
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut written = Vec::new();
    for chunks in rows.chunk_by(|left, right| left.0 == right.0) {
        let Some((_, first, written_at)) = chunks.first() else {
            continue;
        };
        let (header, body) = first.split_once('\n').unwrap_or((first, ""));
        let texts = if body.starts_with(OLD_TEXT_MARKER) {
            new_side_texts(chunks.iter().map(|(_, text, _)| text.as_str()))
        } else if header
            .split_whitespace()
            .next()
            .is_some_and(|tool| tool.eq_ignore_ascii_case(WRITE_TOOL))
        {
            std::iter::once(body.to_owned())
                .chain(chunks.iter().skip(1).map(|(_, text, _)| text.clone()))
                .collect()
        } else {
            Vec::new()
        };
        if !texts.is_empty() {
            written.push((*written_at, texts));
        }
    }
    Ok(written)
}

fn new_side_texts<'a>(chunks: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut texts = Vec::new();
    let mut in_new_side = false;
    for chunk in chunks {
        if in_new_side {
            texts.push(chunk.to_owned());
        } else if let Some((_, new_side)) = chunk.split_once(NEW_TEXT_MARKER) {
            texts.push(new_side.to_owned());
            in_new_side = true;
        }
    }
    texts
}
