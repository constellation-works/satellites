//! A file another program could have written: what its schema may do through
//! the crate's connections, and that search, views and triggers still work.

#![expect(
    clippy::disallowed_methods,
    reason = "suspect fixture: removes a database's sidecars, as a copy comes without them"
)]

use cw_sqlite::rusqlite::config::DbConfig;
use cw_sqlite::rusqlite::{self, Connection};
use cw_sqlite::{Db, Error, Step};

const STEPS: &[Step] = &[Step::sql(
    "CREATE TABLE message (
         id INTEGER PRIMARY KEY,
         body TEXT NOT NULL CHECK (length(body) > 0),
         size INTEGER NOT NULL GENERATED ALWAYS AS (length(body)) STORED
     ) STRICT;
     CREATE INDEX message_folded ON message (lower(body));
     CREATE VIRTUAL TABLE message_search USING fts5 (body, content='message', content_rowid='id');
     CREATE TRIGGER message_added AFTER INSERT ON message BEGIN
         INSERT INTO message_search (rowid, body) VALUES (new.id, new.body);
     END;
     CREATE TRIGGER message_removed AFTER DELETE ON message BEGIN
         INSERT INTO message_search (message_search, rowid, body)
         VALUES ('delete', old.id, old.body);
     END;
     CREATE TRIGGER message_changed AFTER UPDATE OF body ON message BEGIN
         INSERT INTO message_search (message_search, rowid, body)
         VALUES ('delete', old.id, old.body);
         INSERT INTO message_search (rowid, body) VALUES (new.id, new.body);
     END;
     CREATE VIEW shouted AS SELECT id, upper(body) AS body FROM message;",
)];

type Boxed = Box<dyn std::error::Error>;

type TestResult = Result<(), Boxed>;

fn found(conn: &Connection, word: &str) -> rusqlite::Result<Vec<i64>> {
    conn.prepare("SELECT rowid FROM message_search WHERE message_search MATCH ?1 ORDER BY rowid")?
        .query_map([word], |row| row.get(0))?
        .collect()
}

fn assert_suspect(name: &str, conn: &Connection) -> TestResult {
    assert!(
        conn.db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE)?,
        "{name}: not defensive"
    );
    assert!(
        !conn.db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA)?,
        "{name}: trusts the schema"
    );
    let checked: i64 = conn.query_row("PRAGMA cell_size_check", [], |row| row.get(0))?;
    assert_eq!(checked, 1, "{name}: cell sizes are not checked");
    Ok(())
}

#[test]
fn every_connection_takes_the_file_for_suspect() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), STEPS);
    db.write(|tx| assert_suspect("write", tx))?;
    assert_suspect("open_writer", db.open_writer()?.connection())?;
    assert_suspect("read", db.read()?.connection())?;
    assert_suspect("read_strict", db.read_strict()?.connection())?;
    assert_suspect(
        "read_snapshot with sidecars",
        db.read_snapshot()?.connection(),
    )?;
    db.checkpoint_truncate()?;
    for suffix in ["-wal", "-shm"] {
        std::fs::remove_file(root.path().join(format!("store.db{suffix}")))?;
    }
    assert_suspect("read_snapshot of a copy", db.read_snapshot()?.connection())
}

#[test]
fn search_views_triggers_and_built_in_functions_work() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), STEPS);
    db.write(|tx| -> Result<(), Boxed> {
        for body in ["a red apple", "a green pear", "a red plum"] {
            tx.execute("INSERT INTO message (body) VALUES (?1)", [body])?;
        }
        Ok(())
    })?;
    assert_eq!(found(db.read()?.connection(), "red")?, [1, 3]);
    db.write(|tx| -> Result<(), Boxed> {
        tx.execute("UPDATE message SET body = 'a red pear' WHERE id = 2", [])?;
        tx.execute("DELETE FROM message WHERE id = 1", [])?;
        tx.execute_batch("INSERT INTO message_search (message_search) VALUES ('integrity-check')")?;
        Ok(())
    })?;
    let reader = db.read()?;
    assert_eq!(found(&reader, "red")?, [2, 3]);
    assert!(found(&reader, "green")?.is_empty());
    let shouted: String = reader.query_row("SELECT body FROM shouted WHERE id = 2", [], |row| {
        row.get(0)
    })?;
    assert_eq!(shouted, "A RED PEAR");
    db.check()?;
    Ok(())
}

#[test]
fn a_schema_runs_no_table_that_is_not_marked_harmless_until_the_caller_trusts_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), STEPS);
    let writer = db.open_writer()?;
    writer.execute_batch("CREATE VIEW version AS SELECT user_version FROM pragma_user_version;")?;
    let version = |conn: &Connection| {
        conn.query_row("SELECT user_version FROM version", [], |row| {
            row.get::<_, i64>(0)
        })
    };
    let refused = version(db.read()?.connection())
        .err()
        .ok_or("the view ran")?;
    assert!(refused.to_string().contains("unsafe use of"), "{refused}");

    // The way back the changelog names.
    writer.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, true)?;
    assert_eq!(version(&writer)?, 1);
    Ok(())
}

#[test]
fn sql_cannot_edit_the_schema_or_a_search_index_behind_sqlite() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), STEPS);
    for sql in [
        "PRAGMA writable_schema = ON; DELETE FROM sqlite_schema;",
        "DELETE FROM message_search_data;",
    ] {
        let result = db.write(|tx| {
            tx.execute_batch(sql)
                .map_err(|error| Error::sqlite("edit", db.path(), error))
        });
        assert!(result.is_err(), "{sql}");
    }
    db.check()?;
    Ok(())
}
