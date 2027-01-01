//! Atomic file replacement.

use std::fs;
use std::io;
use std::path::Path;

use super::basic::{NewDir, create_tree};
use super::{RenameFn, SyncFn, create_dir, held, os_rename, os_sync, staging_path};
#[cfg(windows)]
use crate::error::FLUSH_REPLACED;
use crate::error::{Error, FLUSH_DIRECTORY, Result};

/// Replaces the contents of a file atomically, creating it (and missing
/// parents) if needed.
///
/// The new contents are written to a hidden temporary sibling, flushed to
/// disk, and renamed over `path`, so readers see either the old file or
/// the complete new one, never a partial write, even if the program dies
/// midway. Use it for configuration, state, and `.env` files.
///
/// - **Permissions.** On Unix, an existing file's permission bits are
///   copied to the new file, so a `0600` secrets file stays `0600`. The
///   temporary file is created with mode `0600` and receives the final
///   bits only once the contents are written and flushed, so the contents
///   are never readable by more accounts than the final file allows. When
///   the process may (as root, or for a group the user belongs to), the
///   existing file's owner and group are kept too. A new file gets the
///   process default. On Windows the new file inherits the directory's
///   access control list. For a file that holds secrets, use
///   [`write_atomic_private`].
/// - **Symbolic links.** If `path` is a link, the file it points to is
///   replaced and the link is kept, so managed dotfiles keep working.
/// - **Durability.** After the rename the parent directory is flushed too,
///   so that the new file, not the old one, is there after a power loss.
///   Windows does this since 1.4. Where Windows cannot flush a directory,
///   such as on a network share, the new file is flushed again instead.
///   If that last flush fails, the call returns an error although the new
///   file is in place: [`Error::is_replaced`] is then `true`. Parent
///   directories the call had to create are not flushed one by one.
/// - **Power loss during the call.** Normally either the old or the new
///   file is there afterwards. Windows does not document that replacing a
///   file on NTFS is all or nothing at that moment, so keep a second copy
///   of anything you cannot afford to lose.
/// - **Files another program holds (Windows).** A virus scanner, an
///   indexer, or a reader that does not share the file for deletion can
///   hold the old or the new file for a moment, and the rename then
///   fails. It is tried again for about 0.7 seconds, and removing the
///   temporary file after a failure for about 0.3 seconds, so the call
///   can block the thread for about a second longer. A read-only target
///   and a file the access control list does not let this process replace
///   fail at once. Windows reports other refusals with the same error as
///   a held file, so those are only returned after the tries.
///
/// Unlike the rest of this module, this function exists to overwrite:
/// replacing a file's contents is its purpose.
///
/// # Errors
///
/// - [`Error::Refused`] if `path` is a directory, a broken symbolic link,
///   or has no file name.
/// - [`Error::Io`] if writing, flushing, or renaming fails (including a
///   read-only target on Windows). The original file is left untouched
///   and the temporary file is removed, except when only the flush after
///   the rename failed: see [`Error::is_replaced`]. When Windows refused
///   the rename, [`Error::refused_file`] says which of the two files was
///   the cause. If the temporary file cannot be removed, because
///   another program keeps holding it, the message names it and says
///   whether it could at least be emptied; the operating system's error
///   is then the [`source`](std::error::Error::source) of the
///   [`io::Error`] in `source`; [`Error::raw_os_error`] finds its code
///   either way.
///
/// # Examples
///
/// ```
/// let dir = std::env::temp_dir().join("path-lib-doc-write-atomic");
/// let file = dir.join("app.conf");
/// path_lib::write_atomic(&file, "port = 7000\n")?;
/// path_lib::write_atomic(&file, "port = 7001\n")?;
/// assert_eq!(std::fs::read_to_string(&file).unwrap(), "port = 7001\n");
/// # path_lib::remove(&dir)?;
/// # Ok::<(), path_lib::Error>(())
/// ```
pub fn write_atomic(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<()> {
    write_atomic_with(
        path.as_ref(),
        contents.as_ref(),
        &os_rename,
        &os_sync,
        false,
    )
}

/// Like [`write_atomic`], but the file is private to the current user,
/// whether it is new or already exists: for `.env` files, keys, and
/// tokens.
///
/// - **Unix:** the temporary file is created with mode `0600` and keeps
///   it, so the result is `0600` (an existing `0644` file is narrowed).
///   The existing owner and group are kept when the process may set them.
/// - **Windows:** the temporary file is opened with no sharing, so no
///   other process can open it while it is written, and its access
///   control list is replaced with a protected one for the current user,
///   `SYSTEM`, and `Administrators` before anything is written to it.
///   The rename keeps that list.
///
/// Missing parent directories are created private as well, as by
/// [`App::ensure_private`](crate::App::ensure_private); existing ones are
/// left as they are. Check them with
/// [`check_owner`](crate::check_owner) when they may be shared.
///
/// # Errors
///
/// As for [`write_atomic`]. A temporary file that stays behind on Windows
/// keeps its private access control list. Emptying it needs a holder that
/// shares it for writing, so when the message says that it may hold the new
/// contents, delete the file it names.
///
/// # Examples
///
/// ```
/// let dir = std::env::temp_dir().join("path-lib-doc-write-atomic-private");
/// let file = dir.join(".env");
/// path_lib::write_atomic_private(&file, "TOKEN=abc\n")?;
/// path_lib::check_owner_private(&file)?;
/// # path_lib::remove(&dir)?;
/// # Ok::<(), path_lib::Error>(())
/// ```
pub fn write_atomic_private(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<()> {
    write_atomic_with(path.as_ref(), contents.as_ref(), &os_rename, &os_sync, true)
}

pub(super) fn write_atomic_with(
    path: &Path,
    contents: &[u8],
    rename: RenameFn<'_>,
    sync: SyncFn<'_>,
    private: bool,
) -> Result<()> {
    let refuse = |reason| {
        Err(Error::Refused {
            path: path.to_path_buf(),
            reason,
        })
    };
    if path.file_name().is_none() {
        return refuse("the destination has no file name");
    }
    let existing = match fs::symlink_metadata(path) {
        Ok(meta) => Some(meta),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(Error::io("inspect", path, e)),
    };
    // Follow a symbolic link to the file it names, so the link survives.
    let target = match &existing {
        Some(meta) if meta.file_type().is_symlink() => match fs::canonicalize(path) {
            Ok(real) => return write_atomic_with(&real, contents, rename, sync, private),
            Err(_) => return refuse("it is a broken symbolic link"),
        },
        Some(meta) if meta.is_dir() => return refuse("it is a directory"),
        _ => path,
    };
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        if private {
            create_tree(parent, NewDir::Private)?;
        } else {
            create_dir(parent, None)?;
        }
    }
    let staging = staging_path(target);
    write_staged(&staging, contents, existing.as_ref(), sync, private)
        .and_then(|()| {
            held::finish(&staging, target, || rename(&staging, target))
                .map_err(|e| Error::io(held::replace_op(&e, &staging, target), target, e))
        })
        .map_err(|err| held::abandon(&staging, err))?;
    // From here on the new file is in place, whatever the flush says.
    sync_rename(target, sync)
}

/// Writes and flushes the staging file, then gives it its final
/// permissions: `existing`'s, or `0600` (a private DACL on Windows) when
/// `private` is set.
pub(super) fn write_staged(
    staging: &Path,
    contents: &[u8],
    existing: Option<&fs::Metadata>,
    sync: SyncFn<'_>,
    private: bool,
) -> Result<()> {
    use std::io::Write as _;
    let mut file = open_staging(staging, existing, private)
        .map_err(|e| Error::io("create file", staging, e))?;
    file.write_all(contents)
        .map_err(|e| Error::io("write", staging, e))?;
    finish_permissions(&file, staging, existing, private)?;
    sync(&file).map_err(|e| Error::io("flush", staging, e))
}

/// Unix: created exclusively with mode `0600` when there is a mode to
/// protect (an existing file, or a private one), so the contents are
/// never readable by more accounts than the final file allows. A new
/// ordinary file gets the process default from the start, which is also
/// its final mode.
#[cfg(unix)]
fn open_staging(
    staging: &Path,
    existing: Option<&fs::Metadata>,
    private: bool,
) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mode = if private || existing.is_some() {
        0o600
    } else {
        0o666
    };
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(staging)
}

/// Windows: a private file is opened with no sharing, so nobody else can
/// open it while it is written, and its DACL is replaced before anything
/// is written to it.
#[cfg(windows)]
fn open_staging(
    staging: &Path,
    _existing: Option<&fs::Metadata>,
    private: bool,
) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    let mut options = fs::OpenOptions::new();
    let _options = options.write(true).create_new(true);
    if private {
        let _options = options
            .access_mode(GENERIC_WRITE | READ_CONTROL | WRITE_DAC)
            .share_mode(0);
    }
    let file = options.open(staging)?;
    if private {
        crate::platform::set_private_file_dacl(&file)?;
    }
    Ok(file)
}

/// Unix: the existing file's owner and group (best effort: only root may
/// give a file away, and a user only to their own groups), then its
/// permission bits, set on the handle. `chown` clears set-id bits, so it
/// comes first.
#[cfg(unix)]
fn finish_permissions(
    file: &fs::File,
    staging: &Path,
    existing: Option<&fs::Metadata>,
    private: bool,
) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let Some(meta) = existing else {
        return Ok(());
    };
    let staged = file
        .metadata()
        .map_err(|e| Error::io("inspect", staging, e))?;
    if staged.uid() != meta.uid() || staged.gid() != meta.gid() {
        // A failure leaves the file owned by this process, which is what
        // a plain rewrite does anyway; the mode below still applies.
        let _kept = std::os::unix::fs::fchown(file, Some(meta.uid()), Some(meta.gid()))
            .or_else(|_| std::os::unix::fs::fchown(file, None, Some(meta.gid())));
    }
    let mode = if private {
        0o600
    } else {
        meta.permissions().mode() & 0o7777
    };
    file.set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|e| Error::io("set permissions", staging, e))
}

/// Windows: the new file inherits the directory's ACL, or got a private
/// one when it was opened. Copying the read-only attribute would only
/// make the following rename fail.
#[cfg(windows)]
#[allow(clippy::unnecessary_wraps)] // Same signature as the Unix version.
fn finish_permissions(
    _file: &fs::File,
    _staging: &Path,
    _existing: Option<&fs::Metadata>,
    _private: bool,
) -> Result<()> {
    Ok(())
}

/// The directory that holds `path`: `.` for a bare file name.
fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Flushes the directory that holds `path`, so the rename that put the
/// new file there is on disk.
#[cfg(unix)]
fn sync_rename(path: &Path, sync: SyncFn<'_>) -> Result<()> {
    let parent = parent_of(path);
    fs::File::open(parent)
        .and_then(|dir| sync(&dir))
        .map_err(|e| Error::io(FLUSH_DIRECTORY, parent, e))
}

/// Windows: a rename is a metadata change, and metadata stays in memory
/// until it is flushed. The directory is flushed rather than the file,
/// because a handle that can flush a file is open for writing, and while it
/// is open every program that does not share the file for writing fails to
/// open it. The directory needs no more rights than creating the temporary
/// file did.
///
/// Where a directory cannot be flushed (network shares answer "incorrect
/// function"), the file itself is.
#[cfg(windows)]
fn sync_rename(path: &Path, sync: SyncFn<'_>) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_ADD_FILE: u32 = 0x0002;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // Opens a directory.
    let parent = parent_of(path);
    let dir = fs::OpenOptions::new()
        .access_mode(FILE_ADD_FILE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(parent);
    if let Ok(dir) = dir {
        match sync(&dir) {
            Err(e) if cannot_flush_directories(&e) => {}
            done => return done.map_err(|e| Error::io(FLUSH_DIRECTORY, parent, e)),
        }
    }
    held::open_to_flush(path)
        .and_then(|file| sync(&file))
        .map_err(|e| Error::io(FLUSH_REPLACED, path, e))
}

/// Whether `e` says that this file system does not flush directories, as
/// opposed to a flush that was tried and failed. A failed flush must be
/// reported: a later one can succeed although the data is lost.
#[cfg(windows)]
fn cannot_flush_directories(e: &io::Error) -> bool {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_INVALID_PARAMETER: i32 = 87;
    matches!(
        e.raw_os_error(),
        Some(
            ERROR_INVALID_FUNCTION
                | ERROR_ACCESS_DENIED
                | ERROR_NOT_SUPPORTED
                | ERROR_INVALID_PARAMETER
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::test_support::*;

    #[test]
    fn test_write_atomic_failed_rename_keeps_original() {
        let dir = scratch("wa-fail");
        let file = dir.join("conf");
        fs::write(&file, b"old").unwrap_or_default();
        let r = write_atomic_with(&file, b"new", &denied, &os_sync, false);
        assert!(matches!(r, Err(Error::Io { op: "replace", .. })), "{r:?}");
        assert_eq!(fs::read(&file).ok(), Some(b"old".to_vec()));
        let count = fs::read_dir(&dir).map_or(0, Iterator::count);
        assert_eq!(count, 1, "staging removed");
        let _ = fs::remove_dir_all(&dir);
    }

    /// What a call did to the disk, in order.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Step {
        FlushFile,
        Rename,
        FlushDirectory,
    }

    /// Writes `new` to `file` and records the steps. The `fail`th flush
    /// (from 0) is not done and returns that error code instead.
    fn recorded(file: &Path, private: bool, fail: &[(usize, i32)]) -> (Result<()>, Vec<Step>) {
        use std::cell::{Cell, RefCell};
        let steps = RefCell::new(Vec::new());
        let flushes = Cell::new(0);
        let rename = |from: &Path, to: &Path| {
            steps.borrow_mut().push(Step::Rename);
            os_rename(from, to)
        };
        let sync = |open: &fs::File| {
            steps.borrow_mut().push(if open.metadata()?.is_dir() {
                Step::FlushDirectory
            } else {
                Step::FlushFile
            });
            let n = flushes.replace(flushes.get() + 1);
            match fail.iter().find(|(at, _)| *at == n) {
                Some((_, code)) => Err(io::Error::from_raw_os_error(*code)),
                None => os_sync(open),
            }
        };
        let r = write_atomic_with(file, b"new", &rename, &sync, private);
        (r, steps.into_inner())
    }

    #[test]
    fn test_write_atomic_flushes_the_rename() {
        let dir = scratch("wa-steps");
        let file = dir.join("conf");
        for private in [false, true] {
            // New, then replaced.
            for _ in 0..2 {
                let (r, steps) = recorded(&file, private, &[]);
                assert!(r.is_ok(), "{r:?}");
                assert_eq!(
                    steps,
                    [Step::FlushFile, Step::Rename, Step::FlushDirectory],
                    "private {private}"
                );
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_a_bare_file_name_flushes_the_current_directory() {
        let flushed = std::cell::Cell::new(0);
        let r = sync_rename(Path::new("bare"), &|open| {
            assert!(open.metadata()?.is_dir());
            flushed.set(flushed.get() + 1);
            Ok(())
        });
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(flushed.get(), 1);
    }

    #[test]
    fn test_a_failed_last_flush_says_that_the_new_file_is_in_place() {
        // An I/O error: EIO, ERROR_IO_DEVICE.
        let code = if cfg!(windows) { 1117 } else { 5 };
        for private in [false, true] {
            let dir = scratch("wa-late");
            let file = dir.join("conf");
            fs::write(&file, b"old").unwrap_or_default();
            let (r, steps) = recorded(&file, private, &[(1, code)]);
            // A flush that failed is not tried again, nor replaced by another.
            assert_eq!(steps, [Step::FlushFile, Step::Rename, Step::FlushDirectory]);
            let Err(err) = r else {
                panic!("the failure was lost");
            };
            assert!(err.is_replaced(), "{err:?}");
            assert_eq!(err.refused_file(), None);
            assert_eq!(err.raw_os_error(), Some(code));
            assert!(err.to_string().contains("in place"), "{err}");
            assert!(matches!(&err, Error::Io { path, .. } if *path == dir));
            assert_eq!(fs::read(&file).ok(), Some(b"new".to_vec()));
            let count = fs::read_dir(&dir).map_or(0, Iterator::count);
            assert_eq!(count, 1, "nothing else stays");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn test_a_failed_first_flush_keeps_the_old_file() {
        let dir = scratch("wa-early");
        let file = dir.join("conf");
        fs::write(&file, b"old").unwrap_or_default();
        let (r, steps) = recorded(&file, false, &[(0, 5)]);
        assert_eq!(steps, [Step::FlushFile]);
        assert!(r.is_err_and(|e| !e.is_replaced() && e.raw_os_error() == Some(5)));
        assert_eq!(fs::read(&file).ok(), Some(b"old".to_vec()));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A network share answers a directory flush with error 1.
    #[cfg(windows)]
    #[test]
    fn test_the_file_is_flushed_where_a_directory_cannot_be() {
        let all = [
            Step::FlushFile,
            Step::Rename,
            Step::FlushDirectory,
            Step::FlushFile,
        ];
        let dir = scratch("wa-no-dir-flush");
        let file = dir.join("conf");
        for code in [1, 5, 50, 87] {
            let (r, steps) = recorded(&file, true, &[(1, code)]);
            assert!(r.is_ok(), "{code}: {r:?}");
            assert_eq!(steps, all, "{code}");
        }
        let (r, steps) = recorded(&file, true, &[(1, 1), (2, 1117)]);
        assert_eq!(steps, all);
        let Err(err) = r else {
            panic!("the failure was lost");
        };
        assert!(err.is_replaced() && err.raw_os_error() == Some(1117));
        assert!(matches!(&err, Error::Io { path, .. } if *path == file));
        assert_eq!(fs::read(&file).ok(), Some(b"new".to_vec()));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Records the mode of the staging file at the moment of the rename,
    /// that is, after the contents were written.
    #[cfg(unix)]
    fn staged_mode(
        seen: &std::sync::Mutex<Vec<u32>>,
    ) -> impl Fn(&Path, &Path) -> io::Result<()> + '_ {
        use std::os::unix::fs::PermissionsExt;
        move |from, to| {
            let mode = fs::metadata(from)?.permissions().mode() & 0o7777;
            seen.lock().map(|mut v| v.push(mode)).unwrap_or_default();
            fs::rename(from, to)
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_write_atomic_staging_never_wider_than_the_target() {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        use std::sync::Mutex;
        let dir = scratch("wa-mode");
        let file = dir.join("secrets.env");
        let _ = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .unwrap_or_else(|e| panic!("{e}"));
        let seen = Mutex::new(Vec::new());
        // The staging file is created 0600 and keeps the target's 0600.
        write_atomic_with(&file, b"TOKEN=1", &staged_mode(&seen), &os_sync, false)
            .unwrap_or_else(|e| panic!("{e}"));
        let mode = fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o600));
        // The private variant narrows a 0644 file to 0600.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap_or_default();
        write_atomic_with(&file, b"TOKEN=2", &staged_mode(&seen), &os_sync, true)
            .unwrap_or_else(|e| panic!("{e}"));
        let mode = fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o600));
        // A new private file is 0600 from the start.
        let fresh = dir.join("new.env");
        write_atomic_with(&fresh, b"TOKEN=3", &staged_mode(&seen), &os_sync, true)
            .unwrap_or_else(|e| panic!("{e}"));
        let mode = fs::metadata(&fresh).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o600));
        let seen = seen.lock().map(|v| v.clone()).unwrap_or_default();
        assert_eq!(seen, vec![0o600, 0o600, 0o600], "{seen:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_write_atomic_keeps_a_wider_mode_after_writing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("wa-mode-wide");
        let file = dir.join("app.conf");
        fs::write(&file, b"old").unwrap_or_default();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap_or_default();
        write_atomic(&file, b"new").unwrap_or_else(|e| panic!("{e}"));
        let mode = fs::metadata(&file).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode.ok(), Some(0o640));
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn test_write_atomic_private_sets_a_private_dacl() {
        let dir = scratch("wa-private-win");
        let file = dir.join(".env");
        // Open the directory to Users, as %ProgramData% is.
        crate::platform::create_protected_dir(&dir.join("shared"), true)
            .unwrap_or_else(|e| panic!("{e}"));
        let shared = dir.join("shared").join(".env");
        write_atomic(&shared, b"A=1").unwrap_or_else(|e| panic!("{e}"));
        let open = crate::file_access(&fs::File::open(&shared).unwrap_or_else(|e| panic!("{e}")))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(
            open.others_can_read,
            "plain write inherits Users read: {open:?}"
        );
        write_atomic_private(&shared, b"A=2").unwrap_or_else(|e| panic!("{e}"));
        let closed = crate::file_access(&fs::File::open(&shared).unwrap_or_else(|e| panic!("{e}")))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(
            closed.owner_trusted && !closed.others_can_read && !closed.others_can_write,
            "{closed:?}"
        );
        assert_eq!(fs::read(&shared).ok(), Some(b"A=2".to_vec()));
        write_atomic_private(&file, b"B=1").unwrap_or_else(|e| panic!("{e}"));
        crate::check_owner_private(&file).unwrap_or_else(|e| panic!("{e}"));
        let _ = fs::remove_dir_all(&dir);
    }
}
