//! Replacing files that a second process holds (Windows).

#![cfg(windows)]

mod common;

use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::Sandbox;

const FILE: &str = "PATH_LIB_TEST_HOLD_FILE";
const SHARE: &str = "PATH_LIB_TEST_HOLD_SHARE";
const MILLIS: &str = "PATH_LIB_TEST_HOLD_MILLIS";

/// Not a test of its own: the second process, started by [`hold`] with
/// the variables set. Without them it does nothing.
#[test]
fn holder_process() {
    let Some(file) = std::env::var_os(FILE) else {
        return;
    };
    let number = |name| std::env::var(name).unwrap().parse::<u32>().unwrap();
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(number(SHARE))
        .open(&file)
        .unwrap();
    fs::write(Path::new(&file).with_extension("ready"), "").unwrap();
    sleep(Duration::from_millis(number(MILLIS).into()));
    drop(held);
}

/// Starts a process that holds `file`, and returns once it does.
fn hold(file: &Path, share: u32, millis: u32) -> Child {
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "holder_process"])
        .env(FILE, file)
        .env(SHARE, share.to_string())
        .env(MILLIS, millis.to_string())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ready = file.with_extension("ready");
    let started = Instant::now();
    while !ready.exists() {
        assert!(started.elapsed() < Duration::from_secs(60), "no holder");
        sleep(Duration::from_millis(1));
    }
    fs::remove_file(&ready).unwrap();
    child
}

#[test]
fn test_a_held_target_is_named_as_the_cause() {
    let sb = Sandbox::new("held-named");
    let file = sb.join("list");
    path_lib::write_atomic(&file, "old").unwrap();
    let mut child = hold(&file, 1, 4000);
    let err = path_lib::write_atomic(&file, "new").unwrap_err();
    assert_eq!(err.refused_file(), Some(path_lib::RefusedFile::Existing));
    assert!(matches!(err.raw_os_error(), Some(5 | 32)), "{err:?}");
    assert!(!err.is_replaced());
    child.kill().unwrap();
    let _status = child.wait().unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "old");
    assert_eq!(sb.names(""), ["list"]);
}

#[test]
fn test_write_atomic_outlasts_another_process() {
    let sb = Sandbox::new("held-process");
    let file = sb.join("list");
    for millis in [50, 200] {
        // Shared for nothing, for reading, for reading and writing.
        for share in [0, 1, 3] {
            path_lib::write_atomic_private(&file, "old").unwrap();
            let mut child = hold(&file, share, millis);
            let written = path_lib::write_atomic_private(&file, "new");
            assert!(child.wait().unwrap().success());
            assert!(
                written.is_ok(),
                "share {share}, {millis} ms: {:?}",
                written.err()
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), "new");
            assert_eq!(sb.names(""), ["list"]);
        }
    }
}
