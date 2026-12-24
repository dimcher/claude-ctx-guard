use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ctx_guard_common::pyint::py_strip;
use ctx_guard_common::{now_secs, state_dir};
use rusqlite::types::Value;
pub use rusqlite::Connection;
use rusqlite::{params, Transaction, TransactionBehavior};

use crate::error::Result;
use crate::redact::redact;
use crate::text::{split_chunks, TOKENIZERS, TRIGRAM, UNICODE61};

pub const DAY_SECONDS: f64 = 24.0 * 3600.0;
pub const MAX_AGE_SECONDS: f64 = 14.0 * DAY_SECONDS;
pub const MAX_STORED_CHARS: i64 = 40_000_000;
pub const MAX_SESSION_CHARS: i64 = 10_000_000;
pub const REDACT_VERSION: f64 = 3.0;
const VACUUM_DELETED_FRACTION: f64 = 0.25;
const BUSY_TIMEOUT_MS: u64 = 300;
const DB_SUFFIXES: [&str; 3] = ["", "-wal", "-shm"];
const SUPPORT_STATEMENTS: [&str; 3] = [
    "CREATE TABLE IF NOT EXISTS indexed(session_id TEXT, key TEXT, ts REAL, extent INTEGER DEFAULT 0, PRIMARY KEY(session_id, key))",
    "CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value REAL)",
    "CREATE TABLE IF NOT EXISTS vectors(rowid INTEGER PRIMARY KEY, vec BLOB NOT NULL)",
];
const DROP_ORPHAN_VECTORS: &str =
    "DELETE FROM vectors WHERE rowid NOT IN (SELECT rowid FROM chunks)";
const INSERT_CHUNK: &str =
    "INSERT INTO chunks(text, session_id, source, origin, ts, project) VALUES (?, ?, ?, ?, ?, ?)";
const COPY_ROWS: &str = "INSERT INTO chunks_new(rowid, text, session_id, source, origin, ts, project) SELECT rowid, text, session_id, source, origin, ts, project FROM chunks";
const BUMP_META: &str = "INSERT INTO meta(key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = value + excluded.value";

pub fn db_path() -> PathBuf {
    state_dir().join("recall.db")
}

pub fn spill_dir_text() -> String {
    state_dir().join("spill").to_string_lossy().into_owned()
}

/// One piece of text to store: where it came from, who wrote it, and the text itself.
pub struct Entry {
    pub source: String,
    pub origin: String,
    pub text: String,
}

/// Entries with the count of secrets replaced to make them.
#[derive(Default)]
pub struct Entries {
    pub items: Vec<Entry>,
    pub redactions: usize,
}

impl Entries {
    pub fn absorb(&mut self, other: Entries) {
        self.items.extend(other.items);
        self.redactions += other.redactions;
    }
}

/// The chunk entries for the text, with likely secrets replaced before it is cut.
pub fn chunk_entries(source: &str, origin: &str, text: &str) -> Entries {
    let (cleaned, found) = redact(text);
    let items = split_chunks(&cleaned)
        .into_iter()
        .map(|piece| Entry {
            source: source.to_string(),
            origin: origin.to_string(),
            text: piece,
        })
        .collect();
    Entries {
        items,
        redactions: found,
    }
}

fn chunks_sql(tokenizer: &str, name: &str) -> String {
    let option = if tokenizer == TRIGRAM {
        ", tokenize='trigram'"
    } else {
        ""
    };
    format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {name} USING fts5(text, session_id UNINDEXED, source UNINDEXED, origin UNINDEXED, ts UNINDEXED, project UNINDEXED{option})"
    )
}

/// The requested tokenizer when it is a known one, else the default.
pub fn usable_tokenizer(requested: Option<&str>) -> &'static str {
    TOKENIZERS
        .iter()
        .copied()
        .find(|known| Some(*known) == requested)
        .unwrap_or(UNICODE61)
}

pub fn create_private_file(path: &Path) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true);
    set_create_mode(&mut options);
    options.open(path).map(drop)
}

#[cfg(unix)]
fn set_create_mode(options: &mut fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
}

#[cfg(not(unix))]
fn set_create_mode(_options: &mut fs::OpenOptions) {}

#[cfg(unix)]
pub fn chmod_private(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
pub fn chmod_private(_path: &Path, _mode: u32) {}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

pub fn restrict_permissions(path: &Path) {
    for suffix in DB_SUFFIXES {
        chmod_private(&with_suffix(path, suffix), 0o600);
    }
}

/// Create the folder a file sits in, and any missing parents, each owner-only.
pub fn create_private_dirs_for(file: &Path) -> std::io::Result<()> {
    match file.parent() {
        Some(dir) => make_private_dirs(dir),
        None => Ok(()),
    }
}

fn make_one_private_dir(level: &Path) -> std::io::Result<()> {
    match fs::create_dir(level) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    chmod_private(level, 0o700);
    Ok(())
}

/// Create the folder and any missing parents, each owner-only.
pub fn make_private_dirs(path: &Path) -> std::io::Result<()> {
    let mut missing = Vec::new();
    let mut current = Some(path);
    while let Some(level) = current.filter(|l| !l.as_os_str().is_empty() && !l.is_dir()) {
        missing.push(level);
        current = level.parent();
    }
    missing.into_iter().rev().try_for_each(make_one_private_dir)
}

fn no_rows_as_none<T>(error: rusqlite::Error) -> std::result::Result<Option<T>, rusqlite::Error> {
    match error {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(other),
    }
}

fn meta_value(conn: &Connection, key: &str) -> Result<Option<Value>> {
    let value = conn
        .query_row("SELECT value FROM meta WHERE key = ?", [key], |row| {
            row.get::<_, Value>(0)
        })
        .map(Some)
        .or_else(no_rows_as_none)?;
    Ok(value)
}

pub fn meta_get(conn: &Connection, key: &str) -> Result<f64> {
    Ok(match meta_value(conn, key)? {
        Some(Value::Real(number)) => number,
        Some(Value::Integer(number)) => number as f64,
        _ => 0.0,
    })
}

pub fn meta_set(conn: &Connection, key: &str, value: f64) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES (?, ?)",
        params![key, value],
    )?;
    Ok(())
}

fn stored_tokenizer(conn: &Connection) -> Result<Option<&'static str>> {
    Ok(match meta_value(conn, "tokenizer")? {
        Some(Value::Text(name)) => TOKENIZERS.iter().copied().find(|known| *known == name),
        _ => None,
    })
}

fn has_chunks_table(conn: &Connection) -> Result<bool> {
    let row = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name = 'chunks'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map(Some)
        .or_else(no_rows_as_none)?;
    Ok(row.is_some())
}

fn wipe_free_pages(conn: &Connection) -> Result<()> {
    conn.execute_batch("VACUUM")?;
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(())
}

/// Drop every row and mark made before redaction existed, then rewrite the file so the old text does not stay in free pages or the WAL.
fn drop_unredacted(conn: &Connection) -> Result<()> {
    if meta_get(conn, "redact_version")? >= REDACT_VERSION {
        return Ok(());
    }
    if has_chunks_table(conn)? {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch("DROP TABLE chunks; DELETE FROM indexed; DELETE FROM vectors;")?;
        tx.commit()?;
    }
    wipe_free_pages(conn)?;
    meta_set(conn, "redact_version", REDACT_VERSION)
}

/// Copy every row into a new chunk table that uses the tokenizer, then swap it in, in one write transaction.
///
/// The write lock is taken first, so a second hook cannot drop this one's new table; it finds the swap already done and leaves.
fn rebuild_with(conn: &Connection, tokenizer: &str) -> Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if stored_tokenizer(&tx)? == Some(tokenizer) {
        return Ok(());
    }
    tx.execute_batch("DROP TABLE IF EXISTS chunks_new")?;
    tx.execute_batch(&chunks_sql(tokenizer, "chunks_new"))?;
    tx.execute_batch(COPY_ROWS)?;
    tx.execute_batch("DROP TABLE chunks")?;
    tx.execute_batch("ALTER TABLE chunks_new RENAME TO chunks")?;
    tx.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('tokenizer', ?)",
        [tokenizer],
    )?;
    tx.commit()?;
    Ok(())
}

fn record_tokenizer(conn: &Connection, tokenizer: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('tokenizer', ?)",
        [tokenizer],
    )?;
    Ok(())
}

fn ensure_schema(conn: &Connection, tokenizer: Option<&str>) -> Result<()> {
    for statement in SUPPORT_STATEMENTS {
        conn.execute_batch(statement)?;
    }
    drop_unredacted(conn)?;
    let stored = stored_tokenizer(conn)?;
    let wanted = tokenizer.or(stored).unwrap_or(UNICODE61);
    conn.execute_batch(&chunks_sql(stored.unwrap_or(wanted), "chunks"))?;
    if stored.is_none() {
        record_tokenizer(conn, wanted)?;
    }
    match stored {
        Some(old) if old != wanted => rebuild_with(conn, wanted),
        _ => Ok(()),
    }
}

fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;
    conn.execute_batch("PRAGMA secure_delete = ON")?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
        row.get::<_, String>(0)
    })?;
    Ok(())
}

/// Open the index, creating the file and tables on first use. WAL, with a short busy wait.
pub fn open_db(path: &Path, tokenizer: Option<&str>) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        make_private_dirs(dir)?;
    }
    create_private_file(path)?;
    let conn = Connection::open(path)?;
    configure(&conn)?;
    ensure_schema(&conn, tokenizer)?;
    Ok(conn)
}

/// Run the body on the open index at the default path, with owner-only files on the way out.
pub fn connected<T>(
    tokenizer: Option<&str>,
    body: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    connected_at(&db_path(), tokenizer, body)
}

pub fn connected_at<T>(
    path: &Path,
    tokenizer: Option<&str>,
    body: impl FnOnce(&Connection) -> Result<T>,
) -> Result<T> {
    let conn = open_db(path, tokenizer)?;
    let result = body(&conn);
    restrict_permissions(path);
    result
}

fn mark_indexed(
    conn: &Connection,
    session: &str,
    key: &str,
    stamp: f64,
    extent: i64,
) -> Result<bool> {
    let added = conn.execute(
        "INSERT OR IGNORE INTO indexed(session_id, key, ts, extent) VALUES (?, ?, ?, ?)",
        params![session, key, stamp, extent],
    )?;
    Ok(added == 1)
}

pub fn marked_extent(conn: &Connection, session: &str, key: &str) -> Result<Option<i64>> {
    let row = conn
        .query_row(
            "SELECT extent FROM indexed WHERE session_id = ? AND key = ?",
            [session, key],
            |row| row.get::<_, i64>(0),
        )
        .map(Some)
        .or_else(no_rows_as_none)?;
    Ok(row)
}

fn bump_redactions(conn: &Connection, count: usize) -> Result<()> {
    if count > 0 {
        conn.execute(BUMP_META, params!["redactions_total", count as f64])?;
    }
    Ok(())
}

pub fn redactions_total(conn: &Connection) -> Result<i64> {
    Ok(meta_get(conn, "redactions_total")? as i64)
}

fn insert_rows(
    conn: &Connection,
    session: &str,
    entries: &Entries,
    stamp: f64,
    project: &str,
) -> Result<usize> {
    let mut statement = conn.prepare_cached(INSERT_CHUNK)?;
    let mut added = 0;
    for entry in entries
        .items
        .iter()
        .filter(|e| !py_strip(&e.text).is_empty())
    {
        statement.execute(params![
            entry.text,
            session,
            entry.source,
            entry.origin,
            stamp,
            project
        ])?;
        added += 1;
    }
    Ok(added)
}

/// Add the entries and the mark for key in one transaction; a key that is already marked adds nothing.
pub fn index_once(
    conn: &Connection,
    session: &str,
    key: &str,
    entries: &Entries,
    extent: i64,
    project: &str,
) -> Result<usize> {
    let stamp = now_secs();
    let tx = conn.unchecked_transaction()?;
    if !mark_indexed(&tx, session, key, stamp, extent)? {
        return Ok(0);
    }
    let added = insert_rows(&tx, session, entries, stamp, project)?;
    bump_redactions(&tx, entries.redactions)?;
    tx.commit()?;
    Ok(added)
}

/// Drop everything indexed for one session.
pub fn forget_session(conn: &Connection, session: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM chunks WHERE session_id = ?", [session])?;
    tx.execute("DELETE FROM indexed WHERE session_id = ?", [session])?;
    tx.execute(DROP_ORPHAN_VECTORS, [])?;
    tx.commit()?;
    Ok(())
}

fn stored_chars(conn: &Connection) -> Result<i64> {
    let total = conn.query_row(
        "SELECT COALESCE(SUM(LENGTH(text)), 0) FROM chunks",
        [],
        |r| r.get::<_, i64>(0),
    )?;
    Ok(total)
}

/// Delete rows and marks older than max_age seconds.
pub fn prune_old(conn: &Connection, now: f64, max_age: f64) -> Result<()> {
    let cutoff = now - max_age;
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM chunks WHERE ts < ?", [cutoff])?;
    tx.execute("DELETE FROM indexed WHERE ts < ?", [cutoff])?;
    tx.execute(DROP_ORPHAN_VECTORS, [])?;
    tx.commit()?;
    Ok(())
}

fn newest_rowid_within(
    conn: &Connection,
    max_chars: i64,
    session: Option<&str>,
) -> Result<Option<i64>> {
    let scope = if session.is_some() {
        "WHERE session_id = ?1 "
    } else {
        ""
    };
    let sql = format!("SELECT rowid, LENGTH(text) FROM chunks {scope}ORDER BY rowid DESC");
    let mut statement = conn.prepare(&sql)?;
    let mut rows = match session {
        Some(id) => statement.query([id])?,
        None => statement.query([])?,
    };
    let mut total = 0;
    while let Some(row) = rows.next()? {
        total += row.get::<_, i64>(1)?;
        if total > max_chars {
            return Ok(Some(row.get(0)?));
        }
    }
    Ok(None)
}

fn delete_through(conn: &Connection, rowid: i64, session: Option<&str>) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    match session {
        Some(id) => tx.execute(
            "DELETE FROM chunks WHERE rowid <= ? AND session_id = ?",
            params![rowid, id],
        )?,
        None => tx.execute("DELETE FROM chunks WHERE rowid <= ?", [rowid])?,
    };
    tx.execute(DROP_ORPHAN_VECTORS, [])?;
    tx.commit()?;
    Ok(())
}

fn prune_to_size(conn: &Connection, max_chars: i64, session: Option<&str>) -> Result<()> {
    match newest_rowid_within(conn, max_chars, session)? {
        Some(last_over) => delete_through(conn, last_over, session),
        None => Ok(()),
    }
}

fn sessions_over(conn: &Connection, max_session_chars: i64) -> Result<Vec<String>> {
    let mut statement = conn.prepare(
        "SELECT session_id FROM chunks GROUP BY session_id HAVING SUM(LENGTH(text)) > ?",
    )?;
    let over = statement
        .query_map([max_session_chars], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(over)
}

fn prune_sessions_to_size(conn: &Connection, max_session_chars: i64) -> Result<()> {
    sessions_over(conn, max_session_chars)?
        .iter()
        .try_for_each(|id| prune_to_size(conn, max_session_chars, Some(id)))
}

fn vacuum_if_worth(conn: &Connection, before: i64, after: i64, now: f64) -> Result<()> {
    if before == 0 || (before - after) as f64 / before as f64 <= VACUUM_DELETED_FRACTION {
        return Ok(());
    }
    if now - meta_get(conn, "vacuumed_at")? < DAY_SECONDS {
        return Ok(());
    }
    conn.execute_batch("VACUUM")?;
    meta_set(conn, "vacuumed_at", now)
}

/// Only the age limit: the part of pruning cheap enough to run after every index run.
pub fn prune_cheap(conn: &Connection) -> Result<()> {
    prune_old(conn, now_secs(), MAX_AGE_SECONDS)
}

/// Apply the age limit, then the per-session and overall size caps, then give the space back.
pub fn prune(conn: &Connection) -> Result<()> {
    let stamp = now_secs();
    let before = stored_chars(conn)?;
    prune_old(conn, stamp, MAX_AGE_SECONDS)?;
    prune_sessions_to_size(conn, MAX_SESSION_CHARS)?;
    prune_to_size(conn, MAX_STORED_CHARS, None)?;
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    vacuum_if_worth(conn, before, stored_chars(conn)?, stamp)
}

pub fn stored_tokenizer_name(conn: &Connection) -> Result<&'static str> {
    Ok(stored_tokenizer(conn)?.unwrap_or(UNICODE61))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "AKIAIOSFODNN7EXAMPLE";

    fn temp_db(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("recall-core-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder.join("recall.db")
    }

    fn old_database_with_secret(path: &Path) -> Connection {
        let old = Connection::open(path).unwrap();
        old.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })
        .unwrap();
        old.execute_batch("PRAGMA wal_autocheckpoint = 0").unwrap();
        old.execute_batch(
            "CREATE VIRTUAL TABLE chunks USING fts5(text, session_id UNINDEXED, source UNINDEXED, origin UNINDEXED, ts UNINDEXED)",
        )
        .unwrap();
        old.execute(
            "INSERT INTO chunks VALUES (?, 's1', 't', 'user', 1)",
            [format!("key {SECRET}")],
        )
        .unwrap();
        old
    }

    fn holds_secret(path: &Path) -> bool {
        let bytes = fs::read(path).unwrap_or_default();
        bytes
            .windows(SECRET.len())
            .any(|window| window == SECRET.as_bytes())
    }

    #[test]
    fn upgrade_leaves_no_old_text_in_the_file_or_the_wal() {
        let path = temp_db("upgrade");
        let old = old_database_with_secret(&path);
        let wal = path.with_file_name("recall.db-wal");
        assert!(holds_secret(&wal));
        drop(open_db(&path, None).unwrap());
        assert!(!holds_secret(&path));
        assert!(!holds_secret(&wal));
        drop(old);
    }

    #[test]
    fn every_connection_wipes_what_it_deletes() {
        let path = temp_db("secure");
        let conn = open_db(&path, None).unwrap();
        let value: i64 = conn
            .query_row("PRAGMA secure_delete", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, 1);
    }

    #[test]
    fn a_rebuild_that_finds_the_swap_done_changes_nothing() {
        let path = temp_db("rebuild");
        let conn = open_db(&path, Some(TRIGRAM)).unwrap();
        rebuild_with(&conn, TRIGRAM).unwrap();
        assert_eq!(stored_tokenizer(&conn).unwrap(), Some(TRIGRAM));
    }
}
