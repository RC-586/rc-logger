//! Real write errors from the operating system that go away again.
//!
//! Has its own `main`, because the limit used on Unix applies to the whole process and
//! would also hit the output of the usual test runner.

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

/// While this exists, the log file cannot grow by more than `room` bytes.
#[cfg(unix)]
struct Block(libc::rlimit);

#[cfg(unix)]
impl Block {
    fn new(path: &Path, room: u64) -> Self {
        let size = std::fs::metadata(path).unwrap().len() + room;
        // SAFETY: plain calls with valid pointers.
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN); // get an error instead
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
        // SAFETY: a plain call with a valid pointer.
        unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &self.0) };
    }
}

/// While this exists, writing to the file fails because another handle locked it.
#[cfg(windows)]
struct Block(#[allow(dead_code)] std::fs::File);

#[cfg(windows)]
impl Block {
    fn new(path: &Path, _room: u64) -> Self {
        use std::os::windows::io::{AsRawHandle, RawHandle};
        // `File::lock` needs a newer Rust than this crate.
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LockFile(file: RawHandle, low: u32, high: u32, len: u32, len_high: u32) -> i32;
        }
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        // SAFETY: the handle is open. Closing it releases the lock.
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

/// The logger recovers on its own, in the same file, without `logger_init`.
fn callback_fires_again_after_recovery() {
    let path = start("recovery");
    log_info!("before");
    for round in 1..=3 {
        let block = Block::new(&path, 0);
        log_info!("lost"); // the write fails and the callback is invoked
        assert_eq!(CALLS.load(Relaxed), round);
        log_info!("lost"); // still failing, so no second call
        assert_eq!(CALLS.load(Relaxed), round);

        drop(block); // writing is possible again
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

/// A disk that fills up in the middle of a line must not spoil the next line.
#[cfg(unix)]
fn line_after_a_partial_write_starts_on_its_own() {
    let path = start("partial");
    logger_auto_flush(false);
    (0..10).for_each(|i| log_info!("line {i}"));
    let block = Block::new(&path, 100); // room for one line and a part of the second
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
