//! Opening a connection: a [`Writer`] (or single-call writer for
//! [`crate::Db::write`]) for writes, and a [`Reader`] for reads. There is no
//! pool; a command-line tool opens one per call.
//!
//! - **Files.** Before SQLite sees them, the database and its `-wal`,
//!   `-shm` and `-journal` files are inspected through `cw-fs`: a link, another user's
//!   file, or one with any group or other permission bit is refused. A new
//!   database is created `0600` by `cw-fs`, so SQLite, which gives its
//!   `-wal` and `-shm` files the database's mode, never creates one open to
//!   others.
//! - **Paths.** The directory is resolved first, and the resolved path is
//!   what is inspected, created and opened. The directory is trusted, as in
//!   `cw-fs`; only the file and its companions are held to the checks. A
//!   path that is not valid UTF-8, as given or once resolved, is refused.
//! - **Writers** open read-write, with no create, no mutex and no following
//!   of a link. The journal mode is WAL; the switch's waits, through the
//!   busy handler and through the crate's retry of a busy result, end at
//!   the call's deadline; `synchronous` is `FULL`, so a
//!   committed transaction survives a crash, and a power loss where a sync
//!   reaches the disk (on macOS `fsync` stops at the drive's cache); `foreign_keys` is on; the
//!   `-wal` and `-shm` files are kept after the last connection closes
//!   (`SQLITE_FCNTL_PERSIST_WAL`), so a read-only reader finds them. A
//!   saved version past this build's migration steps is refused (a newer
//!   build may have migrated it). A writer's opening checks run in this order.
//!   Steps 1 to 3 run before any explicit `BEGIN IMMEDIATE` write transaction,
//!   so they hold no such transaction's write lock; step 4's version check
//!   runs inside its pending step's `BEGIN IMMEDIATE`. That is not "no lock
//!   at all" before step 4: a version read can still trigger SQLite's own
//!   recovery (WAL or index recovery on a first attach, or rollback playback
//!   on the read-write path in step 2), and SQLite takes its transient
//!   recovery locks for that work, without an explicit transaction here.
//!   1. **An existing file** — including one with a `-journal` beside it —
//!      is probed through a reader before the read-write open, so a newer
//!      database is refused without WAL recovery by a read-write connection.
//!      The probe is attempted first in every such case; a `-journal`'s
//!      presence alone never skips it. Only when the probe fails with
//!      `SQLITE_READONLY_ROLLBACK` (a read-only reader cannot play a rollback
//!      journal back) does the writer use the read-write recovery path
//!      instead, letting that connection play the journal back to the store's
//!      last commit, and step 2 then covers the version on the recovered
//!      store. A file missing when the call inspects it gets no probe.
//!      [`crate::Db::write`] and [`crate::Db::open_writer`] may then create
//!      it empty, `0600`, through `create_if_missing`, qualified by the race:
//!      if another opener has created the file when `create_if_missing`
//!      looks, or wins the create itself, that other opener's file is
//!      inspected and taken as existing, with no probe of its own, rather
//!      than failing the open. [`crate::Db::checkpoint_truncate`] instead
//!      takes the refuse path for a missing file and returns
//!      [`crate::Error::Missing`]
//!      without creating anything.
//!   2. The read-write connection rechecks the version before the switch to
//!      WAL, for every file, in case a newer build migrated it since the probe.
//!   3. The migration runner reads the version before it decides whether a step
//!      is pending, before any `BEGIN IMMEDIATE`, so an open with nothing pending still
//!      makes this read. It reads again after a checkpoint barrier's busy
//!      result, before it retries or gives up.
//!   4. Each pending step runs in its own `BEGIN IMMEDIATE`, which reads the
//!      version under the write lock: a version past this build's steps is
//!      refused, and a step another connection has already applied is skipped.
//!      Where no step is pending, opening takes no such transaction.
//!
//!   [`crate::Db::write`] runs those checks, then rechecks under its write lock
//!   before its callback. An owned [`Writer`] is checked only while it opens:
//!   its caller is responsible for later writes, beginning each with
//!   `BEGIN IMMEDIATE` and comparing `PRAGMA user_version` with
//!   [`Writer::version`] under that lock, stopping if it differs, as the
//!   [`Writer`] documentation shows. [`crate::Db::checkpoint_truncate`] runs the
//!   opening checks on an existing file only, then checkpoints outside any
//!   transaction; it adds no version check of its own, and neither does
//!   [`Writer::checkpoint_truncate`]. The refusal writes no database content and
//!   leaves the main file and any existing `-wal` data alone, unless a crash
//!   left a rollback journal that SQLite first plays back to the store's own
//!   last commit; though in a writable
//!   directory SQLite may rebuild the
//!   `-shm`, its index, as any connection's first attach may, and may
//!   create a missing `-wal`, empty and owner-only, before a version
//!   check refuses. (A refused connection that closes last may still
//!   checkpoint committed WAL pages into the main file, which changes
//!   neither its content nor its version.) The database file is never
//!   opened outside SQLite: closing such a descriptor would drop the POSIX
//!   locks of every SQLite connection to it in this process.
//! - **Readers** open read-only and `query_only`, write no row, and never
//!   checkpoint on close. A reader holds one read transaction, opened by
//!   its version check, so all it reads is from the version it checked,
//!   until the caller ends that transaction. A database at version 0 with
//!   nothing in it, as a first writer's is until its first migration step
//!   commits, is reported missing, like an absent file. A reader holds no
//!   lock that blocks a writer, with one brief exception: on the first
//!   attach in a process to a WAL whose index is not initialised (after the
//!   last connection closed, say), SQLite's own recovery may take its
//!   recovery and write locks, even for a reader, and a writer meeting that
//!   waits within the lock wait. SQLite maps a database's `-shm` index
//!   once per process, so
//!   a reader opens it the way a writer in this process needs it, by the
//!   directory. In a directory this process can write, the reader shares
//!   the index: SQLite may rebuild the `-shm`, its index rather than
//!   database content, and creates a missing `-wal` (empty) and `-shm`,
//!   owner-only like the database. Where it cannot share a `-shm` this
//!   process cannot write, which no writer here could use either, it opens
//!   the index read-only (`readonly_shm=1`); SQLite may still create a
//!   missing `-wal`, owner-only. In a directory this process cannot write
//!   (a copy, a read-only mount), a reader writes nothing: the index is
//!   opened read-only, and when SQLite cannot read the WAL that way the
//!   reader opens the main file with `immutable=1` and says so, or is
//!   refused when the `-wal` has content. SQLite's WAL open asks for
//!   read-write on an existing owner-writable `-wal`, falling back to
//!   read-only, so it may hold one open read-write; a read-only connection
//!   writes nothing through it. In a writable directory the main
//!   file is never trusted alone.
//! - **Strict readers** ([`crate::Db::read_strict`]) create and change no
//!   file, in a directory this process can write too. They open the index
//!   read-only (`readonly_shm=1`) as an ordinary reader does in a directory
//!   this process cannot write, and look for the `-wal` and `-shm` by name
//!   first, since SQLite would create a missing one. A database with either
//!   missing, or whose index needs recovery, is refused with
//!   `Error::WalUnavailable` (`Kind::Refused`), naming the database and the
//!   missing files, and creating nothing: no row is given from the main file
//!   alone in its place, because in a writable directory a writer may exist, and
//!   so no reader is ever opened `immutable=1` this way. A diagnostic open
//!   probes that file's header and schema through SQLite with `immutable=1`.
//!   Damage found there is `Error::Corrupt`, unless a rollback journal is
//!   present (the probe is skipped) or a nonempty WAL may complete it (only
//!   not-a-database is corrupt). The probe does not inspect every table or
//!   index page, so `WalUnavailable` does not certify data pages. An ordinary
//!   read or write of the database creates the files, as always. Because SQLite
//!   maps the `-shm` once per process, a strict reader that mapped it read-only first makes it
//!   read-only for this process's writers while any connection of the
//!   process to the database lives: [`crate::Db::write`] fails with
//!   `Error::Sqlite` (`SQLITE_READONLY`), as does a write through a
//!   [`Writer`] from [`crate::Db::open_writer`], and nothing is changed.
//!   Once the last connection has closed, a writer maps it writable again.
//! - **The schema preflight** ([`crate::Db::preflight`]) creates and changes
//!   no file because every descriptor it holds is read-only. It looks at
//!   names without opening them, reads the main file's version through
//!   SQLite with `immutable=1` (read-only, no lock, neither the `-wal` nor
//!   the `-shm` opened), and opens the `-wal` itself, read-only, to walk its
//!   frames as SQLite's recovery accepts them. It never opens the `-shm` and
//!   never opens a SQLite connection on the log. The walk cannot see whether
//!   the log's final transaction is visible yet, so the call decides from a
//!   low and a high bound on the version a reader sees, and two looks at the
//!   files bracket its reads, repeated until the lock wait when they differ.
//! - **The lock wait** is one deadline for the whole call: the lock wait
//!   after the call started, by the clock (`Instant`), at most `i32::MAX`
//!   milliseconds (about 24.8 days), as `busy_timeout` capped it. It bounds
//!   the waits that go through the connection's busy handler: a lock for the
//!   version check before a write and for the writer's own version read, each
//!   migration step, any migration WAL-truncate barrier,
//!   [`crate::Db::checkpoint_truncate`], and the write lock (`BEGIN IMMEDIATE`); the switch to
//!   WAL, whose waits end at the same deadline whether SQLite waits through
//!   the busy handler (as it can when another connection holds a
//!   rollback-journal database) or returns a busy result, which the crate
//!   retries. One call can wait at several of those points, and all of
//!   them end at the same deadline, so the call stops waiting close to one
//!   lock wait after it started, past it by at most the last step's oversleep
//!   and one retry; a wait that begins after the deadline fails at once. The
//!   busy handler is the crate's own, not SQLite's `busy_timeout`, which
//!   counts its planned sleeps and never reads the clock: it reads the clock
//!   before each retry, sleeps short steps (1 to 16 ms) that end no later
//!   than the deadline, and gives up once it has passed, with
//!   `Error::Locked`. Outside the deadline is SQLite's own retry for a WAL
//!   read mark (`walTryBeginRead`), which never calls the busy handler: it
//!   backs off on its own schedule and, when its retries run out, fails with
//!   `SQLITE_PROTOCOL`, reported as `Error::WalUnavailable` by
//!   [`crate::Db::read_strict`] and by [`crate::Db::read_snapshot`] when both
//!   sidecars are present, and as `Error::Sqlite` (not `Error::Locked`) by
//!   other calls. A [`Reader`] keeps its call's deadline; inside its
//!   snapshot it never waits. A [`Writer`] returned by
//!   [`crate::Db::open_writer`] shares one deadline for opening and migrating,
//!   and then keeps a clock-bounded busy handler that gives each subsequent
//!   lock wait (and each [`Writer::checkpoint_truncate`] call) up to
//!   `lock_wait`.
//! - **The file is suspect.** Before its first SQL every connection turns on
//!   SQLite's defensive mode and `cell_size_check`, and turns off
//!   `trusted_schema`.
//! - **Pragmas** are set with plain SQL, not `rusqlite`'s helper, which reads
//!   the schema first and so fails on a read-only directory.

mod deadline;
mod file;
mod pragma;
mod preflight;
mod reader;
mod snapshot;
mod stamp;
mod wal;
mod writer;

pub(crate) use deadline::Deadline;
pub(crate) use file::{create_if_missing, inspect, resolve};
pub(crate) use pragma::{get as get_pragma, set as set_pragma, suspect_file, user_version};
pub(crate) use preflight::preflight;
pub use reader::Reader;
pub(crate) use reader::{open as open_reader, open_strict as open_strict_reader};
pub(crate) use snapshot::open as open_snapshot;
pub use writer::Writer;
pub(crate) use writer::{
    CheckpointAttempt, checkpoint_truncate, open as open_writer,
    open_existing as open_existing_writer, open_handle as open_writer_handle,
    try_checkpoint_truncate_once,
};

#[cfg(test)]
mod tests;
