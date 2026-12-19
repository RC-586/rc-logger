//! Small thread-safe logger. Writes to a file, and to the console if you want.
//!
//! ```no_run
//! use rc_logger::*;
//!
//! logger_init("app.log", true)?; // true = print to stderr too
//! logger_set_level(Level::Debug);
//!
//! log_info!("listening on port {}", 8080);
//! log!(Level::Warn, "disk almost full");
//! # std::io::Result::Ok(())
//! ```
//!
//! This writes `[INFO 2026-01-31 14:05:09.123456] (src/main.rs:6): listening on port 8080`
//!
//! By default each line goes to the file right away. `logger_auto_flush(false)`
//! buffers them instead, which is a lot faster. The buffer is written when it's
//! full, when you call [`logger_flush`], and when `main` ends.
//!
//! Turn on the `log` feature to also get messages from the `log` crate.

#[cfg(feature = "log")]
mod bridge;
mod error;
mod rotation;
mod sys;

pub use error::LoggerError;
pub use rotation::logger_set_rotation;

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

/// Log levels, lowest to highest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    /// Very detailed, every small step.
    Trace,
    /// Useful while debugging.
    Debug,
    /// Normal stuff.
    Info,
    /// Odd, but the program can deal with it.
    Warn,
    /// Something went wrong.
    Error,
    /// The program can't continue.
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

    /// Level name as written in the log, like `"INFO"`.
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

/// Timestamp placeholder. Gets overwritten with the real time.
const STAMP: &[u8; 26] = b"0000-00-00 00:00:00.000000";
/// Write the pending lines once there are this many bytes.
const BUFFER: usize = 64 * 1024;
/// Lock attempts before going to sleep, and `spin_loop` calls between them.
/// About 25 us in total. Picked by benchmarking 1 to 64 threads.
const SPINS: u32 = 25;
const PAUSE: u32 = 64;

/// Lines waiting to be written. Keep this lock short.
struct Pending {
    lines: Vec<u8>,
    /// Same for the console. It can have fewer lines, and colors.
    console: Vec<u8>,
    /// Total lines added so far.
    added: u64,
    /// Last timestamp. Date and time are only redone when `second` (unix time)
    /// changes, the microseconds every time.
    stamp: [u8; STAMP.len()],
    second: Option<u64>,
}

/// The log file. Locked while writing, other threads can still add to `PENDING`.
struct Output {
    file: Option<File>,
    rotation: rotation::Rotation,
    /// Gets swapped with `Pending::lines` so neither has to be reallocated.
    batch: Vec<u8>,
    console_batch: Vec<u8>,
    /// First error since the last `logger_flush`, and how many lines were lost.
    error: Option<io::Error>,
    lost_lines: u64,
    /// Did the last write fail?
    failing: bool,
    /// Does the file end with half a line?
    torn: bool,
    on_error: Option<fn(&LoggerError)>,
}

static LEVEL: AtomicU8 = AtomicU8::new(Level::Info as u8);
static AUTO_FLUSH: AtomicBool = AtomicBool::new(true);
static CONSOLE: AtomicBool = AtomicBool::new(false);
static CONSOLE_LEVEL: AtomicU8 = AtomicU8::new(Level::Trace as u8);
static COLORS: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);
/// Total lines written so far. Only change it while holding `OUTPUT`.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

// Lock order: stderr, OUTPUT, PENDING. Anything else can deadlock. stderr is first
// because the caller might already be holding it.
static OUTPUT: Mutex<Output> = Mutex::new(Output {
    file: None,
    rotation: rotation::Rotation::OFF,
    batch: Vec::new(),
    console_batch: Vec::new(),
    error: None,
    lost_lines: 0,
    failing: false,
    torn: false,
    on_error: None,
});
static PENDING: Mutex<Pending> = Mutex::new(Pending {
    lines: Vec::new(),
    console: Vec::new(),
    added: 0,
    stamp: *STAMP,
    second: None,
});

thread_local! {
    /// Line buffer, reused between calls.
    static LINE: Cell<Vec<u8>> = const { Cell::new(Vec::new()) };
}

/// Locks `mutex`, or gives up with `None` once `done` is true.
///
/// Spins a bit first. Sleeping and waking up usually costs more than the wait.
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

/// Starts logging to `file`, and to stderr if `console` is true.
///
/// The file and its folders are created if needed, and the file is always appended to.
/// Call it again to switch to another file. Anything logged before the first call is
/// dropped.
///
/// In a terminal, warnings are yellow and errors are red. Set the `NO_COLOR`
/// environment variable to turn that off. The file never has colors.
///
/// With the `log` feature, the first call also hooks up the `log` crate.
///
/// # Errors
///
/// [`LoggerError::Open`] if the file or its folder can't be created or opened.
/// [`LoggerError::LogCrateTaken`] if the `log` crate already has another logger. The
/// file may have been created at that point.
///
/// If the logger was already running, it just keeps going with the old file.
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
    let file = open(path).map_err(|source| LoggerError::Open {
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
    let failure = output.write_pending(stderr); // still for the old file
    output.torn = ends_mid_line(&file, path);
    output.rotation.set_file(&file, path);
    output.file = Some(file);
    output.failing = false;
    COLORS.store(console && sys::stderr_has_colors(), Relaxed);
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

/// Opens a log file, and creates its folders if they're missing.
fn open(path: &Path) -> io::Result<File> {
    let open = || OpenOptions::new().create(true).append(true).open(path);
    match (open(), path.parent()) {
        (Err(error), Some(folder)) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(folder)?;
            open()
        }
        (result, _) => result,
    }
}

/// Calls `handler` when writing to the file fails, e.g. because the disk is full.
/// The log macros can't return an error, so use this if you want to know right away.
///
/// When a write fails:
///
/// 1. The lines in that write are lost and `handler` is called.
/// 2. If the next writes fail too, those lines are also lost but `handler` isn't
///    called again. [`logger_flush`] tells you the total.
/// 3. Each write tries the file again, so logging picks up again once it works. Lost
///    lines don't come back.
/// 4. The next failure after a good write, or after a successful [`logger_init`],
///    calls `handler` again.
///
/// If you use buffering, errors only show up when the buffer is written, not when the
/// line is logged.
///
/// `handler` runs on the thread that hit the error. You can log in it and call
/// anything from this crate, it won't be called recursively. Don't panic in it, the
/// panic would end up in whatever code was logging.
///
/// Only one handler can be set, a new one replaces the old one. Console errors are
/// ignored.
///
/// It's also called with [`LoggerError::Rotate`] when [`logger_set_rotation`] can't rotate
/// the file. No lines are lost then.
///
/// # Examples
///
/// Switch to a backup file:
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

/// Sets the minimum level. Anything below it is skipped. Default is `Info`.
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

/// Returns the minimum level.
pub fn logger_get_level() -> Level {
    Level::ALL[LEVEL.load(Relaxed) as usize]
}

/// Sets the minimum level for the console only. Default is `Trace`, so the console shows
/// everything that goes to the file.
///
/// It can only hide lines. Anything below [`logger_set_level`] isn't logged anywhere.
///
/// ```no_run
/// # use rc_logger::*;
/// logger_init("app.log", true)?;
/// logger_set_console_level(Level::Warn);
///
/// log_info!("only in the file");
/// log_warn!("in the file and on the console");
/// # Ok::<(), LoggerError>(())
/// ```
pub fn logger_set_console_level(level: Level) {
    CONSOLE_LEVEL.store(level as u8, Relaxed);
}

/// Returns the minimum level for the console.
pub fn logger_get_console_level() -> Level {
    Level::ALL[CONSOLE_LEVEL.load(Relaxed) as usize]
}

/// Would a message with this level be logged?
///
/// The macros already check this. Use it to skip work you only do for logging:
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

/// `true` (default) writes every line before the log call returns, `false` buffers.
/// `Error` and `Fatal` are never buffered, and neither are lines that also go to the
/// console.
///
/// The buffer is written at 64 KiB, on [`logger_flush`], and when `main` returns or
/// panics. You lose it if the program is killed or aborts (so also with
/// `panic = "abort"`). On Windows `std::process::exit` loses it too, so call
/// [`logger_flush`] first.
pub fn logger_auto_flush(enabled: bool) {
    AUTO_FLUSH.store(enabled, Relaxed);
    if enabled {
        write_up_to(u64::MAX);
    }
}

/// Writes everything in the buffer to the file.
///
/// # Errors
///
/// [`LoggerError::Write`] if this write failed, or any other one since the last call.
/// [`LoggerError::Rotate`] if the file couldn't be rotated. You get each failure only
/// once.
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
        None => output.rotation.take_error(),
    }
}

extern "C" fn flush_at_exit() {
    // Don't block here. A thread could have been killed while holding a lock, and then
    // we'd hang on exit.
    for _ in 0..100 {
        let output = OUTPUT.try_lock().ok();
        if let Some(mut output) = output.filter(|_| PENDING.try_lock().is_ok()) {
            // No stderr here, its lock could hang too. Console lines aren't buffered.
            let failure = output.write_pending(None);
            drop(output);
            report(failure);
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Makes sure line number `line` is written. Another thread may have done it already
/// along with its own.
fn write_up_to(line: u64) {
    let stderr = CONSOLE.load(Relaxed).then(|| io::stderr().lock());
    let Some(mut output) = lock_unless(&OUTPUT, || WRITTEN.load(Acquire) >= line) else {
        return;
    };
    let failure = output.write_pending(stderr);
    drop(output);
    report(failure);
}

/// Handler to call, and the error to pass to it.
type Failure = Option<(fn(&LoggerError), LoggerError)>;

/// Don't call this with a lock held, the handler might log.
fn report(failure: Failure) {
    thread_local!(static REPORTING: Cell<bool> = const { Cell::new(false) });
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            REPORTING.set(false);
        }
    }

    if let Some((handler, error)) = failure {
        // The handler might log and fail again, don't recurse.
        if !REPORTING.replace(true) {
            let _reset = Reset; // runs on panic too
            handler(&error);
        }
    }
}

impl Output {
    #[must_use]
    fn write_pending(&mut self, stderr: Option<io::StderrLock>) -> Failure {
        let mut pending = lock(&PENDING);
        std::mem::swap(&mut pending.lines, &mut self.batch);
        if stderr.is_some() {
            std::mem::swap(&mut pending.console, &mut self.console_batch);
        }
        let added = pending.added;
        drop(pending);

        let mut failure = None;
        if let Some(file) = self.file.as_mut().filter(|_| !self.batch.is_empty()) {
            match self.rotation.before_write(self.batch.len() as u64) {
                Ok(None) => {}
                Ok(Some(new_file)) => {
                    *file = new_file;
                    self.torn = false;
                }
                // Keep using the old file, a big file is better than lost lines.
                Err(error) => failure = self.on_error.zip(error),
            }
            let result = write_lines(file, &self.batch, &mut self.torn);
            self.rotation
                .after_write(file, self.batch.len() as u64, result.is_ok());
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
            let _ = stderr.write_all(&self.console_batch);
        }
        WRITTEN.store(added, Release);
        self.batch.clear();
        self.batch.shrink_to(2 * BUFFER); // in case there was a huge message
        self.console_batch.clear();
        self.console_batch.shrink_to(2 * BUFFER);
        failure
    }
}

/// Does the file end with half a line, e.g. after a crash or a full disk? If we can't
/// read it, assume it doesn't.
fn ends_mid_line(file: &File, path: &Path) -> bool {
    // Regular files only, reading a pipe or device could block.
    if !file
        .metadata()
        .is_ok_and(|data| data.is_file() && data.len() > 0)
    {
        return false;
    }
    let last_byte = || -> io::Result<u8> {
        let mut file = File::open(path)?; // the other handle can't read
        file.seek(SeekFrom::End(-1))?;
        let mut byte = [0];
        file.read_exact(&mut byte)?;
        Ok(byte[0])
    };
    last_byte().is_ok_and(|byte| byte != b'\n')
}

/// `write_all`, but finishes a half-written line first so the next one doesn't get
/// glued to it.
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

/// `io::Error` doesn't implement `Clone`.
fn copy_error(error: &io::Error) -> io::Error {
    match error.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code),
        None => io::Error::new(error.kind(), error.to_string()),
    }
}

impl Pending {
    /// Puts the current time into `line` at `stamp_at` and queues it. Returns true if it
    /// also goes to the console.
    fn add(&mut self, level: Level, line: &mut [u8], stamp_at: usize) -> bool {
        self.update_stamp();
        line[stamp_at..][..STAMP.len()].copy_from_slice(&self.stamp);
        self.lines.extend_from_slice(line);
        self.added += 1;

        let console = CONSOLE.load(Relaxed) && level as u8 >= CONSOLE_LEVEL.load(Relaxed);
        if console {
            match color(level) {
                Some(color) if COLORS.load(Relaxed) => {
                    self.console.extend_from_slice(color);
                    self.console.extend_from_slice(&line[..line.len() - 1]);
                    self.console.extend_from_slice(b"\x1b[0m\n");
                }
                _ => self.console.extend_from_slice(line),
            }
        }
        console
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

/// Terminal code for yellow, red or bold red.
fn color(level: Level) -> Option<&'static [u8]> {
    match level {
        Level::Warn => Some(b"\x1b[33m"),
        Level::Error => Some(b"\x1b[31m"),
        Level::Fatal => Some(b"\x1b[1;31m"),
        _ => None,
    }
}

/// Writes `number` into `digits`, zero padded.
fn put_number(digits: &mut [u8], mut number: u32) {
    for digit in digits.iter_mut().rev() {
        *digit = b'0' + (number % 10) as u8;
        number /= 10;
    }
}

/// `location` is `"] (file:line): "`. [`log!`] builds it at compile time.
#[doc(hidden)]
#[inline(never)]
pub fn __log(level: Level, location: &'static str, message: fmt::Arguments) {
    write_line(level, message, |line| {
        line.extend_from_slice(location.as_bytes())
    });
}

/// `add_location` appends the `"] (file:line): "` part.
#[inline]
fn write_line(level: Level, message: fmt::Arguments, add_location: impl FnOnce(&mut Vec<u8>)) {
    if !STARTED.load(Acquire) {
        return;
    }
    // Format before locking. It keeps the lock short, and a Display impl can be slow,
    // panic or even log. The time is set later under the lock, so lines stay in order.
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
    let console = pending.add(level, &mut line, stamp_at);
    let number = pending.added;
    let full = pending.lines.len() >= BUFFER;
    drop(pending);

    line.shrink_to(BUFFER); // don't keep a huge buffer around
    let _ = LINE.try_with(|cell| cell.set(line));

    if full || console || level >= Level::Error || AUTO_FLUSH.load(Relaxed) {
        write_up_to(number);
    }
}

/// Logs with the given level. The arguments aren't evaluated if the level is off.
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

/// Logs with [`Level::Trace`].
#[macro_export]
macro_rules! log_trace {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Trace, $($arg)+) };
}

/// Logs with [`Level::Debug`].
#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Debug, $($arg)+) };
}

/// Logs with [`Level::Info`].
#[macro_export]
macro_rules! log_info {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Info, $($arg)+) };
}

/// Logs with [`Level::Warn`].
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Warn, $($arg)+) };
}

/// Logs with [`Level::Error`].
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Error, $($arg)+) };
}

/// Logs with [`Level::Fatal`]. Doesn't exit the program.
#[macro_export]
macro_rules! log_fatal {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Fatal, $($arg)+) };
}

/// So `cargo test` also checks the code in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

#[cfg(test)]
mod tests;
