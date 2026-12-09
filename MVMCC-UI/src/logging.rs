//! The client's own Minecraft-style logs in `<data folder>/logs/`. Chat goes to files
//! of its own there (see [`crate::chatlog`]).
//!
//! - `latest.log`: this run, info and up. A second copy of the app running at the same
//!   time writes `latest-2.log`.
//! - `debug.log`: this run, everything down to debug. Only written by debug builds
//!   (plain `cargo run`); `--release` builds never create or write it, and debug lines
//!   are dropped.
//! - Each launch, and the first line of a new day, compresses the previous files to
//!   `YYYY-MM-DD-N.log.gz` and `debug-YYYY-MM-DD-N.log.gz`, dated by when they were
//!   last written. So every line in one file is from one day.
//!
//! Core logs through the `log` crate; this module is the one place that turns those
//! records into files. In debug builds every line is also echoed to stderr.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Local, NaiveDate};
use flate2::Compression;
use flate2::write::GzEncoder;
use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::chatlog;
use crate::store;

/// Debug logging exists only when not built with `--release`.
const DEBUG_BUILD: bool = cfg!(debug_assertions);

const LATEST: &str = "latest.log";
const DEBUG: &str = "debug.log";
/// How many copies of the app can have a log of their own.
const COPIES: u32 = 9;

pub fn dir() -> PathBuf {
    store::data_dir().join("logs")
}

/// Rotates the old logs, opens fresh ones and installs the logger. Call once, first.
pub fn init() {
    let dir = dir();
    let _ = fs::create_dir_all(&dir);
    // Also what builds before the chat logs left behind.
    archive(&dir, "latest.txt", "");
    archive(&dir, "debug.txt", "debug-");
    chatlog::init(dir.clone());

    let logger = Logger {
        files: Mutex::new(Files::start(dir.clone(), DEBUG_BUILD)),
    };
    let level = if DEBUG_BUILD {
        LevelFilter::Debug
    } else {
        LevelFilter::Info
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(level);
    }

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        previous(info);
    }));

    log::info!(
        "MVMCC {} starting on {} ({})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    if DEBUG_BUILD {
        log::debug!(
            "debug logging is on (debug build); writing {}",
            dir.display()
        );
    }
}

/// Opens a log for writing from empty. On Windows others may read it, but not write or
/// remove it, which is how a second copy of the app knows to leave it alone.
pub(crate) fn open(path: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path).ok()
}

/// Whether a running copy of the app is writing `path` (see [`open`]).
fn in_use(path: &Path) -> bool {
    path.exists() && OpenOptions::new().append(true).open(path).is_err()
}

/// Opens `live`, or `live-2`, `live-3`... while other copies of the app hold them.
fn open_free(dir: &Path, live: &str) -> Option<File> {
    (1..=COPIES).find_map(|n| open(&dir.join(numbered(live, n))))
}

fn numbered(live: &str, n: u32) -> String {
    match (n, live.strip_suffix(".log")) {
        (2.., Some(stem)) => format!("{stem}-{n}.log"),
        _ => live.to_string(),
    }
}

/// Compresses `path` to `path.gz` and removes it, unless it is still being written.
pub(crate) fn gzip_in_place(path: &Path) {
    if in_use(path) {
        return;
    }
    let mut packed = path.as_os_str().to_owned();
    packed.push(".gz");
    let packed = PathBuf::from(packed);
    if compress(path, &packed).is_ok() {
        let _ = fs::remove_file(path);
    } else {
        let _ = fs::remove_file(&packed);
    }
}

/// Compresses `dir/live` into `dir/{prefix}{date}-{n}.log.gz` and removes it. If
/// compressing fails the plain text is kept under that name instead, so a log is never lost.
fn archive(dir: &Path, live: &str, prefix: &str) {
    let path = dir.join(live);
    if in_use(&path) {
        return;
    }
    let Ok(meta) = fs::metadata(&path) else {
        return;
    };
    if meta.len() == 0 {
        let _ = fs::remove_file(&path);
        return;
    }
    let day = meta
        .modified()
        .map(|time| DateTime::<Local>::from(time).format("%Y-%m-%d").to_string())
        .unwrap_or_else(|_| Local::now().format("%Y-%m-%d").to_string());
    let n = (1..)
        .find(|n| {
            let stem = format!("{prefix}{day}-{n}.log");
            !dir.join(format!("{stem}.gz")).exists() && !dir.join(&stem).exists()
        })
        .unwrap_or(1);
    let stem = format!("{prefix}{day}-{n}.log");
    if compress(&path, &dir.join(format!("{stem}.gz"))).is_ok() {
        let _ = fs::remove_file(&path);
    } else {
        let _ = fs::remove_file(dir.join(format!("{stem}.gz")));
        let _ = fs::rename(&path, dir.join(&stem));
    }
}

fn compress(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut input = File::open(from)?;
    let mut encoder = GzEncoder::new(File::create(to)?, Compression::default());
    std::io::copy(&mut input, &mut encoder)?;
    encoder.finish()?.flush()
}

struct Files {
    dir: PathBuf,
    /// The day the open files were started.
    day: NaiveDate,
    latest: Option<File>,
    debug: Option<File>,
}

impl Files {
    /// Archives whatever is there and opens fresh files.
    fn start(dir: PathBuf, debug: bool) -> Self {
        for n in 1..=COPIES {
            archive(&dir, &numbered(LATEST, n), "");
            archive(&dir, &numbered(DEBUG, n), "debug-");
        }
        Self {
            day: Local::now().date_naive(),
            latest: open_free(&dir, LATEST),
            debug: if debug { open_free(&dir, DEBUG) } else { None },
            dir,
        }
    }

    /// A new day gets new files, so a session left running keeps its lines dated.
    fn roll(&mut self, today: NaiveDate) {
        if today != self.day {
            // Closed first: they are about to be compressed and removed.
            let debug = self.debug.take().is_some();
            self.latest = None;
            *self = Self::start(std::mem::take(&mut self.dir), debug);
            self.day = today;
        }
    }
}

struct Logger {
    files: Mutex<Files>,
}

/// Our own crates may log down to the build's level; dependencies only when they warn.
fn wanted(metadata: &Metadata) -> bool {
    let ours = metadata.target().starts_with("mvmcc");
    let limit = match (ours, DEBUG_BUILD) {
        (true, true) => Level::Debug,
        (true, false) => Level::Info,
        (false, _) => Level::Warn,
    };
    metadata.level() <= limit
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        wanted(metadata)
    }

    fn log(&self, record: &Record) {
        if !wanted(record.metadata()) {
            return;
        }
        let now = Local::now();
        let thread = std::thread::current();
        let line = format!(
            "[{}] [{}/{}] [{}]: {}",
            now.format("%H:%M:%S"),
            thread.name().unwrap_or("worker"),
            record.level(),
            record.target().rsplit("::").next().unwrap_or("mvmcc"),
            record.args(),
        );
        if DEBUG_BUILD {
            eprintln!("{line}");
        }
        let Ok(mut files) = self.files.lock() else {
            return;
        };
        files.roll(now.date_naive());
        if record.level() <= Level::Info
            && let Some(file) = &mut files.latest
        {
            let _ = writeln!(file, "{line}");
        }
        if let Some(file) = &mut files.debug {
            let _ = writeln!(file, "{line}");
        }
    }

    fn flush(&self) {
        if let Ok(mut files) = self.files.lock() {
            if let Some(file) = &mut files.latest {
                let _ = file.flush();
            }
            if let Some(file) = &mut files.debug {
                let _ = file.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mvmcc-log-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn old_log_is_compressed_and_numbered() {
        let dir = temp("archive");
        for round in 1..=2 {
            fs::write(dir.join(LATEST), format!("run {round}\n")).unwrap();
            archive(&dir, LATEST, "");
            assert!(!dir.join(LATEST).exists());
        }
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), 2);
        assert!(names[0].ends_with("-1.log.gz"), "{names:?}");
        assert!(names[1].ends_with("-2.log.gz"), "{names:?}");

        let mut text = String::new();
        flate2::read::GzDecoder::new(File::open(dir.join(&names[0])).unwrap())
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "run 1\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn debug_logs_get_their_own_archive_name() {
        let dir = temp("debug");
        fs::write(dir.join(DEBUG), "line\n").unwrap();
        archive(&dir, DEBUG, "debug-");
        let name = fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .file_name()
            .to_string_lossy()
            .into_owned();
        assert!(
            name.starts_with("debug-") && name.ends_with("-1.log.gz"),
            "{name}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_gets_info_and_debug_gets_everything_ours() {
        let dir = temp("filter");
        let logger = Logger {
            files: Mutex::new(Files::start(dir.clone(), true)),
        };
        let emit = |target: &str, level: Level, text: &str| {
            logger.log(
                &Record::builder()
                    .target(target)
                    .level(level)
                    .args(format_args!("{text}"))
                    .build(),
            );
        };
        emit("mvmcc_ui::link", Level::Info, "joined");
        emit(
            "mvmcc_session::session_conn",
            Level::Debug,
            "keepalive 7 answered",
        );
        emit("mvmcc_session::session_conn", Level::Trace, "packet 26");
        emit("hyper::client", Level::Debug, "dependency chatter");
        emit("hyper::client", Level::Warn, "dependency warning");

        let latest = fs::read_to_string(dir.join(LATEST)).unwrap();
        let debug = fs::read_to_string(dir.join(DEBUG)).unwrap();
        assert!(
            latest.contains("[main/INFO] [link]: joined")
                || latest.contains("/INFO] [link]: joined")
        );
        assert!(latest.contains("dependency warning"));
        assert!(
            !latest.contains("keepalive"),
            "debug lines must stay out of latest"
        );
        assert!(!debug.contains("packet 26"), "trace is never written");
        assert!(!debug.contains("dependency chatter"));
        if DEBUG_BUILD {
            assert!(debug.contains("[session_conn]: keepalive 7 answered"));
        } else {
            assert!(!debug.contains("keepalive"));
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn a_second_copy_keeps_its_hands_off_the_first_ones_log() {
        let dir = temp("copies");
        let mut first = Files::start(dir.clone(), false);
        writeln!(first.latest.as_mut().unwrap(), "first").unwrap();
        let mut second = Files::start(dir.clone(), false);
        writeln!(second.latest.as_mut().unwrap(), "second").unwrap();
        let read = |name: &str| fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(read(LATEST), "first\n");
        assert_eq!(read("latest-2.log"), "second\n");
        // No archive of the log still being written.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_day_starts_new_files() {
        let dir = temp("roll");
        let mut files = Files::start(dir.clone(), false);
        writeln!(files.latest.as_mut().unwrap(), "yesterday").unwrap();
        files.day = files.day.pred_opt().unwrap();
        files.roll(Local::now().date_naive());
        assert_eq!(fs::read_to_string(dir.join(LATEST)).unwrap(), "");
        assert!(files.debug.is_none());
        let archived = fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().ends_with("-1.log.gz")
            })
            .count();
        assert_eq!(archived, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_logs_are_dropped_not_archived() {
        let dir = temp("empty");
        fs::write(dir.join(LATEST), "").unwrap();
        archive(&dir, LATEST, "");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
