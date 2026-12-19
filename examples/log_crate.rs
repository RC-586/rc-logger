//! Receives messages that libraries send through the `log` crate.
//! Run with `cargo run --example log_crate --features log`.

use rc_logger::*;

fn main() -> Result<(), LoggerError> {
    logger_on_error(|error| eprintln!("logging failed: {error}"));
    logger_init("log_crate.log", true)?;

    log_info!("from the rc-logger macros");
    log::warn!("from the log crate, as a library would do it");
    Ok(())
}
