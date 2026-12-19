//! Checks stderr by starting this test binary again as a child.

use rc_logger::*;
use std::process::{Command, Output};

const CONSOLE: &str = "RC_LOGGER_TEST_CONSOLE";

/// The child part. Skipped unless `run_child` set the env variable.
#[test]
fn child() {
    let Ok(console) = std::env::var(CONSOLE) else {
        return;
    };
    if console == "level" {
        return level_child();
    }
    let path = std::env::temp_dir().join(format!("rc-logger-{}-console.log", std::process::id()));
    let _ = std::fs::remove_file(&path); // pids get reused
    logger_init(&path, console == "true").unwrap();
    logger_auto_flush(false);
    log_info!("to the console");
    log_debug!("filtered out");
    logger_flush().unwrap();
    // The parent compares this to stderr.
    print!("<<{}>>", std::fs::read_to_string(&path).unwrap());
    let _ = std::fs::remove_file(&path);
}

/// Console on, but only for warnings.
fn level_child() {
    let path = std::env::temp_dir().join(format!("rc-logger-{}-level.log", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let lines = || std::fs::read_to_string(&path).unwrap().lines().count();
    assert_eq!(logger_get_console_level(), Level::Trace);
    logger_set_console_level(Level::Warn);
    assert_eq!(logger_get_console_level(), Level::Warn);
    logger_init(&path, true).unwrap();

    logger_auto_flush(false);
    log_info!("only in the file");
    assert_eq!(lines(), 0, "still buffered");
    log_warn!("in both");
    assert_eq!(lines(), 2, "written right away, with the line before it");
    log_fatal!("in both");

    // It can't show more than the normal level allows.
    logger_set_level(Level::Error);
    logger_set_console_level(Level::Trace);
    log_warn!("nowhere");
    log_error!("in both");
    logger_flush().unwrap();
    print!("<<{}>>", std::fs::read_to_string(&path).unwrap());
    let _ = std::fs::remove_file(&path);
}

fn run_child(console: &str) -> (String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(CONSOLE, console)
        .output()
        .unwrap();
    assert!(status.success());
    let stdout = String::from_utf8(stdout).unwrap();
    let file = stdout
        .split_once("<<")
        .unwrap()
        .1
        .split_once(">>")
        .unwrap()
        .0;
    (file.to_owned(), String::from_utf8(stderr).unwrap())
}

#[test]
fn console_on_prints_the_same_line_as_the_file() {
    let (file, stderr) = run_child("true");
    assert!(file.ends_with("): to the console\n"));
    assert_eq!(stderr, file);
}

#[test]
fn console_off_prints_nothing() {
    let (file, stderr) = run_child("false");
    assert!(file.ends_with("): to the console\n"));
    assert_eq!(stderr, "");
}

#[test]
fn console_level_only_affects_the_console() {
    let (file, stderr) = run_child("level");
    assert_eq!(file.lines().count(), 4);
    let wanted: Vec<_> = file.lines().filter(|l| l.ends_with("in both")).collect();
    assert_eq!(wanted.len(), 3);
    assert_eq!(stderr.lines().collect::<Vec<_>>(), wanted); // no colors in a pipe either
}
