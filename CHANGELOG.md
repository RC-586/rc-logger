# Changelog

## 0.3.7

### Added

- `logger_set_rotation(max_size, keep)`: starts a new file when the log gets too big and
  keeps a number of old ones. Off by default.
- `LoggerError::Rotate`, for when that fails. Logging continues in the same file, so no
  lines are lost.

## 0.3.6

### Added

- `logger_init` creates missing folders, so `logs/app.log` just works.
- Colors in the terminal: warnings are yellow, errors are red. Not in the file, not when
  stderr goes to a file or pipe, and not if `NO_COLOR` is set.
- `logger_set_console_level` and `logger_get_console_level`: show fewer messages on the
  console than in the file.

### Changed

- With buffering, lines that don't go to the console are now buffered even if the console
  is on.

## 0.3.5

### Fixed

- When a write stopped in the middle of a line, for example on a full disk, the first
  line after it was appended to the broken one. It now starts on its own line, also
  after a restart or a crash.

### Documentation

- What happens when writing fails and recovers, step by step, in `logger_on_error`.
- Examples for `LoggerError` and the functions.

### Tests

- Recovery from real write errors, full buffers, errors that come and go while threads
  log, panics while lines are buffered, and a long-running soak test.
- Windows, Linux and macOS, with Rust 1.85 and the current version, with and without
  the `log` feature, on every push.

## 0.3.0

### Added

- `log` feature: also receives the messages of the `log` crate.
- `LoggerError`, which names the file that could not be opened and counts lost lines.
- `logger_on_error(handler)`: hear about failed writes at once.

### Changed (breaking)

- `logger_init` and `logger_flush` return `Result<(), LoggerError>` instead of
  `std::io::Result<()>`.

### Migrating from 0.2

`?` keeps working in functions that return `std::io::Result` or
`Result<_, Box<dyn Error>>`. Two things need a change:

- Returning the result directly from such a function:

  ```rust
  logger_flush()             // before
  logger_flush()?; Ok(())    // now
  ```

- Methods of `io::Error`, such as `kind()`. Convert the error first:

  ```rust
  std::io::Error::from(error).kind()
  ```

## 0.2.0

### Removed (breaking)

- `logger_set_minimum_level` and `logger_get_minimum_level`. Use `logger_set_level`
  and `logger_get_level`, which do the same.

## 0.1.0

First release.
