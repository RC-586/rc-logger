//! Records panics in the log file.

use rc_logger::*;
use std::{panic, thread};

fn main() -> std::io::Result<()> {
    logger_init("panic_hook.log", true)?;

    // `log_fatal!` is written immediately, even when auto-flush is off.
    // The (file:line) is this hook's; the panic's own location is in the message.
    panic::set_hook(Box::new(|info| log_fatal!("{info}")));

    let result = thread::spawn(|| panic!("something broke")).join();
    log_info!("worker panicked: {}", result.is_err());
    Ok(())
}
