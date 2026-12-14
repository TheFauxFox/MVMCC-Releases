//! What every protocol crate shares: the events and commands frontends use, errors, the
//! socket (framing, compression, encryption, capture) and sign-in.
//!
//! Nothing here may depend on one protocol's packet layouts. Those belong in that
//! protocol's own crate, so that work on one version can't change another. A change
//! here reaches every version: the recorded sessions in `mvmcc-session/tests` and the
//! server tests are what catch it.

pub mod capture;
mod fault;
pub mod scoreboard;
pub mod services;
mod settings;
mod transport;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use md5::{Digest, Md5};
use mvmcc_auth::SavedSession;
pub use mvmcc_chat::{Click, Span};
use mvmcc_proto::ProtoError;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

pub use capture::{read_capture, set_capture, CaptureConfig, CapturedFrame, MAX_BODY};
pub use fault::Fault;
pub use scoreboard::{
    BossBar, BossBars, BossColor, BossOp, NumberFormat, Scoreboard, Sidebar, SidebarLine, Text,
};
pub use settings::{ChatMode, ClientSettings, MainHand, SkinParts};
pub use transport::Link;

/// How long opening a TCP connection may take (Windows' own limit is about 21 s).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything a protocol crate needs to run one session on an open connection.
pub struct Join {
    pub stream: TcpStream,
    pub host: String,
    pub port: u16,
    pub name: String,
    pub fault: Fault,
    /// A mock services URL for online mode without a real account (tests only).
    pub services: Option<String>,
    pub session: Option<SavedSession>,
    pub commands: mpsc::Receiver<Command>,
    pub events: mpsc::Sender<Event>,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("{0}")]
    Message(String),
    /// The server's status ping reports a protocol Core can't speak. Nothing was
    /// sent past the status handshake.
    #[error("{0}")]
    UnsupportedVersion(String),
    /// The address can't be used as given (no port, bad port, no host).
    #[error("{0}")]
    Address(String),
    /// Signing in to the server failed: no session, or Mojang's session or services
    /// refused us.
    #[error("{0}")]
    Auth(String),
    /// The connection ended without the server saying why.
    #[error("{0}")]
    Closed(String),
    /// The server stopped answering.
    #[error("{0}")]
    TimedOut(String),
    #[error(transparent)]
    Proto(#[from] ProtoError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// What kind of problem a [`SessionError`] is, for frontends to explain it in their own
/// words (and their own language) instead of showing OS error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Nothing accepted the connection at that address and port.
    Refused,
    /// The host name doesn't resolve.
    UnknownHost,
    /// The network or host can't be reached at all.
    Unreachable,
    /// The server didn't answer in time.
    TimedOut,
    /// The connection dropped without a disconnect message.
    Closed,
    /// The server runs a Minecraft version Core can't speak.
    UnsupportedVersion,
    /// Signing in to the server failed.
    Auth,
    /// The address is malformed.
    Address,
    /// The server sent data Core couldn't read.
    Protocol,
    Other,
}

impl SessionError {
    pub fn kind(&self) -> ErrorKind {
        match self {
            SessionError::Message(_) => ErrorKind::Other,
            SessionError::UnsupportedVersion(_) => ErrorKind::UnsupportedVersion,
            SessionError::Address(_) => ErrorKind::Address,
            SessionError::Auth(_) => ErrorKind::Auth,
            SessionError::Closed(_) => ErrorKind::Closed,
            SessionError::TimedOut(_) => ErrorKind::TimedOut,
            SessionError::Proto(_) => ErrorKind::Protocol,
            SessionError::Io(err) => io_kind(err),
        }
    }
}

fn io_kind(err: &std::io::Error) -> ErrorKind {
    use std::io::ErrorKind as Io;
    // Name lookup failures: WSAHOST_NOT_FOUND, WSATRY_AGAIN, WSANO_DATA on Windows;
    // getaddrinfo's message elsewhere.
    if matches!(err.raw_os_error(), Some(11001 | 11002 | 11004))
        || err.to_string().contains("failed to lookup address")
    {
        return ErrorKind::UnknownHost;
    }
    match err.kind() {
        Io::ConnectionRefused => ErrorKind::Refused,
        Io::TimedOut => ErrorKind::TimedOut,
        Io::HostUnreachable | Io::NetworkUnreachable | Io::NetworkDown | Io::AddrNotAvailable => {
            ErrorKind::Unreachable
        }
        Io::ConnectionReset
        | Io::ConnectionAborted
        | Io::BrokenPipe
        | Io::UnexpectedEof
        | Io::NotConnected => ErrorKind::Closed,
        _ => ErrorKind::Other,
    }
}

/// Opens a TCP connection, giving up after [`CONNECT_TIMEOUT`].
pub async fn dial(address: &str) -> Result<TcpStream, SessionError> {
    match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
        Ok(stream) => {
            let stream = stream?;
            stream.set_nodelay(true)?;
            Ok(stream)
        }
        Err(_) => Err(SessionError::TimedOut(format!(
            "no answer from {address} within {} s",
            CONNECT_TIMEOUT.as_secs()
        ))),
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Status {
        text: String,
        frame: u64,
    },
    Chat {
        plain: String,
        spans: Vec<Span>,
        /// Which packet carried it: a player's message, or anything else the server shows.
        source: ChatSource,
        /// Who sent it (player messages only).
        sender: Option<ChatSender>,
        /// Where the message itself sits in `plain` (byte range), so a frontend can tell
        /// the decoration (`<Faux> `, `[Rank] Faux: `) from what was said. Player messages
        /// only; `None` when the server's format doesn't place the message.
        content: Option<std::ops::Range<usize>>,
        /// The chat type's registry id for player messages: `minecraft:chat`,
        /// `minecraft:msg_command_incoming` / `_outgoing` (whispers),
        /// `minecraft:emote_command`, or a plugin's own. Language-independent, unlike the
        /// text.
        chat_type: Option<String>,
        /// The other party as plain text, for chat types that name one: who an outgoing
        /// whisper went to. May carry a rank, like [`ChatSender::display`].
        target: Option<String>,
        frame: u64,
    },
    /// Text the server shows above the hotbar (the action bar). Servers repeat it several
    /// times a second, so it is not chat: a frontend shows the latest and never logs it.
    /// Empty `plain` clears it.
    Overlay {
        plain: String,
        spans: Vec<Span>,
        frame: u64,
    },
    /// The server disconnected us and said why. `reason` is `spans` as plain text.
    Kicked {
        reason: String,
        spans: Vec<Span>,
        /// The reason's translation key when it is a standard message, e.g.
        /// [`DUPLICATE_LOGIN_KEY`] (see `retryable_kick`). `None` at login, where the reason
        /// arrives as JSON text.
        key: Option<String>,
        frame: u64,
    },
    /// The session ended on a problem of our own or the network's (refused, timed out,
    /// closed without a reason, unreadable data), not a disconnect from the server.
    Error {
        kind: ErrorKind,
        message: String,
        frame: u64,
    },
    /// We died. Chat is refused until a respawn; `message` is the death screen's text
    /// (empty if the server hasn't sent it yet).
    Died {
        message: Vec<Span>,
        frame: u64,
    },
    /// We are alive again after dying.
    Respawned {
        frame: u64,
    },
    /// Our health (20 = ten hearts) and food level (20 = full), whenever the server
    /// updates them.
    Vitals {
        health: f32,
        food: i32,
        frame: u64,
    },
    /// The listed tab-list players. `names` is sorted and de-duplicated; `players`
    /// carries the same people with their UUIDs (for skins), in the same order.
    Players {
        names: Vec<String>,
        players: Vec<Player>,
        frame: u64,
    },
    /// The boss bars now showing, in the order the server added them. Sent whenever they
    /// change; empty when none are left.
    BossBars {
        bars: Vec<BossBar>,
        frame: u64,
    },
    /// The scoreboard objective the server shows at the side, with its top lines already
    /// sorted and team-decorated; `None` when there is none. Sent whenever it changes.
    Sidebar {
        sidebar: Option<Sidebar>,
        frame: u64,
    },
    /// The server's completions for a `Handle::suggest` request. `text[start..end]` (byte
    /// offsets into the text that was sent) is the part each match replaces. Replies to
    /// anything but the latest request are dropped.
    Suggestions {
        id: i32,
        start: usize,
        end: usize,
        matches: Vec<String>,
        frame: u64,
    },
    /// A clicked command (`Handle::run_clicked_command`) that was not sent, because it
    /// would have gone out signed as us (`/msg`, `/me`, `/say`...), or the server's command
    /// tree isn't known yet. The server wrote it, so it must not carry our signature: a
    /// frontend should let the user read it and send it themselves.
    CommandHeld {
        command: String,
        frame: u64,
    },
}

/// Where a chat line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSource {
    /// `player_chat` or `disguised_chat`: a message sent by a player (or `/say`, `/me`).
    Player,
    /// `system_chat`, titles, and Core's own notes: command output,
    /// join/leave and death messages, plugin text.
    System,
}

/// The sender of a player message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSender {
    /// The account name when the sender is on the tab list, else the same as `display`.
    pub name: String,
    /// The sender component as plain text: a display name, possibly with a rank or nick.
    pub display: String,
}

/// A listed tab-list entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    pub id: [u8; 16],
    pub name: String,
    pub spans: Vec<Span>,
}

pub enum Command {
    Chat(String),
    /// A command the server put behind clickable text. Sent unsigned, or held back with
    /// `Event::CommandHeld` when it has an argument that would be signed.
    ClickCommand(String),
    /// Ask the server to complete this input (usually a `/command`).
    Suggest {
        id: i32,
        text: String,
    },
    #[cfg(feature = "fault-injection")]
    ChatCorrupt(String),
    #[cfg(feature = "fault-injection")]
    ChatUnsigned(String),
    #[cfg(feature = "fault-injection")]
    ChatBadAck(String),
    #[cfg(feature = "fault-injection")]
    ChatSkippedIndex(String),
    /// Asks the server to respawn us. Only meaningful after `Event::Died`.
    Respawn,
    /// Client options for the server: stored, and sent at once unless still logging in.
    ClientSettings(ClientSettings),
    Disconnect,
}

/// A clicked command as a chat line: trimmed, with its leading `/`.
pub fn clicked_line(command: &str) -> String {
    let command = command.trim();
    if command.starts_with('/') {
        command.to_string()
    } else {
        format!("/{command}")
    }
}

pub struct Handle {
    tx: mpsc::Sender<Command>,
}

impl Handle {
    /// The sending side of a session's command channel; made by `connect`.
    #[doc(hidden)]
    pub fn new(tx: mpsc::Sender<Command>) -> Self {
        Self { tx }
    }

    pub async fn send_chat(&self, message: impl Into<String>) -> Result<(), SessionError> {
        self.tx
            .send(Command::Chat(message.into()))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    /// Runs a command from a chat line's `run_command` click. The server chose its text,
    /// so it never carries our signature, as in vanilla: a command with a message
    /// argument is not sent and comes back as `Event::CommandHeld`. A missing `/` is added.
    pub async fn run_clicked_command(
        &self,
        command: impl Into<String>,
    ) -> Result<(), SessionError> {
        self.tx
            .send(Command::ClickCommand(command.into()))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    #[cfg(feature = "fault-injection")]
    pub async fn send_chat_corrupt(&self, message: impl Into<String>) -> Result<(), SessionError> {
        self.tx
            .send(Command::ChatCorrupt(message.into()))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    #[cfg(feature = "fault-injection")]
    pub async fn send_chat_skipped_index(
        &self,
        message: impl Into<String>,
    ) -> Result<(), SessionError> {
        self.tx
            .send(Command::ChatSkippedIndex(message.into()))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    #[cfg(feature = "fault-injection")]
    pub async fn send_chat_unsigned(&self, message: impl Into<String>) -> Result<(), SessionError> {
        self.tx
            .send(Command::ChatUnsigned(message.into()))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    #[cfg(feature = "fault-injection")]
    pub async fn send_chat_bad_ack(&self, message: impl Into<String>) -> Result<(), SessionError> {
        self.tx
            .send(Command::ChatBadAck(message.into()))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    /// Asks the server for completions of `text` (the whole input, leading `/` included).
    /// The answer arrives as `Event::Suggestions` with the same `id`.
    pub async fn suggest(&self, id: i32, text: impl Into<String>) -> Result<(), SessionError> {
        self.tx
            .send(Command::Suggest {
                id,
                text: text.into(),
            })
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    pub async fn respawn(&self) -> Result<(), SessionError> {
        self.tx
            .send(Command::Respawn)
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    /// Sets the client options the server sees (locale, chat mode, skin parts, ...).
    /// Called right after `connect_*`, they go out with the first `client_information`;
    /// later, they are sent as an update. Refused when the server would reject them.
    pub async fn set_client_settings(&self, settings: ClientSettings) -> Result<(), SessionError> {
        settings.check().map_err(SessionError::Message)?;
        self.tx
            .send(Command::ClientSettings(settings))
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }

    pub async fn disconnect(&self) -> Result<(), SessionError> {
        self.tx
            .send(Command::Disconnect)
            .await
            .map_err(|_| SessionError::Closed("connection closed".into()))
    }
}

/// Java `UUID.nameUUIDFromBytes("OfflinePlayer:" + name)`.
pub fn offline_uuid(name: &str) -> [u8; 16] {
    let mut hasher = Md5::new();
    hasher.update(format!("OfflinePlayer:{name}").as_bytes());
    let mut bytes: [u8; 16] = hasher.finalize().into();
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

pub fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `host:port` for a socket: an IPv6 host goes in brackets.
pub fn join_host(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Splits `host:port`, `[v6]:port`, or a bare IPv6 address (default port 25565).
pub fn split_host(server: &str) -> Result<(String, u16), SessionError> {
    if server.parse::<std::net::Ipv6Addr>().is_ok() {
        return Ok((server.to_string(), 25565));
    }
    if let Some(rest) = server.strip_prefix('[') {
        let (host, port) = rest
            .split_once("]:")
            .ok_or_else(|| SessionError::Address(format!("expected [address]:port in {server}")))?;
        let port = port
            .parse::<u16>()
            .map_err(|_| SessionError::Address(format!("bad port in {server}")))?;
        if host.is_empty() {
            return Err(SessionError::Address("missing host".into()));
        }
        return Ok((host.to_string(), port));
    }
    let (host, port) = server.rsplit_once(':').ok_or_else(|| {
        SessionError::Address("server must look like host:port, for example 127.0.0.1:25565".into())
    })?;
    let port = port
        .parse::<u16>()
        .map_err(|_| SessionError::Address(format!("bad port in {server}")))?;
    if host.is_empty() {
        return Err(SessionError::Address("missing host".into()));
    }
    Ok((host.to_string(), port))
}

pub async fn send_status(events: &mpsc::Sender<Event>, text: &str, frame: u64) {
    events
        .send(Event::Status {
            text: text.into(),
            frame,
        })
        .await
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_split_and_join_with_ipv6() {
        assert_eq!(
            split_host("play.example.net:25570").unwrap(),
            ("play.example.net".into(), 25570)
        );
        assert_eq!(
            split_host("[2001:db8::1]:25566").unwrap(),
            ("2001:db8::1".into(), 25566)
        );
        assert_eq!(split_host("[::1]:25565").unwrap(), ("::1".into(), 25565));
        // A bare address is all host, not host "2001:db8:" with port 1.
        assert_eq!(
            split_host("2001:db8::1").unwrap(),
            ("2001:db8::1".into(), 25565)
        );
        assert!(split_host("[::1]").is_err());
        assert!(split_host("[::1]:notaport").is_err());
        assert!(split_host("[]:25565").is_err());
        assert_eq!(join_host("::1", 25565), "[::1]:25565");
        assert_eq!(join_host("localhost", 25565), "localhost:25565");
    }

    #[test]
    fn offline_uuid_matches_java() {
        let id = offline_uuid("Mvmcc");
        let text = format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            id[0], id[1], id[2], id[3], id[4], id[5], id[6], id[7], id[8], id[9], id[10], id[11], id[12], id[13], id[14], id[15]
        );
        assert_eq!(text, "a521fdba-1d6c-3812-b364-41fd7df928ca");
    }
}
