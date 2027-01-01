//! Finishing or abandoning a staging file that another program may be
//! holding.
//!
//! On Windows a virus scanner, an indexer, or a backup program can hold a
//! file open for a moment without sharing it for deletion. A rename from
//! or over that file, or its removal, then fails although nothing is
//! wrong, and works a few milliseconds later. The steps that finish a
//! staging file therefore try again for a short time. On Unix an open
//! file never blocks a rename or a removal, so each step runs once.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use super::remove::delete;
use crate::error::Error;
#[cfg(windows)]
use crate::error::{REPLACE_EXISTING, REPLACE_TEMPORARY};

/// Waits between tries of the rename, in milliseconds: 715 ms in all.
/// Together with [`REMOVE_WAITS`] a call waits about a second at most.
const RENAME_WAITS: [u64; 8] = [5, 10, 20, 40, 80, 160, 200, 200];

/// Waits between tries of removing the staging file, in milliseconds:
/// 315 ms in all.
const REMOVE_WAITS: [u64; 6] = [5, 10, 20, 40, 80, 160];

/// Runs `step` until it succeeds, fails with an error `passing` does not
/// accept, or the waits are used up.
fn patiently(
    waits: &[u64],
    mut step: impl FnMut() -> io::Result<()>,
    passing: impl Fn(&io::Error) -> bool,
) -> io::Result<()> {
    for wait in waits {
        match step() {
            Err(e) if passing(&e) => std::thread::sleep(Duration::from_millis(*wait)),
            done => return done,
        }
    }
    step()
}

/// Runs `step`, which renames `staging` to `to`, again while another
/// program holds one of the two files.
pub(super) fn finish(
    staging: &Path,
    to: &Path,
    step: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    patiently(&RENAME_WAITS, step, |e| rename_may_pass(e, staging, to))
}

/// The step to name in the error for a rename of `staging` over `to` that
/// failed with `e`: it says which of the two files was refused, where that
/// can be told. Asked before the staging file is removed.
#[cfg(unix)]
pub(super) fn replace_op(_e: &io::Error, _staging: &Path, _to: &Path) -> &'static str {
    "replace"
}

/// Windows answers the same for both files, so each is opened for deletion,
/// which is what the rename needs of them. The staging file comes first, as
/// in the rename itself. A holder that let go since the last try leaves
/// nothing to find.
#[cfg(windows)]
pub(super) fn replace_op(e: &io::Error, staging: &Path, to: &Path) -> &'static str {
    let refused = |path| open_to_delete(path).is_err_and(|e| is_held(&e));
    if !is_held(e) {
        "replace"
    } else if refused(staging) {
        REPLACE_TEMPORARY
    } else if is_fixed(to) || refused(to) {
        REPLACE_EXISTING
    } else {
        "replace"
    }
}

/// Opens the file just put at `path` so that it can be flushed, waiting for
/// a program that holds it as [`finish`] does.
#[cfg(windows)]
pub(super) fn open_to_flush(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut file = None;
    patiently(
        &RENAME_WAITS,
        || {
            file = Some(
                fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)?,
            );
            Ok(())
        },
        is_held,
    )?;
    file.ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// Removes the staging file or directory after `err` and returns the
/// error for the caller: `err` itself, or, when the staging entry could
/// not be removed, one that also says that it stayed and where.
pub(super) fn abandon(staging: &Path, err: Error) -> Error {
    match discard(staging, &remove_staged) {
        Ok(()) => err,
        Err(removal) => left_behind(staging, err, removal),
    }
}

fn discard(staging: &Path, remove: &dyn Fn(&Path) -> io::Result<()>) -> io::Result<()> {
    patiently(
        &REMOVE_WAITS,
        || remove(staging),
        |e| removal_may_pass(e, staging),
    )
}

/// Removes the staging entry; one that is already gone, or was never
/// created, is fine. So is one that cannot even be looked at: the usual
/// cause is a directory this process may not enter, where nothing was
/// created, and the caller's own error says that better.
fn remove_staged(staging: &Path) -> io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(staging) else {
        return Ok(());
    };
    clear_read_only(staging, &meta);
    match delete(staging, &meta) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn left_behind(staging: &Path, err: Error, removal: io::Error) -> Error {
    let state = if empty(staging) {
        "it was emptied"
    } else {
        "it may hold the new contents"
    };
    match err {
        Error::Io { op, path, source } => Error::io(
            op,
            path,
            LeftBehind::wrap(
                source,
                format!(
                    "the temporary {} could not be removed ({removal}); {state}",
                    staging.display()
                ),
            ),
        ),
        // The other variants have no room for a second path, and
        // `Refused` promises that nothing was changed.
        other => Error::io(
            "remove temporary copy",
            staging,
            LeftBehind::wrap(
                removal,
                format!("{state}; the copy was stopped because: {other}"),
            ),
        ),
    }
}

/// An operating system error with a note about the staging entry that
/// stayed. The original error is the [`source`](std::error::Error::source).
#[derive(Debug)]
struct LeftBehind {
    source: io::Error,
    note: String,
}

impl LeftBehind {
    fn wrap(source: io::Error, note: String) -> io::Error {
        io::Error::new(source.kind(), Self { source, note })
    }
}

impl fmt::Display for LeftBehind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}; {}", self.source, self.note)
    }
}

impl std::error::Error for LeftBehind {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[cfg(unix)]
fn rename_may_pass(_e: &io::Error, _staging: &Path, _to: &Path) -> bool {
    false
}

#[cfg(unix)]
fn removal_may_pass(_e: &io::Error, _staging: &Path) -> bool {
    false
}

/// Unix: the mode of a file does not matter for removing it.
#[cfg(unix)]
fn clear_read_only(_staging: &Path, _meta: &fs::Metadata) {}

/// Unix: a removal only fails when the directory does not allow it, which
/// has nothing to do with who holds the file. It is left as it is.
#[cfg(unix)]
fn empty(_staging: &Path) -> bool {
    false
}

#[cfg(windows)]
const ERROR_ACCESS_DENIED: i32 = 5;

/// Whether `e` is one of the errors a held file causes. Access denied is
/// among them, but can also be a lasting refusal; see [`refuses_delete`].
#[cfg(windows)]
fn is_held(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    // Removing a directory on a volume such as exFAT, where a deleted file
    // keeps its name until the last handle to it is closed.
    const ERROR_DIR_NOT_EMPTY: i32 = 145;
    const ERROR_USER_MAPPED_FILE: i32 = 1224;
    matches!(
        e.raw_os_error(),
        Some(
            ERROR_ACCESS_DENIED
                | ERROR_SHARING_VIOLATION
                | ERROR_LOCK_VIOLATION
                | ERROR_DIR_NOT_EMPTY
                | ERROR_USER_MAPPED_FILE
        )
    )
}

/// Whether the rename may work in a moment. The parent directory needs no
/// look of its own: the staging entry was just created in it.
#[cfg(windows)]
fn rename_may_pass(e: &io::Error, staging: &Path, to: &Path) -> bool {
    if e.raw_os_error() != Some(ERROR_ACCESS_DENIED) {
        return is_held(e);
    }
    !is_fixed(to) && !refuses_delete(to) && !refuses_delete(staging)
}

/// Whether no rename can replace what is at `to`: a directory or a
/// read-only file.
#[cfg(windows)]
fn is_fixed(to: &Path) -> bool {
    fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir() || meta.permissions().readonly())
}

#[cfg(windows)]
fn removal_may_pass(e: &io::Error, staging: &Path) -> bool {
    is_held(e) && !(e.raw_os_error() == Some(ERROR_ACCESS_DENIED) && refuses_delete(staging))
}

/// Whether the access control lists keep this process from deleting or
/// replacing the file at `path`, as opposed to another program holding
/// it: opening it for deletion is then denied, while a held file reports
/// a sharing violation.
///
/// A file whose deletion is pending denies every access until its last
/// handle is closed, and a directory cannot be opened this way. Opening it
/// for no access at all fails for both, which tells them apart.
#[cfg(windows)]
fn refuses_delete(path: &Path) -> bool {
    open_for(path, 0).is_ok()
        && open_to_delete(path).is_err_and(|e| e.raw_os_error() == Some(ERROR_ACCESS_DENIED))
}

#[cfg(windows)]
fn open_to_delete(path: &Path) -> io::Result<fs::File> {
    const DELETE: u32 = 0x0001_0000;
    open_for(path, DELETE)
}

#[cfg(windows)]
fn open_for(path: &Path, access: u32) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .access_mode(access)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Opens a link itself, never what it points to.
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Windows: a copy of a read-only file is read-only, which would keep it
/// from being removed.
#[cfg(windows)]
fn clear_read_only(staging: &Path, meta: &fs::Metadata) {
    let mut permissions = meta.permissions();
    if meta.is_file() && permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)] // Windows only: no mode bits.
        permissions.set_readonly(false);
        // The removal that follows reports what a failure here leads to.
        let _cleared = fs::set_permissions(staging, permissions);
    }
}

/// Windows: cuts a staging file that cannot be removed to nothing, so no
/// copy of the contents stays behind. Works when the program holding it
/// shares it for writing. A directory is left as it is.
#[cfg(windows)]
fn empty(staging: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(staging)
        .and_then(|file| file.set_len(0))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::test_support::*;

    #[test]
    fn test_left_behind_keeps_the_error_and_names_the_file() {
        use std::error::Error as _;
        let dir = scratch("held-message");
        let staging = dir.join("gone.partial");
        let err = Error::io("replace", dir.join("key"), io::Error::from_raw_os_error(5));
        let kind = io::Error::from_raw_os_error(5).kind();
        let shown = left_behind(&staging, err, io::Error::from_raw_os_error(32));
        assert!(
            shown.to_string().contains(&staging.display().to_string()),
            "{shown}"
        );
        let Error::Io { op, path, source } = shown else {
            panic!("another variant: {shown:?}");
        };
        assert_eq!((op, path), ("replace", dir.join("key")));
        assert_eq!(source.kind(), kind);
        let original = source
            .source()
            .and_then(|e| e.downcast_ref::<io::Error>())
            .and_then(io::Error::raw_os_error);
        assert_eq!(original, Some(5));
        // A refusal cannot name the file, so it becomes an I/O error.
        let refused = Error::Refused {
            path: dir.clone(),
            reason: "because",
        };
        let shown = left_behind(&staging, refused, io::Error::from_raw_os_error(32));
        assert!(
            matches!(&shown, Error::Io { path, .. } if *path == staging)
                && shown.to_string().contains("because"),
            "{shown:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_abandon_without_a_staging_file_returns_the_error_unchanged() {
        let dir = scratch("held-none");
        let err = abandon(
            &dir.join("never-made"),
            Error::Refused {
                path: dir.clone(),
                reason: "because",
            },
        );
        assert!(matches!(err, Error::Refused { .. }), "{err:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::cell::{Cell, RefCell};
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;

    use super::*;
    use crate::error::RefusedFile;
    use crate::ops::test_support::*;
    use crate::ops::transfer::copy_staged;
    use crate::ops::write::write_atomic_with;
    use crate::ops::{os_rename, os_sync};

    const READ: u32 = 1;
    const READ_WRITE: u32 = 3;
    const READ_WRITE_DELETE: u32 = 7;

    /// Opens `path` as another program would, sharing only `share`.
    fn hold(path: &Path, share: u32) -> File {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(share)
            .open(path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn partials(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("{e}"))
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e == "partial"))
            .collect()
    }

    #[test]
    fn test_write_atomic_waits_for_a_held_old_file() {
        for private in [false, true] {
            for share in [0, READ, READ_WRITE] {
                let dir = scratch("held-old");
                let file = dir.join("list");
                fs::write(&file, b"old").unwrap_or_default();
                let holder = RefCell::new(Some(hold(&file, share)));
                let tries = Cell::new(0);
                let rename = |from: &Path, to: &Path| {
                    tries.set(tries.get() + 1);
                    if tries.get() == 4 {
                        drop(holder.take());
                    }
                    os_rename(from, to)
                };
                let r = write_atomic_with(&file, b"new", &rename, &os_sync, private);
                assert!(r.is_ok(), "share {share}: {r:?}");
                assert_eq!(tries.get(), 4, "share {share}");
                assert_eq!(fs::read(&file).ok(), Some(b"new".to_vec()));
                assert_eq!(partials(&dir), Vec::<PathBuf>::new());
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }

    #[test]
    fn test_write_atomic_waits_for_a_held_new_file() {
        for private in [false, true] {
            for share in [0, READ, READ_WRITE] {
                let dir = scratch("held-new");
                let file = dir.join("list");
                fs::write(&file, b"old").unwrap_or_default();
                let holder = RefCell::new(None);
                let tries = Cell::new(0);
                let rename = |from: &Path, to: &Path| {
                    tries.set(tries.get() + 1);
                    match tries.get() {
                        1 => drop(holder.replace(Some(hold(from, share)))),
                        4 => drop(holder.take()),
                        _ => {}
                    }
                    os_rename(from, to)
                };
                let r = write_atomic_with(&file, b"new", &rename, &os_sync, private);
                assert!(r.is_ok(), "share {share}: {r:?}");
                assert_eq!(tries.get(), 4, "share {share}");
                assert_eq!(fs::read(&file).ok(), Some(b"new".to_vec()));
                assert_eq!(partials(&dir), Vec::<PathBuf>::new());
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }

    #[test]
    fn test_write_atomic_gives_up_on_an_old_file_held_too_long() {
        let dir = scratch("held-old-long");
        let file = dir.join("list");
        fs::write(&file, b"old").unwrap_or_default();
        let holder = hold(&file, READ);
        let tries = Cell::new(0);
        let rename = |from: &Path, to: &Path| {
            tries.set(tries.get() + 1);
            os_rename(from, to)
        };
        let r = write_atomic_with(&file, b"new", &rename, &os_sync, true);
        assert_eq!(tries.get(), RENAME_WAITS.len() + 1);
        // Nothing stayed behind, so the error is the system's own. Its code
        // depends on the rename the standard library uses.
        assert!(
            matches!(&r, Err(Error::Io { path, source, .. })
                if *path == file && matches!(source.raw_os_error(), Some(5 | 32))),
            "{r:?}"
        );
        let err = r.err();
        assert_eq!(
            err.as_ref().and_then(Error::refused_file),
            Some(RefusedFile::Existing)
        );
        assert!(err.is_some_and(|e| !e.is_replaced()));
        assert_eq!(partials(&dir), Vec::<PathBuf>::new());
        drop(holder);
        assert_eq!(fs::read(&file).ok(), Some(b"old".to_vec()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_write_atomic_names_a_new_file_that_stays() {
        for (share, emptied) in [(0, false), (READ, false), (READ_WRITE, true)] {
            let dir = scratch("held-new-long");
            let file = dir.join("key");
            fs::write(&file, b"old").unwrap_or_default();
            let holder = RefCell::new(None);
            let rename = |from: &Path, to: &Path| {
                if holder.borrow().is_none() {
                    drop(holder.replace(Some(hold(from, share))));
                }
                os_rename(from, to)
            };
            let r = write_atomic_with(&file, b"secret", &rename, &os_sync, true);
            drop(holder.take());
            let left = partials(&dir);
            let [left] = left.as_slice() else {
                panic!("share {share}: {left:?}");
            };
            let Err(err) = r else {
                panic!("share {share}: written");
            };
            let shown = err.to_string();
            assert!(shown.contains(&left.display().to_string()), "{shown}");
            assert_eq!(shown.contains("emptied"), emptied, "{shown}");
            assert_eq!(fs::read(left).is_ok_and(|b| b.is_empty()), emptied);
            assert_eq!(err.raw_os_error(), Some(32), "{err:?}");
            assert_eq!(err.refused_file(), Some(RefusedFile::Temporary));
            assert_eq!(fs::read(&file).ok(), Some(b"old".to_vec()));
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn test_a_refusal_with_no_holder_left_names_neither_file() {
        let dir = scratch("held-unknown");
        let file = dir.join("list");
        fs::write(&file, b"old").unwrap_or_default();
        for code in [5, 32, 112] {
            let rename = |_: &Path, _: &Path| Err(io::Error::from_raw_os_error(code));
            let r = write_atomic_with(&file, b"new", &rename, &os_sync, false);
            let Err(err) = r else {
                panic!("{code}: written");
            };
            assert_eq!(err.refused_file(), None, "{err:?}");
            assert_eq!(err.raw_os_error(), Some(code));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_open_to_flush_waits_for_a_held_file() {
        let dir = scratch("held-flush");
        let file = dir.join("list");
        fs::write(&file, b"new").unwrap_or_default();
        let holder = hold(&file, READ);
        let letting_go = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(holder);
        });
        let opened = open_to_flush(&file).and_then(|f| f.sync_all());
        assert!(opened.is_ok(), "{opened:?}");
        assert!(letting_go.join().is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_discard_waits_for_a_held_staging_file() {
        for share in [0, READ, READ_WRITE] {
            let dir = scratch("held-discard");
            let staging = dir.join("x.partial");
            fs::write(&staging, b"secret").unwrap_or_default();
            let holder = RefCell::new(Some(hold(&staging, share)));
            let tries = Cell::new(0);
            let r = discard(&staging, &|path| {
                tries.set(tries.get() + 1);
                if tries.get() == 4 {
                    drop(holder.take());
                }
                remove_staged(path)
            });
            assert!(r.is_ok(), "share {share}: {r:?}");
            assert_eq!(tries.get(), 4, "share {share}");
            assert!(!staging.exists());
            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Counts the renames of a `write_atomic` that must fail at the first.
    fn tries_until_refused(file: &Path) -> usize {
        let tries = Cell::new(0);
        let rename = |from: &Path, to: &Path| {
            tries.set(tries.get() + 1);
            os_rename(from, to)
        };
        let r = write_atomic_with(file, b"new", &rename, &os_sync, false);
        assert!(matches!(&r, Err(Error::Io { path, .. }) if path == file));
        assert_eq!(
            r.err().and_then(|e| e.refused_file()),
            Some(RefusedFile::Existing)
        );
        assert_eq!(fs::read(file).ok(), Some(b"old".to_vec()));
        tries.get()
    }

    #[test]
    fn test_write_atomic_read_only_target_fails_at_once() {
        let dir = scratch("held-read-only");
        let file = dir.join("list");
        fs::write(&file, b"old").unwrap_or_default();
        let set = |read_only| {
            let mut p = fs::metadata(&file)
                .unwrap_or_else(|e| panic!("{e}"))
                .permissions();
            p.set_readonly(read_only);
            fs::set_permissions(&file, p).unwrap_or_else(|e| panic!("{e}"));
        };
        set(true);
        let tries = tries_until_refused(&file);
        set(false);
        assert_eq!(tries, 1);
        assert_eq!(partials(&dir), Vec::<PathBuf>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_write_atomic_target_without_delete_rights_fails_at_once() {
        let icacls = |path: &Path, args: [&str; 2]| {
            let done = std::process::Command::new("icacls")
                .arg(path)
                .args(args)
                .output()
                .unwrap_or_else(|e| panic!("{e}"));
            assert!(done.status.success(), "{done:?}");
        };
        let dir = scratch("held-no-right");
        let file = dir.join("list");
        fs::write(&file, b"old").unwrap_or_default();
        // Either right is enough to replace a file: to delete it, or to
        // delete children of its directory.
        icacls(&file, ["/deny", "*S-1-1-0:(DE)"]);
        icacls(&dir, ["/deny", "*S-1-1-0:(DC)"]);
        let tries = tries_until_refused(&file);
        icacls(&dir, ["/remove:d", "*S-1-1-0"]);
        icacls(&file, ["/remove:d", "*S-1-1-0"]);
        assert_eq!(tries, 1);
        assert_eq!(partials(&dir), Vec::<PathBuf>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_copy_waits_for_a_held_file_in_the_new_tree() {
        let dir = scratch("held-tree");
        fs::create_dir_all(dir.join("src")).unwrap_or_default();
        fs::write(dir.join("src/a"), b"x").unwrap_or_default();
        let meta = fs::symlink_metadata(dir.join("src")).unwrap_or_else(|e| panic!("{e}"));
        let holder = RefCell::new(None);
        let tries = Cell::new(0);
        let rename = |from: &Path, to: &Path| {
            tries.set(tries.get() + 1);
            match tries.get() {
                // Even a file shared for everything blocks its directory.
                1 => drop(holder.replace(Some(hold(&from.join("a"), READ_WRITE_DELETE)))),
                4 => drop(holder.take()),
                _ => {}
            }
            os_rename(from, to)
        };
        let r = copy_staged(&dir.join("src"), &dir.join("dst"), &meta, &rename, 8);
        assert!(matches!(r, Ok(1)), "{r:?}");
        assert_eq!(tries.get(), 4);
        assert_eq!(fs::read(dir.join("dst/a")).ok(), Some(b"x".to_vec()));
        assert_eq!(partials(&dir), Vec::<PathBuf>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_copy_never_replaces_a_destination_made_while_waiting() {
        let dir = scratch("held-taken");
        let to = dir.join("dst");
        fs::write(dir.join("src"), b"copy").unwrap_or_default();
        let meta = fs::symlink_metadata(dir.join("src")).unwrap_or_else(|e| panic!("{e}"));
        let rename = |from: &Path, to: &Path| {
            if to.exists() {
                return os_rename(from, to);
            }
            // Held at the first try, and `to` is made before the second.
            fs::write(to, b"theirs")?;
            Err(io::Error::from_raw_os_error(32))
        };
        let r = copy_staged(&dir.join("src"), &to, &meta, &rename, 8);
        assert!(matches!(r, Err(Error::AlreadyExists { .. })), "{r:?}");
        assert_eq!(fs::read(&to).ok(), Some(b"theirs".to_vec()));
        assert_eq!(partials(&dir), Vec::<PathBuf>::new());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_failed_copy_of_a_read_only_file_leaves_nothing() {
        let dir = scratch("held-read-only-copy");
        let from = dir.join("src");
        fs::write(&from, b"x").unwrap_or_default();
        let meta = fs::symlink_metadata(&from).unwrap_or_else(|e| panic!("{e}"));
        let mut p = meta.permissions();
        p.set_readonly(true);
        fs::set_permissions(&from, p.clone()).unwrap_or_else(|e| panic!("{e}"));
        let r = copy_staged(&from, &dir.join("dst"), &meta, &denied, 8);
        let left = partials(&dir);
        for path in left.iter().chain([&from]) {
            #[allow(clippy::permissions_set_readonly_false)] // Windows only.
            p.set_readonly(false);
            fs::set_permissions(path, p.clone()).unwrap_or_else(|e| panic!("{e}"));
        }
        assert!(
            matches!(
                r,
                Err(Error::Io {
                    op: "finish copy",
                    ..
                })
            ),
            "{r:?}"
        );
        assert_eq!(left, Vec::<PathBuf>::new());
        let _ = fs::remove_dir_all(&dir);
    }
}
