use std::path::PathBuf;
use std::{error, fmt, io};

/// Errors from the logger.
///
/// You get these from [`logger_init`](crate::logger_init),
/// [`logger_flush`](crate::logger_flush) and the
/// [`logger_on_error`](crate::logger_on_error) handler. The message already has the
/// cause in it, or use [`source`](std::error::Error::source) to get it.
///
/// There may be more variants later, so add a `_` arm when you `match`.
///
/// # Examples
///
/// ```
/// use rc_logger::*;
///
/// // "." is a folder, so it can't be a log file.
/// match logger_init(".", false) {
///     Err(LoggerError::Open { path, source }) => {
///         assert_eq!(path.to_str(), Some("."));
///         println!("{source}");
///     }
///     other => panic!("{other:?}"),
/// }
/// ```
///
/// It converts to [`io::Error`], so `?` works in functions returning `io::Result`:
///
/// ```no_run
/// fn main() -> std::io::Result<()> {
///     rc_logger::logger_init("app.log", false)?;
///     Ok(())
/// }
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum LoggerError {
    /// Couldn't open the log file.
    Open {
        /// The path you passed to `logger_init`.
        path: PathBuf,
        /// Error from the OS.
        source: io::Error,
    },
    /// Couldn't write to the log file.
    Write {
        /// How many lines may be missing. It's an upper limit, some of them could
        /// have been written.
        lost_lines: u64,
        /// Error from the OS. The first one, if there were more.
        source: io::Error,
    },
    /// Couldn't rotate the log file. Logging continues in the same file, so nothing is
    /// lost, but the file gets bigger than the limit.
    Rotate {
        /// The log file.
        path: PathBuf,
        /// Error from the OS.
        source: io::Error,
    },
    /// The `log` crate already has another logger. Only with the `log` feature.
    LogCrateTaken,
}

impl fmt::Display for LoggerError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Open { path, source } => {
                write!(f, "could not open log file '{}': {source}", path.display())
            }
            Self::Write { lost_lines, source } => {
                write!(
                    f,
                    "could not write to the log file, lost up to {lost_lines} line(s): {source}"
                )
            }
            Self::Rotate { path, source } => {
                write!(
                    f,
                    "could not rotate log file '{}': {source}",
                    path.display()
                )
            }
            Self::LogCrateTaken => {
                f.write_str("another logger is already installed for the `log` crate")
            }
        }
    }
}

impl error::Error for LoggerError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Open { source, .. }
            | Self::Write { source, .. }
            | Self::Rotate { source, .. } => Some(source),
            Self::LogCrateTaken => None,
        }
    }
}

impl From<LoggerError> for io::Error {
    fn from(error: LoggerError) -> Self {
        let kind = match &error {
            LoggerError::Open { source, .. }
            | LoggerError::Write { source, .. }
            | LoggerError::Rotate { source, .. } => source.kind(),
            LoggerError::LogCrateTaken => io::ErrorKind::AlreadyExists,
        };
        io::Error::new(kind, error)
    }
}
