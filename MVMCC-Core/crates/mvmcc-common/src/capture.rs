//! Frame capture: every packet a session sends and receives, after decryption and
//! decompression, written as JSON lines for debugging and fixtures.
//!
//! Off by default. `set_capture` turns it on for connections opened afterwards; each
//! session (transfers included) writes one `<unix ms>-<host>-<port>.jsonl` file.
//! The first line describes the capture; every other line is one frame:
//!
//! ```json
//! {"ms":812,"dir":"in","state":"play","id":58,"name":"minecraft:player_chat","len":510,"body":"0a1b..."}
//! ```
//!
//! `body` is hex. It is missing when `redacted` (the encrypted login secret and cookie
//! payloads, which servers may use as credentials) or `omitted` (larger than
//! `MAX_BODY` without `full`, e.g. chunks).

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::Instant;

use mvmcc_data::{protocol, Direction, State};
use serde_json::{json, Value};

/// Bodies above this are recorded by length only, unless `full`.
pub const MAX_BODY: usize = 16 * 1024;

/// Packets whose bodies never reach a capture file.
const REDACTED: &[&str] = &[
    "minecraft:key",
    "minecraft:store_cookie",
    "minecraft:cookie_response",
];

/// Where and how to capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Folder for capture files; created when needed.
    pub dir: PathBuf,
    /// Keep bodies of any size (chunks too).
    pub full: bool,
}

static CONFIG: RwLock<Option<CaptureConfig>> = RwLock::new(None);

/// Turns frame capture on (`Some`) or off for connections opened from now on.
pub fn set_capture(config: Option<CaptureConfig>) {
    if let Ok(mut slot) = CONFIG.write() {
        *slot = config;
    }
}

/// One frame read back from a capture file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFrame {
    pub ms: u64,
    /// `true` for packets from the server.
    pub inbound: bool,
    /// `handshake`, `status`, `login`, `configuration` or `play`.
    pub state: String,
    pub id: i32,
    /// Packet name from protocol-data, `unknown` when the id isn't listed.
    pub name: String,
    pub len: usize,
    /// `None` when redacted or omitted.
    pub body: Option<Vec<u8>>,
}

/// Reads a capture file: its header line and the frames, in order.
pub fn read_capture(path: impl AsRef<Path>) -> Result<(Value, Vec<CapturedFrame>), String> {
    let file = File::open(path.as_ref()).map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(file).lines();
    let header: Value = match lines.next() {
        Some(line) => serde_json::from_str(&line.map_err(|e| e.to_string())?)
            .map_err(|e| format!("header: {e}"))?,
        None => return Err("empty capture".into()),
    };
    let mut frames = Vec::new();
    for (n, line) in lines.enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        let row: Value = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", n + 2))?;
        let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
        frames.push(CapturedFrame {
            ms: row["ms"].as_u64().unwrap_or(0),
            inbound: row["dir"] == "in",
            state: text("state"),
            id: row["id"].as_i64().unwrap_or(-1) as i32,
            name: text("name"),
            len: row["len"].as_u64().unwrap_or(0) as usize,
            body: row["body"]
                .as_str()
                .map(|hex| from_hex(hex).ok_or(format!("line {}: bad hex", n + 2)))
                .transpose()?,
        });
    }
    Ok((header, frames))
}

/// An open capture file for one session.
pub struct Capture {
    out: BufWriter<File>,
    started: Instant,
    full: bool,
    protocol: i32,
}

impl Capture {
    /// Opens a file when capture is on. Failures are logged and capture stays off:
    /// it must never cost a session.
    pub fn open(host: &str, port: u16, protocol: i32) -> Option<Capture> {
        let config = CONFIG.read().ok()?.clone()?;
        let safe: String = host
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = config
            .dir
            .join(format!("{}-{safe}-{port}.jsonl", crate::unix_millis()));
        let opened = fs::create_dir_all(&config.dir).and_then(|()| File::create(&path));
        let file = match opened {
            Ok(file) => file,
            Err(err) => {
                log::warn!("frame capture off: {}: {err}", path.display());
                return None;
            }
        };
        log::info!("capturing frames to {}", path.display());
        let mut capture = Capture {
            out: BufWriter::new(file),
            started: Instant::now(),
            full: config.full,
            protocol,
        };
        let header = json!({
            "mvmcc_capture": 1,
            "protocol": protocol,
            "server": format!("{host}:{port}"),
            "full": config.full,
            "max_body": MAX_BODY,
        });
        capture.line(&header).then_some(capture)
    }

    /// Records one frame. `false` when writing failed (the caller drops the capture).
    pub fn frame(&mut self, inbound: bool, state: State, id: i32, body: &[u8]) -> bool {
        let direction = if inbound {
            Direction::Clientbound
        } else {
            Direction::Serverbound
        };
        let name = protocol(self.protocol)
            .and_then(|p| p.table(state, direction).name(id as u32))
            .unwrap_or("unknown");
        let mut row = json!({
            "ms": self.started.elapsed().as_millis() as u64,
            "dir": if inbound { "in" } else { "out" },
            "state": state_name(state),
            "id": id,
            "name": name,
            "len": body.len(),
        });
        if REDACTED.contains(&name) {
            row["redacted"] = json!(true);
        } else if body.len() > MAX_BODY && !self.full {
            row["omitted"] = json!(true);
        } else {
            row["body"] = json!(to_hex(body));
        }
        self.line(&row)
    }

    fn line(&mut self, row: &Value) -> bool {
        // Flushed per frame, so a crash or kill still leaves everything up to it.
        let ok = writeln!(self.out, "{row}").and_then(|()| self.out.flush());
        if let Err(err) = &ok {
            log::warn!("frame capture stopped: {err}");
        }
        ok.is_ok()
    }
}

fn state_name(state: State) -> &'static str {
    match state {
        State::Handshake => "handshake",
        State::Status => "status",
        State::Login => "login",
        State::Configuration => "configuration",
        State::Play => "play",
    }
}

fn to_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 15)] as char);
    }
    out
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trips() {
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(from_hex(&to_hex(&bytes)), Some(bytes));
        assert_eq!(from_hex("abc"), None);
        assert_eq!(from_hex("zz"), None);
    }
}
