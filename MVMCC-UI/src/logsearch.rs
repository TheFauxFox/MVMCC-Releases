//! Searching the chat logs (see [`crate::chatlog`]).

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use flate2::read::GzDecoder;

use crate::chatlog::{self, Name, TAG};

/// Matches shown at once, newest first.
pub const LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub date: String,
    pub time: String,
    /// `[Name@server] text`.
    pub text: String,
}

#[derive(Debug, Clone, Default)]
pub struct Found {
    /// The newest matches, newest first.
    pub hits: Vec<Hit>,
    /// All matches, shown or not.
    pub total: usize,
}

/// Chat lines containing `query` in any case, which includes the account and server
/// names. Files that can't be read are skipped.
pub fn search(dir: &Path, query: &str, limit: usize) -> Found {
    let wanted = query.trim().to_lowercase();
    let mut found = Found::default();
    if wanted.is_empty() {
        return found;
    }
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(Name { server, who, day }) = chatlog::parse_name(&name) else {
            continue;
        };
        let path = entry.path();
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let reader: Box<dyn Read> = if path.extension().is_some_and(|e| e == "gz") {
            Box::new(GzDecoder::new(file))
        } else {
            Box::new(file)
        };
        let mut matches = Vec::new();
        let mut reader = BufReader::new(reader);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = String::from_utf8_lossy(&line);
            let Some((time, said)) = chat_line(line.trim_end()) else {
                continue;
            };
            let text = format!("[{who}@{server}] {said}");
            if text.to_lowercase().contains(&wanted) {
                matches.push(Hit {
                    date: day.to_string(),
                    time: time.to_string(),
                    text,
                });
            }
        }
        found.total += matches.len();
        // No file can contribute more than `limit`, and its newest lines are last.
        found.hits.extend(matches.into_iter().rev().take(limit));
    }
    // Files overlap in time (one per tab), so order the lines, not the files.
    found
        .hits
        .sort_by(|a, b| (&b.date, &b.time).cmp(&(&a.date, &a.time)));
    found.hits.truncate(limit);
    found
}

/// `(time, text)` of a chat line.
fn chat_line(line: &str) -> Option<(&str, &str)> {
    let (time, rest) = line.strip_prefix('[')?.split_once("] ")?;
    Some((time, rest.strip_prefix(TAG)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    fn gz(path: &Path, text: &str) {
        let mut out = GzEncoder::new(File::create(path).unwrap(), Compression::default());
        out.write_all(text.as_bytes()).unwrap();
        out.finish().unwrap();
    }

    #[test]
    fn finds_chat_lines_newest_first_across_files() {
        let dir = std::env::temp_dir().join(format!("mvmcc-search-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let line = |time: &str, text: &str| format!("[{time}] [CHAT] {text}\n");
        gz(
            &dir.join("a.net_Me_2026-01-01_08-00-00.log.gz"),
            &line("08:00:00", "diamond old"),
        );
        // Two tabs open at once: their lines interleave.
        gz(
            &dir.join("a.net_Admin_2026-01-02_09-00-00.log.gz"),
            &(line("09:00:00", "Diamond one") + &line("11:00:00", "diamond three")),
        );
        let live = line("10:00:00", "diamond two")
            + &line("10:30:00", "no match")
            + &line("12:00:00", "last DIAMOND");
        fs::write(dir.join("b.net_Me_2026-01-02_10-00-00.log"), live).unwrap();
        // The client's own log isn't chat, whatever it says.
        fs::write(dir.join("latest.log"), line("13:00:00", "diamond client")).unwrap();

        let found = search(&dir, " Diamond ", 10);
        let texts: Vec<&str> = found.hits.iter().map(|h| h.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "[Me@b.net] last DIAMOND",
                "[Admin@a.net] diamond three",
                "[Me@b.net] diamond two",
                "[Admin@a.net] Diamond one",
                "[Me@a.net] diamond old",
            ]
        );
        assert_eq!(found.hits[1].date, "2026-01-02");
        assert_eq!(found.hits[1].time, "11:00:00");

        let capped = search(&dir, "diamond", 2);
        assert_eq!((capped.hits.len(), capped.total), (2, 5));
        assert_eq!(capped.hits[1].text, "[Admin@a.net] diamond three");
        // By account and by server too.
        assert_eq!(search(&dir, "admin@", 10).total, 2);
        assert_eq!(search(&dir, "a.net", 10).total, 3);
        assert_eq!(search(&dir, "  ", 10).total, 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
