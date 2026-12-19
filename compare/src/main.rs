//! Compares rc-logger with other loggers. Run from the project folder:
//!
//!     cargo run --release --manifest-path compare/Cargo.toml
//!
//! Every logger writes the same fields to a file: level, local time with
//! microseconds, file, line and message. Loggers install themselves globally,
//! so each measurement runs in its own process, and the rounds are interleaved
//! so that background noise does not land on a single logger.

use std::fs::{self, File};
use std::io::{self, BufWriter, LineWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

const ROUNDS: usize = 7;
const BUFFER: usize = 64 * 1024;
const TIME: &str = "%Y-%m-%d %H:%M:%S%.6f";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Every line is handed to the operating system before the call returns.
    Immediate,
    /// Lines are collected in a buffer.
    Buffered,
}

struct Logger {
    name: &'static str,
    /// env_logger, fern and log4rs flush after every line and cannot buffer.
    can_buffer: bool,
    setup: fn(&Path, Mode) -> Ready,
}

/// An installed logger.
struct Ready {
    log: fn(usize),
    flush: Box<dyn Fn()>,
}

const LOGGERS: &[Logger] = &[
    Logger {
        name: "rc-logger",
        can_buffer: true,
        setup: rc_logger,
    },
    Logger {
        name: "spdlog-rs",
        can_buffer: true,
        setup: spdlog,
    },
    Logger {
        name: "flexi_logger",
        can_buffer: true,
        setup: flexi,
    },
    Logger {
        name: "simplelog",
        can_buffer: true,
        setup: simplelog,
    },
    Logger {
        name: "tracing-subscriber",
        can_buffer: true,
        setup: tracing,
    },
    Logger {
        name: "env_logger",
        can_buffer: false,
        setup: env_logger,
    },
    Logger {
        name: "fern",
        can_buffer: false,
        setup: fern,
    },
    Logger {
        name: "log4rs",
        can_buffer: false,
        setup: log4rs,
    },
];

/// For the loggers built on the `log` crate.
fn log_facade() -> Ready {
    Ready {
        log: |i| log::info!("request {i} done"),
        flush: Box::new(|| log::logger().flush()),
    }
}

fn rc_logger(path: &Path, mode: Mode) -> Ready {
    rc_logger::logger_init(path, false).unwrap();
    rc_logger::logger_auto_flush(mode == Mode::Immediate);
    Ready {
        log: |i| rc_logger::log_info!("request {i} done"),
        flush: Box::new(|| rc_logger::logger_flush().unwrap()),
    }
}

fn spdlog(path: &Path, mode: Mode) -> Ready {
    use spdlog::formatter::{PatternFormatter, pattern};
    let format = PatternFormatter::new(pattern!(
        "[{level} {year}-{month}-{day} {hour}:{minute}:{second}.{microsecond}] ({file}:{line}): {payload}{eol}"
    ));
    let sink = spdlog::sink::FileSink::builder()
        .path(path)
        .capacity(BUFFER)
        .formatter(format)
        .build_arc()
        .unwrap();
    let logger = spdlog::Logger::builder().sink(sink).build_arc().unwrap();
    if mode == Mode::Immediate {
        logger.set_flush_level_filter(spdlog::LevelFilter::All);
    }
    spdlog::set_default_logger(logger);
    Ready {
        log: |i| spdlog::info!("request {i} done"),
        flush: Box::new(|| spdlog::default_logger().flush()),
    }
}

fn flexi(path: &Path, mode: Mode) -> Ready {
    use flexi_logger::{FileSpec, LogSpecification, Logger, WriteMode};
    let handle = Logger::with(LogSpecification::info())
        .log_to_file(FileSpec::try_from(path).unwrap())
        .write_mode(match mode {
            Mode::Immediate => WriteMode::Direct,
            Mode::Buffered => WriteMode::BufferDontFlushWith(BUFFER),
        })
        .format(|w, now, r| {
            write!(
                w,
                "[{} {}] ({}:{}): {}",
                r.level(),
                now.format(TIME),
                r.file().unwrap_or(""),
                r.line().unwrap_or(0),
                r.args()
            )
        })
        .start()
        .unwrap();
    Ready {
        flush: Box::new(move || handle.flush()),
        ..log_facade()
    }
}

fn simplelog(path: &Path, mode: Mode) -> Ready {
    use simplelog::{ConfigBuilder, LevelFilter, WriteLogger};
    let mut config = ConfigBuilder::new();
    config
        .set_time_format_custom(time::macros::format_description!(
            "[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:6]"
        ))
        .set_thread_level(LevelFilter::Off)
        .set_target_level(LevelFilter::Off)
        .set_location_level(LevelFilter::Error);
    assert!(config.set_time_offset_to_local().is_ok());
    let file = File::create(path).unwrap();
    // It writes each line in pieces, so a LineWriter is its fastest immediate setup.
    match mode {
        Mode::Immediate => {
            WriteLogger::init(LevelFilter::Info, config.build(), LineWriter::new(file))
        }
        Mode::Buffered => WriteLogger::init(
            LevelFilter::Info,
            config.build(),
            BufWriter::with_capacity(BUFFER, file),
        ),
    }
    .unwrap();
    log_facade()
}

/// Lets tracing-subscriber and the final flush share one buffer.
struct Shared(Arc<Mutex<BufWriter<File>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

fn tracing(path: &Path, mode: Mode) -> Ready {
    let format = tracing_subscriber::fmt()
        .with_timer(tracing_subscriber::fmt::time::ChronoLocal::new(TIME.into()))
        .with_ansi(false)
        .with_target(false)
        .with_file(true)
        .with_line_number(true);
    let file = File::create(path).unwrap();
    let flush: Box<dyn Fn()> = match mode {
        // It writes whole lines, so a plain file is its fastest immediate setup.
        Mode::Immediate => {
            format.with_writer(Mutex::new(file)).init();
            Box::new(|| ())
        }
        Mode::Buffered => {
            let file = Arc::new(Mutex::new(BufWriter::with_capacity(BUFFER, file)));
            let shared = file.clone();
            format.with_writer(move || Shared(shared.clone())).init();
            Box::new(move || file.lock().unwrap().flush().unwrap())
        }
    };
    Ready {
        log: |i| tracing::info!("request {i} done"),
        flush,
    }
}

fn env_logger(path: &Path, _: Mode) -> Ready {
    let file = File::create(path).unwrap();
    env_logger::Builder::new()
        .filter_level(log::LevelFilter::Info)
        .target(env_logger::Target::Pipe(Box::new(file)))
        .format(|w, r| {
            writeln!(
                w,
                "[{} {}] ({}:{}): {}",
                r.level(),
                chrono::Local::now().format(TIME),
                r.file().unwrap_or(""),
                r.line().unwrap_or(0),
                r.args()
            )
        })
        .init();
    log_facade()
}

fn fern(path: &Path, _: Mode) -> Ready {
    fern::Dispatch::new()
        .level(log::LevelFilter::Info)
        .format(|out, message, r| {
            out.finish(format_args!(
                "[{} {}] ({}:{}): {message}",
                r.level(),
                chrono::Local::now().format(TIME),
                r.file().unwrap_or(""),
                r.line().unwrap_or(0),
            ))
        })
        .chain(fern::log_file(path).unwrap())
        .apply()
        .unwrap();
    log_facade()
}

fn log4rs(path: &Path, _: Mode) -> Ready {
    use log4rs::append::file::FileAppender;
    use log4rs::config::{Appender, Config, Root};
    use log4rs::encode::pattern::PatternEncoder;
    let pattern = format!("[{{l}} {{d({TIME})}}] \\({{f}}:{{L}}\\): {{m}}{{n}}");
    let file = FileAppender::builder()
        .encoder(Box::new(PatternEncoder::new(&pattern)))
        .build(path)
        .unwrap();
    let config = Config::builder()
        .appender(Appender::builder().build("file", Box::new(file)))
        .build(
            Root::builder()
                .appender("file")
                .build(log::LevelFilter::Info),
        )
        .unwrap();
    log4rs::init_config(config).unwrap();
    log_facade()
}

/// Measures one case in this process, prints ns/line and the first logged line.
fn child(index: usize, mode: Mode, threads: usize, lines: usize) {
    let path = log_path();
    let logger = (LOGGERS[index].setup)(&path, mode);
    let log = logger.log;
    log(0); // opens, allocates and loads the time zone

    let start = Instant::now();
    thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(move || (0..lines / threads).for_each(log));
        }
    });
    (logger.flush)();
    let elapsed = start.elapsed();

    // A logger only gets a result if every line arrived with every field.
    let text = fs::read_to_string(&path).unwrap();
    let _ = fs::remove_file(&path);
    assert_eq!(text.lines().count(), lines + 1, "wrong number of lines");
    let today = chrono::Local::now().format("%Y-%m-%d ").to_string();
    for line in text.lines() {
        let complete = [&today, "main.rs:", "request ", " done"];
        assert!(!line.contains("ERROR"), "{line}");
        assert!(line.contains("INFO") || line.contains("info"), "{line}");
        assert!(complete.iter().all(|part| line.contains(part)), "{line}");
    }
    println!("{}", elapsed.as_nanos() as f64 / lines as f64);
    println!("{}", text.lines().next().unwrap());
}

fn log_path() -> PathBuf {
    std::env::temp_dir().join(format!("rc-logger-compare-{}.log", std::process::id()))
}

fn run_child(index: usize, mode: Mode, threads: usize, lines: usize) -> (f64, String) {
    let mode = if mode == Mode::Buffered {
        "buffered"
    } else {
        "immediate"
    };
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            &index.to_string(),
            mode,
            &threads.to_string(),
            &lines.to_string(),
        ])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}: {error}", LOGGERS[index].name);
    let text = String::from_utf8(output.stdout).unwrap();
    let (time, sample) = text.trim_end().split_once('\n').unwrap();
    (time.trim().parse().unwrap(), sample.to_owned())
}

fn compare(title: &str, mode: Mode, threads: usize, lines: usize, samples: bool) {
    let loggers: Vec<usize> = (0..LOGGERS.len())
        .filter(|&i| mode == Mode::Immediate || LOGGERS[i].can_buffer)
        .collect();
    let mut times = vec![Vec::new(); loggers.len()];
    if samples {
        println!("First line of each logger:");
    }
    for round in 0..ROUNDS {
        for (slot, &index) in loggers.iter().enumerate() {
            let (time, sample) = run_child(index, mode, threads, lines);
            times[slot].push(time);
            if samples && round == 0 {
                println!("  {:<19} {sample}", LOGGERS[index].name);
            }
        }
    }

    let mut rows: Vec<(f64, f64, f64, &str)> = Vec::new();
    for (slot, &index) in loggers.iter().enumerate() {
        let t = &mut times[slot];
        t.sort_by(f64::total_cmp);
        rows.push((t[ROUNDS / 2], t[0], t[ROUNDS - 1], LOGGERS[index].name));
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("\n{title}: median ns/line (min - max)");
    for (median, min, max, name) in rows {
        println!("  {name:<19} {median:>7.0}   ({min:.0} - {max:.0})");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [index, mode, threads, lines] = &args[..] {
        let mode = if mode == "buffered" {
            Mode::Buffered
        } else {
            Mode::Immediate
        };
        let number = |s: &String| s.parse().unwrap();
        return child(number(index), mode, number(threads), number(lines));
    }
    compare("Immediate, 1 thread", Mode::Immediate, 1, 40_000, true);
    compare("Immediate, 8 threads", Mode::Immediate, 8, 40_000, false);
    compare("Buffered, 1 thread", Mode::Buffered, 1, 200_000, false);
    compare("Buffered, 8 threads", Mode::Buffered, 8, 200_000, false);
}
