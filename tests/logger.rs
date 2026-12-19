use rc_logger::*;
use std::cell::Cell;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::{fmt, fs, thread};

/// The logger is global, so only one test at a time.
static TURN: Mutex<()> = Mutex::new(());

/// Cleans up the files after a test.
struct Turn {
    path: PathBuf,
    _lock: MutexGuard<'static, ()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_file(self.path.with_extension("second"));
    }
}

fn start(name: &str) -> (Turn, PathBuf) {
    let _lock = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let path = std::env::temp_dir().join(format!("rc-logger-{}-{name}.log", std::process::id()));
    let _ = fs::remove_file(&path);
    logger_init(&path, false).unwrap();
    logger_set_level(Level::Trace);
    logger_auto_flush(true);
    let turn = Turn {
        path: path.clone(),
        _lock,
    };
    (turn, path)
}

fn read(path: &PathBuf) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn line_format() {
    let (_turn, path) = start("format");
    let before = chrono::Local::now().naive_local();
    let line = line!() + 1;
    log_info!("hello {}", 42);
    let after = chrono::Local::now().naive_local();

    let text = read(&path);
    let stamp = &text["[INFO ".len()..][.."YYYY-MM-DD HH:mm:ss.SSSSSS".len()];
    assert_eq!(
        text,
        format!("[INFO {stamp}] ({}:{line}): hello 42\n", file!())
    );

    let logged = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.6f").unwrap();
    let slack = chrono::TimeDelta::milliseconds(1);
    assert!(before - slack <= logged && logged <= after + slack);
}

#[test]
fn every_macro_logs_its_level() {
    let (_turn, path) = start("macros");
    log_trace!("m");
    log_debug!("m");
    log_info!("m");
    log_warn!("m");
    log_error!("m");
    log_fatal!("m");
    log!(Level::Warn, "m");
    let text = read(&path);
    let levels: Vec<_> = text
        .lines()
        .map(|l| l[1..].split(' ').next().unwrap())
        .collect();
    assert_eq!(
        levels,
        ["TRACE", "DEBUG", "INFO", "WARN", "ERROR", "FATAL", "WARN"]
    );
}

#[test]
fn level_filters_and_skips_arguments() {
    let (_turn, path) = start("level");
    logger_set_level(Level::Warn);
    assert_eq!(logger_get_level(), Level::Warn);
    assert!(!logger_is_enabled(Level::Info));
    assert!(logger_is_enabled(Level::Warn));
    assert!(logger_is_enabled(Level::Fatal));

    let evaluated = Cell::new(false);
    log_info!("{}", {
        evaluated.set(true);
        "hidden"
    });
    log_warn!("shown");
    assert!(!evaluated.get());
    let text = read(&path);
    assert!(text.ends_with("shown\n") && text.lines().count() == 1);
}

#[test]
fn buffering_and_flush() {
    let (_turn, path) = start("flush");
    logger_auto_flush(false);
    log_info!("one");
    assert_eq!(read(&path), "");
    logger_flush().unwrap();
    assert_eq!(read(&path).lines().count(), 1);

    log_info!("two");
    log_error!("three"); // errors skip the buffer
    assert_eq!(read(&path).lines().count(), 3);

    log_info!("four");
    logger_auto_flush(true); // this flushes too
    assert_eq!(read(&path).lines().count(), 4);
}

#[test]
fn init_again_switches_file_and_appends() {
    let (_turn, first) = start("first");
    logger_auto_flush(false);
    log_info!("a");
    let second = first.with_extension("second");
    fs::write(&second, "existing\n").unwrap();
    logger_init(&second, false).unwrap();
    log_info!("b");
    logger_flush().unwrap();
    assert!(read(&first).ends_with(": a\n"));
    let text = read(&second);
    assert!(text.starts_with("existing\n") && text.ends_with(": b\n"));
}

#[test]
fn failed_init_returns_error_and_keeps_logger() {
    let (_turn, path) = start("failed");
    let bad = path.join("not-a-dir").join("x.log");
    let error = logger_init(&bad, false).unwrap_err();
    assert!(matches!(&error, LoggerError::Open { path, .. } if *path == bad));
    assert!(error.to_string().contains(&*bad.to_string_lossy()));
    assert!(std::error::Error::source(&error).is_some());
    let text = error.to_string();
    assert_eq!(std::io::Error::from(error).to_string(), text);
    log_info!("still here");
    assert!(read(&path).ends_with("still here\n"));
}

#[test]
fn logging_inside_display_does_not_deadlock() {
    struct Chatty;
    impl fmt::Display for Chatty {
        fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
            log_debug!("inner");
            f.write_str("outer")
        }
    }
    let (_turn, path) = start("nested");
    log_info!("{Chatty}", Chatty = Chatty);
    let text = read(&path);
    let lines: Vec<_> = text.lines().collect();
    assert!(lines.len() == 2 && lines[0].ends_with("inner") && lines[1].ends_with("outer"));
}

#[test]
fn threads_do_not_lose_mix_or_reorder_lines() {
    check_threads("threads-buffered", false);
    check_threads("threads-immediate", true);
}

fn check_threads(name: &str, auto_flush: bool) {
    const THREADS: usize = 8;
    const LINES: usize = 5_000;
    let (_turn, path) = start(name);
    logger_auto_flush(auto_flush);
    thread::scope(|s| {
        for t in 0..THREADS {
            s.spawn(move || (0..LINES).for_each(|i| log_info!("{t} {i}")));
        }
    });
    logger_flush().unwrap();

    let text = read(&path);
    let mut next = [0; THREADS];
    let mut last_stamp = "";
    for line in text.lines() {
        let (head, message) = line.split_once("): ").unwrap();
        let (t, i) = message.split_once(' ').unwrap();
        let (t, i): (usize, usize) = (t.parse().unwrap(), i.parse().unwrap());
        assert_eq!(i, next[t]);
        next[t] += 1;
        let stamp = &head[6..32];
        assert!(stamp >= last_stamp);
        last_stamp = stamp;
    }
    assert_eq!(next, [LINES; THREADS]);
}

#[test]
fn every_level_filters_exactly_the_lower_ones() {
    use Level::*;
    let (_turn, path) = start("matrix");
    let levels = [Trace, Debug, Info, Warn, Error, Fatal];
    for min in levels {
        logger_set_level(min);
        assert_eq!(logger_get_level(), min);
        for level in levels {
            assert_eq!(logger_is_enabled(level), level >= min);
            log!(level, "min {}", min.as_str());
        }
    }
    let text = read(&path);
    for (i, min) in levels.iter().enumerate() {
        let wanted = format!("min {}", min.as_str());
        let count = text.lines().filter(|l| l.ends_with(&wanted)).count();
        assert_eq!(count, levels.len() - i);
    }
}

#[test]
fn messages_are_written_verbatim() {
    let (_turn, path) = start("verbatim");
    let long = "x".repeat(200_000); // bigger than the buffer
    let messages = ["", "{} 100%", "çğış 日本語 🦀", "two\nlines", &long];
    for message in messages {
        fs::write(&path, "").unwrap();
        log_info!("{message}");
        let text = read(&path);
        let (_, logged) = text.split_once("): ").unwrap();
        assert_eq!(logged, format!("{message}\n"));
    }
}

#[test]
fn macros_accept_all_format_styles_and_work_as_expressions() {
    let (_turn, path) = start("styles");
    let x = 7;
    log_info!("{x} {} {name:>3} {:?}", 1, "q", name = 2,);
    let level = "outer"; // the macro has a `level` too
    log!(Level::Info, "{level} {}", level);
    match x {
        7 => log_info!("arm"),
        _ => log_warn!("other"),
    }
    let text = read(&path);
    let messages: Vec<_> = text
        .lines()
        .map(|l| l.split_once("): ").unwrap().1)
        .collect();
    assert_eq!(messages, ["7 1   2 \"q\"", "outer outer", "arm"]);
}

#[test]
fn panic_while_formatting_leaves_logger_usable() {
    struct Bomb;
    impl fmt::Display for Bomb {
        fn fmt(&self, _: &mut fmt::Formatter) -> fmt::Result {
            panic!("expected by this test")
        }
    }
    let (_turn, path) = start("panic");
    assert!(std::panic::catch_unwind(|| log_info!("{}", Bomb)).is_err());
    log_info!("alive");
    let text = read(&path);
    assert!(text.ends_with("alive\n") && text.lines().count() == 1);
}

#[test]
fn reconfiguring_while_logging_loses_nothing() {
    const THREADS: usize = 4;
    const LINES: usize = 5_000;
    let (_turn, first) = start("switch");
    let second = first.with_extension("second");
    let _ = fs::remove_file(&second);
    thread::scope(|s| {
        for _ in 0..THREADS {
            s.spawn(|| (0..LINES).for_each(|i| log_info!("line {i}")));
        }
        for i in 0..50 {
            logger_auto_flush(i % 4 == 0);
            logger_set_level(if i % 2 == 0 {
                Level::Info
            } else {
                Level::Trace
            });
            logger_init(if i % 2 == 0 { &second } else { &first }, false).unwrap();
            logger_flush().unwrap();
        }
    });
    logger_flush().unwrap();
    let text = read(&first) + &read(&second);
    assert!(
        text.lines()
            .all(|l| l.starts_with("[INFO ") && l.contains("): line "))
    );
    assert_eq!(text.lines().count(), THREADS * LINES);
}

#[test]
fn logging_while_a_thread_shuts_down() {
    struct LogOnDrop;
    impl Drop for LogOnDrop {
        fn drop(&mut self) {
            log_info!("goodbye");
        }
    }
    thread_local!(static LAST: LogOnDrop = const { LogOnDrop });
    let (_turn, path) = start("shutdown");
    thread::spawn(|| {
        LAST.with(|_| ()); // used first, so it's dropped last
        log_info!("hello");
    })
    .join()
    .unwrap();
    assert!(read(&path).ends_with("goodbye\n"));
}

#[test]
fn immediate_lines_are_in_the_file_when_the_call_returns() {
    let (_turn, path) = start("immediate");
    thread::scope(|s| {
        for t in 0..8 {
            let path = &path;
            s.spawn(move || {
                for i in 0..40 {
                    log_info!("<{t} {i}>");
                    assert!(read(path).contains(&format!("<{t} {i}>\n")));
                }
            });
        }
    });
}

#[test]
#[cfg(target_os = "linux")]
fn flush_reports_write_errors_once() {
    let (_turn, path) = start("full");
    logger_init("/dev/full", false).unwrap();
    log_info!("lost");
    assert!(logger_flush().is_err());
    assert!(logger_flush().is_ok());
    logger_init(&path, false).unwrap();
    log_info!("works again");
    assert!(read(&path).ends_with("works again\n"));
}

/// Like after a crash or a full disk.
#[test]
fn file_that_ends_in_the_middle_of_a_line() {
    let (_turn, path) = start("unfinished");
    for (before, after) in [("[INFO 20", "[INFO 20\n"), ("done\n", "done\n"), ("", "")] {
        fs::write(&path, before).unwrap();
        logger_init(&path, false).unwrap();
        assert_eq!(read(&path), before, "init alone writes nothing");
        log_info!("first");
        log_info!("second");
        let text = read(&path);
        let new = text.strip_prefix(after).unwrap();
        assert!(
            new.starts_with("[INFO ") && new.lines().count() == 2,
            "{text}"
        );
    }
}

#[test]
fn missing_folders_are_created() {
    let (_turn, path) = start("folders");
    let root = path.with_extension("dir");
    let _ = fs::remove_dir_all(&root);
    let file = root.join("a").join("b").join("app.log");
    logger_init(&file, false).unwrap();
    log_info!("hello");
    assert!(read(&file).ends_with("hello\n"));
    logger_init(&path, false).unwrap(); // closes the file, or Windows can't delete it
    fs::remove_dir_all(&root).unwrap();

    // An empty path is still an error.
    assert!(matches!(
        logger_init("", false),
        Err(LoggerError::Open { .. })
    ));
}
