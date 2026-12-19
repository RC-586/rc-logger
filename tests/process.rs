//! Tests that need a whole process. Each case runs as the `main` of a child.

use rc_logger::*;
use std::io::{Write, stderr};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio, exit};
use std::thread;
use std::time::Duration;

const CASE: &str = "RC_LOGGER_TEST_CASE";
const PATH: &str = "RC_LOGGER_TEST_PATH";

fn main() {
    if let Ok(case) = std::env::var(CASE) {
        let path = PathBuf::from(std::env::var(PATH).unwrap());
        return match case.as_str() {
            "return" => buffered_lines(&path),
            "console" => {
                logger_set_console_level(Level::Error);
                logger_init(&path, true).unwrap();
                logger_auto_flush(false);
                (0..10).for_each(|i| log_info!("line {i}"));
            }
            "panic" => {
                buffered_lines(&path);
                panic!("expected by this test");
            }
            "unwind" => log_while_unwinding(&path),
            "stderr" => log_while_holding_stderr(&path),
            _ => unreachable!(),
        };
    }

    // The buffer should be written when main returns or panics.
    let (status, text) = run("return");
    assert!(status.success());
    assert_eq!(text.lines().count(), 10, "lines after main returned");
    let (status, text) = run("panic");
    assert!(!status.success());
    assert_eq!(text.lines().count(), 10, "lines after main panicked");

    // Also with the console on, if its level is higher.
    let (status, text) = run("console");
    assert!(status.success());
    assert_eq!(text.lines().count(), 10, "lines not on the console");

    let (status, text) = run("unwind");
    assert!(status.success());
    let messages: Vec<_> = text
        .lines()
        .map(|l| l.split_once("): ").unwrap().1)
        .collect();
    assert_eq!(messages, ["before", "hook", "dropped", "after"]);

    let (status, text) = run("stderr");
    assert!(status.success(), "deadlock");
    assert_eq!(text.lines().count(), 4000);

    println!("process tests ok");
}

fn run(case: &str) -> (ExitStatus, String) {
    let name = format!("rc-logger-{}-{case}.log", std::process::id());
    let path = std::env::temp_dir().join(name);
    let _ = std::fs::remove_file(&path); // pids get reused
    let status = Command::new(std::env::current_exe().unwrap())
        .env(CASE, case)
        .env(PATH, &path)
        .stderr(Stdio::null())
        .status()
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(path);
    (status, text)
}

fn buffered_lines(path: &Path) {
    logger_init(path, false).unwrap();
    logger_auto_flush(false);
    (0..10).for_each(|i| log_info!("line {i}"));
}

/// A thread panics. The panic hook logs, a drop logs during the unwind, then main
/// continues. No `logger_flush` anywhere.
fn log_while_unwinding(path: &Path) {
    struct LogOnDrop;
    impl Drop for LogOnDrop {
        fn drop(&mut self) {
            assert!(thread::panicking());
            log_info!("dropped");
        }
    }
    logger_init(path, false).unwrap();
    logger_auto_flush(false);
    std::panic::set_hook(Box::new(|_| log_info!("hook")));
    let thread = thread::spawn(|| {
        let _guard = LogOnDrop;
        log_info!("before");
        panic!("expected by this test");
    });
    assert!(thread.join().is_err());
    log_info!("after");
}

/// One thread holds the stderr lock while logging, the others just log.
fn log_while_holding_stderr(path: &Path) {
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(10));
        exit(1);
    });
    logger_init(path, true).unwrap();
    thread::scope(|s| {
        s.spawn(|| {
            for i in 0..1000 {
                let mut stderr = stderr().lock();
                let _ = stderr.write_all(b"the program's own output\n");
                log_info!("holding stderr {i}");
            }
        });
        for _ in 0..3 {
            s.spawn(|| (0..1000).for_each(|i| log_info!("line {i}")));
        }
    });
}
