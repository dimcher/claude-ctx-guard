use std::fmt;
use std::io;

use ctx_guard_common::pyerror;
use rusqlite::ffi;

/// What can go wrong in recall, with the class name Python would report for the same failure.
#[derive(Debug)]
pub enum RecallError {
    Sqlite(rusqlite::Error),
    Io(io::Error),
    Python(&'static str),
}

pub type Result<T> = std::result::Result<T, RecallError>;

impl From<rusqlite::Error> for RecallError {
    fn from(error: rusqlite::Error) -> Self {
        RecallError::Sqlite(error)
    }
}

impl From<io::Error> for RecallError {
    fn from(error: io::Error) -> Self {
        RecallError::Io(error)
    }
}

impl fmt::Display for RecallError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecallError::Sqlite(error) => write!(out, "{error}"),
            RecallError::Io(error) => write!(out, "{error}"),
            RecallError::Python(name) => write!(out, "{name}"),
        }
    }
}

impl RecallError {
    /// `type(error).__name__` for the error Python's sqlite3 or os module would have raised.
    pub fn class_name(&self) -> &'static str {
        match self {
            RecallError::Sqlite(error) => sqlite_class_name(error),
            RecallError::Io(error) => pyerror::class_name(error),
            RecallError::Python(name) => name,
        }
    }
}

fn sqlite_class_name(error: &rusqlite::Error) -> &'static str {
    match error {
        rusqlite::Error::SqliteFailure(failure, _) => {
            class_for_code(failure.extended_code.get() & 0xff)
        }
        _ => "DatabaseError",
    }
}

fn class_for_code(code: i32) -> &'static str {
    match code {
        ffi::SQLITE_INTERNAL | ffi::SQLITE_NOTFOUND => "InternalError",
        ffi::SQLITE_NOMEM => "MemoryError",
        ffi::SQLITE_ERROR
        | ffi::SQLITE_PERM
        | ffi::SQLITE_ABORT
        | ffi::SQLITE_BUSY
        | ffi::SQLITE_LOCKED
        | ffi::SQLITE_READONLY
        | ffi::SQLITE_INTERRUPT
        | ffi::SQLITE_IOERR
        | ffi::SQLITE_FULL
        | ffi::SQLITE_CANTOPEN
        | ffi::SQLITE_PROTOCOL
        | ffi::SQLITE_EMPTY
        | ffi::SQLITE_SCHEMA => "OperationalError",
        ffi::SQLITE_TOOBIG => "DataError",
        ffi::SQLITE_CONSTRAINT | ffi::SQLITE_MISMATCH => "IntegrityError",
        ffi::SQLITE_MISUSE | ffi::SQLITE_RANGE => "InterfaceError",
        _ => "DatabaseError",
    }
}
