//! Pragmas, read and set with plain SQL statements.
//!
//! `rusqlite`'s `pragma_update` reads the schema before it sets a value, and
//! so fails on a database in a read-only directory; a plain `PRAGMA` does
//! not. Names and values here are this crate's own constants and integers,
//! never a caller's text.

use rusqlite::Connection;
use rusqlite::config::DbConfig;
use rusqlite::types::FromSql;
use std::fmt::Display;

/// Take the file for suspect, as SQLite advises for one another program could
/// have written. Every connection does this before its first SQL.
///
/// - Defensive: SQL cannot damage the file, by `writable_schema`, by turning
///   the journal off, or by writing a virtual table's own tables.
/// - No trusted schema: a view, trigger, constraint or index of the file runs no
///   function or virtual table that is not marked harmless.
/// - Cell sizes are checked as a page is read, so damage shows there.
pub(crate) fn suspect_file(conn: &Connection) -> rusqlite::Result<()> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    set(conn, "cell_size_check", "ON")
}

/// `PRAGMA name = value`, stepping through any row it returns.
pub(crate) fn set(conn: &Connection, name: &str, value: impl Display) -> rusqlite::Result<()> {
    let mut statement = conn.prepare_cached(&format!("PRAGMA {name} = {value}"))?;
    let mut rows = statement.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

/// The schema version, `PRAGMA user_version`. SQLite reads the four bytes as a
/// signed number; they are taken as they are, so a value past `i32::MAX` is a
/// very new version, not an unreadable one.
pub(crate) fn user_version(conn: &Connection) -> rusqlite::Result<u32> {
    get::<i32>(conn, "user_version", None).map(i32::cast_unsigned)
}

/// `PRAGMA name`, or `PRAGMA name = value` when `value` is given, and the
/// first column of the row it returns.
pub(crate) fn get<T: FromSql>(
    conn: &Connection,
    name: &str,
    value: Option<&str>,
) -> rusqlite::Result<T> {
    let sql = match value {
        Some(value) => format!("PRAGMA {name} = {value}"),
        None => format!("PRAGMA {name}"),
    };
    conn.prepare_cached(&sql)?.query_row([], |row| row.get(0))
}
