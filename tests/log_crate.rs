//! Only one test, since both `log` and rc-logger are global.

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
fn log_crate_messages_arrive() {
    let path = std::env::temp_dir().join(format!("rc-logger-{}-bridge.log", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let read = || std::fs::read_to_string(&path).unwrap();

    logger_set_level(Level::Debug); // init has to pass this on to log
    log::error!("dropped, not started yet");
    logger_init(&path, false).unwrap();
    let line = line!() + 1;
    log::info!("hello {}", 1);
    log::debug!("debug");
    log::trace!("filtered out");
    let text = read();
    assert!(text.starts_with("[INFO "));
    assert!(text.contains(&format!("] ({}:{line}): hello 1\n", file!())));
    assert!(text.contains("[DEBUG ") && text.lines().count() == 2);

    logger_set_level(Level::Error);
    assert_eq!(log::max_level(), log::LevelFilter::Error);
    assert!(!log::log_enabled!(log::Level::Warn));
    log::warn!("filtered out");
    log::error!("error");
    logger_set_level(Level::Fatal);
    log::error!("filtered out");
    assert_eq!(read().lines().count(), 3);

    // No file and line, so it should use the target.
    logger_set_level(Level::Trace);
    let record = log::Record::builder()
        .level(log::Level::Trace)
        .target("some_library")
        .args(format_args!("no location"))
        .build();
    log::logger().log(&record);
    assert!(read().ends_with("] (some_library): no location\n"));

    // Mixing both macros keeps the order.
    logger_auto_flush(false);
    log::info!("first");
    log_info!("second");
    assert_eq!(read().lines().count(), 4);
    log::logger().flush();
    assert!(read().ends_with("second\n"));
    assert_eq!(read().lines().count(), 6);

    // No other logger can take over, and a failed init changes nothing.
    assert!(log::set_logger(&Other).is_err());
    assert!(logger_init(path.join("not-a-dir").join("x.log"), false).is_err());
    log::error!("still connected");
    assert!(read().ends_with("still connected\n"));

    // A second init is fine, log is already ours.
    let second = path.with_extension("second");
    logger_init(&second, false).unwrap();
    log::error!("in the second file");
    let text = std::fs::read_to_string(&second).unwrap();
    assert!(text.ends_with("in the second file\n") && text.lines().count() == 1);
    let _ = std::fs::remove_file(&second);
    let _ = std::fs::remove_file(&path);
}
