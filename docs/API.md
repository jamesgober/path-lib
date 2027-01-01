<h1 align="center">
    <img width="99" alt="Rust logo" src="https://raw.githubusercontent.com/jamesgober/rust-collection/72baabd71f00e14aa9184efcb16fa3deddda3a0a/assets/rust-logo.svg">
    <br><b>path-lib</b><br>
    <sub><sup>API REFERENCE</sup></sub>
</h1>
<div align="center">
    <sup>
        <a href="../README.md" title="Project Home"><b>HOME</b></a>
        <span>&nbsp;&mdash;&nbsp;</span>
        <span>API</span>
        <span>&nbsp;&mdash;&nbsp;</span>
        <a href="./PERFORMANCE.md" title="Performance"><b>PERFORMANCE</b></a>
        <span>&nbsp;&mdash;&nbsp;</span>
        <a href="./GUIDELINES.md" title="Developer Guidelines"><b>GUIDELINES</b></a>
        <span>&nbsp;&mdash;&nbsp;</span>
        <a href="./STABILITY-1.0.md" title="Stability Contract"><b>STABILITY</b></a>
    </sup>
</div>
<br>

> **Status:** This reference tracks the public surface of `path-lib` **1.4.0**. Everything documented here is frozen for 1.x under the [stability contract](./STABILITY-1.0.md).

## Table of Contents

- [App](#app)
  - [Constructors](#constructors)
  - [Portable detection](#portable-detection)
  - [Overrides](#overrides)
  - [Directories](#directories)
  - [Sub-paths](#sub-paths)
  - [Creating and managing](#creating-and-managing)
- [Kind and Scope](#kind-and-scope)
- [Directory Tables](#directory-tables)
- [OS Folders](#os-folders)
  - [`expand_home`](#expand_home)
- [Path Helpers](#path-helpers)
- [Validation Rules](#validation-rules)
- [Filesystem Operations](#filesystem-operations)
  - [`write_atomic`](#write_atomic)
  - [Owner and permission checks](#owner-and-permission-checks)
  - [`file_access`](#file_access)
- [Errors](#errors)
  - [Reasons](#reasons)
- [Design Notes](#design-notes)

<br>

## App

`App` holds the eight directories of one application for one scope. Construction validates the name and resolves every directory; after that, accessors are infallible and allocation-free. Nothing is created on disk until `ensure` or `create` is called. `App` is `Clone + Send + Sync`.

### Constructors

| Function | Scope | Fails when |
|---|---|---|
| `App::new(name)` | Current user | Name invalid; home directory unknown |
| `App::global(name)` | Whole machine | Name invalid; on Windows, `%ProgramData%` unknown |
| `App::portable(name, root)` | Everything under `root` | Name invalid; `root` empty |
| `App::auto(name)` | Portable beside the executable, or current user | As for `portable` or `new` |

The name becomes a directory name, so it follows the single-segment [validation rules](#validation-rules) and may not start with `~`. It is used exactly as given; `App::new("MyApp")` produces `MyApp` directories on every platform.

```rust
use path_lib::App;

let user = App::new("MyApp")?;
let svc = App::global("MyApp")?;
let port = App::portable("MyApp", path_lib::exe_dir()?)?;
# Ok::<(), path_lib::Error>(())
```

`App::portable` lays out `root/data`, `root/config`, `root/cache`, `root/logs`, `root/state`, `root/run`, `root/temp`, and `root/documents`. A relative `root` is pinned to the current directory at construction.

### Portable detection

```rust
use path_lib::{App, Scope};

let app = App::auto("MyApp")?;
assert!(matches!(app.scope(), Scope::User | Scope::Portable));
# Ok::<(), path_lib::Error>(())
```

`App::auto` returns `App::portable(name, exe_dir())` when an entry named `PORTABLE_MARKER` (`.portable`) exists in the executable's directory, and `App::new(name)` otherwise, including when the executable's directory cannot be determined. Ship the same binary in an installer and in a zip, and put an empty `.portable` file in the zip. The marker is checked once, at construction; creating or deleting it later does not affect an existing `App`.

### Overrides

```rust
use path_lib::{App, Kind};

let data = std::env::temp_dir().join("myapp-data");
let app = App::new("MyApp")?
    .with_dir(Kind::Data, &data)?    // explicit
    .with_env("MYAPP")?;            // MYAPP_DATA_DIR, MYAPP_LOGS_DIR, ...
# let _ = app;
# Ok::<(), path_lib::Error>(())
```

| Method | Does | Fails with `InvalidPath` and |
|---|---|---|
| `with_dir(kind, dir)` | Replaces one kind's directory | `Reason::Empty`, `Reason::NotAbsolute`, or `Reason::SharedDir` |
| `with_env(prefix)` | Applies `<PREFIX>_<KIND>_DIR` for every kind | `Reason::NotAbsolute` or `Reason::SharedDir` |

Both take and return the `App` by value, so they chain after any constructor. The new directory must be absolute; it is cleaned, and it is not created until `ensure` or `create`. An override that would equal the directory of another kind is rejected with `Reason::SharedDir`, which keeps every kind distinct. Setting a kind to its current directory is allowed.

`with_env` reads one variable per kind, named with [`Kind::env_name`](#kind-and-scope). With the prefix `MYAPP` these are `MYAPP_DATA_DIR`, `MYAPP_CONFIG_DIR`, `MYAPP_CACHE_DIR`, `MYAPP_LOGS_DIR`, `MYAPP_STATE_DIR`, `MYAPP_RUNTIME_DIR`, `MYAPP_TEMP_DIR`, and `MYAPP_DOCUMENTS_DIR`. Unset and empty variables leave the directory unchanged. Other values go through the same checks as `with_dir`, in `Kind::ALL` order, and an error's `path` reads `NAME=value` so the offending variable is easy to find. The prefix must be non-empty ASCII letters, digits, and `_`, not starting with a digit; otherwise `with_env` fails with `InvalidName`.

### Directories

```rust
# let app = path_lib::App::new("MyApp")?;
let data: &std::path::Path = app.data();
let same = app.dir(path_lib::Kind::Data);
# assert_eq!(data, same);
# Ok::<(), path_lib::Error>(())
```

`data()`, `config()`, `cache()`, `logs()`, `state()`, `runtime()`, `temp()`, `documents()`, and `dir(kind)` return `&Path`. `dirs()` iterates `(Kind, &Path)` pairs in `Kind::ALL` order. `name()` and `scope()` return what the `App` was built with. `Display` prints a table of every directory.

```rust
# let app = path_lib::App::new("MyApp")?;
for (kind, dir) in app.dirs() {
    println!("{kind:<9} {}", dir.display());
}
# Ok::<(), path_lib::Error>(())
```

### Sub-paths

```rust
# let app = path_lib::App::new("MyApp")?;
let p = app.data_at("big/sloppy/floppy")?;            // PathBuf
let q = app.at(path_lib::Kind::Data, "\\big\\sloppy\\floppy\\")?;
assert_eq!(p, q);
# Ok::<(), path_lib::Error>(())
```

`data_at`, `config_at`, `cache_at`, `logs_at`, `state_at`, `runtime_at`, `temp_at`, `documents_at`, and `at(kind, sub)` join a relative sub-path onto the base after validating it. See [`join`](#join) for the accepted syntax. An empty sub-path returns the base directory.

### Creating and managing

| Method | Does |
|---|---|
| `ensure(kind)` | Creates the kind's directory if missing; returns it |
| `ensure_all()` | `ensure` for every kind |
| `create(kind, sub)` | Validates `sub`, creates it with parents, returns the path |
| `ensure_private(kind)` | Like `ensure`, but private to the current user on every OS (since 1.1) |
| `create_private(kind, sub)` | Like `create`, with the permissions of `ensure_private` (since 1.1) |
| `list(kind, sub)` | Sorted entries of a sub-directory |
| `remove(kind, sub)` | Deletes a sub-path; empty `sub` deletes the kind's directory. Refuses a path that is or holds another kind's directory (since 1.3) |
| `clear(kind)` | Deletes everything inside the kind's directory except other kinds nested in it; returns the count (since 1.3) |
| `find(kind, pattern)` | Name search under the kind's directory |

`ensure` and `create` create user and portable directories private to the owner, and global ones readable but not writable by other users:

| | User and portable | Global |
|---|---|---|
| Unix | mode `0700` | mode `0755` |
| Windows (since 1.3) | protected list: current user, `SYSTEM`, `Administrators` | the same plus read and list for `Users` |

Before 1.3, Windows directories inherited the parent's list, which under `%ProgramData%` lets every local user create files and folders.

**Existing directories are checked (since 1.3).** Before an existing directory of the application is used, it must be owned by the current user or an administrator account (root on Unix; `SYSTEM` or `Administrators` on Windows), and other accounts must not be able to write to it: no group or other write bit on Unix, no DACL entry granting another account a write right on Windows (entries inherited by new children included). This applies to the kind's directory, to the kind it is nested in (the Windows global config is inside `%ProgramData%\<app>`), and to every component of `sub` in `create`. Anything else is refused with `Error::Refused` and a reason that says what is wrong; the directory is not changed. So a directory another user created first in a shared location (`%ProgramData%`, `/var/tmp`, `/tmp` on macOS) cannot take over the application's files. A portable layout on a Windows volume without access control lists (FAT, exFAT) is accepted. Directories above the application's own (`/var`, `%ProgramData%`) are not checked.

A symbolic link or junction where one of those directories should be is refused rather than followed, so a link planted in a shared location cannot redirect the application's files. Since 1.3 that includes links in the middle of `sub`: `create(kind, "a/b")` refuses a link at `a`.

Some kinds nest inside others: on Windows cache, logs, state, and runtime live inside data; on Linux logs live inside state and temp inside cache; on macOS state and runtime live inside data. `remove` refuses a path that would delete another kind with it; `clear` empties a directory and keeps the nested kinds.

`ensure_private` and `create_private` (since 1.1) are for directories other users must not read, such as logs, audit records, crash reports, and keys, in every scope:

- **Unix:** mode `0700` (subject to the umask), also for `Scope::Global`.
- **Windows:** a protected access control list, set when the directory is created: full control for the current user, `SYSTEM`, and `Administrators`, nothing for anyone else, no inheritance from the parent, and inherited by everything created inside.

Missing parents are created the same way. A directory that already exists must pass the checks above, and the kind's directory itself must also be unreadable by other accounts (no group or other bits on Unix; no read right for another account on Windows). Its access is never changed: a directory that fails is refused.

<br>

## Kind and Scope

| `Kind` | Holds |
|---|---|
| `Data` | Persistent data: databases, user content, indexes. Back this up. |
| `Config` | Configuration a user or administrator may edit |
| `Cache` | Regenerable data. Safe to delete at any time. |
| `Logs` | Log files |
| `State` | Survives restarts but not worth backing up: history, window positions |
| `Runtime` | Sockets, PID files, locks |
| `Temp` | Private scratch space |
| `Documents` | Files the user is meant to open, inside their documents folder |

`Kind::ALL` lists every kind; `kind.name()` gives `"data"`, `"config"`, and so on, and `kind.env_name()` gives the upper-case suffix used by [`with_env`](#overrides): `DATA`, `CONFIG`, `CACHE`, `LOGS`, `STATE`, `RUNTIME`, `TEMP`, or `DOCUMENTS`.

`Scope` is `User`, `Global`, or `Portable`.

Both enums are `#[non_exhaustive]`, so a kind or scope can be added in a minor release. Match on them with a wildcard arm, or iterate `Kind::ALL`:

```rust
use path_lib::Kind;

fn backed_up(kind: Kind) -> bool {
    match kind {
        Kind::Data | Kind::Config | Kind::Documents => true,
        _ => false,
    }
}
```

<br>

## Directory Tables

### Linux and BSD

| Kind | User | Global |
|---|---|---|
| data | `$XDG_DATA_HOME/<app>` (`~/.local/share/<app>`) | `/var/lib/<app>` |
| config | `$XDG_CONFIG_HOME/<app>` (`~/.config/<app>`) | `/etc/<app>` |
| cache | `$XDG_CACHE_HOME/<app>` (`~/.cache/<app>`) | `/var/cache/<app>` |
| logs | `$XDG_STATE_HOME/<app>/logs` | `/var/log/<app>` |
| state | `$XDG_STATE_HOME/<app>` (`~/.local/state/<app>`) | `/var/lib/<app>/state` |
| runtime | `$XDG_RUNTIME_DIR/<app>`, else `<state>/run` | `/run/<app>` (`/var/run/<app>` on BSD) |
| temp | `$XDG_CACHE_HOME/<app>/tmp` | `/var/tmp/<app>` |
| documents | `XDG_DOCUMENTS_DIR/<app>` (`~/Documents/<app>`) | `/srv/<app>` |

Relative `XDG_*` values are ignored, as the specification requires. User temp is placed under the private cache directory rather than the shared `/tmp`, where another user could pre-create `/tmp/<app>`.

### macOS

| Kind | User | Global |
|---|---|---|
| data | `~/Library/Application Support/<app>` | `/Library/Application Support/<app>` |
| config | `~/Library/Preferences/<app>` | `/Library/Preferences/<app>` |
| cache | `~/Library/Caches/<app>` | `/Library/Caches/<app>` |
| logs | `~/Library/Logs/<app>` | `/Library/Logs/<app>` |
| state | `<data>/state` | `<data>/state` |
| runtime | `<data>/run` | `/var/run/<app>` |
| temp | `$TMPDIR/<app>` (per-user) | `/var/tmp/<app>` |
| documents | `~/Documents/<app>` | `/Users/Shared/<app>` |

`TMPDIR` is a per-user directory under `/var/folders`. When a process starts without it (launchd jobs, cron, `sudo`), user temp uses the same directory from `confstr(_CS_DARWIN_USER_TEMP_DIR)` (since 1.3; before, the shared `/tmp`), and `~/Library/Caches/TemporaryItems` only if that fails.

### Windows

| Kind | User | Global |
|---|---|---|
| data | `%LOCALAPPDATA%\<app>` | `%ProgramData%\<app>` |
| config | `%APPDATA%\<app>` (roaming) | `<data>\config` |
| cache | `<data>\cache` | `<data>\cache` |
| logs | `<data>\logs` | `<data>\logs` |
| state | `<data>\state` | `<data>\state` |
| runtime | `<data>\run` | `<data>\run` |
| temp | `%TEMP%\<app>` | `<data>\temp` |
| documents | `<Documents>\<app>` | `%PUBLIC%\Documents\<app>` |

Folders come from `SHGetKnownFolderPath`, so redirected folders (OneDrive backup on Windows 11) resolve correctly. Environment variables are the fallback.

<br>

## OS Folders

| Function | Returns | Fails |
|---|---|---|
| `home()` | `Result<&'static Path>` | No home directory |
| `documents()`, `desktop()`, `downloads()`, `pictures()`, `music()`, `videos()` | `Result<&'static Path>` | No home directory |
| `root()` | `Result<&'static Path>` (`/` or `C:\`) | Windows only, if the system drive is unknown |
| `temp()` | `&'static Path` | Never |
| `exe()`, `exe_dir()` | `Result<&'static Path>` | The OS cannot report the executable |
| `os()` | `Os` (compile-time constant) | Never |

Values are resolved on first use and cached for the life of the process. User folders and machine folders are cached separately, so a process without a home directory can still use global paths. On Linux, the user folders follow `user-dirs.dirs` (including localised names such as `~/Dokumente`).

### `expand_home`

```rust
let home = path_lib::home()?;
assert_eq!(path_lib::expand_home("~/data")?, home.join("data"));
assert_eq!(path_lib::expand_home("/var/lib/x")?, std::path::Path::new("/var/lib/x"));
assert!(path_lib::expand_home("~root/x").is_err());
# Ok::<(), path_lib::Error>(())
```

| Input | Result |
|---|---|
| `~` | `home()` |
| `~/rest` (also `~\rest` on Windows) | `home()` joined with `rest`, cleaned |
| `~name` | `InvalidPath` with `Reason::OtherUser` |
| Anything not starting with `~` | Returned unchanged |

Use it on paths read from configuration files and environment variables, such as values passed to [`with_dir`](#overrides). It fails with `Unresolved` only when the input starts with `~` and there is no home directory. `$VAR` and `%VAR%` are deliberately not expanded: expanding them would let a configuration value pull arbitrary environment state into a path.

<br>

## Path Helpers

### `join`

```rust
let p = path_lib::join("/srv/files", "uploads/2026")?;
# Ok::<(), path_lib::Error>(())
```

Joins a relative sub-path onto any base, with the same rules as the `*_at` accessors. `/` and `\` are both separators; leading, trailing, and repeated separators and `.` segments are ignored. The result uses the platform separator and is always inside the base.

### `sanitize`

```rust
assert_eq!(path_lib::sanitize("Q3: final?.pdf"), "Q3_ final_.pdf");
assert_eq!(path_lib::sanitize("CON"), "_CON");
```

Turns any text into one valid name: rejected characters become `_`, trailing dots and spaces are removed, a leading `~` becomes `_`, device names gain a `_` prefix, long input is cut on a character boundary, and empty results become `_`. The output is always accepted by `join`, and `sanitize` is idempotent.

### `clean`

```rust
use std::path::Path;
assert_eq!(path_lib::clean("a/./b//../c/"), Path::new("a").join("c"));
```

Lexical normalisation without touching the filesystem: removes `.` and redundant separators, resolves `..` against the previous segment, and never climbs above a root. On Windows `/` is accepted as a separator; on Unix `\` is an ordinary character.

<br>

## Validation Rules

Applied by `join`, every `*_at` accessor, `App` names (as a single segment), and `find` patterns (with `*` and `?` allowed).

| Rule | `Reason` |
|---|---|
| `..` anywhere | `Traversal` |
| Starts with a drive letter (`C:`) | `Absolute` |
| First segment starts with `~` | `HomeShortcut` |
| ASCII or C1 control character, including NUL | `ControlChar` |
| `< > : " \| ? *`, or a full-width / look-alike form of a reserved character or separator | `ReservedChar(c)` |
| Bidirectional override or isolate (U+202A&ndash;202E, U+2066&ndash;2069) or BOM | `InvisibleChar(c)` |
| `CON`, `PRN`, `AUX`, `NUL`, `COM0`&ndash;`COM9`, `LPT0`&ndash;`LPT9`, `COM¹²³`, `LPT¹²³`, `CONIN$`, `CONOUT$`, with any extension | `ReservedName` |
| Segment ends in `.` or space | `TrailingDotOrSpace` |
| Segment over 255 bytes | `SegmentTooLong` |
| Input over 4096 bytes | `TooLong` |
| More than 128 segments | `TooDeep` |
| Separator inside a single name | `Separator` |

Every rule applies on every platform, so a path accepted on Linux is also valid on Windows. Joiners and directional marks (U+200C, U+200D, U+200E, U+200F) are allowed because real scripts depend on them.

<br>

## Filesystem Operations

| Function | Behaviour |
|---|---|
| `make_dir(path)` | Creates a directory and parents; succeeds if it exists |
| `make_file(path)` | Creates an empty file and parents; never overwrites |
| `exists(path)` | `true` for anything at the path, including broken links |
| `list(dir)` | Sorted entries |
| `remove(path)` | Deletes a file, link, or tree; `Ok(false)` if absent |
| `copy(from, to)` | File or tree; returns bytes copied; never overwrites |
| `move_to(from, to)` | Atomic rename, or copy then delete across volumes |
| `find(root, pattern)` | Recursive name search with `*` and `?`; sorted |
| `write_atomic(path, contents)` | Replaces a file's contents atomically; creates the file and its parents if missing |
| `write_atomic_private(path, contents)` | `write_atomic` for secrets: the result is private to the current user (since 1.3) |
| `check_owner(path, others)` | Refuses a file or directory with an untrusted owner, or that other accounts can change (or read) (since 1.3) |
| `check_owner_private(path)` | `check_owner` with `Others::NoAccess` (since 1.3) |
| `open_checked(path, others)` | Opens a regular file for reading after `check_owner`'s checks on the handle (since 1.3) |
| `file_access(&file)` | Windows only: whether other accounts can change or read an open file (since 1.2) |

Guarantees:

- **No overwrites.** Copy, move, and file creation fail with `AlreadyExists`. [`write_atomic`](#write_atomic) is the deliberate exception: replacing a file is its purpose.
- **No link following.** `remove` deletes a link, never its target. `find` lists links but does not descend into them. `copy` refuses trees containing links or special files.
- **Protected paths.** `remove` and `move_to` refuse filesystem roots, top-level directories (`/usr`, `C:\Users`), the home directory and its parents, the user's standard folders, and the OS temp directory. Checks compare case-insensitively on Windows and macOS and are repeated on the symlink-resolved form.
- **Atomic copies.** A copy is built under a hidden sibling name and renamed into place only when complete; on failure the partial copy is deleted. On Windows the rename and the deletion are tried again while another program holds a file, as for [`write_atomic`](#write_atomic).
- **Bounded walks.** Trees deeper than `MAX_WALK_DEPTH` (256) are refused; walks are iterative, so depth never threatens the stack. Matching one name against a pattern takes at most `pattern length * name length` steps, both capped at 255 bytes.
- **Unchecked by design.** `make_dir`, `make_file`, and the parent directories `write_atomic` creates take any path, so they do not check the owner or permissions of directories that already exist. Use the `App` methods, or `check_owner`, for directories that may be shared.

Checks and actions are separate system calls, so another process can change the filesystem between them. The guards prevent mistakes, not a hostile process racing this one in the same directory.

`move_to` renames when source and destination are on the same volume. Across volumes it copies, then removes the source. If the copy succeeded but removing the source failed, the error is `Io` with `op` set to `"remove moved source"`: the destination is complete, and the source may be partly deleted, because a directory's contents can be removed before the directory itself fails. Treat the destination as the surviving version.

### `write_atomic`

```rust
let dir = std::env::temp_dir().join("path-lib-api-write-atomic");
let file = dir.join("app.conf");
path_lib::write_atomic(&file, "port = 7000\n")?;
path_lib::write_atomic(&file, "port = 7001\n")?;
assert_eq!(std::fs::read_to_string(&file).unwrap(), "port = 7001\n");
# path_lib::remove(&dir)?;
# Ok::<(), path_lib::Error>(())
```

The contents are written to a hidden temporary sibling, flushed to disk with `sync_all`, and renamed over `path`. A reader sees either the old file or the complete new one, never a partial write, even if the program dies midway. The contents are flushed before the rename and the rename after it (on Windows since 1.4), so once the call has returned `Ok`, the new file is there after a power loss. Missing parent directories are created; they are not flushed one by one.

- **Permissions.** On Unix an existing file's permission bits are copied to the new file, so a `0600` file stays `0600`. Since 1.3 the temporary file is created with mode `0600` and receives the final bits only after the contents are written, and the existing owner and group are kept when the process may set them (root, or a group the user belongs to). A new file gets the process default. On Windows the file inherits the directory's access control list.
- **Symbolic links.** If `path` is a link, the file it points to is replaced and the link is kept.
- **Refused.** A directory, a broken symbolic link, or a path without a file name fails with `Refused`.
- **Files another program holds (Windows).** A virus scanner, an indexer, or a reader that does not share the file for deletion makes the rename fail while it holds the old or the new file. Since 1.3.1 the rename is tried again for about 0.7 seconds, and removing the temporary file after a failure for about 0.3 seconds, so a call can block for about a second longer. A read-only target and a file the access control list does not let the process replace fail at once; other refusals look the same as a held file and are returned after the tries.
- **Durability on Windows.** Windows keeps a rename in memory until the file system flushes it. Before 1.4 nothing asked for that, so a power loss shortly after a successful call could bring the old file back. Where a directory cannot be flushed, as on a network share, the new file is flushed a second time instead. How much a flush is worth in the end depends on the drive and on the server behind a share.
- **Power loss during the call.** Normally either the old or the new file is there afterwards. Windows does not document that replacing a file on NTFS is all or nothing at that moment, so keep a second copy of anything you cannot afford to lose.
- **When only the last flush fails.** The call returns an `Io` error, but the new file is already in place. `error.is_replaced()` is then `true`, and the message says so. Readers see the new contents; a power loss may undo that. Writing the file again is safe and tries the flush again.
- **Which file was refused (Windows, since 1.4).** When the rename is refused, `error.refused_file()` is `Some(RefusedFile::Existing)` for the file to be replaced, `Some(RefusedFile::Temporary)` for the new one, or `None` when that could not be told. Windows gives the same error for both, so the two are looked at right after the last try. Always `None` on Unix.
- **Failure.** On any other error the original file is untouched and the temporary file is removed. If it cannot be removed because another program keeps holding it, it is emptied where that program shares it for writing, and the `Io` error's message names the file and says whether it was emptied. The operating system's error is then the `source()` of the `io::Error`; `error.raw_os_error()` finds its code either way. If a secret may still be in it, delete the named file.

It is the one operation in the crate whose purpose is to overwrite. Use it for configuration, state, and other files that must never be seen half-written.

`write_atomic_private` (since 1.3) is the same for secrets, new or existing. On Unix the result is `0600`, created that way. On Windows the temporary file is opened with no sharing and given a protected list (current user, `SYSTEM`, `Administrators`) before anything is written; the rename keeps it. Missing parents are created private.

### Owner and permission checks

Since 1.3. `check_owner(path, others)` refuses a file or directory unless it is owned by the current user or an administrator account (root on Unix; `SYSTEM` or `Administrators` on Windows) and other accounts can do no more than `others` allows:

| `Others` | Unix | Windows |
|---|---|---|
| `MayRead` | no group or other write bit | no DACL entry grants another account a write right |
| `NoAccess` | no group or other bit at all | no entry grants another account a write or read right |

Everything is read from an open handle, and the final component is never followed: a symbolic link, junction, or special file is refused. On Unix the handle is compared with the path's own device and inode, so an entry swapped in between is refused too. For a directory on Windows, entries that only pass rights on to new children count as well (`CREATOR OWNER` excepted, since it becomes the creator), and a volume without access control lists fails. `Users`, `Authenticated Users`, and `Everyone` count as other accounts, because other users belong to them.

`open_checked(path, others)` makes the same checks on a regular file and returns the handle opened for reading, so the file checked is the file read. On Unix it opens without blocking, so a FIFO planted where a configuration file should be is refused instead of hanging the program.

```rust
use std::io::Read as _;
use path_lib::Others;

let mut text = String::new();
path_lib::open_checked(&env_file, Others::NoAccess)?.read_to_string(&mut text)?;
```

`check_owner_private(path)` is `check_owner(path, Others::NoAccess)`. The `App` methods that create directories use the same checks.

### `file_access`

Windows only, since 1.2. Reports who besides the current user, `SYSTEM`, and `Administrators` can change or read an open file. Check configuration, `.env`, and secret files with it after opening them and before reading them. A machine-wide directory such as `%ProgramData%\<app>\config` lets every local user create files by default, so a service that reads its configuration from there cannot assume the files are its own.

```rust
use std::fs::File;

let file = File::open(&config)?;
let access = path_lib::file_access(&file)?;
if !access.enforced || !access.owner_trusted || access.others_can_write {
    return Err("another account can change the configuration".into());
}
// For a secret, also refuse `access.others_can_read`.
```

`FileAccess` is `Debug + Clone + Copy + PartialEq + Eq` and `#[non_exhaustive]`:

| Field | Meaning |
|---|---|
| `enforced` | The volume keeps access control lists (`FILE_PERSISTENT_ACLS`). When `false` (FAT, exFAT, some network shares) anyone can change any file there; the other fields are then set to the unsafe answer (owner not trusted, others can write and read) |
| `owner_trusted` | The owner is the current user, `SYSTEM` (`S-1-5-18`), or `BUILTIN\Administrators` (`S-1-5-32-544`) |
| `others_can_write` | The DACL grants another account a right that changes the file, its attributes, or its security: write or append data, write extended attributes or attributes, delete, change permissions, take ownership, generic write, or generic all. `OWNER RIGHTS` (`S-1-3-4`) is trusted exactly when the owner is. A NULL DACL makes this `true` |
| `others_can_read` | The same for read data, generic read, or generic all |

- **From the handle.** The owner and the access control list come from the open handle (`GetSecurityInfo`), never from the path, so the file checked is the file read. The handle needs `READ_CONTROL`, which `File::open` and `File::create` both request; without it the call fails with `PermissionDenied`.
- **Errs toward refusing.** Only entries that grant access and apply to the file itself are counted. Deny entries are ignored, so the answer can overstate what other accounts can do but never understate it. Groups the current user belongs to, such as `Users` or `Everyone`, count as other accounts, because other users belong to them too.
- **Malformed data.** The security descriptor is parsed with every offset and length checked; anything inconsistent fails with `InvalidData`.
- **Cost.** Three system calls (volume flags, security descriptor, process token) and one pass over the access control list.

On Unix, the same check is the mode and owner of the open descriptor (`std::os::unix::fs::MetadataExt`), so the crate adds nothing there.

<br>

## Errors

All fallible functions return `path_lib::Result<T>`.

| Variant | Meaning | What to do |
|---|---|---|
| `InvalidName { name, reason }` | App name rejected | Choose another name |
| `InvalidPath { path, reason }` | Sub-path or pattern rejected | Fix the input, or `sanitize` user input first |
| `Unresolved { dir }` | The OS did not report a directory | Set `HOME`, or use `App::global` / `App::portable` |
| `AlreadyExists { path }` | Destination is taken | Remove it first or pick another |
| `NotFound { path }` | Source is missing | Check the path |
| `Refused { path, reason }` | A guard blocked a dangerous operation, or an existing file or directory failed an owner or permission check | Nothing was changed; `reason` says what to fix |
| `Io { op, path, source }` | The OS reported an error | Usually permissions or disk space |

`error.reason()` returns the `Reason` for input errors. Since 1.4, `error.raw_os_error()` returns the operating system's error code of an `Io` error, and `error.is_replaced()` and `error.refused_file()` explain a failed [`write_atomic`](#write_atomic). Caller input echoed in an error is truncated to 96 characters (`PREVIEW_CHARS`) and printed with escapes. `Error` is `#[non_exhaustive]`.

### Reasons

The [validation rules](#validation-rules) list the reasons `join` and the `*_at` accessors produce. The others are:

| `Reason` | Raised by |
|---|---|
| `Empty` | An empty app name, `App::portable` root, `with_dir` directory, or `with_env` prefix |
| `NotAbsolute` | `with_dir`, or a `with_env` variable, given a relative path |
| `SharedDir` | `with_dir` or `with_env` would give two kinds the same directory |
| `OtherUser` | `expand_home` given `~name` |

`Reason` is `#[non_exhaustive]`; new reasons may be added in minor releases.

<br>

## Design Notes

**No runtime OS detection.** The operating system is fixed when the binary is compiled, so `os()` is a constant. Storing it in an environment variable at startup would cost more than reading the constant, and writing environment variables is `unsafe` in edition 2024.

**Caching.** Folder lookups are cached in `OnceLock` statics. A static belongs to the whole binary, so every crate in the process shares one resolution. These statics are written once and read-only afterwards; they are the crate's only global state.

**Testability.** Every platform table is resolved through an injected environment lookup, so the rules are unit-tested against arbitrary (including hostile) environments without touching the real one.

**`unsafe` only at the system boundary.** Windows Known Folders need `SHGetKnownFolderPath`, private directories need a security descriptor for `CreateDirectoryW`, private files need `SetSecurityInfo`, and `file_access` needs `GetSecurityInfo`. On Unix the owner check needs `geteuid`, and macOS user temp without `TMPDIR` needs `confstr`. The crate declares these functions directly instead of depending on `windows-sys` or `libc`; every `unsafe` block carries a `SAFETY` comment, the security descriptor read by `file_access` is parsed as a bounds-checked byte slice, and the crate root denies `unsafe_code` everywhere else.
