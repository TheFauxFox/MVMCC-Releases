//! Chat logs: one plaintext file per server and account in the log folder,
//! `<server>_<name>_<YYYY-MM-DD>_<HH-MM-SS>.log`, dated by its first line, with lines
//! like `[12:34:56] [CHAT] <Steve> hello`.
//!
//! A file takes everything its tab shows from that account on that server until the app
//! closes or the day ends, reconnects included. Finished files are gzipped to
//! `.log.gz` at the next launch (or at midnight). Nothing is deleted.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::{DateTime, Local, NaiveDate, NaiveTime};

use crate::logging;

/// How a line starts, after its time.
pub const TAG: &str = "[CHAT] ";
const STAMP: &str = "%Y-%m-%d_%H-%M-%S";

/// Set by [`init`]; unset in tests, so they never write to a real log folder.
static CHATS: OnceLock<Mutex<Chats>> = OnceLock::new();

#[cfg(test)]
thread_local! {
    /// Lines written by this test.
    pub static LOGGED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Servers (as `server_part` names them) whose chat is not logged.
static OFF: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Replaces the list of servers that are not logged.
pub fn set_off<'a>(servers: impl Iterator<Item = &'a str>) {
    if let Ok(mut off) = OFF.lock() {
        *off = servers.map(server_part).collect();
    }
}

/// Deletes chat logs whose day is more than `days` ago; 0 keeps everything.
pub fn prune(dir: &Path, days: u16) {
    if days == 0 {
        return;
    }
    let Some(oldest) = Local::now()
        .date_naive()
        .checked_sub_signed(chrono::Duration::days(i64::from(days)))
    else {
        return;
    };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if parse_name(&name).is_some_and(|parsed| parsed.day < oldest) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Compresses the chat logs of earlier runs and starts logging into `dir`.
pub fn init(dir: PathBuf) {
    archive_finished(&dir);
    let _ = CHATS.set(Mutex::new(Chats::new(dir)));
}

/// Writes a line of a tab's log (chat, joins, kicks). `who` is the account in that tab.
/// Text from servers can't forge lines: each of its lines gets a prefix of its own, and
/// control characters are dropped.
pub fn write(who: &str, server: &str, text: &str) {
    if OFF
        .lock()
        .is_ok_and(|off| off.contains(&server_part(server)))
    {
        return;
    }
    for line in text.split('\n') {
        let line: String = line.chars().filter(|c| !c.is_control()).collect();
        if line.trim().is_empty() {
            continue;
        }
        #[cfg(test)]
        LOGGED.with_borrow_mut(|lines| lines.push(format!("[{who}@{server}] {line}")));
        if let Some(chats) = CHATS.get()
            && let Ok(mut chats) = chats.lock()
        {
            chats.write(who, server, &line, Local::now());
        }
    }
}

/// The open chat logs, by `<server>_<name>`.
struct Chats {
    dir: PathBuf,
    open: HashMap<String, (NaiveDate, PathBuf, File)>,
}

impl Chats {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            open: HashMap::new(),
        }
    }

    fn write(&mut self, who: &str, server: &str, line: &str, now: DateTime<Local>) {
        let key = key(who, server);
        let today = now.date_naive();
        // A new day: the old file is finished, so every line in a file has one date.
        if self.open.get(&key).is_some_and(|(day, ..)| *day != today)
            && let Some((_, path, file)) = self.open.remove(&key)
        {
            drop(file);
            logging::gzip_in_place(&path);
        }
        if !self.open.contains_key(&key) {
            let Some((path, file)) = create(&self.dir, &key, now) else {
                return;
            };
            self.open.insert(key.clone(), (today, path, file));
        }
        if let Some((.., file)) = self.open.get_mut(&key) {
            let _ = writeln!(file, "[{}] {TAG}{line}", now.format("%H:%M:%S"));
        }
    }
}

/// `<server>_<name>`, safe as a file name. The default port is left out, another one
/// follows a `-` (`:` can't be in a Windows file name). The server part never has a
/// `_`, which is how the two are told apart.
fn key(who: &str, server: &str) -> String {
    format!("{}_{}", server_part(server), safe(who, '_'))
}

fn safe(text: &str, also: char) -> String {
    text.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '.' || c == '-' || c == also {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn server_part(server: &str) -> String {
    let server = server.trim().to_lowercase();
    let server = server.strip_suffix(":25565").unwrap_or(&server);
    safe(server, '-')
}

/// A new file for `key`, with a number added if that second's name is taken.
fn create(dir: &Path, key: &str, now: DateTime<Local>) -> Option<(PathBuf, File)> {
    let stamp = now.format(STAMP);
    (1..100).find_map(|n| {
        let number = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        let path = dir.join(format!("{key}_{stamp}{number}.log"));
        let packed = dir.join(format!("{key}_{stamp}{number}.log.gz"));
        if path.exists() || packed.exists() {
            return None;
        }
        logging::open(&path).map(|file| (path, file))
    })
}

/// What a chat log's file name says about it.
#[derive(Debug, PartialEq, Eq)]
pub struct Name {
    pub server: String,
    pub who: String,
    pub day: NaiveDate,
}

/// Reads a `.log` or `.log.gz` chat log name; `None` for the client's own logs.
pub fn parse_name(file: &str) -> Option<Name> {
    let stem = file
        .strip_suffix(".gz")
        .unwrap_or(file)
        .strip_suffix(".log")?;
    let (server, rest) = stem.split_once('_')?;
    let mut parts = rest.rsplitn(3, '_');
    let (time, day, who) = (parts.next()?, parts.next()?, parts.next()?);
    // `HH-MM-SS`, maybe with `-N` after it.
    NaiveTime::parse_from_str(time.get(..8)?, "%H-%M-%S").ok()?;
    Some(Name {
        server: server.to_string(),
        who: who.to_string(),
        day: day.parse().ok()?,
    })
}

/// Gzips the chat logs no running copy of the app is still writing.
fn archive_finished(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".log") && parse_name(&name).is_some() {
            logging::gzip_in_place(&entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mvmcc-chatlog-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn at(day: u32, hour: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 3, day, hour, 4, 5).unwrap()
    }

    #[test]
    fn old_chat_logs_are_pruned_and_other_files_are_not() {
        let dir = temp("prune");
        let today = Local::now().date_naive();
        let old = today - chrono::Duration::days(100);
        let recent = today - chrono::Duration::days(5);
        for name in [
            format!("a.net_Steve_{old}_10-00-00.log.gz"),
            format!("a.net_Steve_{recent}_10-00-00.log.gz"),
            "latest.log".to_string(),
        ] {
            fs::write(dir.join(name), "x").unwrap();
        }
        prune(&dir, 0);
        assert_eq!(names(&dir).len(), 3);
        prune(&dir, 30);
        assert_eq!(
            names(&dir),
            [
                format!("a.net_Steve_{recent}_10-00-00.log.gz"),
                "latest.log".to_string()
            ]
        );
    }

    #[test]
    fn a_silenced_server_is_not_logged() {
        set_off(["Quiet.Example.net:25565"].into_iter());
        write("Steve", "quiet.example.net", "secret");
        write("Steve", "loud.example.net", "fine");
        set_off(std::iter::empty());
        LOGGED.with_borrow(|lines| {
            assert_eq!(lines.as_slice(), ["[Steve@loud.example.net] fine"]);
        });
    }

    #[test]
    fn each_server_and_account_has_its_own_file() {
        let dir = temp("split");
        let mut chats = Chats::new(dir.clone());
        chats.write("Admin_1", "Play.Example.net:25565", "for admins", at(1, 10));
        chats.write("Steve", "play.example.net", "for steve", at(1, 11));
        chats.write("Steve", "127.0.0.1:25566", "local", at(1, 12));
        // Later lines, reconnects included, go into the same file.
        chats.write("Steve", "play.example.net", "again", at(1, 13));
        assert_eq!(
            names(&dir),
            [
                "127.0.0.1-25566_Steve_2026-03-01_12-04-05.log",
                "play.example.net_Admin_1_2026-03-01_10-04-05.log",
                "play.example.net_Steve_2026-03-01_11-04-05.log",
            ]
        );
        assert_eq!(
            fs::read_to_string(dir.join(&names(&dir)[2])).unwrap(),
            "[11:04:05] [CHAT] for steve\n[13:04:05] [CHAT] again\n"
        );
        assert_eq!(
            parse_name("play.example.net_Admin_1_2026-03-01_10-04-05-2.log.gz"),
            Some(Name {
                server: "play.example.net".into(),
                who: "Admin_1".into(),
                day: NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
            })
        );
        for client in [
            "latest.log",
            "debug-2026-03-01-1.log.gz",
            "2026-03-01-1.log.gz",
        ] {
            assert_eq!(parse_name(client), None, "{client}");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finished_files_are_compressed_and_live_ones_left_alone() {
        let dir = temp("archive");
        let mut chats = Chats::new(dir.clone());
        chats.write("Steve", "a.net", "one", at(1, 23));
        // The next day: yesterday's file is compressed, a new one started.
        chats.write("Steve", "a.net", "two", at(2, 0));
        let today = "a.net_Steve_2026-03-02_00-04-05.log";
        assert_eq!(
            names(&dir),
            ["a.net_Steve_2026-03-01_23-04-05.log.gz", today]
        );
        // Another copy of the app starting now must not take the file being written.
        if cfg!(windows) {
            let before = names(&dir);
            archive_finished(&dir);
            // Not taken, and no half-way copy of it made either.
            assert_eq!(names(&dir), before);
        }
        drop(chats);
        archive_finished(&dir);
        assert_eq!(
            names(&dir),
            [
                "a.net_Steve_2026-03-01_23-04-05.log.gz",
                "a.net_Steve_2026-03-02_00-04-05.log.gz",
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
