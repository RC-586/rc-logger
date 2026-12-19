//! Buffered logging, the fastest way. The rest is written when `main` ends.

use rc_logger::*;
use std::time::Instant;

fn main() -> std::io::Result<()> {
    logger_init("buffered.log", false)?;
    logger_auto_flush(false);

    let start = Instant::now();
    for i in 0..100_000 {
        log_info!("event {i}");
    }
    println!("logged 100000 lines in {:?}", start.elapsed());

    // Optional here. You need it to see write errors or before std::process::exit.
    logger_flush()?;
    Ok(())
}
