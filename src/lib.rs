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

mod sys;

use std::cell::Cell;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::hint::spin_loop;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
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
    /// The first write error since the last `logger_flush`.
    error: Option<io::Error>,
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
pub fn logger_init(file: impl AsRef<Path>, console: bool) -> io::Result<()> {
    let file = OpenOptions::new().create(true).append(true).open(file)?;
    let stderr = CONSOLE.load(Relaxed).then(|| io::stderr().lock());
    let mut output = lock(&OUTPUT);
    output.write_pending(stderr); // these still belong to the previous file
    output.file = Some(file);
    CONSOLE.store(console, Relaxed);
    if !STARTED.swap(true, Release) {
        sys::at_exit(flush_at_exit);
    }
    Ok(())
}

/// Sets the lowest level that is logged. The default is `Info`.
pub fn logger_set_level(level: Level) {
    LEVEL.store(level as u8, Relaxed);
}

pub fn logger_get_level() -> Level {
    Level::ALL[LEVEL.load(Relaxed) as usize]
}

/// The same setting as [`logger_set_level`], under a more explicit name.
pub fn logger_set_minimum_level(level: Level) {
    logger_set_level(level);
}

/// The same setting as [`logger_get_level`], under a more explicit name.
pub fn logger_get_minimum_level() -> Level {
    logger_get_level()
}

/// Whether messages of `level` pass the current level.
#[inline]
pub fn logger_is_enabled(level: Level) -> bool {
    level as u8 >= LEVEL.load(Relaxed)
}

/// Chooses whether every line is written before the log call returns (the
/// default) or buffered. `Error` and `Fatal` lines are always written
/// immediately, and so is everything while console output is on.
pub fn logger_auto_flush(enabled: bool) {
    AUTO_FLUSH.store(enabled, Relaxed);
    if enabled {
        write_up_to(u64::MAX);
    }
}

/// Writes buffered lines to the file. Also reports the first error of any write
/// since the last call; the lines of a failed write are lost.
pub fn logger_flush() -> io::Result<()> {
    write_up_to(u64::MAX);
    lock(&OUTPUT).error.take().map_or(Ok(()), Err)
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
    if let Some(mut output) = lock_unless(&OUTPUT, || WRITTEN.load(Acquire) >= line) {
        output.write_pending(stderr);
    }
}

impl Output {
    fn write_pending(&mut self, stderr: Option<io::StderrLock>) {
        let mut pending = lock(&PENDING);
        std::mem::swap(&mut pending.lines, &mut self.batch);
        let added = pending.added;
        drop(pending);

        if let Some(Err(error)) = self.file.as_mut().map(|file| file.write_all(&self.batch)) {
            self.error.get_or_insert(error);
        }
        if let Some(mut stderr) = stderr {
            let _ = stderr.write_all(&self.batch);
        }
        WRITTEN.store(added, Release);
        self.batch.clear();
        self.batch.shrink_to(2 * BUFFER); // do not keep the memory of a huge message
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
    line.extend_from_slice(location.as_bytes());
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

/// `log!(Level::Info, "x = {}", x)`. Arguments are only evaluated if the level is enabled.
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

#[macro_export]
macro_rules! log_trace {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Trace, $($arg)+) };
}

#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Debug, $($arg)+) };
}

#[macro_export]
macro_rules! log_info {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Info, $($arg)+) };
}

#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Warn, $($arg)+) };
}

#[macro_export]
macro_rules! log_error {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Error, $($arg)+) };
}

/// Only logs; it does not exit the program.
#[macro_export]
macro_rules! log_fatal {
    ($($arg:tt)+) => { $crate::log!($crate::Level::Fatal, $($arg)+) };
}

/// Compiles the README's examples as part of `cargo test`.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
