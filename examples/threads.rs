//! Logging from several threads needs no setup: lines never mix.

use rc_logger::*;
use std::thread;

fn main() -> std::io::Result<()> {
    logger_init("threads.log", true)?;

    thread::scope(|s| {
        for worker in 1..=3 {
            s.spawn(move || {
                for job in 1..=3 {
                    log_info!("worker {worker} finished job {job}");
                }
            });
        }
    });
    Ok(())
}
