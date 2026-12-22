use super::*;
use crate::store::kind_name;
use memento_core::protocol::Kind;

pub(super) const COMMAND_OPENING_CHARS: i64 = 500;
const FTS_SCHEMA: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS segments_fts USING fts5(text, opening, summary, content='segments', content_rowid='rowid', tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS segments_insert AFTER INSERT ON segments BEGIN
    INSERT INTO segments_fts(rowid, text, opening, summary) VALUES (new.rowid, new.text, new.opening, new.summary);
END;
CREATE TRIGGER IF NOT EXISTS segments_delete AFTER DELETE ON segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, text, opening, summary) VALUES ('delete', old.rowid, old.text, old.opening, old.summary);
END;
CREATE TRIGGER IF NOT EXISTS segments_update AFTER UPDATE OF text, opening, summary ON segments BEGIN
    INSERT INTO segments_fts(segments_fts, rowid, text, opening, summary) VALUES ('delete', old.rowid, old.text, old.opening, old.summary);
    INSERT INTO segments_fts(rowid, text, opening, summary) VALUES (new.rowid, new.text, new.opening, new.summary);
END;";

impl SqliteStore {
    pub async fn ensure_schema(&self) -> Result<()> {
        let path = self.path.clone();
        self.run(move |connection| ensure_schema(connection, &path))
            .await
    }
}

fn ensure_schema(connection: &mut SqliteConnection, path: &std::path::Path) -> Result<()> {
    let version: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(version <= 9, "unsupported SQLite schema version {version}");
    if version == 9 {
        ensure_edit_indexes(connection)?;
        return Ok(());
    }
    upgrade_v1(connection, path, version)?;
    upgrade_v2(connection, path, version)?;
    upgrade_v3(connection, path, version)?;
    upgrade_v4(connection, path, version)?;
    upgrade_v5(connection, path, version)?;
    upgrade_v6(connection, path, version)?;
    upgrade_v7(connection, path, version)?;
    upgrade_v8(connection, path, version)?;
    create_schema(connection)
}

fn upgrade_v7(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !(1..=7).contains(&version) {
        return Ok(());
    }
    if version == 7 && path != std::path::Path::new(":memory:") {
        write_backup(connection, path, ".v7-backup")?;
    }
    let command_kind = kind_name(&Kind::Command)?;
    let transaction = connection
        .transaction()
        .context("starting SQLite v8 upgrade")?;
    transaction
        .execute_batch(
            "DROP TRIGGER IF EXISTS segments_insert;
        DROP TRIGGER IF EXISTS segments_delete;
        DROP TRIGGER IF EXISTS segments_update;
        DROP TABLE IF EXISTS segments_fts;",
        )
        .context("preparing SQLite v8 upgrade")?;
    let has_opening: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('segments') WHERE name='opening')",
        [],
        |row| row.get(0),
    )?;
    if !has_opening {
        transaction
            .execute_batch("ALTER TABLE segments ADD COLUMN opening TEXT;")
            .context("adding command opening column")?;
    }
    ensure_edit_indexes(&transaction)?;
    transaction.execute(
        "UPDATE segments AS later SET opening = (SELECT substr(first.text, 1, ?1) FROM segments AS first WHERE first.harness = later.harness AND first.session = later.session AND first.source_id = later.source_id AND first.chunk_index = 0) WHERE later.kind = ?2 AND later.chunk_index > 0",
        rusqlite::params![COMMAND_OPENING_CHARS, command_kind],
    ).context("backfilling command openings")?;
    transaction.execute_batch("PRAGMA user_version = 8;")?;
    transaction.commit().context("committing SQLite v8 upgrade")
}

fn upgrade_v8(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !(1..=8).contains(&version) {
        return Ok(());
    }
    if version == 8 && path != std::path::Path::new(":memory:") {
        write_backup(connection, path, ".v8-backup")?;
    }
    let transaction = connection
        .transaction()
        .context("starting SQLite v9 upgrade")?;
    transaction
        .execute_batch(
            "DROP TRIGGER IF EXISTS segments_insert;
         DROP TRIGGER IF EXISTS segments_delete;
         DROP TRIGGER IF EXISTS segments_update;
         DROP TABLE IF EXISTS segments_fts;",
        )
        .context("preparing SQLite v9 upgrade")?;
    let has_summary: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('segments') WHERE name='summary')",
        [],
        |row| row.get(0),
    )?;
    if !has_summary {
        transaction
            .execute_batch("ALTER TABLE segments ADD COLUMN summary TEXT;")
            .context("adding command summary column")?;
    }
    transaction
        .execute_batch(FTS_SCHEMA)
        .context("creating SQLite v9 FTS schema")?;
    transaction
        .execute_batch(
            "INSERT INTO segments_fts(segments_fts) VALUES('rebuild'); PRAGMA user_version = 9;",
        )
        .context("rebuilding SQLite v9 FTS index")?;
    transaction.commit().context("committing SQLite v9 upgrade")
}

fn upgrade_v1(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if version != 1 {
        return Ok(());
    }
    if path != std::path::Path::new(":memory:") {
        write_legacy_backup(connection, path, ".v1-backup")?;
    }
    let transaction = connection
        .transaction()
        .context("starting SQLite schema upgrade")?;
    transaction
        .execute_batch(&format!(
            "ALTER TABLE segments ADD COLUMN vector_model TEXT NOT NULL DEFAULT '{LEGACY_EMBEDDING_MODEL}';
            CREATE INDEX segments_vector_model ON segments(vector_model);
            DROP TRIGGER IF EXISTS segments_update;
            CREATE TRIGGER segments_update AFTER UPDATE OF text ON segments BEGIN
                INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', old.rowid, old.text);
                INSERT INTO segments_fts(rowid, text) VALUES (new.rowid, new.text);
            END;
            PRAGMA user_version = 2;"
        ))
        .context("upgrading SQLite schema")?;
    transaction
        .commit()
        .context("committing SQLite schema upgrade")
}

fn upgrade_v2(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !matches!(version, 1 | 2) {
        return Ok(());
    }
    if version == 2 && path != std::path::Path::new(":memory:") {
        write_legacy_backup(connection, path, ".v2-backup")?;
    }
    let transaction = connection
        .transaction()
        .context("starting SQLite v3 upgrade")?;
    transaction
        .execute_batch(
            "ALTER TABLE segments ADD COLUMN recalled INTEGER NOT NULL DEFAULT 0; PRAGMA user_version = 3;",
        )
        .context("upgrading SQLite schema to v3")?;
    transaction.commit().context("committing SQLite v3 upgrade")
}

fn upgrade_v3(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !(1..=3).contains(&version) {
        return Ok(());
    }
    if version == 3 && path != std::path::Path::new(":memory:") {
        write_backup(connection, path, ".v3-backup")?;
    }
    let transaction = connection
        .transaction()
        .context("starting SQLite v4 upgrade")?;
    transaction
        .execute_batch(
            "ALTER TABLE segments ADD COLUMN key TEXT; CREATE INDEX IF NOT EXISTS segments_key ON segments(project, key, ts_seconds, ts_nanos); PRAGMA user_version = 4;",
        )
        .context("upgrading SQLite schema to v4")?;
    transaction.commit().context("committing SQLite v4 upgrade")
}

fn upgrade_v4(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !(1..=4).contains(&version) {
        return Ok(());
    }
    if version == 4 && path != std::path::Path::new(":memory:") {
        write_backup(connection, path, ".v4-backup")?;
    }
    let transaction = connection
        .transaction()
        .context("starting SQLite v5 upgrade")?;
    transaction
        .execute_batch(
            "ALTER TABLE segments ADD COLUMN embed_context TEXT; ALTER TABLE segments ADD COLUMN plain_vector BLOB; PRAGMA user_version = 5;",
        )
        .context("upgrading SQLite schema to v5")?;
    transaction.commit().context("committing SQLite v5 upgrade")
}

fn upgrade_v5(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !(1..=5).contains(&version) {
        return Ok(());
    }
    if version == 5 && path != std::path::Path::new(":memory:") {
        write_backup(connection, path, ".v5-backup")?;
    }
    let transaction = connection
        .transaction()
        .context("starting SQLite v6 upgrade")?;
    transaction
        .execute_batch(
            "ALTER TABLE segments ADD COLUMN edit_superseded INTEGER NOT NULL DEFAULT 0; PRAGMA user_version = 6;",
        )
        .context("upgrading SQLite schema to v6")?;
    transaction
        .commit()
        .context("committing SQLite v6 upgrade")?;
    ensure_edit_indexes(connection)
}

fn upgrade_v6(
    connection: &mut SqliteConnection,
    path: &std::path::Path,
    version: u32,
) -> Result<()> {
    if !(1..=6).contains(&version) {
        return Ok(());
    }
    if version == 6 && path != std::path::Path::new(":memory:") {
        write_backup(connection, path, ".v6-backup")?;
    }
    let command_kind = kind_name(&Kind::Command)?;
    let file_change_kind = kind_name(&Kind::FileChange)?;
    let transaction = connection
        .transaction()
        .context("starting SQLite v7 upgrade")?;
    transaction
        .execute(
            "UPDATE segments SET vector = plain_vector, plain_vector = NULL, embed_context = NULL WHERE kind IN (?1, ?2) AND plain_vector IS NOT NULL",
            [&command_kind, &file_change_kind],
        )
        .context("moving tool-record vectors to the search vector")?;
    transaction
        .pragma_update(None, "user_version", 7)
        .context("updating SQLite schema version to v7")?;
    transaction
        .commit()
        .context("committing SQLite v7 upgrade")?;
    ensure_edit_indexes(connection)
}

fn ensure_edit_indexes(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE INDEX IF NOT EXISTS segments_edit_path_ts ON segments(harness, session, kind, path, ts_seconds, ts_nanos);
        CREATE INDEX IF NOT EXISTS segments_edit_turn_ts ON segments(harness, session, source_role, ts_seconds, ts_nanos);
        CREATE INDEX IF NOT EXISTS segments_session_source ON segments(harness, session, source_id, chunk_index);",
    )
    .context("creating SQLite edit lookup indexes")
}

fn write_legacy_backup(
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

fn create_schema(connection: &Connection) -> Result<()> {
    connection
        .execute_batch(&format!(
        "BEGIN;
        CREATE TABLE IF NOT EXISTS segments (
            id TEXT PRIMARY KEY, harness TEXT NOT NULL, project TEXT NOT NULL, session TEXT NOT NULL,
            kind TEXT NOT NULL, text TEXT NOT NULL, source_id TEXT NOT NULL, chunk_index INTEGER NOT NULL,
            ts TEXT NOT NULL, ts_seconds INTEGER NOT NULL, ts_nanos INTEGER NOT NULL,
            tool TEXT, path TEXT, paths TEXT NOT NULL, source_role TEXT, provenance TEXT, vector BLOB NOT NULL,
            vector_model TEXT NOT NULL, recalled INTEGER NOT NULL DEFAULT 0, key TEXT,
            embed_context TEXT, plain_vector BLOB, edit_superseded INTEGER NOT NULL DEFAULT 0, opening TEXT, summary TEXT
        );
        CREATE INDEX IF NOT EXISTS segments_project ON segments(project);
        CREATE INDEX IF NOT EXISTS segments_session ON segments(harness, session);
        CREATE INDEX IF NOT EXISTS segments_session_source ON segments(harness, session, source_id, chunk_index);
        CREATE INDEX IF NOT EXISTS segments_kind ON segments(kind);
        CREATE INDEX IF NOT EXISTS segments_source ON segments(source_id);
        CREATE INDEX IF NOT EXISTS segments_ts ON segments(ts_seconds, ts_nanos);
        CREATE INDEX IF NOT EXISTS segments_vector_model ON segments(vector_model);
        CREATE INDEX IF NOT EXISTS segments_key ON segments(project, key, ts_seconds, ts_nanos);
        CREATE INDEX IF NOT EXISTS segments_edit_path_ts ON segments(harness, session, kind, path, ts_seconds, ts_nanos);
        CREATE INDEX IF NOT EXISTS segments_edit_turn_ts ON segments(harness, session, source_role, ts_seconds, ts_nanos);
        CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, harness TEXT NOT NULL, project TEXT NOT NULL, session TEXT NOT NULL, payload TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS sessions_project ON sessions(project);
        CREATE INDEX IF NOT EXISTS sessions_key ON sessions(harness, session);
        CREATE TABLE IF NOT EXISTS continuations (id TEXT PRIMARY KEY, project TEXT NOT NULL, payload TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS continuations_project ON continuations(project);
        {FTS_SCHEMA}
        PRAGMA user_version = 9;
        COMMIT;"
    ))
    .context("creating SQLite schema")
}
