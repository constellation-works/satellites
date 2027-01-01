//! Pragmas, read and set with plain SQL statements.
//!
//! `rusqlite`'s `pragma_update` reads the schema before it sets a value, and
//! so fails on a database in a read-only directory; a plain `PRAGMA` does
//! not. Names and values here are this crate's own constants and integers,
//! never a caller's text.

use rusqlite::Connection;
use rusqlite::config::DbConfig;

use crate::sqlite::set_pragma;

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
    set_pragma(conn, "cell_size_check", "ON")
}
