use std::path::PathBuf;
use std::{error, fmt, io};

/// What can go wrong while logging.
///
/// Converts into [`io::Error`], so `?` also works in functions that return
/// `io::Result`.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoggerError {
    /// The log file could not be opened.
    Open {
        /// The file as it was given to `logger_init`.
        path: PathBuf,
        /// The error of the operating system.
        source: io::Error,
    },
    /// Writing to the log file failed.
    Write {
        /// The most lines that can be missing from the file. Some of them may have
        /// been written.
        lost_lines: u64,
        /// The error of the operating system; the first one if several writes failed.
        source: io::Error,
    },
    /// Another logger is already installed for the `log` crate. Only happens with
    /// the `log` feature.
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
            Self::LogCrateTaken => {
                f.write_str("another logger is already installed for the `log` crate")
            }
        }
    }
}

impl error::Error for LoggerError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Open { source, .. } | Self::Write { source, .. } => Some(source),
            Self::LogCrateTaken => None,
        }
    }
}

impl From<LoggerError> for io::Error {
    fn from(error: LoggerError) -> Self {
        let kind = match &error {
            LoggerError::Open { source, .. } | LoggerError::Write { source, .. } => source.kind(),
            LoggerError::LogCrateTaken => io::ErrorKind::AlreadyExists,
        };
        io::Error::new(kind, error)
    }
}
