//! One schema step.

use rusqlite::Transaction;
use std::fmt;

/// One migration step: SQL text, or a function over the open transaction.
///
/// A step must not contain transaction control (`BEGIN`, `COMMIT`,
/// `ROLLBACK`): its transaction is the migration's. The runner writes the new
/// `user_version` in it after the step returns, and then commits.
///
/// When a step returns an error, the runner reports [`crate::Error::Locked`]
/// for SQLite busy or locked errors, [`crate::Error::Corrupt`] for corrupt
/// or not-a-database errors, and [`crate::Error::Migration`] for other step
/// errors. A step that returns successfully after its transaction ended,
/// leaving the connection in autocommit, fails with [`crate::Error::TransactionEnded`],
/// and the runner neither commits nor writes `user_version`. A replacement
/// transaction still open when the step returns bypasses that error: the
/// runner writes the new `user_version` in it and commits it on the normal
/// path, and that commit can itself fail in SQLite (for example, on a
/// deferred foreign-key violation accepted while the replacement was open),
/// with the failure returned instead as [`crate::Error::Locked`],
/// [`crate::Error::Corrupt`] or [`crate::Error::Sqlite`]. What SQLite had
/// already committed stays, whether the step then returns successfully or
/// with an error: schema and row changes, and a `user_version` the step set
/// itself. If the version did not move, the next open runs the step again
/// over those changes; if the step moved it to a version this build's list
/// reaches, the next open goes on from that value. A saved version newer
/// than the available migrations is refused on the next open with
/// [`crate::Error::Incompatible`], before any step runs.
///
/// A step must not change the connection's busy handler or `busy_timeout`
/// either: the handler is the crate's, and it holds the lock wait of the
/// call that runs the migration (see [`crate::Db::lock_wait`]). Replacing it
/// would drop that deadline for the rest of the call.
///
/// ```
/// use cw_sqlite::Step;
///
/// fn backfill(tx: &cw_sqlite::rusqlite::Transaction<'_>) -> cw_sqlite::rusqlite::Result<()> {
///     tx.execute_batch("UPDATE note SET title = '' WHERE title IS NULL;")
/// }
///
/// const MIGRATIONS: &[Step] = &[
///     Step::sql("CREATE TABLE note (id INTEGER PRIMARY KEY, title TEXT) STRICT;"),
///     Step::function(backfill),
/// ];
/// # let _ = MIGRATIONS;
/// ```
#[derive(Clone, Copy)]
pub struct Step {
    body: Body,
    foreign_keys_off: bool,
    checkpoint_truncate_before: bool,
}

impl Step {
    /// A step that runs `sql`, one or more statements, as a batch.
    #[must_use]
    pub const fn sql(sql: &'static str) -> Self {
        Self {
            body: Body::Sql(sql),
            foreign_keys_off: false,
            checkpoint_truncate_before: false,
        }
    }

    /// A step that calls `apply` with its transaction, for a change SQL
    /// alone cannot express. An error from it rolls back what is still in the
    /// step's transaction.
    #[must_use]
    pub const fn function(apply: fn(&Transaction<'_>) -> rusqlite::Result<()>) -> Self {
        Self {
            body: Body::Function(apply),
            foreign_keys_off: false,
            checkpoint_truncate_before: false,
        }
    }

    /// Whether this step runs with `foreign_keys` off.
    #[must_use]
    pub const fn runs_with_foreign_keys_off(&self) -> bool {
        self.foreign_keys_off
    }

    /// Whether this step runs a WAL `TRUNCATE` checkpoint barrier before its
    /// transaction begins.
    #[must_use]
    pub const fn runs_checkpoint_truncate_before(&self) -> bool {
        self.checkpoint_truncate_before
    }

    pub(crate) fn apply(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        match self.body {
            Body::Sql(sql) => tx.execute_batch(sql),
            Body::Function(apply) => apply(tx),
        }
    }

    /// Run this step with `foreign_keys` off, for a step that rebuilds a
    /// table others reference. SQLite ignores the pragma inside a
    /// transaction, so it is turned off before the step's transaction begins
    /// and on again after it ends, whether it committed or not. The step
    /// should run `PRAGMA foreign_key_check` itself before it returns.
    #[must_use]
    pub const fn foreign_keys_off(self) -> Self {
        Self {
            foreign_keys_off: true,
            ..self
        }
    }

    /// Run `PRAGMA wal_checkpoint(TRUNCATE)` outside any transaction before
    /// this step's `BEGIN IMMEDIATE` transaction begins.
    ///
    /// Useful after an earlier step erased sensitive rows under
    /// [`crate::Db::secure_delete`], so deleted pages are gone
    /// from the persisted `-wal` file before `user_version` advances past this
    /// step. Retries while `busy != 0` until the call's lock wait expires,
    /// failing with [`crate::Error::Locked`] and leaving `user_version`
    /// unchanged when another connection blocks truncation.
    #[must_use]
    pub const fn checkpoint_truncate_before(self) -> Self {
        Self {
            checkpoint_truncate_before: true,
            ..self
        }
    }
}

impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let body = match self.body {
            Body::Sql(sql) => sql,
            Body::Function(_) => "<function>",
        };
        f.debug_struct("Step")
            .field("body", &body)
            .field("foreign_keys_off", &self.foreign_keys_off)
            .field(
                "checkpoint_truncate_before",
                &self.checkpoint_truncate_before,
            )
            .finish()
    }
}

/// What a step runs.
#[derive(Clone, Copy)]
pub(crate) enum Body {
    /// A batch of SQL statements.
    Sql(&'static str),
    /// A function over the step's transaction.
    Function(fn(&Transaction<'_>) -> rusqlite::Result<()>),
}
