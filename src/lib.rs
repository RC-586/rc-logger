//! A simple, fast, thread-safe logger.
//!
//! ```no_run
//! use rc_logger::*;
//!
//! logger_init("app.log", true)?; // true: also print to the console (stderr)
//! logger_set_level(Level::Debug);
//!
//! log_info!("listening on port {}", 8080);
//! log!(Level::Warn, "disk almost full");
//! # std::io::Result::Ok(())
//! ```
//!
//! Output: `[INFO 2026-01-31 14:05:09.123456] (src/main.rs:6): listening on port 8080`
//!
//! Every line reaches the file immediately by default. For much higher
//! throughput call `logger_auto_flush(false)`: lines are then written when the
//! buffer is full, on [`logger_flush`], and when `main` ends.
//!
//! The optional `log` feature also receives the messages of the `log` crate.

#[cfg(feature = "log")]
mod bridge;
mod error;
mod sys;

pub use error::LoggerError;

use std::cell::Cell;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::hint::spin_loop;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How important a message is, from `Trace` (lowest) to `Fatal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    /// Step by step details.
    Trace,
    /// Details for developers.
    Debug,
    /// Normal events.
    Info,
    /// Something unexpected that the program can handle.
    Warn,
    /// Something failed.
    Error,
    /// The program cannot go on.
    Fatal,
}

impl Level {
    const ALL: [Level; 6] = [
        Level::Trace,
        Level::Debug,
        Level::Info,
        Level::Warn,
        Level::Error,
        Level::Fatal,
    ];

    /// The name as it appears in the file, such as `"INFO"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
            Level::Fatal => "FATAL",
        }
    }
}

/// The timestamp's layout; also holds its place in a line until it is known.
const STAMP: &[u8; 26] = b"0000-00-00 00:00:00.000000";
/// Pending lines are written once they take up this much.
const BUFFER: usize = 64 * 1024;
/// How often a thread tries to take a lock, and how long it pauses in between,
/// before it sleeps. Measured with 1 to 64 threads; in total about 25 us.
const SPINS: u32 = 25;
const PAUSE: u32 = 64;

/// Lines that are not written yet. Only ever locked for a moment.
struct Pending {
    lines: Vec<u8>,
    /// Number of lines ever added.
    added: u64,
    /// The last timestamp. Its part up to the seconds is only rebuilt when
    /// `second` (since the Unix epoch) changes.
    stamp: [u8; STAMP.len()],
    second: Option<u64>,
}

/// Where lines go. Locked during writes, while other threads add to `PENDING`.
struct Output {
    file: Option<File>,
    /// Swapped with `Pending::lines`, so that both allocations are reused.
    batch: Vec<u8>,
    /// The first write error since the last `logger_flush`, and all lines lost.
    error: Option<io::Error>,
    lost_lines: u64,
    /// Whether the last write failed.
    failing: bool,
    /// Whether the file ends in the middle of a line, after a partial write.
    torn: bool,
    on_error: Option<fn(&LoggerError)>,
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);
static AUTO_FLUSH: AtomicBool = AtomicBool::new(true);
static CONSOLE: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Number of lines ever written. Only changed while `OUTPUT` is locked.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

// Locks are always taken in this order: stderr, OUTPUT, PENDING. Stderr comes
// first because the program may hold its lock while it logs.
static OUTPUT: Mutex<Output> = Mutex::new(Output {
    file: None,
    batch: Vec::new(),
    error: None,
    lost_lines: 0,
    failing: false,
    torn: false,
    on_error: None,
});
static PENDING: Mutex<Pending> = Mutex::new(Pending {
    lines: Vec::new(),
    added: 0,
    stamp: *STAMP,
    second: None,
});

thread_local! {
    /// Reused for building each line.
    static LINE: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
}

/// Locks `mutex`, or returns `None` as soon as `done` is true.
///
/// Locks are held so briefly that going to sleep and being woken up would take
/// longer than the wait, so this keeps trying for a moment before it sleeps.
fn lock_unless<T>(
    mutex: &'static Mutex<T>,
    done: impl Fn() -> bool,
) -> Option<MutexGuard<'static, T>> {
    for _ in 0..SPINS {
        if done() {
            return None;
        }
        match mutex.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(error)) => return Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                for _ in 0..PAUSE {
                    spin_loop();
                }
            }
        }
    }
    let guard = mutex.lock().unwrap_or_else(PoisonError::into_inner);
    (!done()).then_some(guard)
}

fn lock<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    loop {
        if let Some(guard) = lock_unless(mutex, || false) {
            return guard;
        }
    }
}

/// Starts logging to `file` (appending, created if missing) and, if `console`
/// is true, to stderr. Calling it again switches to the new file. Messages
/// logged before the first call are dropped.
///
/// With the `log` feature, the first call also connects the `log` crate.
///
/// # Errors
///
/// [`LoggerError::Open`] if the file cannot be opened; its folder must exist.
/// [`LoggerError::LogCrateTaken`] if another logger already receives the messages of
/// the `log` crate; `file` may have been created by then.
///
/// Either way nothing else changes: a logger that was already running continues.
///
/// # Examples
///
/// ```no_run
/// # use rc_logger::*;
/// if let Err(error) = logger_init("logs/app.log", true) {
///     eprintln!("running without a log file: {error}");
/// }
/// ```
pub fn logger_init(file: impl AsRef<Path>, console: bool) -> Result<(), LoggerError> {
    let path = file.as_ref();
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| LoggerError::Open {
            path: path.to_owned(),
            source,
        })?;
    let stderr = CONSOLE.load(Relaxed).then(|| io::stderr().lock());
    let mut output = lock(&OUTPUT);
    let first = !STARTED.load(Relaxed);
    #[cfg(feature = "log")]
    if first {
        bridge::install()?;
    }
    let failure = output.write_pending(stderr); // these belong to the previous file
    output.torn = ends_mid_line(&file, path);
    output.file = Some(file);
    output.failing = false;
    CONSOLE.store(console, Relaxed);
    STARTED.store(true, Release);
    drop(output);

    if first {
        sys::at_exit(flush_at_exit);
        #[cfg(feature = "log")]
        bridge::set_level(logger_get_level());
    }
    report(failure);
    Ok(())
}

/// Calls `handler` when writing to the file starts to fail, for example because the
/// disk is full. Log macros cannot return errors, so this is the way to hear about
/// them at once.
///
/// What happens when writing fails:
///
/// 1. The lines of that write are lost and `handler` is called.
/// 2. While writing keeps failing, more lines are lost, but `handler` is not called
///    again. [`logger_flush`] reports how many were lost in total.
/// 3. Every write tries the file again, so logging continues by itself as soon as
///    writing is possible. Lost lines are not repeated.
/// 4. If writing fails again after that, `handler` is called again. The same goes for
///    a failure after a successful [`logger_init`].
///
/// With buffering, a write only happens when the buffer is written, so `handler` is
/// called then, and not by the log macro whose line is lost.
///
/// The handler runs on the thread whose write failed. It may log and call every
/// function of this crate. It is never called inside itself. It should not panic: the
/// panic would continue in the code that was logging.
///
/// There is one handler; setting another one replaces it. Failed writes to the
/// console are not reported.
///
/// # Examples
///
/// Switching to another file:
///
/// ```no_run
/// # use rc_logger::*;
/// logger_on_error(|error| {
///     eprintln!("logging failed: {error}");
///     if logger_init("backup.log", false).is_ok() {
///         log_warn!("switched to this file: {error}");
///     }
/// });
/// ```
pub fn logger_on_error(handler: fn(&LoggerError)) {
    lock(&OUTPUT).on_error = Some(handler);
}

/// Sets the minimum level: messages below it are not logged. The default is `Info`.
///
/// ```
/// # use rc_logger::*;
/// logger_set_level(Level::Warn);
/// assert_eq!(logger_get_level(), Level::Warn);
/// assert!(logger_is_enabled(Level::Error));
/// assert!(!logger_is_enabled(Level::Info));
/// ```
pub fn logger_set_level(level: Level) {
    LEVEL.store(level as u8, Relaxed);
    #[cfg(feature = "log")]
    if STARTED.load(Acquire) {
        bridge::set_level(level);
    }
}

/// The current minimum level.
pub fn logger_get_level() -> Level {
    Level::ALL[LEVEL.load(Relaxed) as usize]
}

/// Whether messages of `level` pass the current level.
///
/// The log macros check this themselves. It is useful to skip extra work that is only
/// needed for a message:
///
/// ```
/// # use rc_logger::*;
/// # let orders = [1, 2, 3];
/// if logger_is_enabled(Level::Debug) {
///     let total: i32 = orders.iter().sum();
///     log_debug!("total: {total}");
/// }
/// ```
#[inline]
pub fn logger_is_enabled(level: Level) -> bool {
    level as u8 >= LEVEL.load(Relaxed)
}

/// Chooses whether every line is written before the log call returns (the
/// default) or buffered. `Error` and `Fatal` lines are always written
/// immediately, and so is everything while console output is on.
///
/// Buffered lines are written when 64 KiB have collected, on [`logger_flush`], and
/// when `main` returns or panics. They are lost if the program is killed or aborts,
/// which includes panics with `panic = "abort"`. On Windows, they are also lost on
/// `std::process::exit`, so call [`logger_flush`] before it.
pub fn logger_auto_flush(enabled: bool) {
    AUTO_FLUSH.store(enabled, Relaxed);
    if enabled {
        write_up_to(u64::MAX);
    }
}

/// Writes buffered lines to the file.
///
/// # Errors
///
/// [`LoggerError::Write`] if this or any earlier write since the last call failed.
/// Each failure is reported once, so the next call succeeds if no other write failed.
///
/// # Examples
///
/// ```no_run
/// # use rc_logger::*;
/// match logger_flush() {
///     Ok(()) => {}
///     Err(LoggerError::Write { lost_lines, source, .. }) => {
///         eprintln!("lost up to {lost_lines} lines: {source}");
///     }
///     Err(error) => eprintln!("{error}"),
/// }
/// ```
pub fn logger_flush() -> Result<(), LoggerError> {
    write_up_to(u64::MAX);
    let mut output = lock(&OUTPUT);
    let lost_lines = std::mem::take(&mut output.lost_lines);
    match output.error.take() {
        Some(source) => Err(LoggerError::Write { lost_lines, source }),
        None => Ok(()),
    }
}

extern "C" fn flush_at_exit() {
    // Console output is never buffered, so there is nothing left to write.
    if CONSOLE.load(Relaxed) {
        return;
    }
    // Never hang here: if the process is being torn down, a thread may have been
    // killed while it held a lock.
    for _ in 0..100 {
        if OUTPUT.try_lock().is_ok() && PENDING.try_lock().is_ok() {
            write_up_to(u64::MAX);
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Returns once line number `line` is written. Often another thread has already
/// written it together with its own line.
fn write_up_to(line: u64) {
    let stderr = CONSOLE.load(Relaxed).then(|| io::stderr().lock());
    let Some(mut output) = lock_unless(&OUTPUT, || WRITTEN.load(Acquire) >= line) else {
        return;
    };
    let failure = output.write_pending(stderr);
    drop(output);
    report(failure);
}

/// A failed write and the handler to tell about it.
type Failure = Option<(fn(&LoggerError), LoggerError)>;

/// Must be called without holding a lock, because the handler may log.
fn report(failure: Failure) {
    thread_local!(static REPORTING: Cell<bool> = const { Cell::new(false) });
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REPORTING.set(false);
        }
    }

    if let Some((handler, error)) = failure {
        // A handler whose own logging fails must not be called inside itself.
        if !REPORTING.replace(true) {
            let _reset = Reset; // also if the handler panics
            handler(&error);
        }
    }
}

impl Output {
    #[must_use]
    fn write_pending(&mut self, stderr: Option<io::StderrLock>) -> Failure {
        let mut pending = lock(&PENDING);
        std::mem::swap(&mut pending.lines, &mut self.batch);
        let added = pending.added;
        drop(pending);

        let mut failure = None;
        if let Some(file) = self.file.as_mut().filter(|_| !self.batch.is_empty()) {
            let result = write_lines(file, &self.batch, &mut self.torn);
            let was_failing = std::mem::replace(&mut self.failing, result.is_err());
            if let Err(source) = result {
                let lost_lines = added - WRITTEN.load(Relaxed);
                self.lost_lines += lost_lines;
                if let Some(handler) = self.on_error.filter(|_| !was_failing) {
                    let source = copy_error(&source);
                    failure = Some((handler, LoggerError::Write { lost_lines, source }));
                }
                self.error.get_or_insert(source);
            }
        }
        if let Some(mut stderr) = stderr {
            let _ = stderr.write_all(&self.batch);
        }
        WRITTEN.store(added, Release);
        self.batch.clear();
        self.batch.shrink_to(2 * BUFFER); // do not keep the memory of a huge message
        failure
    }
}

/// Whether an existing file stops in the middle of a line, for example after a crash
/// or a full disk. If it cannot be read, assumes that it does not.
fn ends_mid_line(file: &File, path: &Path) -> bool {
    // Only look at regular files: reading from a pipe or a device could block.
    if !file
        .metadata()
        .is_ok_and(|data| data.is_file() && data.len() > 0)
    {
        return false;
    }
    let last_byte = || -> io::Result<u8> {
        let mut file = File::open(path)?; // `file` is only open for writing
        file.seek(SeekFrom::End(-1))?;
        let mut byte = [0];
        file.read_exact(&mut byte)?;
        Ok(byte[0])
    };
    last_byte().is_ok_and(|byte| byte != b'\n')
}

/// Like `write_all`, but if an earlier write stopped in the middle of a line, this
/// ends that line first, so that it does not spoil the next one.
fn write_lines(file: &mut File, lines: &[u8], torn: &mut bool) -> io::Result<()> {
    if *torn {
        file.write_all(b"\n")?;
        *torn = false;
    }
    let mut rest = lines;
    while !rest.is_empty() {
        match file.write(rest) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                *torn = rest[written - 1] != b'\n';
                rest = &rest[written..];
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// `io::Error` is not `Clone`.
fn copy_error(error: &io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code),
        None => io::Error::new(error.kind(), error.to_string()),
    }
}

impl Pending {
    /// Adds `line` with the current time at `stamp_at`.
    fn add(&mut self, line: &mut [u8], stamp_at: usize) {
        self.update_stamp();
        line[stamp_at..][..STAMP.len()].copy_from_slice(&self.stamp);
        self.lines.extend_from_slice(line);
        self.added += 1;
    }

    fn update_stamp(&mut self) {
        let now = SystemTime::now();
        let since_epoch = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let second = since_epoch.as_secs();
        if self.second != Some(second) {
            self.second = Some(second);
            let [year, month, day, hour, minute, second] = sys::local_time(second);
            put_number(&mut self.stamp[0..4], year);
            put_number(&mut self.stamp[5..7], month);
            put_number(&mut self.stamp[8..10], day);
            put_number(&mut self.stamp[11..13], hour);
            put_number(&mut self.stamp[14..16], minute);
            put_number(&mut self.stamp[17..19], second);
        }
        put_number(&mut self.stamp[20..26], since_epoch.subsec_micros());
    }
}

/// Fills `digits` with `number`, padded with zeros.
fn put_number(digits: &mut [u8], mut number: u32) {
    for digit in digits.iter_mut().rev() {
        *digit = b'0' + (number % 10) as u8;
        number /= 10;
    }
}

/// `location` is `"] (file:line): "`, put together at compile time by [`log!`].
#[doc(hidden)]
#[inline(never)]
pub fn __log(level: Level, location: &'static str, message: fmt::Arguments) {
    write_line(level, message, |line| {
        line.extend_from_slice(location.as_bytes())
    });
}

/// `add_location` adds `"] (file:line): "`.
#[inline]
fn write_line(level: Level, message: fmt::Arguments, add_location: impl FnOnce(&mut Vec<u8>)) {
    if !STARTED.load(Acquire) {
        return;
    }
    // The line is built before locking, so threads only wait for each other
    // while it is copied, and a Display impl may be slow, panic, or log itself.
    // The time is filled in under the lock to keep the file in order.
    let mut line = LINE.try_with(Cell::take).unwrap_or_default();
    line.clear();
    line.push(b'[');
    line.extend_from_slice(level.as_str().as_bytes());
    line.push(b' ');
    let stamp_at = line.len();
    line.extend_from_slice(STAMP);
    add_location(&mut line);
    match message.as_str() {
        Some(text) => line.extend_from_slice(text.as_bytes()),
        None => _ = line.write_fmt(message),
    }
    line.push(b'\n');

    let mut pending = lock(&PENDING);
    pending.add(&mut line, stamp_at);
    let number = pending.added;
    let full = pending.lines.len() >= BUFFER;
    drop(pending);

    line.shrink_to(BUFFER); // do not hold on to the memory of a huge message
    let _ = LINE.try_with(|cell| cell.set(line));

    if full || level >= Level::Error || AUTO_FLUSH.load(Relaxed) || CONSOLE.load(Relaxed) {
        write_up_to(number);
    }
}

/// Logs at a level chosen at run time. Arguments are only evaluated if the level is
/// enabled.
///
/// ```
/// # use rc_logger::*;
/// # let attempts = 3;
/// let level = if attempts > 2 { Level::Warn } else { Level::Info };
/// log!(level, "connected after {attempts} attempts");
/// ```
#[macro_export]
macro_rules! log {
    ($level:expr, $($arg:tt)+) => {{
        let level = $level;
        if $crate::logger_is_enabled(level) {
            $crate::__log(
                level,
                concat!("] (", file!(), ":", line!(), "): "),
                format_args!($($arg)+),
            );
        }
    }};
}

/// Logs at [`Level::Trace`].
#[macro_export]
macro_rules! log_trace {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Trace, $($arg)+) };
}

/// Logs at [`Level::Debug`].
#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Debug, $($arg)+) };
}

/// Logs at [`Level::Info`].
#[macro_export]
macro_rules! log_info {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Info, $($arg)+) };
}

/// Logs at [`Level::Warn`].
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Warn, $($arg)+) };
}

/// Logs at [`Level::Error`].
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Error, $($arg)+) };
}

/// Logs at [`Level::Fatal`]. Only logs; it does not exit the program.
#[macro_export]
macro_rules! log_fatal {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Fatal, $($arg)+) };
}

/// Compiles the README's examples as part of `cargo test`.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

#[cfg(test)]
mod tests;
