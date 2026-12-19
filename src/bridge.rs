//! Receives the messages of the `log` crate.

use crate::{Level, LoggerError};
use std::io::Write;

struct Bridge;

/// Makes rc-logger the logger of the `log` crate.
pub fn install() -> Result<(), LoggerError> {
    log::set_logger(&Bridge).map_err(|_| LoggerError::LogCrateTaken)
}

/// Lets the `log` macros skip disabled messages early.
pub fn set_level(level: Level) {
    log::set_max_level(match level {
        Level::Trace => log::LevelFilter::Trace,
        Level::Debug => log::LevelFilter::Debug,
        Level::Info => log::LevelFilter::Info,
        Level::Warn => log::LevelFilter::Warn,
        Level::Error => log::LevelFilter::Error,
        Level::Fatal => log::LevelFilter::Off, // `log` has no such level
    });
}

fn convert(level: log::Level) -> Level {
    match level {
        log::Level::Trace => Level::Trace,
        log::Level::Debug => Level::Debug,
        log::Level::Info => Level::Info,
        log::Level::Warn => Level::Warn,
        log::Level::Error => Level::Error,
    }
}

impl log::Log for Bridge {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        crate::logger_is_enabled(convert(metadata.level()))
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        crate::write_line(convert(record.level()), *record.args(), |text| {
            let _ = match (record.file(), record.line()) {
                (Some(file), Some(line)) => write!(text, "] ({file}:{line}): "),
                _ => write!(text, "] ({}): ", record.target()),
            };
        });
    }

    fn flush(&self) {
        crate::write_up_to(u64::MAX);
    }
}
