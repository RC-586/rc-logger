//! Starts a new log file when the current one gets too big.

use crate::{LoggerError, OUTPUT, lock, open};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Starts a new log file when the current one would get bigger than `max_size` bytes, and
/// keeps the last `keep` old ones. Off by default, and `max_size` 0 turns it off again.
///
/// The old files are called `app.log.1` (the newest), `app.log.2` and so on. With `keep` 0
/// the log is simply cleared when it's full.
///
/// A file only gets bigger than `max_size` if a single write is, which is up to about
/// 64 KiB with buffering, or one huge message. A message is never split between two files.
///
/// You can call this before or after [`logger_init`](crate::logger_init). A log file that
/// already exists is used until it's full. If you lower `keep` later, the extra old files
/// stay where they are.
///
/// If renaming fails, e.g. because another program has an old file open, logging continues
/// in the same file and it tries again later. You get a [`LoggerError::Rotate`] from
/// [`logger_flush`](crate::logger_flush) and in [`logger_on_error`](crate::logger_on_error).
///
/// Don't use this if several programs write to the same log file.
///
/// # Examples
///
/// ```no_run
/// # use rc_logger::*;
/// logger_set_rotation(10 * 1024 * 1024, 5); // 10 MB per file, 5 old files
/// logger_init("app.log", false)?;
/// # Ok::<(), LoggerError>(())
/// ```
pub fn logger_set_rotation(max_size: u64, keep: u32) {
    let rotation = &mut lock(&OUTPUT).rotation;
    rotation.max_size = max_size;
    rotation.keep = keep;
    rotation.retry_at = 0;
}

pub struct Rotation {
    max_size: u64,
    keep: u32,
    /// Absolute, in case the program changes its working directory. None if it's not a
    /// regular file, we don't want to rename something like /dev/null.
    path: Option<PathBuf>,
    /// Size of the current file.
    size: u64,
    /// After a failure, don't try again before the file has this size.
    retry_at: u64,
    failing: bool,
    /// First error since the last `logger_flush`.
    error: Option<LoggerError>,
}

impl Rotation {
    pub const OFF: Rotation = Rotation {
        max_size: 0,
        keep: 0,
        path: None,
        size: 0,
        retry_at: 0,
        failing: false,
        error: None,
    };

    /// Call this when the logger switches to another file.
    pub fn set_file(&mut self, file: &File, path: &Path) {
        let metadata = file.metadata().ok().filter(|data| data.is_file());
        self.size = metadata.as_ref().map_or(0, |data| data.len());
        self.path = metadata.and_then(|_| std::path::absolute(path).ok());
        self.retry_at = 0;
        self.failing = false;
    }

    /// Rotates if `len` more bytes don't fit, and returns the new file. The error is only
    /// `Some` the first time, so the handler isn't called for every line.
    pub fn before_write(&mut self, len: u64) -> Result<Option<File>, Option<LoggerError>> {
        let full = self.max_size > 0 && self.size > 0 && self.size + len > self.max_size;
        let Some(path) = self.path.as_ref().filter(|_| full) else {
            return Ok(None);
        };
        if self.size < self.retry_at {
            return Ok(None);
        }
        match rotate(path, self.keep) {
            Ok(file) => {
                self.size = 0;
                self.retry_at = 0;
                self.failing = false;
                Ok(Some(file))
            }
            Err(source) => {
                self.retry_at = self.size + self.max_size / 10 + 1;
                let first = !std::mem::replace(&mut self.failing, true);
                let error = |source| LoggerError::Rotate {
                    path: path.clone(),
                    source,
                };
                let for_handler = first.then(|| error(crate::copy_error(&source)));
                self.error.get_or_insert_with(|| error(source));
                Err(for_handler)
            }
        }
    }

    pub fn after_write(&mut self, file: &File, len: u64, ok: bool) {
        self.size += len;
        if !ok {
            // Only a part of it was written, or nothing.
            self.size = file.metadata().map_or(self.size, |data| data.len());
        }
    }

    pub fn take_error(&mut self) -> Result<(), LoggerError> {
        self.error.take().map_or(Ok(()), Err)
    }
}

/// Moves `app.log` to `app.log.1`, `app.log.1` to `app.log.2` and so on, then opens a new
/// `app.log`. Starts with the oldest, so if it fails halfway nothing gets overwritten.
fn rotate(path: &Path, keep: u32) -> io::Result<File> {
    if keep == 0 {
        OpenOptions::new().write(true).truncate(true).open(path)?;
        return open(path);
    }
    // Only up to the first free number. `keep` can be huge if someone wants to keep all.
    let free = (1..keep).find(|&n| !numbered(path, n).exists());
    for n in (1..free.unwrap_or(keep)).rev() {
        rename(&numbered(path, n), &numbered(path, n + 1))?;
    }
    let newest = numbered(path, 1);
    rename(path, &newest)?;
    open(path).inspect_err(|_| {
        let _ = fs::rename(&newest, path); // we'll keep writing to the old one
    })
}

/// A missing file is fine, there may be fewer old files than we keep.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn numbered(path: &Path, n: u32) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{n}"));
    name.into()
}
