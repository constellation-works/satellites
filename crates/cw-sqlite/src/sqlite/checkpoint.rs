//! One low-level WAL checkpoint attempt.

use rusqlite::{Connection, ErrorCode};
use std::path::Path;

use super::get_pragma;
use crate::error::{Error, Result, checkpoint_busy, inside_transaction, is_busy};

/// Outcome of one `PRAGMA wal_checkpoint(TRUNCATE)` attempt.
///
/// Retryable contention (`Busy`) is distinct from a locked error on this
/// connection itself: a `DatabaseLocked` error — this connection's own
/// unfinished statement, which waiting cannot end — is not returned as
/// `Busy` but immediately as `Error::Sqlite`.
pub(crate) enum CheckpointAttempt {
    /// Checkpoint complete: `busy == 0`, every frame was checkpointed and
    /// the WAL truncated, or `(0, -1, -1)` in WAL mode when the database
    /// has no active WAL log yet.
    Done,
    /// Retryable contention from another connection: `busy != 0`, or
    /// SQLite returned a busy error other than `DatabaseLocked`. Callers
    /// retry until their deadline, then return `Error::Locked`.
    Busy(rusqlite::Error),
}

/// Run one `PRAGMA wal_checkpoint(TRUNCATE)` attempt outside a transaction.
///
/// SQLite waits for readers with the write lock held, so the caller turns the
/// connection's busy handler off first and does the waiting between attempts,
/// when nothing is held.
pub(crate) fn try_checkpoint_truncate_once(
    conn: &Connection,
    path: &Path,
) -> Result<CheckpointAttempt> {
    if !conn.is_autocommit() {
        return Err(Error::sqlite(
            "checkpoint the write-ahead log of",
            path,
            inside_transaction(),
        ));
    }
    let result: rusqlite::Result<(i64, i64, i64)> = conn
        .prepare_cached("PRAGMA main.wal_checkpoint(TRUNCATE)")
        .and_then(|mut statement| {
            statement.query_row([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        });
    match result {
        Ok((0, log, checkpointed)) if log >= 0 && checkpointed >= 0 => Ok(CheckpointAttempt::Done),
        Ok((0, _, _)) => {
            // SQLite returns (0, -1, -1) either when the database is not in
            // WAL mode or when a WAL-mode database has no active WAL yet
            // (for example a brand-new 0-page file with no migrations).
            let mode = get_pragma::<String>(conn, "journal_mode", None)
                .map_err(|error| Error::sqlite("checkpoint the write-ahead log of", path, error))?;
            if mode.eq_ignore_ascii_case("wal") {
                Ok(CheckpointAttempt::Done)
            } else {
                Err(Error::NotWal {
                    path: path.to_path_buf(),
                    mode,
                })
            }
        }
        Ok(_) => Ok(CheckpointAttempt::Busy(checkpoint_busy())),
        // No other connection shares this one's cache, so "locked" is this
        // connection's own unfinished statement: waiting cannot end it.
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::DatabaseLocked) => {
            Err(Error::Sqlite {
                action: "checkpoint the write-ahead log of",
                path: path.to_path_buf(),
                source: error,
            })
        }
        Err(error) if is_busy(&error) => Ok(CheckpointAttempt::Busy(error)),
        Err(error) => Err(Error::sqlite(
            "checkpoint the write-ahead log of",
            path,
            error,
        )),
    }
}
