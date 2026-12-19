//! What std does not offer: local time, and running code when the process ends.

/// Runs `callback` when `main` returns or panics. `std::process::exit` also runs
/// it on Unix, but not on Windows.
pub fn at_exit(callback: extern "C" fn()) {
    #[cfg(unix)]
    use libc::atexit;
    #[cfg(windows)]
    unsafe extern "C" {
        fn atexit(callback: extern "C" fn()) -> i32;
    }
    // SAFETY: `callback` is a plain function, valid for the whole program. If
    // registering fails, the callback just does not run.
    unsafe { atexit(callback) };
}

/// Year, month, day, hour, minute and second of `secs` since the Unix epoch.
#[cfg(windows)]
pub fn local_time(secs: u64) -> [u32; 6] {
    /// Year, month, day of week, day, hour, minute, second, milliseconds.
    type SystemTime = [u16; 8];

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToSystemTime(file_time: *const [u32; 2], utc: *mut SystemTime) -> i32;
        fn SystemTimeToTzSpecificLocalTime(
            zone: *const std::ffi::c_void,
            utc: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }

    // A FILETIME counts 100 ns steps since 1601, as a low and a high half.
    let ticks = (secs + 11_644_473_600) * 10_000_000;
    let file_time = [ticks as u32, (ticks >> 32) as u32];
    let mut utc = SystemTime::default();
    let mut local = SystemTime::default();
    // SAFETY: the pointers are valid for the call and the layouts match
    // FILETIME and SYSTEMTIME. A null zone means the current time zone.
    let converted = unsafe {
        FileTimeToSystemTime(&file_time, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local)
    };
    let [year, month, _, day, hour, minute, second, _] = if converted != 0 { local } else { utc };
    [year, month, day, hour, minute, second].map(u32::from)
}

/// Year, month, day, hour, minute and second of `secs` since the Unix epoch.
#[cfg(unix)]
pub fn local_time(secs: u64) -> [u32; 6] {
    let time = secs as _; // `time_t`, whose name is deprecated on musl
    // SAFETY: all-zero is a valid `tm`, and both pointers are valid for the call.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut tm);
        tm
    };
    [
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
    ]
    .map(|field| field as u32)
}

#[cfg(test)]
mod tests {
    use super::local_time;
    use chrono::{Datelike, Local, TimeZone, Timelike};

    #[test]
    fn matches_chrono_for_a_year() {
        let now = Local::now().timestamp();
        for hours in (0..365 * 24).step_by(7) {
            let secs = now - hours * 3600;
            let t = Local.timestamp_opt(secs, 0).unwrap();
            let expected = [
                t.year() as u32,
                t.month(),
                t.day(),
                t.hour(),
                t.minute(),
                t.second(),
            ];
            assert_eq!(local_time(secs as u64), expected);
        }
    }
}
