use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use memento_core::{lineage::SessionKey, protocol::SessionRecord};
use rusqlite::{Connection, OpenFlags, params};
use uuid::Uuid;

use super::pairs::{CalibrationSegment, ParentLinks};
use crate::{sqlite_store::vector_blob_bytes, store::prose_kind};

const SUPPORTED_SCHEMA_VERSION: u32 = 10;
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const FLOAT_BYTES: usize = std::mem::size_of::<f32>();

pub struct StoreSnapshot {
    pub segments: Vec<CalibrationSegment>,
    pub parents: ParentLinks,
    pub segments_by_model: BTreeMap<String, u64>,
    pub dimensions: Option<usize>,
    pub other_dimension_segments: u64,
}

pub fn open_read_only(path: &Path) -> Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("opening SQLite database {} read-only", path.display()))?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection
        .pragma_update(None, "query_only", true)
        .context("enabling SQLite query-only mode")?;
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .context("reading SQLite schema version")?;
    ensure!(
        version == SUPPORTED_SCHEMA_VERSION,
        "SQLite schema version {version} is not supported by calibrate; start the daemon once to upgrade it"
    );
    Ok(connection)
}

pub fn read_snapshot(
    connection: &mut Connection,
    model: &str,
    project: Option<&str>,
) -> Result<StoreSnapshot> {
    let transaction = connection
        .transaction()
        .context("starting SQLite read transaction")?;
    let segments_by_model = count_by_model(&transaction, project)?;
    let blob_lengths = count_blob_lengths(&transaction, model, project)?;
    let dimensions = dominant_dimensions(&blob_lengths);
    let other_dimension_segments = blob_lengths
        .iter()
        .filter(|(length, _)| Some(**length) != dimensions.map(vector_blob_bytes))
        .map(|(_, count)| count)
        .sum();
    let segments = match dimensions {
        Some(dimensions) => load_segments(&transaction, model, dimensions, project)?,
        None => Vec::new(),
    };
    let parents = load_parents(&transaction)?;
    Ok(StoreSnapshot {
        segments,
        parents,
        segments_by_model,
        dimensions,
        other_dimension_segments,
    })
}

fn count_by_model(connection: &Connection, project: Option<&str>) -> Result<BTreeMap<String, u64>> {
    let mut statement = connection.prepare(
        "SELECT vector_model, count(*) FROM segments WHERE ?1 IS NULL OR project = ?1 GROUP BY vector_model",
    )?;
    statement
        .query_map([project], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .map(|row| {
            let (model, count) = row?;
            Ok((
                model,
                u64::try_from(count).context("invalid segment count")?,
            ))
        })
        .collect()
}

fn count_blob_lengths(
    connection: &Connection,
    model: &str,
    project: Option<&str>,
) -> Result<BTreeMap<usize, u64>> {
    let mut statement = connection.prepare(
        "SELECT length(vector), count(*) FROM segments WHERE vector_model = ?1 AND (?2 IS NULL OR project = ?2) GROUP BY length(vector)",
    )?;
    statement
        .query_map(params![model, project], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?
        .map(|row| {
            let (length, count) = row?;
            Ok((
                usize::try_from(length).context("invalid vector length")?,
                u64::try_from(count).context("invalid segment count")?,
            ))
        })
        .collect()
}

pub fn dominant_dimensions(blob_lengths: &BTreeMap<usize, u64>) -> Option<usize> {
    blob_lengths
        .iter()
        .filter(|(length, _)| **length > 0 && length.is_multiple_of(FLOAT_BYTES))
        .max_by_key(|(length, count)| (**count, std::cmp::Reverse(**length)))
        .map(|(length, _)| length / FLOAT_BYTES)
}

fn load_segments(
    connection: &Connection,
    model: &str,
    dimensions: usize,
    project: Option<&str>,
) -> Result<Vec<CalibrationSegment>> {
    let blob_bytes = i64::try_from(vector_blob_bytes(dimensions)).context("invalid dimensions")?;
    let mut statement = connection.prepare(
        "SELECT id,harness,project,session,kind,text,source_id,chunk_index,ts,key,source_role,provenance,vector FROM segments
        WHERE vector_model = ?1 AND length(vector) = ?2 AND (?3 IS NULL OR project = ?3) ORDER BY id",
    )?;
    let mut rows = statement.query(params![model, blob_bytes, project])?;
    let mut segments = Vec::new();
    while let Some(row) = rows.next()? {
        let kind = serde_json::from_value(serde_json::Value::String(row.get(4)?))
            .context("parsing stored segment kind")?;
        let key: Option<String> = row.get(9)?;
        if key.is_none() && !prose_kind(kind) {
            continue;
        }
        let ts: String = row.get(8)?;
        let blob: Vec<u8> = row.get(12)?;
        segments.push(CalibrationSegment {
            id: Uuid::parse_str(&row.get::<_, String>(0)?).context("parsing segment id")?,
            harness: row.get(1)?,
            project: row.get(2)?,
            session: row.get(3)?,
            kind,
            text: row.get(5)?,
            source_id: row.get(6)?,
            chunk_index: row.get(7)?,
            ts: ts.parse().context("parsing segment timestamp")?,
            key,
            source_role: row.get(10)?,
            provenance: row.get(11)?,
            vector: blob
                .as_chunks::<FLOAT_BYTES>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect(),
        });
    }
    Ok(segments)
}

fn load_parents(connection: &Connection) -> Result<ParentLinks> {
    let mut statement = connection.prepare("SELECT payload FROM sessions")?;
    let mut rows = statement.query([])?;
    let mut parents = ParentLinks::new();
    while let Some(row) = rows.next()? {
        let payload: String = row.get(0)?;
        let record: SessionRecord =
            serde_json::from_str(&payload).context("parsing stored session record")?;
        let Some(parent) = record.parent else {
            continue;
        };
        let child = SessionKey {
            harness: record.harness.clone(),
            session: record.session,
        };
        let parent = SessionKey {
            harness: record.parent_harness.unwrap_or(record.harness),
            session: parent,
        };
        parents.insert(child, (parent, record.parent_cutoff));
    }
    Ok(parents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dominant_dimensions_prefers_most_common_valid_length() {
        let lengths = BTreeMap::from([(1536, 10), (1024, 3), (7, 50)]);
        assert_eq!(dominant_dimensions(&lengths), Some(384));
        let tied = BTreeMap::from([(1536, 4), (1024, 4)]);
        assert_eq!(dominant_dimensions(&tied), Some(256));
        assert_eq!(dominant_dimensions(&BTreeMap::new()), None);
    }
}
