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

fn run_child(console: bool) -> (String, String) {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(CONSOLE, console.to_string())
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
    let (file, stderr) = run_child(true);
    assert!(file.ends_with("): to the console\n"));
    assert_eq!(stderr, file);
}

#[test]
fn console_off_prints_nothing() {
    let (file, stderr) = run_child(false);
    assert!(file.ends_with("): to the console\n"));
    assert_eq!(stderr, "");
}
