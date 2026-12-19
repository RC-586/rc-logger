# Changelog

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
