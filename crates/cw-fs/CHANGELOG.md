# Changelog

## Unreleased

### Documentation

- The README's Example section says that the example requests `0700` for its temporary directory
  and nested `store`, subject to the umask. It needs owner write and search permissions on the
  temporary directory and all owner permissions on `store`, so it shows `umask 0022` before
  `cargo run`, and asks for a umask that preserves those permissions when the example is copied
  into a project of your own. The example's rustdoc states the same requirement.

## 0.1.2

### Added

- `rename_new` renames a directory without replacing anything, in one system call, and syncs its
  parent. A taken name is refused. The one exception is on macOS, where a name that is the source
  itself is not refused: the same path stays as it is, and a case-only spelling takes effect on a
  case-insensitive volume. `RenameError` tells a taken name, a filesystem or platform without such
  a rename, another failure and a failed sync apart. Linux and macOS.
- `dir::create_private_dir_no_follow`, on Unix, creates a private directory and its missing parents
  through a path without links. On success each new one is `0700`, whatever the umask. The README
  lists where it returns an error instead.

### Changed

- When `dir::private_root` refuses a shared-writable, non-sticky directory above the path or a
  non-directory ancestor, its diagnostic says why. Both cases still return `Error::Io` (`Kind::Io`)
  with an underlying `PermissionDenied` I/O error.

### Documentation

- The docs say that the umask can remove owner permissions from what this crate creates.
- The example requests `0700` for its temporary root and nested store, subject to the umask. The
  root needs owner write and search permissions to create the store; the store needs owner
  permissions for the later file operations. A umask that removes owner write or search can
  prevent nested creation (for example, `0777` leaves the root at `0000`).

## 0.1.1

### Changed

- `write_atomic` and `create_new` refuse a path with no file name, such as `/`, `..` or an empty
  path, with `Error::Io` of kind `InvalidInput`. Pass a path that ends in a file name.
- `remove` and `append` refuse an empty path the same way. `remove` judges `/` and `..`
  themselves, so the answer no longer depends on the current directory.
- On Unix `Lock::acquire` returns a lock only on the file then at the path: the path, owner, mode
  and link checks run before the wait and again once the lock is taken. A lock file removed or
  replaced during the call is an `Error::Io`, and one whose owner or mode changed is refused as it
  would be before the wait. Leave the lock file in place; after a removal the call can be made
  again.
- A holder record is read strictly: one with a repeated key, a leading zero, a short unicode
  escape or a raw control character names no holder.
- A displayed `Holder` escapes control characters. Its fields hold them as recorded, so escape
  them before printing them yourself.
- Off Linux a timeout no longer names a holder whose process id belongs to another user.
- The temporary file of `write_atomic` and `create_new` is named `.cw-fs-tmp-` and a random
  suffix, so one left by a process that ended can be told apart. Code that matched the old names
  has to match this prefix.
- `append` makes a write again when it was interrupted before writing anything, and flushes a
  file it creates with its metadata.
- The README and rustdoc state what each call judges, what the caller has to provide and what an
  interrupted operation leaves behind.

### Fixed

- `list` returns an empty listing for a directory removed while it is being listed.
- Flushing a parent directory opens only a directory, so it cannot wait on something else found
  at that path.
