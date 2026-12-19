//! Long run with changing files and settings. Not part of a normal `cargo test`:
//!
//!     cargo test --release --test soak -- --ignored --nocapture
//!
//! Runs for a minute, or for as many seconds as `RC_LOGGER_SOAK_SECONDS` says.

use rc_logger::*;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

const THREADS: usize = 8;

#[test]
#[ignore = "takes a minute or longer"]
fn soak() {
    let seconds = std::env::var("RC_LOGGER_SOAK_SECONDS");
    let seconds = seconds.map_or(60, |s| s.parse().unwrap());
    let path = |n: usize| {
        let name = format!("rc-logger-{}-soak-{n}.log", std::process::id());
        std::env::temp_dir().join(name)
    };
    let _ = std::fs::remove_file(path(0));
    logger_init(path(0), false).unwrap();

    let stop = AtomicBool::new(false);
    let mut next = [0u64; THREADS];
    let mut files = 0;
    // Every line must be there exactly once and in order, across all files.
    let check = |next: &mut [u64; THREADS], n: usize| {
        let text = std::fs::read_to_string(path(n)).unwrap();
        std::fs::remove_file(path(n)).unwrap();
        for line in text.lines() {
            assert!(line.starts_with("[INFO 2"), "{line}");
            let (t, i) = line.split_once("): ").unwrap().1.split_once(' ').unwrap();
            let t: usize = t.parse().unwrap();
            assert_eq!(i.parse::<u64>().unwrap(), next[t], "thread {t} in file {n}");
            next[t] += 1;
        }
    };

    thread::scope(|s| {
        let workers: Vec<_> = (0..THREADS)
            .map(|t| {
                let stop = &stop;
                s.spawn(move || {
                    let mut i = 0u64;
                    while !stop.load(Relaxed) {
                        for _ in 0..20 {
                            log_info!("{t} {i}");
                            i += 1;
                        }
                        thread::sleep(Duration::from_millis(1));
                    }
                    i
                })
            })
            .collect();
        // Also stops the workers if a check fails.
        struct Stop<'a>(&'a AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Relaxed);
            }
        }
        let guard = Stop(&stop);

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(seconds) {
            thread::sleep(Duration::from_millis(500));
            logger_auto_flush(files % 2 == 0);
            let _ = std::fs::remove_file(path(files + 1));
            logger_init(path(files + 1), false).unwrap();
            check(&mut next, files);
            files += 1;
        }
        drop(guard);
        let logged: Vec<u64> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        logger_flush().unwrap();
        check(&mut next, files);
        assert_eq!(next.to_vec(), logged);
    });
    let lines: u64 = next.iter().sum();
    println!(
        "{lines} lines in {} files over {seconds} s, none lost",
        files + 1
    );
}
