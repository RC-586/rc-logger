//! What happens if someone else already took the `log` crate.

use rc_logger::*;

struct Other;

impl log::Log for Other {
    fn enabled(&self, _: &log::Metadata) -> bool {
        false
    }
    fn log(&self, _: &log::Record) {}
    fn flush(&self) {}
}

#[test]
fn init_fails_and_changes_nothing() {
    let path = std::env::temp_dir().join(format!("rc-logger-{}-taken.log", std::process::id()));
    let _ = std::fs::remove_file(&path);

    // If the file can't be opened, log should still be free.
    let error = logger_init(path.join("not-a-dir").join("x.log"), false).unwrap_err();
    assert!(matches!(error, LoggerError::Open { .. }), "{error}");
    log::set_logger(&Other).expect("still free");
    log::set_max_level(log::LevelFilter::Warn);

    std::fs::write(&path, "existing\n").unwrap();
    for _ in 0..2 {
        let error = logger_init(&path, true).unwrap_err();
        assert!(matches!(error, LoggerError::LogCrateTaken), "{error}");
        let error = std::io::Error::from(error);
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    }
    logger_set_level(Level::Trace);
    assert_eq!(log::max_level(), log::LevelFilter::Warn);
    log_error!("dropped");
    logger_flush().unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "existing\n");
    let _ = std::fs::remove_file(&path);
}
