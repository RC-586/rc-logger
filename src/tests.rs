//! Tests for failing writes. They're in here because they swap the open file.

use super::*;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

static TURN: Mutex<()> = Mutex::new(());
static CALLS: AtomicUsize = AtomicUsize::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);

/// Holds the global logger while a test runs.
struct Test {
    path: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Test {
    fn start(name: &str) -> Self {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let path = temp(name);
        logger_init(&path, false).unwrap();
        logger_auto_flush(true);
        let _ = logger_flush(); // clear old errors
        CALLS.store(0, Relaxed);
        LOST.store(0, Relaxed);
        logger_on_error(count);
        Test { path, _turn }
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.path).unwrap()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn temp(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("rc-logger-{}-{name}.log", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

/// Makes writes fail by using a read-only file. Works on every OS.
fn break_file() {
    let exe = std::env::current_exe().unwrap();
    lock(&OUTPUT).file = Some(File::open(exe).unwrap());
}

fn count(error: &LoggerError) {
    CALLS.fetch_add(1, Relaxed);
    if let LoggerError::Write { lost_lines, .. } = error {
        LOST.fetch_add(*lost_lines, Relaxed);
    }
}

/// Lost lines according to `logger_flush`.
fn lost_lines() -> u64 {
    match logger_flush() {
        Err(LoggerError::Write { lost_lines, .. }) => lost_lines,
        other => panic!("{other:?}"),
    }
}

#[test]
fn handler_is_called_once_per_failure_and_again_after_recovery() {
    let test = Test::start("once");
    break_file();
    log_info!("lost");
    log_info!("lost");
    assert_eq!((CALLS.load(Relaxed), LOST.load(Relaxed)), (1, 1));
    assert_eq!(lost_lines(), 2);
    logger_flush().unwrap(); // only reported once

    logger_init(&test.path, false).unwrap();
    log_info!("works again");
    logger_flush().unwrap();
    break_file();
    log_info!("lost");
    assert_eq!(CALLS.load(Relaxed), 2);
    assert_eq!(lost_lines(), 1);
    assert!(test.text().ends_with("works again\n") && test.text().lines().count() == 1);
}

#[test]
fn buffered_lines_are_counted_when_lost() {
    let _test = Test::start("buffered");
    logger_auto_flush(false);
    (0..10).for_each(|i| log_info!("{i}"));
    break_file();
    assert_eq!(lost_lines(), 10);
    assert_eq!((CALLS.load(Relaxed), LOST.load(Relaxed)), (1, 10));
}

#[test]
fn handler_may_use_every_function() {
    fn handler(error: &LoggerError) {
        count(error);
        log_info!("inside");
        log_error!("inside");
        logger_auto_flush(false);
        logger_auto_flush(true);
        logger_set_level(logger_get_level());
        assert_eq!(lost_lines(), 3);
        logger_on_error(count);
    }
    let _test = Test::start("reentrant");
    logger_on_error(handler);
    break_file();
    log_info!("lost");
    assert_eq!(CALLS.load(Relaxed), 1);
    logger_flush().unwrap();
}

#[test]
fn handler_can_switch_to_a_backup_file() {
    static BACKUP: Mutex<Option<PathBuf>> = Mutex::new(None);
    fn handler(error: &LoggerError) {
        count(error);
        let path = BACKUP.lock().unwrap().clone().unwrap();
        logger_init(path, false).unwrap();
        log_warn!("switched");
    }
    let _test = Test::start("original");
    let backup = temp("backup");
    *BACKUP.lock().unwrap() = Some(backup.clone());
    logger_on_error(handler);
    break_file();
    log_info!("lost");
    log_info!("after");
    let text = std::fs::read_to_string(&backup).unwrap();
    let _ = std::fs::remove_file(&backup);
    let messages: Vec<_> = text
        .lines()
        .map(|l| l.split_once("): ").unwrap().1)
        .collect();
    assert_eq!(messages, ["switched", "after"]);
    assert_eq!(CALLS.load(Relaxed), 1);
}

#[test]
fn handler_is_not_called_inside_itself() {
    fn handler(error: &LoggerError) {
        count(error);
        if CALLS.load(Relaxed) >= 20 {
            return; // stop before the stack overflows
        }
        // The backup is broken too.
        logger_init(temp("broken-backup"), false).unwrap();
        break_file();
        log_warn!("lost too");
    }
    let test = Test::start("recursion");
    logger_on_error(handler);
    break_file();
    log_info!("lost");
    let _ = temp("broken-backup");
    assert_eq!(CALLS.load(Relaxed), 1);
    assert_eq!(
        lost_lines(),
        2,
        "the inner failure is still reported by flush"
    );

    // The handler still works after that.
    logger_on_error(count);
    logger_init(&test.path, false).unwrap();
    break_file();
    log_info!("lost");
    assert_eq!(CALLS.load(Relaxed), 2);
}

#[test]
fn panicking_handler_leaves_the_logger_usable() {
    fn handler(_: &LoggerError) {
        panic!("expected by this test");
    }
    let test = Test::start("panic");
    logger_on_error(handler);
    break_file();
    assert!(std::panic::catch_unwind(|| log_info!("lost")).is_err());
    logger_on_error(count);
    logger_init(&test.path, false).unwrap();
    log_info!("alive");
    assert!(test.text().ends_with("alive\n"));
    break_file();
    log_info!("lost");
    assert_eq!(CALLS.load(Relaxed), 1);
}

#[test]
fn threads_lose_nothing_uncounted() {
    let test = Test::start("threads");
    break_file();
    let log = || {
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| (0..500).for_each(|i| log_info!("{i}")));
            }
        })
    };
    log();
    assert_eq!(CALLS.load(Relaxed), 1);
    assert_eq!(lost_lines(), 4000);
    logger_init(&test.path, false).unwrap();
    log();
    logger_flush().unwrap();
    assert_eq!(test.text().lines().count(), 4000);
}

#[test]
fn failed_init_keeps_everything() {
    let test = Test::start("keep");
    let bad = test.path.join("not-a-dir").join("x.log");
    logger_set_level(Level::Debug);
    logger_auto_flush(false);
    log_debug!("buffered");
    assert!(matches!(
        logger_init(&bad, true),
        Err(LoggerError::Open { .. })
    ));

    assert!(!CONSOLE.load(Relaxed), "console setting");
    assert!(!AUTO_FLUSH.load(Relaxed), "auto-flush setting");
    assert_eq!(logger_get_level(), Level::Debug);
    assert_eq!(test.text(), "", "still buffered");
    log_debug!("next");
    logger_flush().unwrap();
    assert!(test.text().ends_with("next\n") && test.text().lines().count() == 2);

    // Same for errors nobody asked for yet, and the handler.
    break_file();
    log_info!("lost");
    assert_eq!(CALLS.load(Relaxed), 0, "buffered");
    assert!(logger_init(&bad, true).is_err());
    assert_eq!(lost_lines(), 1);
    assert_eq!(CALLS.load(Relaxed), 1);
    logger_set_level(Level::Info);
}

#[test]
fn full_buffer_is_written_without_a_flush() {
    let test = Test::start("full");
    logger_auto_flush(false);
    let message = "x".repeat(100);
    while test.text().is_empty() {
        log_info!("{message}");
    }
    let text = test.text();
    assert!(
        (BUFFER..BUFFER + 1000).contains(&text.len()),
        "{}",
        text.len()
    );
    assert!(
        text.lines().all(|line| line.ends_with(&message)),
        "whole lines only"
    );

    log_info!("rest");
    assert_eq!(test.text(), text, "buffered again");
    log_info!("{}", "y".repeat(3 * BUFFER)); // bigger than the buffer
    logger_flush().unwrap();
    assert!(test.text().contains(": rest\n") && test.text().ends_with("y\n"));
    let kept = lock(&PENDING).lines.capacity() + lock(&OUTPUT).batch.capacity();
    assert!(kept <= 8 * BUFFER, "keeps {kept} bytes");
}

#[test]
fn full_buffer_that_cannot_be_written_stays_bounded() {
    let _test = Test::start("full-failing");
    logger_auto_flush(false);
    break_file();
    let message = "x".repeat(100);
    (0..10_000).for_each(|_| log_info!("{message}")); // over 1 MB
    assert_eq!(CALLS.load(Relaxed), 1);
    assert!(lock(&PENDING).lines.len() < BUFFER);
    assert_eq!(lost_lines(), 10_000);
}

#[test]
fn every_line_is_written_or_counted_while_errors_come_and_go() {
    let test = Test::start("flaky");
    let done = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                (0..5_000).for_each(|i| log_info!("{i}"));
                done.fetch_add(1, Relaxed);
            });
        }
        while done.load(Relaxed) < 8 {
            break_file();
            std::thread::yield_now();
            let file = OpenOptions::new().append(true).open(&test.path).unwrap();
            lock(&OUTPUT).file = Some(file);
            logger_auto_flush(done.load(Relaxed) % 2 == 0);
            std::thread::yield_now();
        }
    });
    let lost = match logger_flush() {
        Err(LoggerError::Write { lost_lines, .. }) => lost_lines,
        _ => 0,
    };
    assert_eq!(test.text().lines().count() as u64 + lost, 40_000);
}

#[test]
fn colors_are_only_on_the_console() {
    let test = Test::start("colors");
    let mut pending = Pending {
        lines: Vec::new(),
        console: Vec::new(),
        added: 0,
        stamp: *STAMP,
        second: None,
    };
    CONSOLE.store(true, Relaxed);
    COLORS.store(true, Relaxed);
    for level in Level::ALL {
        let mut line = [&STAMP[..], b" text\n"].concat();
        assert!(pending.add(level, &mut line, 0));
    }
    CONSOLE.store(false, Relaxed);
    COLORS.store(false, Relaxed);

    let console = String::from_utf8(pending.console).unwrap();
    let colors: Vec<_> = console
        .lines()
        .map(|line| line.split_once('2').unwrap().0)
        .collect();
    assert_eq!(colors, ["", "", "", "\x1b[33m", "\x1b[31m", "\x1b[1;31m"]);
    assert_eq!(console.matches(" text\x1b[0m\n").count(), 3);
    assert!(!pending.lines.contains(&0x1b));
    drop(test);
}
