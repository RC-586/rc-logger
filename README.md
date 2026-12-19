# rc-logger

[![crates.io](https://img.shields.io/crates/v/rc-logger)](https://crates.io/crates/rc-logger)
[![docs.rs](https://img.shields.io/docsrs/rc-logger)](https://docs.rs/rc-logger)
[![CI](https://github.com/RC-586/rc-logger/actions/workflows/ci.yml/badge.svg)](https://github.com/RC-586/rc-logger/actions/workflows/ci.yml)
[![Rust 1.85+](https://img.shields.io/crates/msrv/rc-logger)](https://github.com/RC-586/rc-logger/blob/main/Cargo.toml)
[![License: MIT](https://img.shields.io/crates/l/rc-logger)](https://github.com/RC-586/rc-logger/blob/main/LICENSE)

A small, fast, thread-safe logger for Rust, inspired by
[c-logger](https://github.com/yksz/c-logger). It writes to a file and, if you want, to
the console.

## Highlights

- **Zero dependencies on Windows**, only `libc` on Linux and macOS
- **About 105 ns per line** with buffering, see the [benchmarks](#benchmarks)
- **Survives a full disk:** tells you when writing fails and continues once it works again
- **Works with the `log` crate** (optional feature), so messages from your libraries end
  up in the same file

## Contents

- [Usage](#usage)
- [API](#api)
- [Log rotation](#log-rotation)
- [Messages from other crates](#messages-from-other-crates)
- [Errors](#errors)
- [Good to know](#good-to-know)
  - [Buffering](#buffering)
- [Benchmarks](#benchmarks)
- [License](#license)

## Usage

```sh
cargo add rc-logger
```

```rust,no_run
use rc_logger::*;

fn main() -> std::io::Result<()> {
    logger_init("app.log", true)?; // true: also print to the console
    logger_set_level(Level::Debug);

    let port = 8080;
    let users = vec!["Ada", "Linus"];
    log_info!("listening on port {port}, users: {users:?}");
    log!(Level::Warn, "disk at {}%", 91);
    Ok(())
}
```

This writes:

```text
[INFO 2026-12-19 18:43:47.357233] (src/main.rs:9): listening on port 8080, users: ["Ada", "Linus"]
[WARN 2026-12-19 18:43:47.357246] (src/main.rs:10): disk at 91%
```

## API

| | |
|---|---|
| `logger_init(file, console)` | Start logging to `file`. Call it again to switch files. |
| `logger_set_level(level)`, `logger_get_level()` | Minimum level: messages below it are not logged. Default: `Info`. |
| `logger_set_console_level(level)`, `logger_get_console_level()` | Minimum level for the console only. Default: `Trace`, the same as the file. |
| `logger_is_enabled(level)` | Whether a level is currently logged. |
| `logger_auto_flush(enabled)` | Write every line immediately (default), or buffer lines. |
| `logger_set_rotation(max_size, keep)` | Start a new file when it gets too big. Off by default. |
| `logger_flush()` | Write buffered lines to the file, and report failed writes. |
| `logger_on_error(handler)` | Call `handler` when writing to the file starts to fail. |
| `log!(level, ...)` | Log at a level chosen at run time. |
| `log_trace!`, `log_debug!`, `log_info!`, `log_warn!`, `log_error!`, `log_fatal!` | Log at a fixed level. |

The macros take the same arguments as `println!`, so variables can be printed with
`{x}`, or with `{x:?}` for types that implement `Debug`, such as `Vec`. Arguments are
not evaluated when the level is disabled.

## Log rotation

Without it, the log file grows forever. This starts a new file every 10 MB and keeps the
last 5 old ones:

```rust,no_run
rc_logger::logger_set_rotation(10 * 1024 * 1024, 5);
```

```text
app.log      the current file
app.log.1    the newest old one
...
app.log.5    the oldest, deleted next
```

Files don't get bigger than the limit, unless a single write is (up to about 64 KiB with
buffering, or one huge message). If a file can't be renamed, logging continues in the same
file and you get a `LoggerError::Rotate`. Don't use it when several programs write to the
same log file.

## Messages from other crates

Many libraries log through the [`log`](https://crates.io/crates/log) crate. With the
`log` feature, `logger_init` also sends their messages to your file, in the same
format and with the same minimum level (`log` has no `Fatal`, so that level hides them):

```sh
cargo add rc-logger --features log
```

## Errors

`logger_init` and `logger_flush` return a `LoggerError`:

| | |
|---|---|
| `Open { path, source }` | The file could not be opened. A logger that was already running continues. |
| `Write { lost_lines, source }` | Lines could not be written, for example because the disk is full. |
| `Rotate { path, source }` | The file could not be rotated. No lines are lost, it just keeps growing. |
| `LogCrateTaken` | Another logger is already installed for the `log` crate. |

It converts into `std::io::Error`, so `?` works in functions that return
`std::io::Result`. The log macros cannot return errors. To hear about a failed write
at once, instead of at the next `logger_flush()`, set a handler:

```rust,no_run
rc_logger::logger_on_error(|error| eprintln!("logging failed: {error}"));
```

Logging continues by itself as soon as writing is possible again. Lines that were lost
are not repeated. The handler may log or switch to another file with `logger_init`.

Coming from 0.2? See the [changelog](https://github.com/RC-586/rc-logger/blob/main/CHANGELOG.md).

## Good to know

- Lightweight: no dependencies on Windows, and only `libc` on Linux and macOS. The
  `log` feature adds the `log` crate.
- The file is appended to. Missing folders are created.
- Console output goes to stderr. In a terminal, warnings are yellow and errors are red.
  Set `NO_COLOR` to turn that off.
- Timestamps are in local time.
- Messages logged before `logger_init` are dropped.
- `log_fatal!` only logs; it does not exit the program.
- Logging never stops your program: errors are only reported, as described above.
- Messages of the [`tracing`](https://crates.io/crates/tracing) crate are not received.

### Buffering

By default every line is in the file when the log call returns. Buffering is over
ten times faster:

```rust,ignore
logger_auto_flush(false);
```

Lines are then written when 64 KiB have collected, on `logger_flush()`, and when
`main` returns or panics. `Error` and `Fatal` lines are always written immediately,
and so are lines that also go to the console.

Call `logger_flush()` before `std::process::exit`, which on Windows ends the
program without writing the buffer. Buffered lines are also lost if the program
is killed or aborts.

## Benchmarks

Median time per line in nanoseconds, lower is better. Every logger writes the
same fields (level, local time with microseconds, file, line, message) to a file.

| | Immediate, 1 thread | Immediate, 8 threads | Buffered, 1 thread | Buffered, 8 threads |
|---|--:|--:|--:|--:|
| **rc-logger 0.3.7** | **2508** | **1060** | **105** | **109** |
| spdlog-rs 0.6.0 | 2897 | 3893 | 321 | 445 |
| flexi_logger 0.32.1 | 2835 | 4723 | 331 | 205 |
| simplelog 0.12.2 | 3098 | 4779 | 363 | 601 |
| tracing-subscriber 0.3.24 | 3981 | 5754 | 1350 | 286 |
| env_logger 0.11.13 | 3847 | 5526 | - | - |
| fern 0.7.1 | 3800 | 5904 | - | - |
| log4rs 1.4.0 | 3855 | 6514 | - | - |

*Immediate* hands every line to the operating system before the call returns.
*Buffered* collects lines in a 64 KiB buffer; env_logger, fern and log4rs flush
after every line, so they have no buffered result. With 8 threads, the time is
the total elapsed time divided by all lines.

While one thread writes, the others add their lines to the next batch, so many
threads share few writes. Lines in the file are always in the order of their
timestamps, unless the local clock is set back, as it is when daylight saving
time ends. A thread that has to wait first retries for up to about 25 µs before it
sleeps, which costs some CPU time when many threads log at the same moment.

Environment:

- CPU: AMD Ryzen 5 5600
- Memory: 16 GB
- OS: Windows 11 26H2
- Rust: 1.100

Each number is the median of 7 runs, each in a new process. Results differ
between machines, so run it on yours from a checkout of the source:

```sh
cargo bench                                                # rc-logger only
cargo run --release --manifest-path compare/Cargo.toml     # against other loggers
```

## License

This project is licensed under the [MIT License](LICENSE).
