use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
};

use anyhow::{Context, Result, anyhow, ensure};
use memento_core::{
    equivalence::shingle_jaccard,
    lineage::{Ancestor, SessionKey},
    protocol::{CommandSummaryItem, ContinuationRecord, Kind, Role, SessionRecord},
    rerank::relevance::LEXICAL_STOPWORDS,
    segment::Segment,
};
use rusqlite::{Connection, params, params_from_iter, types::Value};
use uuid::Uuid;

use crate::{
    embed::{Embedder, LEGACY_EMBEDDING_MODEL},
    store::{
        CONTINUATION_NAMESPACE, SESSION_NAMESPACE, ScopeFilter, kind_name, prose_kind, role_name,
    },
};

pub(crate) use commands::PendingCommandFilter;

const LENGTH_CHECK_UNKNOWN: u8 = 0;
const LENGTH_CHECK_CLEAN: u8 = 1;
const LENGTH_CHECK_MISMATCHED: u8 = 2;
const PENDING_BY_MODEL: &str = "vector_model != ?1";
const PENDING_BY_MODEL_OR_LENGTH: &str = "(vector_model != ?1 OR length(vector) != ?2)";

pub struct SqliteStore {
    connection: Arc<Mutex<SqliteConnection>>,
    pub(crate) embedder: Arc<dyn Embedder>,
    path: PathBuf,
    length_check: AtomicU8,
}

pub(super) struct SqliteConnection {
    pub(super) connection: Connection,
    pub(super) dense_cache: Option<Vec<StoredSegment>>,
    pub(super) data_version: i64,
    pub(super) cache_generation: u64,
}

impl std::ops::Deref for SqliteConnection {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        &self.connection
    }
}

impl std::ops::DerefMut for SqliteConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.connection
    }
}

impl SqliteConnection {
    pub(super) fn invalidate_dense_cache(&mut self) {
        self.dense_cache = None;
        self.cache_generation = self.cache_generation.wrapping_add(1);
    }

    pub(super) fn upsert_dense_cache(&mut self, mut segment: StoredSegment) {
        self.cache_generation = self.cache_generation.wrapping_add(1);
        let Some(cache) = self.dense_cache.as_mut() else {
            return;
        };
        match cache.binary_search_by_key(&segment.segment.id, |entry| entry.segment.id) {
            Ok(index) => {
                segment.segment.recalled |= cache[index].segment.recalled;
                cache[index] = segment;
            }
            Err(index) => cache.insert(index, segment),
        }
    }

    pub(super) fn remove_dense_cache(&mut self, id: Uuid) {
        self.cache_generation = self.cache_generation.wrapping_add(1);
        let Some(cache) = self.dense_cache.as_mut() else {
            return;
        };
        if let Ok(index) = cache.binary_search_by_key(&id, |entry| entry.segment.id) {
            cache.remove(index);
        }
    }

    pub(super) fn mark_dense_cache_recalled(&mut self, id: Uuid) {
        self.cache_generation = self.cache_generation.wrapping_add(1);
        let Some(cache) = self.dense_cache.as_mut() else {
            return;
        };
        if let Ok(index) = cache.binary_search_by_key(&id, |entry| entry.segment.id) {
            cache[index].segment.recalled = true;
        }
    }

    pub(super) fn remove_stale_dense_cache_chunks(
        &mut self,
        harness: &str,
        session: &str,
        source_id: &str,
        count: u32,
    ) {
        self.cache_generation = self.cache_generation.wrapping_add(1);
        if let Some(cache) = self.dense_cache.as_mut() {
            cache.retain(|entry| {
                entry.segment.harness != harness
                    || entry.segment.session != session
                    || entry.segment.source_id != source_id
                    || entry.segment.chunk_index < count
            });
        }
    }

    pub(super) fn summarize_dense_cache_command(
        &mut self,
        harness: &str,
        project: &str,
        item: &CommandSummaryItem,
    ) {
        self.cache_generation = self.cache_generation.wrapping_add(1);
        for entry in self.dense_cache.iter_mut().flatten() {
            if entry.segment.kind == Kind::Command
                && entry.segment.harness == harness
                && entry.segment.project == project
                && entry.segment.session == item.session
                && entry.segment.source_id == item.source_id
            {
                entry.summary = Some(item.summary.clone());
            }
        }
    }

    pub(super) fn ensure_dense_cache(&mut self) -> Result<()> {
        Self::refresh_dense_cache(
            &mut self.dense_cache,
            &mut self.data_version,
            &mut self.cache_generation,
            &self.connection,
        )
    }

    fn refresh_dense_cache(
        dense_cache: &mut Option<Vec<StoredSegment>>,
        data_version: &mut i64,
        cache_generation: &mut u64,
        connection: &Connection,
    ) -> Result<()> {
        let version = connection
            .pragma_query_value(None, "data_version", |row| row.get(0))
            .context("checking SQLite data version")?;
        if dense_cache.is_none() || *data_version != version {
            *dense_cache = Some(load_segments(connection, &ScopeFilter::default())?);
            *data_version = version;
            *cache_generation = cache_generation.wrapping_add(1);
        }
        Ok(())
    }
}

impl SqliteStore {
    pub async fn sqlite(path: PathBuf, embedder: Arc<dyn Embedder>) -> Result<Self> {
        Self::open(path, embedder).await
    }

    pub async fn open(path: PathBuf, embedder: Arc<dyn Embedder>) -> Result<Self> {
        ensure!(
            embedder.dimensions() > 0,
            "embedding dimensions must be positive"
        );
        let database_path = path.clone();
        let connection = tokio::task::spawn_blocking(move || -> Result<Connection> {
            if path == std::path::Path::new(":memory:") {
                return Connection::open_in_memory().context("opening in-memory SQLite database");
            }
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating SQLite directory {}", parent.display()))?;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&path)
                    .map(|_| ())
                    .or_else(|error| {
                        if error.kind() == std::io::ErrorKind::AlreadyExists {
                            Ok(())
                        } else {
                            Err(error)
                        }
                    })
                    .with_context(|| format!("creating SQLite database {}", path.display()))?;
            }
            let connection = Connection::open(&path)
                .with_context(|| format!("opening SQLite database {}", path.display()))?;
            connection.busy_timeout(std::time::Duration::from_secs(5))?;
            connection.pragma_update(None, "journal_mode", "WAL")?;
            Ok(connection)
        })
        .await
        .context("joining SQLite initialization")??;
        Ok(Self {
            connection: Arc::new(Mutex::new(SqliteConnection {
                connection,
                dense_cache: None,
                data_version: 0,
                cache_generation: 0,
            })),
            embedder,
            path: database_path,
            length_check: AtomicU8::new(LENGTH_CHECK_UNKNOWN),
        })
    }

    pub(super) async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut SqliteConnection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let connection = Arc::clone(&self.connection);
        tokio::task::spawn_blocking(move || {
            let mut connection = connection
                .lock()
                .map_err(|_| anyhow!("SQLite connection lock poisoned"))?;
            operation(&mut connection)
        })
        .await
        .context("joining SQLite operation")?
    }

    pub async fn health(&self) -> Result<()> {
        self.run(|connection| {
            connection
                .query_row("SELECT 1", [], |_| Ok(()))
                .context("checking SQLite health")
        })
        .await
    }

    pub async fn embed_documents(&self, texts: Vec<String>) -> Result<Vec<Vec<f32>>> {
        self.embedder.embed_documents(texts).await
    }

    pub fn model_id(&self) -> &str {
        self.embedder.model_id()
    }

    pub fn dimensions(&self) -> usize {
        self.embedder.dimensions()
    }

    fn vector_blob_bytes(&self) -> Result<i64> {
        i64::try_from(vector_blob_bytes(self.dimensions())).context("invalid embedding dimensions")
    }

    async fn pending_values(&self) -> Result<(&'static str, Vec<Value>)> {
        let model_id = Value::Text(self.model_id().to_owned());
        if !self.needs_length_check().await? {
            return Ok((PENDING_BY_MODEL, vec![model_id]));
        }
        let blob_bytes = Value::Integer(self.vector_blob_bytes()?);
        Ok((PENDING_BY_MODEL_OR_LENGTH, vec![model_id, blob_bytes]))
    }

    async fn needs_length_check(&self) -> Result<bool> {
        match self.length_check.load(Ordering::Acquire) {
            LENGTH_CHECK_CLEAN => return Ok(false),
            LENGTH_CHECK_MISMATCHED => return Ok(true),
            _ => {}
        }
        let model_id = self.model_id().to_owned();
        let blob_bytes = self.vector_blob_bytes()?;
        let mismatched: bool = self
            .run(move |connection| {
                connection
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM segments WHERE vector_model = ?1 AND length(vector) != ?2)",
                        params![model_id, blob_bytes],
                        |row| row.get(0),
                    )
                    .context("checking stored vector dimensions")
            })
            .await?;
        let state = if mismatched {
            LENGTH_CHECK_MISMATCHED
        } else {
            LENGTH_CHECK_CLEAN
        };
        self.length_check.store(state, Ordering::Release);
        Ok(mismatched)
    }

    pub async fn reembed_pending(&self) -> Result<u64> {
        let (condition, values) = self.pending_values().await?;
        let checks_lengths = condition == PENDING_BY_MODEL_OR_LENGTH;
        let count = self
            .run(move |connection| {
                let count: i64 = connection
                    .query_row(
                        &format!("SELECT count(*) FROM segments WHERE {condition}"),
                        params_from_iter(values),
                        |row| row.get(0),
                    )
                    .context("counting pending SQLite embeddings")?;
                u64::try_from(count).context("invalid pending SQLite embedding count")
            })
            .await?;
        if checks_lengths && count == 0 {
            self.length_check
                .store(LENGTH_CHECK_CLEAN, Ordering::Release);
        }
        Ok(count)
    }

    pub async fn reembed_batch(&self, batch_size: usize) -> Result<usize> {
        ensure!(batch_size > 0, "re-embedding batch size must be positive");
        let batch_size = i64::try_from(batch_size).context("invalid re-embedding batch size")?;
        let model_id = self.model_id().to_owned();
        let dimensions = self.dimensions();
        let blob_bytes = self.vector_blob_bytes()?;
        let (condition, mut values) = self.pending_values().await?;
        values.push(Value::Integer(batch_size));
        let limit_index = values.len();
        let rows = self.run(move |connection| {
            let mut statement = connection.prepare(&format!(
                "SELECT id,text,embed_context FROM segments WHERE {condition} ORDER BY ts_seconds DESC,ts_nanos DESC,id LIMIT ?{limit_index}",
            ))?;
            let rows = statement
                .query_map(params_from_iter(values), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await?;
        if rows.is_empty() {
            return Ok(0);
        }
        let plain_rows = rows
            .iter()
            .filter(|(_, _, question)| question.is_some())
            .count();
        let texts = rows
            .iter()
            .map(|(_, text, question)| match question {
                Some(question) => question_embedding_text(question, text),
                None => text.clone(),
            })
            .chain(
                rows.iter()
                    .filter(|(_, _, question)| question.is_some())
                    .map(|(_, text, _)| text.clone()),
            )
            .collect::<Vec<_>>();
        let mut vectors = self
            .embedder
            .embed_documents(texts)
            .await
            .context("embedding pending SQLite segments")?;
        ensure!(
            vectors.len() == rows.len() + plain_rows,
            "embedder returned incorrect vector count"
        );
        let mut plain_vectors = vectors.split_off(rows.len()).into_iter();
        let rows = rows
            .into_iter()
            .zip(vectors)
            .map(|((id, text, question), vector)| {
                let plain_vector = question.is_some().then(|| plain_vectors.next()).flatten();
                (id, text, question, vector, plain_vector)
            })
            .collect::<Vec<_>>();
        self.run(move |connection| {
            let transaction = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let data_version: i64 = transaction.pragma_query_value(None, "data_version", |row| row.get(0))?;
            let mut changed = Vec::new();
            for (id, text, question, vector, plain_vector) in rows {
                ensure!(vector.len() == dimensions, "embedder returned incorrect vector dimensions");
                ensure!(
                    plain_vector.as_ref().is_none_or(|plain| plain.len() == dimensions),
                    "embedder returned incorrect vector dimensions"
                );
                if transaction.execute(
                    "UPDATE segments SET vector=?1,vector_model=?2,plain_vector=?6 WHERE id=?3 AND text=?4 AND embed_context IS ?7 AND (vector_model!=?2 OR length(vector)!=?5)",
                    params![vector_bytes(&vector), model_id, id, text, blob_bytes, plain_vector.as_deref().map(vector_bytes), question],
                )? > 0 {
                    changed.push((Uuid::parse_str(&id)?, vector, plain_vector));
                }
            }
            transaction.commit().context("committing SQLite re-embedding")?;
            if connection.data_version != data_version {
                connection.invalidate_dense_cache();
            } else if let Some(cache) = connection.dense_cache.as_mut() {
                connection.cache_generation = connection.cache_generation.wrapping_add(1);
                for (id, vector, plain_vector) in &changed {
                    if let Ok(index) =
                        cache.binary_search_by_key(id, |entry| entry.segment.id)
                    {
                        cache[index].vector.clone_from(vector);
                        cache[index].vector_norm = vector_norm(vector);
                        cache[index].vector_model.clone_from(&model_id);
                        if prose_kind(cache[index].segment.kind) {
                            cache[index].plain_vector.clone_from(plain_vector);
                        }
                    } else {
                        connection.invalidate_dense_cache();
                        break;
                    }
                }
            }
            Ok(changed.len())
        }).await
    }
}

pub(crate) mod commands;
pub(crate) mod edits;
pub(crate) mod schema;
pub(crate) mod search;
pub(crate) mod segments;
pub(crate) mod sessions;

pub(super) fn write_backup(
    connection: &Connection,
    path: &std::path::Path,
    suffix: &str,
) -> Result<()> {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(suffix);
    let backup = PathBuf::from(backup);
    let mut temporary = backup.as_os_str().to_os_string();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    temporary.push(format!(".{}.{nonce}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&temporary)
            .with_context(|| format!("creating SQLite backup {}", temporary.display()))?;
        connection
            .execute("VACUUM INTO ?1", [temporary.to_string_lossy().as_ref()])
            .with_context(|| format!("backing up SQLite database to {}", temporary.display()))?;
        std::fs::rename(&temporary, &backup)
            .with_context(|| format!("installing SQLite backup {}", backup.display()))?;
        Ok(())
    })();
    let _ = std::fs::remove_file(temporary);
    result
}

pub(super) fn validate_filter(filter: &ScopeFilter) -> Result<()> {
    if let Some(sessions) = &filter.sessions {
        ensure!(
            !sessions.is_empty(),
            "empty session filter would match nothing"
        );
    }
    if let Some(lineage) = &filter.lineage {
        ensure!(
            !lineage.is_empty(),
            "empty lineage filter would match nothing"
        );
    }
    if let Some(kinds) = &filter.kinds {
        ensure!(!kinds.is_empty(), "empty kind filter would match nothing");
    }
    Ok(())
}

pub(super) fn sql_filter(filter: &ScopeFilter) -> Result<(String, Vec<Value>)> {
    validate_filter(filter)?;
    let mut clauses = vec!["1".to_owned()];
    let mut values = Vec::new();
    for (column, value) in [
        ("harness", &filter.harness),
        ("project", &filter.project),
        ("session", &filter.session),
    ] {
        if let Some(value) = value {
            clauses.push(format!("{column} = ?"));
            values.push(Value::Text(value.clone()));
        }
    }
    if let Some(sessions) = &filter.sessions {
        let mut pairs = Vec::new();
        for session in sessions {
            pairs.push("(harness = ? AND session = ?)");
            values.push(Value::Text(session.harness.clone()));
            values.push(Value::Text(session.session.clone()));
        }
        clauses.push(format!("({})", pairs.join(" OR ")));
    }
    if let Some(lineage) = &filter.lineage {
        let mut pairs = Vec::new();
        for ancestor in lineage {
            let mut pair = "(harness = ? AND session = ?".to_owned();
            values.push(Value::Text(ancestor.key.harness.clone()));
            values.push(Value::Text(ancestor.key.session.clone()));
            if let Some(cutoff) = ancestor.cutoff {
                pair.push_str(" AND (ts_seconds < ? OR (ts_seconds = ? AND ts_nanos <= ?))");
                values.push(Value::Integer(cutoff.timestamp()));
                values.push(Value::Integer(cutoff.timestamp()));
                values.push(Value::Integer(i64::from(cutoff.timestamp_subsec_nanos())));
            }
            pair.push(')');
            pairs.push(pair);
        }
        clauses.push(format!("({})", pairs.join(" OR ")));
    }
    if let Some(kinds) = &filter.kinds {
        clauses.push(format!("kind IN ({})", vec!["?"; kinds.len()].join(",")));
        for kind in kinds {
            values.push(Value::Text(kind_name(kind)?));
        }
    }
    if !filter.hidden_sessions.is_empty() {
        let pairs = filter
            .hidden_sessions
            .iter()
            .flat_map(|(harness, sessions)| {
                sessions
                    .iter()
                    .map(move |session| (harness.as_str(), session.as_str()))
            })
            .collect::<Vec<_>>();
        clauses.push(
            "(segments.harness, segments.session) NOT IN (SELECT json_extract(pair.value, '$[0]'), json_extract(pair.value, '$[1]') FROM json_each(?) AS pair)"
                .to_owned(),
        );
        values.push(Value::Text(serde_json::to_string(&pairs)?));
    }
    Ok((clauses.join(" AND "), values))
}

pub(super) fn matches_filter(segment: &Segment, filter: &ScopeFilter) -> bool {
    filter
        .harness
        .as_ref()
        .is_none_or(|value| value == &segment.harness)
        && filter
            .project
            .as_ref()
            .is_none_or(|value| value == &segment.project)
        && filter
            .session
            .as_ref()
            .is_none_or(|value| value == &segment.session)
        && filter.sessions.as_ref().is_none_or(|sessions| {
            sessions.iter().any(|session| {
                session.harness == segment.harness && session.session == segment.session
            })
        })
        && filter.lineage.as_ref().is_none_or(|lineage| {
            lineage.iter().any(|ancestor| {
                ancestor.key.harness == segment.harness
                    && ancestor.key.session == segment.session
                    && ancestor.cutoff.is_none_or(|cutoff| segment.ts <= cutoff)
            })
        })
        && filter
            .kinds
            .as_ref()
            .is_none_or(|kinds| kinds.contains(&segment.kind))
        && filter
            .hidden_sessions
            .get(segment.harness.as_str())
            .is_none_or(|sessions| !sessions.contains(segment.session.as_str()))
}

pub(crate) fn vector_blob_bytes(dimensions: usize) -> usize {
    dimensions * std::mem::size_of::<f32>()
}

pub(super) struct StoredSegment {
    pub(super) segment: Segment,
    pub(super) opening: Option<String>,
    pub(super) summary: Option<String>,
    pub(super) vector: Vec<f32>,
    pub(super) vector_norm: f32,
    pub(super) source_role: Option<String>,
    pub(super) provenance: Option<String>,
    pub(super) vector_model: String,
    pub(super) plain_vector: Option<Vec<f32>>,
}

#[derive(Clone, Copy)]
pub(super) struct QuestionEmbedding<'a> {
    pub(super) question: &'a str,
    pub(super) plain_vector: &'a [f32],
}

pub(super) fn question_embedding_text(question: &str, text: &str) -> String {
    format!("User asked: {question}\n{text}")
}

pub(super) fn vector_bytes(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

pub(super) fn write_segment(
    connection: &Connection,
    segment: &Segment,
    vector: &[f32],
    question: Option<QuestionEmbedding<'_>>,
    role: Option<&str>,
    model_id: &str,
) -> Result<(Option<String>, Option<String>)> {
    let vector = vector_bytes(vector);
    let embed_context = question.map(|question| question.question);
    let plain_vector = question.map(|question| vector_bytes(question.plain_vector));
    let paths = serde_json::to_string(&segment.paths)?;
    let provenance = role.map(|_| segment.tool.as_deref().unwrap_or_default());
    let (opening, summary): (Option<String>, Option<String>) = connection.query_row(
        "INSERT INTO segments(id,harness,project,session,kind,text,source_id,chunk_index,ts,ts_seconds,ts_nanos,tool,path,paths,source_role,provenance,vector,vector_model,recalled,key,embed_context,plain_vector,opening,summary)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,CASE WHEN ?5='command' AND ?8>0 THEN (SELECT substr(first.text,1,?23) FROM segments AS first WHERE first.harness=?2 AND first.session=?4 AND first.source_id=?7 AND first.chunk_index=0) END,NULL)
        ON CONFLICT(id) DO UPDATE SET harness=excluded.harness,project=excluded.project,session=excluded.session,kind=excluded.kind,text=excluded.text,source_id=excluded.source_id,chunk_index=excluded.chunk_index,ts=excluded.ts,ts_seconds=excluded.ts_seconds,ts_nanos=excluded.ts_nanos,tool=excluded.tool,path=excluded.path,paths=excluded.paths,source_role=excluded.source_role,provenance=excluded.provenance,vector=excluded.vector,vector_model=excluded.vector_model,recalled=MAX(segments.recalled,excluded.recalled),key=excluded.key,embed_context=excluded.embed_context,plain_vector=excluded.plain_vector,opening=excluded.opening,summary=CASE WHEN segments.text=excluded.text THEN segments.summary END
        RETURNING opening,summary",
        params![segment.id.to_string(), segment.harness, segment.project, segment.session, kind_name(&segment.kind)?, segment.text, segment.source_id, segment.chunk_index, segment.ts.to_rfc3339(), segment.ts.timestamp(), segment.ts.timestamp_subsec_nanos(), segment.tool, segment.path, paths, role, provenance, vector, model_id, segment.recalled, segment.key, embed_context, plain_vector, schema::COMMAND_OPENING_CHARS],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).context("upserting SQLite segment")?;
    Ok((opening, summary))
}

pub(super) fn load_segments(
    connection: &Connection,
    filter: &ScopeFilter,
) -> Result<Vec<StoredSegment>> {
    let (condition, values) = sql_filter(filter)?;
    load_segments_where(connection, &condition, values)
}

pub(super) fn load_segments_where(
    connection: &Connection,
    condition: &str,
    values: Vec<Value>,
) -> Result<Vec<StoredSegment>> {
    let sql = format!(
        "SELECT id,harness,project,session,kind,text,source_id,chunk_index,ts,tool,path,paths,source_role,provenance,vector,vector_model,recalled,key,plain_vector,opening,summary FROM segments WHERE {condition} ORDER BY id"
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(params_from_iter(values), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, String>(6)?,
            row.get::<_, u32>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, Option<String>>(9)?,
            row.get::<_, Option<String>>(10)?,
            row.get::<_, String>(11)?,
            row.get::<_, Option<String>>(12)?,
            row.get::<_, Option<String>>(13)?,
            row.get::<_, Vec<u8>>(14)?,
            row.get::<_, String>(15)?,
            row.get::<_, bool>(16)?,
            row.get::<_, Option<String>>(17)?,
            row.get::<_, Option<Vec<u8>>>(18)?,
            row.get::<_, Option<String>>(19)?,
            row.get::<_, Option<String>>(20)?,
        ))
    })?;
    rows.map(|row| {
        let (
            id,
            harness,
            project,
            session,
            kind,
            text,
            source_id,
            chunk_index,
            ts,
            tool,
            path,
            paths,
            source_role,
            provenance,
            vector,
            vector_model,
            recalled,
            key,
            plain_vector,
            opening,
            summary,
        ) = row?;
        ensure!(
            vector.len().is_multiple_of(std::mem::size_of::<f32>()),
            "invalid SQLite vector length"
        );
        let vector = vector
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect::<Vec<_>>();
        let vector_norm = vector_norm(&vector);
        let kind = serde_json::from_value(serde_json::Value::String(kind))?;
        let plain_vector = if prose_kind(kind) {
            plain_vector
                .map(|bytes| {
                    ensure!(
                        bytes.len().is_multiple_of(std::mem::size_of::<f32>()),
                        "invalid SQLite plain vector length"
                    );
                    Ok::<_, anyhow::Error>(
                        bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|chunk| f32::from_le_bytes(*chunk))
                            .collect(),
                    )
                })
                .transpose()?
        } else {
            None
        };
        Ok(StoredSegment {
            opening,
            summary,
            segment: Segment {
                id: Uuid::parse_str(&id)?,
                harness,
                project,
                session,
                kind,
                text,
                source_id,
                chunk_index,
                ts: ts.parse()?,
                tool,
                recalled,
                key,
                path,
                paths: serde_json::from_str(&paths)?,
            },
            vector,
            vector_norm,
            source_role,
            provenance,
            vector_model,
            plain_vector,
        })
    })
    .collect()
}

pub(super) fn cosine(left: &[f32], right: &[f32]) -> f32 {
    let left_norm: f32 = left.iter().map(|value| value * value).sum();
    let right_norm: f32 = right.iter().map(|value| value * value).sum();
    cosine_with_norms(left, right, left_norm, right_norm)
}

pub(super) fn vector_norm(vector: &[f32]) -> f32 {
    vector.iter().map(|value| value * value).sum()
}

pub(super) fn cosine_with_norms(
    left: &[f32],
    right: &[f32],
    left_norm: f32,
    right_norm: f32,
) -> f32 {
    let dot: f32 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    if left_norm == 0.0 || right_norm == 0.0 {
        0.0
    } else {
        dot / (left_norm.sqrt() * right_norm.sqrt())
    }
}

pub(super) fn fts_query(query: &str) -> String {
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    let mut fallback = Vec::new();
    for raw_token in query.split_whitespace() {
        let token = raw_token
            .trim_matches(|character: char| !character.is_alphanumeric() && character != '_');
        let parts = token
            .split(|character: char| !character.is_alphanumeric())
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        if parts.is_empty() {
            continue;
        }
        fallback.extend(
            parts
                .iter()
                .map(|part| format!("\"{}\"", part.replace('"', "\"\""))),
        );
        if parts.len() > 1 {
            let phrase = format!("\"{}\"", parts.join(" ").replace('"', "\"\""));
            let has_letters = token.chars().any(char::is_alphabetic);
            let has_digits = token.chars().any(char::is_numeric);
            let term = if has_letters && has_digits {
                format!("{phrase} *")
            } else {
                phrase
            };
            add_lexical_term(&mut terms, &mut seen, term);
        }
        for part in parts {
            if !LEXICAL_STOPWORDS.contains(&part.to_lowercase().as_str()) {
                add_lexical_term(
                    &mut terms,
                    &mut seen,
                    format!("\"{}\"", part.replace('"', "\"\"")),
                );
            }
        }
    }
    if terms.is_empty() {
        terms = fallback;
    }
    terms.join(" OR ")
}

fn add_lexical_term(terms: &mut Vec<String>, seen: &mut HashSet<String>, term: String) {
    if seen.insert(term.to_lowercase()) {
        terms.push(term);
    }
}

#[cfg(test)]
mod tests {
    include!("sqlite_store/tests.rs");
}
