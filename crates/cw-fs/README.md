# cw-fs

File access for a program's private data directory: durable writes, appends, bounded
reads, owner-only checks, and one advisory lock with a deadline. Mechanism only: it knows
no record and no file name.

| Call | What it does |
|---|---|
| `write_atomic(path, bytes)` | Replace: temporary file in the same directory, sync, rename, sync the directory |
| `create_new(path, bytes)` | The same, but never replaces anything |
| `append(path, line)` | One `write` call and a sync; a short write is an error and may leave a prefix; creates the file `0600` when absent |
| `read(path, Cap)` | The whole file, refused past the cap; never a link, FIFO or device |
| `read_tail(path, Cap)` | The last `Cap` bytes, however large the file; may start mid-line; opened and checked as `read` |
| `list(dir)` | Sorted names; an absent directory is empty; `.DS_Store` and `._*` left out; interrupted work's leftovers are listed |
| `remove(path)` | Remove a regular file and sync the directory |
| `create_private_dir(path)` | Request `0700` for each new component, subject to the umask |
| `dir::create_private_dir_no_follow(path)` | Unix only. Refuse links and restore `0700` on each new component on success, subject to the platform limits below |
| `dir::private_root(path, create)` | Check a private directory and its Unix ancestors before sharing the absolute path across operations; the path keeps system links (macOS's `/var`), which `stage_copy` and `read_consistent` refuse |
| `inspect_file(path)` / `inspect_dir(path)` | `false` when absent; refused when unsafe |
| `stage_copy(live)` | Copy a private tree into a unique, editable sibling; `StagedDir::publish` exchanges it with the live tree |
| `rename_new(from, to)` | Rename a directory to a name nothing occupies, then sync its parent; never replaces anything (on macOS a destination naming the source is not refused, see below) |
| `read_consistent(live, attempts, read)` | Return a complete read or retry when publication changed its generation |
| `Lock::acquire(path, label, wait)` | Exclusive advisory lock, waiting up to `wait` |

Which directories these calls rely on is under
[What the caller provides](#what-the-caller-provides).

## What the caller provides

No other user may be able to change the directories above a path given to this crate.
`dir::private_root` checks that once, before the paths under it are used. The other calls
judge only what this table names, on Unix by owner and mode:

| Call | What it judges |
|---|---|
| `read`, `read_tail`, `append`, `Lock::acquire`, `inspect_file` | The file |
| `list`, `inspect_dir` | The directory |
| `remove` | The file and its directory |
| `read_consistent` | The live directory and its parent |
| `stage_copy`, `StagedDir::publish` | The live directory, its parent and every entry in the tree, for `publish` the staged one |
| `write_atomic`, `create_new` | Neither the directory nor an existing file: the first replaces a file or link of that name, the second refuses any |
| `create_private_dir`, `rename_new` | Nothing that exists |
| `dir::create_private_dir_no_follow` | Every component must be a real directory. Existing directories retain their owner and mode |
| `dir::private_root` | The directory, and every directory above it for being stable |

- **Links above a path.** `stage_copy` and `read_consistent` refuse them. Resolve the path
  first, then check the result with `dir::private_root`.
- **Existing directories.** `create_private_dir` leaves the directory and those above it as
  they are when they exist, also through a link, with whatever owner and mode they have.
  `inspect_dir` checks the directory alone, `dir::private_root` those above it too.
- **Access control lists.** Owner-only means the owner and the mode bits. This crate neither
  reads nor removes access control lists. On a local Linux filesystem with POSIX lists, an
  entry that grants access to another user shows in the group bits, and what this crate
  creates starts with such entries masked off. Elsewhere the mode need not show them: on
  macOS, on network filesystems such as NFSv4 and SMB, and on Windows drives mounted in
  WSL2. There, keep private data where no list grants others access, neither on the data
  itself nor by entries that new files inherit from a directory above.
- **Processes of the same user.** They are trusted: nothing here protects the data from
  them.

### Creating a link-free path on Unix

Use `cw_fs::dir::create_private_dir_no_follow` with a trusted absolute path or
a path relative to a trusted working directory. It rejects empty paths, `..`
and symbolic links, including macOS's `/var`. Use a known link-free spelling
such as `/private/var` when appropriate. The existing `create_private_dir` and
`dir::private_root` keep their link policies.

The helper walks from an open directory descriptor. It restores owner
permissions only after a successful `mkdirat`, then reopens the name and
checks the directory identity and mode. An existing directory may be
shared. Use `inspect_dir` if the destination must itself be private.

- POSIX `mkdirat` returns no descriptor. The helper cannot rule out a
  replacement by another process of the same user before the first check.
- Linux uses the observed mode because a default POSIX access control list
  can supersede the umask. A new directory already at `0700` needs no change.
  Repair through an `O_PATH` descriptor requires a working `/proc/self/fd`
  on procfs. If it is unavailable the helper returns an error.
- On macOS the helper restores permissions through an open directory
  descriptor. If the new directory permits neither search nor reading
  (typically mode `0200` or `0000`), an ordinary caller gets an error naming
  that component. The directory remains at its initial mode and the helper
  creates no descendants beneath it. Changing the umask and retrying
  does not repair an existing directory. Its owner must first verify the
  directory and restore access.
- On other Unix platforms the helper opens directories for reading.
  If the umask removes owner read permission, creation may return an
  error and leave the directory in place.

Errors can leave directories behind. The helper does not flush parents.

## Guarantees

- **Durable.** A crash leaves the old file or the new one, never a torn one. Once a write
  returns, a crash cannot bring the old file back only when the directory sync succeeded.
  On Linux and macOS it runs, and any failure is an error, except that a filesystem that
  cannot sync a directory (`EINVAL`, `ENOTSUP`) is tolerated and the sync is skipped. On
  native Windows the directory sync is a no-op. In both of those cases the guarantee is the
  filesystem's own.
- **Owner-only.** On Unix, `create_private_dir` and `dir::private_root(path, true)`
  request `0700` for new directories. File creation requests `0600`.
  The umask can remove owner permissions. For example,
  a umask of `0777` can leave a new directory at `0000`. The opt-in
  `dir::create_private_dir_no_follow` restores `0700` on new directories or returns
  an error, subject to the platform limits above. `inspect_file`, `inspect_dir`,
  `read`, `append` and `Lock::acquire` refuse state owned by another user, or with any group
  or other permission bit, and the error names the `chmod` that fixes it, with the path
  quoted for the shell. A symbolic link to a directory is refused like any other link.
- **A file opened by name is a regular file.** `lstat`, then `O_NOFOLLOW | O_NONBLOCK`,
  then a check of the descriptor: a link, FIFO, device or directory is refused without
  blocking.

## Limits

- A process that ends during a write can leave a file named `.cw-fs-tmp-*`; one that ends
  during a stage or a publication, a directory named `.cw-fs-stage-*`. `list` returns both.
- A line cut short by a short write stays at the end of the log, and the next `append`
  follows it on the same line. A writer that must keep records apart ends it first.
- `create_private_dir` does not flush the parents of what it creates.
- A "sync directory" error from `write_atomic`, `create_new`, `append` or `remove` comes
  after the change is already visible.
- `read_tail` is not a snapshot of a file that is being appended to or cut shorter.
- A child that forks without running another program shares a held lock.
- The lock is for a local filesystem. On NFS, SMB or FUSE it may exclude only processes on
  the same machine.

## Directory generations

Call `stage_copy(live)` while holding the application's writer lock. Edit `stage.path()`
using the usual file helpers. The immediate parent and every entry in the tree must be
owner-only. Use a stable path without symlinks or parent components. The copy contains
only plain directories and single-link regular files on one filesystem, with fresh inodes
and private modes.

`stage.publish()` syncs the staged files and directories and the shared parent, atomically
exchanges the staged and live names, then syncs their parent again before attempting to
remove the old tree. Use a local Linux or macOS filesystem that supports directory exchange
and directory sync. An unsupported operation fails closed. `PublishError::AfterExchange`
means the new tree is visible but its durability is uncertain. The prior tree stays in
the sibling. An interruption can also leave a private sibling behind. Cleanup of residue
requires the caller's writer lock and confirmation of which live state is durable.

Use `read_consistent` with a bounded, side-effect-free callback that returns materialized
data. It pins the starting directory's inode while checking whether publication raced the
read. It retries even when the read returned an error. Hold the writer lock across the
entire stage-and-publish operation, and publish every change to the live tree through this
helper so the reader can use directory identity as the generation.

## Renaming without replacing

`rename_new(from, to)` puts a prepared directory in place without the risk of replacing
what is there. `std::fs::rename` replaces an empty directory, and checking first leaves a
moment in which the name can be taken. Here the check and the rename are one system call.
Both names must be on one filesystem. It judges no owner or mode, of the directory or of
those above either name, and it follows links above them.

| `RenameError` | What it means | Renamed |
|---|---|---|
| `Occupied` | Something is at the new name: a file, a directory, even an empty one, or a link, even a dangling one. On macOS the source itself is not refused; see below | No |
| `Unsupported` | This filesystem or platform has no such rename. There is no fallback | No |
| `NotRenamed` | Any other failure | No |
| `Unsynced` | The parent directory could not be synced, so a crash can still undo the rename | Yes |

- It does not sync what is inside the directory. Do that first when it has to survive a
  crash.
- On Linux a filesystem answers `EINVAL` both when it has no such rename and when it cannot
  store the name. Both are `Unsupported`, with the system's error as the source.
- On macOS a new name that already means the directory itself is not refused, which is the one
  exception to `Occupied`. The same path stays as it is, and on a volume that ignores case a new
  spelling takes effect. The parent is still synced, so a failed sync is `Unsynced`.

## The lock

An OS advisory lock (`std::fs::File::try_lock`: `flock` on Unix, `LockFileEx` on Windows)
on a file that is never deleted, so the kernel releases it when its holder dies.

- A deadline is required. Polling starts at 1 ms and doubles to 20 ms, and no attempt is
  started after the deadline. The deadline bounds the waiting, not the instant the lock is
  taken: an attempt that starts just before it may finish a few microseconds after.
- The holder records one JSON line (pid, time, label; at most 4096 bytes, so a long label
  is cut) after acquiring and clears it on release. The record is diagnostic and fails
  open: if it cannot be written or synced, the lock is still acquired, `Lock::holder_error()`
  returns the failure for the caller to warn about, and naming the holder becomes best
  effort: a waiter that times out may or may not name it, since a record that was written
  but not synced can still be read. A waiter that times out gets `Error::Locked` naming the holder only while that
  process is alive; nothing decides ownership from the record.
- Every acquire opens the file again, so a second thread of one process waits like another
  process. The same thread asking for a lock it holds gets `Error::Reentrant` at once.
- The lock file is opened without following a link and refused when it has more than one
  hard link. On Unix, once the lock is taken it must still be the file at that path, with the
  same owner, mode and link checks, or `acquire` returns an error.

## What it leaves to others

These are deliberate limits:

- `tempfile`'s `persist` (used here) renames a temporary file without flushing anything.
  This crate adds the flushes and typed errors, for a whole buffer and a `0600` file.
- `atomic-write-file` offers a streaming writer and keeps an existing file's permissions.
  Here a write is one buffer and the file is always `0600`.
- `fs4` offers shared, blocking and async locks. Here there is one exclusive lock, polled
  until a deadline.
- The standard library's `File::lock` and `try_lock` (used here) also offer shared and
  blocking locks. This crate adds the checks on the lock file, the deadline and the holder
  record.
- `cap-std` resolves every path beneath an open directory handle. Here calls take paths and
  rely on a checked root.

## Errors

`cw_fs::Error` has `kind() -> cw_base::Kind` and no code: the unit that wraps it names its
own code (a store wrapping `Locked` might call it `store_locked`). It is not
`#[non_exhaustive]`.

## Platforms

Supported: Linux, macOS, and Windows through WSL2 (which is Linux). Native Windows is
compile-checked only, and has these limits:

| Matter | Linux and macOS | Native Windows |
|---|---|---|
| Symbolic link at the path | Refused | Refused |
| Owner, mode and hard-link checks | Run | Skipped |
| Directory flush after a rename | Run (`EINVAL`/`ENOTSUP` tolerated) | No-op |
| `rename_new` | Runs where the filesystem supports it | Always `Unsupported` |
| Holder named in a lock timeout | When the recorded process is alive | Never, this process included (the record cannot be read through the holder's lock) |
| Same thread re-acquiring a lock | Refused for any path spelling | Refused only for the same spelling |

Whether a recorded holder is alive: Linux checks the pid and the process's start time, so an
exited process, a zombie, a reused pid, or a record with no start time (an older build's, or
one written when `/proc` could not be read) is not named. macOS checks only that the pid is a
process of this user, so a zombie, or another such process that reused the pid, may be named.

## Example

The example requests `0700` for its temporary directory and nested `store`, subject to the umask.
It needs owner write and search permissions on the temporary directory to create `store`; removing
either can make nested creation fail. The store needs owner read, write, and search permissions for
the later file operations. For example, `0777` leaves the temporary directory at `0000`. Run it
with a umask that preserves all owner permissions, such as:

```sh
umask 0022
cargo run -p cw-fs --example private_store
```

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-fs tempfile
```

Choose a umask that preserves owner write and search permissions on the temporary directory and
all owner permissions on the nested store.

## License

MIT.
