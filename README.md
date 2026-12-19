# rc-logger

A simple, fast, thread-safe logger for Rust. It writes to a file and, if you
want, to the console.

```text
[INFO 2026-12-19 18:43:47.357233] (src/main.rs:9): server started
[WARN 2026-12-19 18:43:47.357246] (src/main.rs:10): disk at 91%
```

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

## API

| | |
|---|---|
| `logger_init(file, console)` | Start logging to `file`. Call it again to switch files. |
| `logger_set_level(level)`, `logger_get_level()` | Lowest level that is logged. Default: `Info`. |
| `logger_set_minimum_level(level)`, `logger_get_minimum_level()` | The same setting, under a more explicit name. |
| `logger_is_enabled(level)` | Whether a level is currently logged. |
| `logger_auto_flush(enabled)` | Write every line immediately (default), or buffer lines. |
| `logger_flush()` | Write buffered lines to the file. |
| `log!(level, ...)` | Log at a level chosen at run time. |
| `log_trace!`, `log_debug!`, `log_info!`, `log_warn!`, `log_error!`, `log_fatal!` | Log at a fixed level. |

The macros take the same arguments as `println!`, so variables can be printed with
`{x}`, or with `{x:?}` for types that implement `Debug`, such as `Vec`. Arguments are not evaluated
when the level is disabled.

## Good to know

- Lightweight: no dependencies on Windows, and only `libc` on Linux and macOS.
- The file is appended to. Console output goes to stderr.
- Timestamps are in local time.
- Messages logged before `logger_init` are dropped.
- `log_fatal!` only logs; it does not exit the program.
- A write that fails inside a log macro is ignored. `logger_init` and
  `logger_flush` return errors, including those of earlier failed writes.
- This is a standalone logger. It does not receive messages from libraries that
  use the [`log`](https://crates.io/crates/log) or
  [`tracing`](https://crates.io/crates/tracing) crates.

### Buffering

By default every line is in the file when the log call returns. Buffering is over
ten times faster:

```rust,ignore
logger_auto_flush(false);
```

Lines are then written when 64 KiB have collected, on `logger_flush()`, and when
`main` returns or panics. `Error` and `Fatal` lines are always written immediately,
and so is everything while console output is on.

Call `logger_flush()` before `std::process::exit`, which on Windows ends the
program without writing the buffer. Buffered lines are also lost if the program
is killed or aborts.

## Benchmarks

Median time per line in nanoseconds, lower is better. Every logger writes the
same fields (level, local time with microseconds, file, line, message) to a file.

| | Immediate, 1 thread | Immediate, 8 threads | Buffered, 1 thread | Buffered, 8 threads |
|---|--:|--:|--:|--:|
| **rc-logger 0.1.0** | **2508** | **1060** | **105** | **109** |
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

MIT
