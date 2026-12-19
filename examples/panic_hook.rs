//! Write panics to the log.

use rc_logger::*;
use std::{panic, thread};

fn main() -> std::io::Result<()> {
    logger_init("panic_hook.log", true)?;

    // Fatal is never buffered, so this always gets written.
    // (file:line) will point here, but the message says where it panicked.
    panic::set_hook(Box::new(|info| log_fatal!("{info}")));

    let result = thread::spawn(|| panic!("something broke")).join();
    log_info!("worker panicked: {}", result.is_err());
    Ok(())
}
