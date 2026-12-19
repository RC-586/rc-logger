//! Run with `cargo bench`. Prints the median and best time per line.

use rc_logger::*;
use std::hint::black_box;
use std::thread;
use std::time::Instant;

const ROUNDS: usize = 7;

/// Times `lines` calls of `log`, split over `threads`, including the final flush.
fn bench(name: &str, threads: usize, lines: usize, log: impl Fn(usize) + Sync) {
    let mut times: Vec<f64> = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(|| (0..lines / threads).for_each(&log));
                }
            });
            logger_flush().unwrap();
            start.elapsed().as_nanos() as f64 / lines as f64
        })
        .collect();
    times.sort_by(f64::total_cmp);
    println!(
        "{name:<26} {:>9.1} ns/line   (best {:.1})",
        times[ROUNDS / 2],
        times[0]
    );
}

fn main() {
    let path = std::env::temp_dir().join(format!("rc-logger-bench-{}.log", std::process::id()));
    logger_init(&path, false).unwrap();

    logger_set_level(Level::Warn);
    bench("disabled level", 1, 50_000_000, |i| {
        log_info!("request {} done", black_box(i))
    });
    logger_set_level(Level::Info);

    logger_auto_flush(false);
    for threads in [1, 2, 4, 8] {
        let name = format!("buffered, {threads} thread(s)");
        bench(&name, threads, 400_000, |i| log_info!("request {i} done"));
    }
    let long = "x".repeat(1000);
    bench("buffered, 1000-byte line", 1, 50_000, |_| {
        log_info!("{long}")
    });

    logger_auto_flush(true);
    for threads in [1, 8] {
        let name = format!("auto-flush, {threads} thread(s)");
        bench(&name, threads, 40_000, |i| log_info!("request {i} done"));
    }

    let _ = std::fs::remove_file(path);
}
