//! State before `logger_init`. One test, because it needs a fresh process.

use rc_logger::*;

#[test]
fn defaults_before_and_after_init() {
    let path = std::env::temp_dir().join(format!("rc-logger-{}-defaults.log", std::process::id()));
    let _ = std::fs::remove_file(&path);

    assert_eq!(logger_get_level(), Level::Info);
    log_fatal!("dropped");
    logger_flush().unwrap();
    logger_set_minimum_level(Level::Debug);
    assert_eq!(logger_get_minimum_level(), Level::Debug);
    assert!(!logger_is_enabled(Level::Trace));

    logger_init(&path, false).unwrap();
    assert_eq!(logger_get_level(), Level::Debug, "init keeps the level");
    log_debug!("kept");
    // Auto-flush is on by default, so the line is already in the file.
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with("): kept\n") && text.lines().count() == 1);
    let _ = std::fs::remove_file(&path);
}
