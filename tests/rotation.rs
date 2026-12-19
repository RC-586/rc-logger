use rc_logger::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;

static TURN: Mutex<()> = Mutex::new(());
static ROTATE_ERRORS: AtomicUsize = AtomicUsize::new(0);
static OTHER_ERRORS: AtomicUsize = AtomicUsize::new(0);

/// Own folder for each test, with rotation turned off again at the end.
struct Test {
    folder: PathBuf,
    log: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Test {
    fn new(name: &str) -> Self {
        let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = std::env::temp_dir().join(format!("rc-logger-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        logger_auto_flush(true);
        ROTATE_ERRORS.store(0, Relaxed);
        OTHER_ERRORS.store(0, Relaxed);
        logger_on_error(|error| {
            let counter = match error {
                LoggerError::Rotate { .. } => &ROTATE_ERRORS,
                _ => &OTHER_ERRORS,
            };
            counter.fetch_add(1, Relaxed);
        });
        let log = folder.join("app.log");
        Test { folder, log, _turn }
    }

    fn old(&self, n: usize) -> PathBuf {
        self.folder.join(format!("app.log.{n}"))
    }

    fn files(&self) -> Vec<String> {
        let name = |entry: std::io::Result<fs::DirEntry>| entry.unwrap().file_name();
        let names = fs::read_dir(&self.folder).unwrap().map(name);
        let mut names: Vec<_> = names.map(|n| n.into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        logger_set_rotation(0, 0);
        // Switch to another file first, or Windows can't delete the folder.
        let other = self.folder.with_extension("end");
        let _ = logger_init(&other, false);
        let _ = logger_flush();
        let _ = fs::remove_dir_all(&self.folder);
        let _ = fs::remove_file(other);
    }
}

fn messages(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap();
    let message = |line: &str| line.split_once("): ").unwrap().1.to_owned();
    text.lines().map(message).collect()
}

fn size(path: &Path) -> u64 {
    fs::metadata(path).unwrap().len()
}

#[test]
fn keeps_the_newest_files_and_the_limit() {
    let test = Test::new("basic");
    logger_set_rotation(1000, 3);
    logger_init(&test.log, false).unwrap();
    (0..200).for_each(|i| log_info!("{i:03}"));
    logger_flush().unwrap();

    assert_eq!(
        test.files(),
        ["app.log", "app.log.1", "app.log.2", "app.log.3"]
    );
    let mut all = Vec::new();
    for path in [test.old(3), test.old(2), test.old(1), test.log.clone()] {
        assert!(size(&path) <= 1000, "{path:?}");
        all.extend(messages(&path));
    }
    for n in 1..=3 {
        assert!(size(&test.old(n)) > 900, "almost full before it rotated");
    }
    // The end of the log, in order and without a gap.
    let expected: Vec<_> = (200 - all.len()..200).map(|i| format!("{i:03}")).collect();
    assert_eq!(all, expected);
}

#[test]
fn off_by_default_and_with_zero() {
    let test = Test::new("off");
    logger_init(&test.log, false).unwrap();
    (0..100).for_each(|i| log_info!("{i}"));
    logger_set_rotation(1000, 2);
    logger_set_rotation(0, 2);
    (0..100).for_each(|i| log_info!("{i}"));
    assert_eq!(test.files(), ["app.log"]);
    assert_eq!(messages(&test.log).len(), 200);
}

#[test]
fn existing_file_is_used_until_it_is_full() {
    let test = Test::new("existing");
    fs::write(&test.log, "x".repeat(899) + "\n").unwrap();
    logger_set_rotation(1000, 2);
    logger_init(&test.log, false).unwrap();
    log_info!("fits");
    assert_eq!(test.files(), ["app.log"]);
    log_info!("does not fit");
    assert_eq!(test.files(), ["app.log", "app.log.1"]);
    assert!(fs::read_to_string(test.old(1)).unwrap().ends_with("fits\n"));
    assert_eq!(messages(&test.log), ["does not fit"]);
}

#[test]
fn keep_zero_clears_the_file() {
    let test = Test::new("zero");
    logger_set_rotation(1000, 0);
    logger_init(&test.log, false).unwrap();
    (0..100).for_each(|i| log_info!("{i}"));
    assert_eq!(test.files(), ["app.log"]);
    assert!(size(&test.log) <= 1000);
    assert_eq!(messages(&test.log).last().unwrap(), "99");
}

#[test]
fn huge_and_multi_line_messages_are_not_split() {
    let test = Test::new("huge");
    logger_set_rotation(1000, 5);
    logger_init(&test.log, false).unwrap();
    log_info!("small");
    log_info!("{}", "x\n".repeat(3000));
    log_info!("small again");
    assert_eq!(messages(&test.old(2)), ["small"]);
    assert!(
        fs::read_to_string(test.old(1))
            .unwrap()
            .ends_with("x\nx\n\n")
    );
    assert_eq!(messages(&test.log), ["small again"]);
}

#[test]
fn threads_lose_nothing() {
    const LINES: usize = 3000;
    for auto_flush in [true, false] {
        let test = Test::new("threads");
        // Much more than one buffer, so it also rotates with buffering.
        logger_set_rotation(100_000, 1000);
        logger_init(&test.log, false).unwrap();
        logger_auto_flush(auto_flush);
        thread::scope(|s| {
            for t in 0..8 {
                s.spawn(move || (0..LINES).for_each(|i| log_info!("{t} {i}")));
            }
        });
        logger_flush().unwrap();

        let old = test.files().len() - 1;
        assert!(old > 5, "{old}");
        let mut next = [0; 8];
        let files = (1..=old).rev().map(|n| test.old(n));
        for path in files.chain([test.log.clone()]) {
            assert!(size(&path) <= 100_000);
            for message in messages(&path) {
                let (t, i) = message.split_once(' ').unwrap();
                let t: usize = t.parse().unwrap();
                assert_eq!(i.parse::<usize>().unwrap(), next[t]);
                next[t] += 1;
            }
        }
        assert_eq!(next, [LINES; 8]);
    }
}

#[test]
fn failed_rotation_loses_nothing_and_recovers() {
    let test = Test::new("failing");
    // A folder in the way, so renaming app.log to app.log.1 fails on every OS.
    fs::create_dir(test.old(1)).unwrap();
    fs::write(test.old(1).join("file"), "").unwrap();
    logger_set_rotation(1000, 1);
    logger_init(&test.log, false).unwrap();
    (0..100).for_each(|i| log_info!("{i}"));

    assert_eq!(messages(&test.log).len(), 100, "still in the same file");
    assert_eq!(
        ROTATE_ERRORS.load(Relaxed),
        1,
        "called once, not for every line"
    );
    let error = logger_flush().unwrap_err();
    assert!(matches!(&error, LoggerError::Rotate { path, .. } if *path == test.log));
    assert!(error.to_string().contains("app.log"), "{error}");
    logger_flush().unwrap();

    // It tries again by itself once that's possible.
    fs::remove_dir_all(test.old(1)).unwrap();
    (100..110).for_each(|i| log_info!("{i}"));
    logger_flush().unwrap();
    let mut all = messages(&test.old(1));
    all.extend(messages(&test.log));
    assert_eq!(all, (0..110).map(|i| i.to_string()).collect::<Vec<_>>());

    // The next problem is reported again.
    fs::remove_file(test.old(1)).unwrap();
    fs::create_dir(test.old(1)).unwrap();
    fs::write(test.old(1).join("file"), "").unwrap();
    (0..50).for_each(|i| log_info!("{i}"));
    assert_eq!(ROTATE_ERRORS.load(Relaxed), 2);
    assert_eq!(OTHER_ERRORS.load(Relaxed), 0);
}

/// Devices can't be rotated, and shouldn't be renamed.
#[test]
#[cfg(unix)]
fn devices_are_left_alone() {
    let _test = Test::new("device");
    logger_set_rotation(100, 2);
    logger_init("/dev/null", false).unwrap();
    (0..100).for_each(|i| log_info!("{i}"));
    logger_flush().unwrap();
    assert!(Path::new("/dev/null").exists());
    assert!(!Path::new("/dev/null.1").exists());
}

/// A relative path still means the same file after a change of the working directory.
#[test]
fn working_directory_may_change() {
    let test = Test::new("cwd");
    let before = std::env::current_dir().unwrap();
    let other = test.folder.join("other");
    fs::create_dir(&other).unwrap();
    std::env::set_current_dir(&test.folder).unwrap();
    logger_set_rotation(1000, 1);
    logger_init("app.log", false).unwrap();
    std::env::set_current_dir(&other).unwrap();
    (0..100).for_each(|i| log_info!("{i}"));
    std::env::set_current_dir(before).unwrap();
    logger_flush().unwrap();
    assert_eq!(test.files(), ["app.log", "app.log.1", "other"]);
    assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
}

/// For people who want to keep everything. Must not try all 4 billion numbers.
#[test]
fn keep_can_be_huge() {
    let test = Test::new("all");
    logger_set_rotation(1000, u32::MAX);
    logger_init(&test.log, false).unwrap();
    (0..200).for_each(|i| log_info!("{i}"));
    let old = test.files().len() - 1;
    assert!(old > 10);
    let count = |n| messages(&test.old(n)).len();
    let total: usize = (1..=old).map(count).sum();
    assert_eq!(total + messages(&test.log).len(), 200);
}

/// After switching to another file, the error is still about the old one.
#[test]
fn error_names_the_right_file() {
    let test = Test::new("name");
    fs::create_dir_all(test.old(1).join("in the way")).unwrap();
    logger_set_rotation(1000, 1);
    logger_init(&test.log, false).unwrap();
    (0..50).for_each(|i| log_info!("{i}"));
    logger_init(test.folder.join("other.log"), false).unwrap();
    let error = logger_flush().unwrap_err();
    assert!(matches!(&error, LoggerError::Rotate { path, .. } if *path == test.log));
}

/// Some programs on Windows don't let others rename a file they have open.
#[test]
#[cfg(windows)]
fn log_is_open_in_another_program() {
    use std::os::windows::fs::OpenOptionsExt;
    let test = Test::new("open");
    logger_set_rotation(1000, 3);
    logger_init(&test.log, false).unwrap();
    const READ_AND_WRITE_BUT_NOT_DELETE: u32 = 3;
    let mut options = fs::OpenOptions::new();
    options.read(true).share_mode(READ_AND_WRITE_BUT_NOT_DELETE);
    let program = options.open(&test.log).unwrap();
    (0..50).for_each(|i| log_info!("{i}"));
    assert_eq!(test.files(), ["app.log"]);
    assert_eq!(messages(&test.log).len(), 50);
    assert_eq!(ROTATE_ERRORS.load(Relaxed), 1);

    drop(program);
    (50..60).for_each(|i| log_info!("{i}"));
    assert_eq!(test.files(), ["app.log", "app.log.1"]);
    let total = messages(&test.old(1)).len() + messages(&test.log).len();
    assert_eq!(total, 60);
}
