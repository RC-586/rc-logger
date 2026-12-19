//! Real write errors from the OS, and recovering from them.
//!
//! No test harness here. The file size limit on Unix is for the whole process, so it
//! would break the harness output too.

use rc_logger::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static CALLS: AtomicUsize = AtomicUsize::new(0);

fn main() {
    callback_fires_again_after_recovery();
    #[cfg(unix)]
    line_after_a_partial_write_starts_on_its_own();
    println!("recovery tests ok");
}

/// The file can only grow by `room` bytes until this is dropped.
#[cfg(unix)]
struct Block(libc::rlimit);

#[cfg(unix)]
impl Block {
    fn new(path: &Path, room: u64) -> Self {
        let size = std::fs::metadata(path).unwrap().len() + room;
        // SAFETY: the pointers are valid.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN); // so we get an error and not a signal
            let mut old: libc::rlimit = std::mem::zeroed();
            assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut old), 0);
            let mut new = old;
            new.rlim_cur = size as _;
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &new), 0);
            Block(old)
        }
    }
}

#[cfg(unix)]
impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: the pointer is valid.
        unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &self.0) };
    }
}

/// Locks the file from another handle, so writes fail until this is dropped.
#[cfg(windows)]
struct Block(#[allow(dead_code)] std::fs::File);

#[cfg(windows)]
impl Block {
    fn new(path: &Path, _room: u64) -> Self {
        use std::os::windows::io::{AsRawHandle, RawHandle};
        // File::lock would do it, but needs a newer Rust than we support.
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LockFile(file: RawHandle, low: u32, high: u32, len: u32, len_high: u32) -> i32;
        }
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        // SAFETY: the handle is open. Closing it also unlocks.
        let locked = unsafe { LockFile(file.as_raw_handle(), 0, 0, u32::MAX, u32::MAX) };
        assert_ne!(locked, 0);
        Block(file)
    }
}

fn start(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rc-logger-{}-{name}.log", std::process::id()));
    let _ = std::fs::remove_file(&path);
    logger_init(&path, false).unwrap();
    logger_auto_flush(true);
    CALLS.store(0, Relaxed);
    logger_on_error(|_| {
        CALLS.fetch_add(1, Relaxed);
    });
    path
}

fn messages(path: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap();
    let message = |line: &str| line.split_once("): ").unwrap().1.to_owned();
    text.lines().map(message).collect()
}

/// It should recover by itself in the same file, without another `logger_init`.
fn callback_fires_again_after_recovery() {
    let path = start("recovery");
    log_info!("before");
    for round in 1..=3 {
        let block = Block::new(&path, 0);
        log_info!("lost"); // fails, calls the callback
        assert_eq!(CALLS.load(Relaxed), round);
        log_info!("lost"); // still broken, no second call
        assert_eq!(CALLS.load(Relaxed), round);

        drop(block); // works again
        log_info!("round {round}");
        assert_eq!(CALLS.load(Relaxed), round);
        let error = logger_flush().unwrap_err();
        assert!(
            matches!(error, LoggerError::Write { lost_lines: 2, .. }),
            "{error}"
        );
        logger_flush().unwrap();
    }
    assert_eq!(messages(&path), ["before", "round 1", "round 2", "round 3"]);
    let _ = std::fs::remove_file(path);
}

/// Disk gets full in the middle of a line. The next line should still be fine.
#[cfg(unix)]
fn line_after_a_partial_write_starts_on_its_own() {
    let path = start("partial");
    logger_auto_flush(false);
    (0..10).for_each(|i| log_info!("line {i}"));
    let block = Block::new(&path, 100); // fits one and a half lines or so
    assert!(logger_flush().is_err());
    log_info!("lost");
    assert!(logger_flush().is_err());
    drop(block);
    log_info!("after");
    logger_flush().unwrap();

    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[0].ends_with(": line 0"));
    assert!(
        lines[2].starts_with("[INFO ") && lines[2].ends_with(": after"),
        "{text}"
    );
    let _ = std::fs::remove_file(path);
}
