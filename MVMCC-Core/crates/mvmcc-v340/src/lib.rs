//! Minecraft 1.9 to 1.12.2 (protocols 107 to 340): this family's packets, turned into the
//! shared events and commands of `mvmcc-common`. No other protocol uses anything in here.
//!
//! The family shares its layouts; packet ids come from each protocol's data, and the few
//! differences are spelled out in [`Quirks`]. There is no configuration phase, chat
//! signing, cookies, transfers or command tree: chat and commands are one plain string.
//! Online mode encrypts the connection and proves the account once, at login.

mod board;
mod motion;
mod packets;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mvmcc_auth::join_server;
use mvmcc_chat::{parse_lang, spans_to_plain, with_english, LangTable, Span};
use mvmcc_common::capture::Capture;
use mvmcc_common::services::{post_join, undashed};
use mvmcc_common::{
    offline_uuid, send_status, BossBars, ChatMode, ChatSource, ClientSettings, Command, Event,
    Join, Link, Scoreboard, SessionError,
};
use mvmcc_data::{protocol, Direction, State};
use mvmcc_proto::{
    minecraft_hex_digest, random_bytes_16, rsa_pkcs1_encrypt, AesCfb8Decrypt, AesCfb8Encrypt,
    Compression, Frame, ProtoError, Reader, Writer,
};
use tokio::sync::mpsc;

use motion::Motion;
use packets::{ChatLine, TabList};

/// The protocols spoken here, oldest first.
pub const PROTOCOLS: [i32; 10] = [107, 108, 109, 110, 210, 315, 316, 335, 338, 340];

/// Whether this crate speaks `protocol`.
pub fn speaks(protocol: i32) -> bool {
    PROTOCOLS.contains(&protocol)
}

/// Where protocols of the family differ in what we send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quirks {
    /// The longest line the server reads; a longer one disconnects us.
    max_chat: usize,
    /// Before 1.10 a resource pack answer repeats the pack's hash.
    pack_hash: bool,
    /// Before 1.11 locales are written `en_US`, afterwards `en_us`.
    upper_locale: bool,
}

impl Quirks {
    fn of(protocol: i32) -> Self {
        Self {
            max_chat: if protocol < 315 { 100 } else { 256 },
            pack_hash: protocol < 210,
            upper_locale: protocol < 315,
        }
    }
}

/// One game tick (20 per second). The 1.8 client sends its position state every tick.
const TICK: Duration = Duration::from_millis(50);
/// Silence after which the connection counts as dead, as in vanilla.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to keep reading after the server closed the connection on a write.
const DRAIN_AFTER_CLOSE: Duration = Duration::from_secs(2);
const IDLE_LOG: Duration = Duration::from_secs(5);

/// The id of a packet in this protocol.
pub fn packet_id(
    version: i32,
    state: State,
    direction: Direction,
    name: &str,
) -> Result<i32, SessionError> {
    protocol(version)
        .ok_or_else(|| SessionError::Message(format!("protocol {version} is not compiled in")))?
        .table(state, direction)
        .id(name)
        .map(|id| id as i32)
        .ok_or_else(|| SessionError::Message(format!("no packet id for {name}")))
}

/// Each version's own English: keys and their arguments change between versions.
fn english(version: i32) -> &'static LangTable {
    static ENGLISH: [OnceLock<LangTable>; PROTOCOLS.len()] =
        [const { OnceLock::new() }; PROTOCOLS.len()];
    let slot = PROTOCOLS.iter().position(|&p| p == version).unwrap_or(0);
    ENGLISH[slot].get_or_init(|| {
        protocol(version)
            .and_then(|p| parse_lang(p.en_us).ok())
            .unwrap_or_default()
    })
}

struct Conn {
    link: Link,
    version: i32,
    state: State,
    name: String,
    /// What proves the account to an online-mode server: a real session's token, or a
    /// mock services URL in tests.
    access_token: Option<String>,
    services: Option<String>,
    player_id: [u8; 16],
    events: mpsc::Sender<Event>,
    /// We have received the join packet.
    play: bool,
    queued: Vec<String>,
    players: TabList,
    board: Scoreboard,
    bars: BossBars,
    motion: Motion,
    dead: bool,
    settings: ClientSettings,
    /// The latest completion request, and how many are unanswered. 1.8 replies carry
    /// no id, so only the reply that answers the last one is the latest's.
    suggest: Option<(i32, String)>,
    suggest_pending: u32,
}

/// Runs one session on an open connection until it ends.
pub async fn run(join: Join, version: i32) -> Result<(), SessionError> {
    let Join {
        stream,
        host,
        port,
        name,
        fault: _,
        services,
        session,
        mut commands,
        events,
    } = join;
    // A signed-in player joins under their own name.
    let (name, player_id, access_token) = match session {
        Some(session) => (session.name, session.id, Some(session.access_token)),
        None => {
            let id = offline_uuid(&name);
            (name, id, None)
        }
    };
    let mut conn = Conn {
        link: Link::new(stream, Capture::open(&host, port, version))?,
        version,
        state: State::Handshake,
        name: name.clone(),
        access_token,
        services,
        player_id,
        events,
        play: false,
        queued: Vec::new(),
        players: TabList::default(),
        board: Scoreboard::default(),
        bars: BossBars::default(),
        motion: Motion::new(),
        dead: false,
        settings: ClientSettings::default(),
        suggest: None,
        suggest_pending: 0,
    };
    send_status(&conn.events, "connecting", 0).await;
    let mut hello = Writer::new();
    hello.varint(version);
    hello.string(&host);
    hello.i16(port as i16);
    hello.varint(2);
    conn.send("minecraft:intention", hello.into_vec()).await?;
    conn.state = State::Login;
    let mut login = Writer::new();
    login.string(&name);
    conn.send("minecraft:hello", login.into_vec()).await?;
    send_status(&conn.events, "login", 0).await;
    log::info!("connecting to {host}:{port} as {name} (protocol {version})");

    let mut idle = tokio::time::interval_at(tokio::time::Instant::now() + IDLE_LOG, IDLE_LOG);
    idle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        let step = tokio::select! {
            frame = conn.link.read_frame(conn.state) => match frame {
                Ok(frame) => conn.handle(frame).await,
                Err(err) => Err(err),
            },
            command = commands.recv() => conn.command(command).await,
            _ = idle.tick() => {
                conn.log_idle();
                Ok(true)
            }
            _ = tick.tick() => conn.tick().await.map(|()| true),
        };
        match step {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            // The server closed on us mid-write, usually right after sending a
            // disconnect. That packet may still be unread: report the real reason.
            Err(err) if closed_by_peer(&err) => {
                if conn.drain_after_close().await {
                    return Ok(());
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        }
    }
}

fn closed_by_peer(err: &SessionError) -> bool {
    matches!(
        err,
        SessionError::Io(io) if matches!(
            io.kind(),
            std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        )
    )
}

impl Conn {
    async fn send(&mut self, name: &str, body: Vec<u8>) -> Result<(), SessionError> {
        let id = packet_id(self.version, self.state, Direction::Serverbound, name)?;
        let len = self.link.send(self.state, id, &body, |_| {}).await?;
        log::trace!("-> {name} ({len} bytes)");
        Ok(())
    }

    async fn emit(&self, event: Event) {
        self.events.send(event).await.ok();
    }

    async fn handle(&mut self, frame: Frame) -> Result<bool, SessionError> {
        let name = protocol(self.version)
            .and_then(|p| {
                p.table(self.state, Direction::Clientbound)
                    .name(frame.id as u32)
            })
            .unwrap_or("");
        match self.state {
            State::Login => self.on_login(name, &frame.body).await,
            State::Play => self.on_play(name, &frame.body).await,
            _ => Ok(true),
        }
    }

    async fn on_login(&mut self, packet: &str, body: &[u8]) -> Result<bool, SessionError> {
        match packet {
            "minecraft:login_disconnect" => return self.kicked(body).await,
            "minecraft:login_compression" => self.set_compression(body)?,
            "minecraft:hello" => self.answer_encryption(body).await?,
            "minecraft:login_finished" => {
                log::info!("logged in as {}", self.name);
                self.state = State::Play;
            }
            _ => {}
        }
        Ok(true)
    }

    /// The server wants the connection encrypted and the account proven: tell the
    /// session service we are joining it, send our secret, and encrypt from there on.
    async fn answer_encryption(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let mut r = Reader::new(body);
        let server_id = r.string(20)?;
        let public_key = r.byte_array(1024)?;
        let challenge = r.byte_array(1024)?;
        let secret = random_bytes_16();
        let mut hashed = server_id.into_bytes();
        hashed.extend_from_slice(&secret);
        hashed.extend_from_slice(&public_key);
        let server_hash = minecraft_hex_digest(&hashed);
        let profile = undashed(&self.player_id);
        match (&self.access_token, &self.services) {
            (Some(token), _) => join_server(token, &profile, &server_hash)
                .await
                .map_err(|err| SessionError::Auth(err.to_string()))?,
            (None, Some(services)) => post_join(services, &profile, &server_hash)
                .await
                .map_err(|err| SessionError::Auth(err.to_string()))?,
            (None, None) => {
                return Err(SessionError::Auth(
                    "this server is in online mode; sign in to join it".into(),
                ))
            }
        }
        let mut out = Writer::new();
        out.byte_array(&rsa_pkcs1_encrypt(&public_key, &secret)?);
        out.byte_array(&rsa_pkcs1_encrypt(&public_key, &challenge)?);
        self.send("minecraft:key", out.into_vec()).await?;
        self.link.encrypt = Some(AesCfb8Encrypt::new(&secret, &secret)?);
        self.link.decrypt = Some(AesCfb8Decrypt::new(&secret, &secret)?);
        Ok(())
    }

    fn set_compression(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let threshold = Reader::new(body).varint()?;
        // A negative threshold turns compression off.
        self.link.compression = if threshold < 0 {
            Compression::Off
        } else {
            Compression::Threshold(threshold)
        };
        log::debug!("compression threshold {threshold}");
        Ok(())
    }

    async fn on_play(&mut self, packet: &str, body: &[u8]) -> Result<bool, SessionError> {
        match packet {
            "minecraft:keep_alive" => {
                // The id is echoed as it came: a number whose width changed in 1.12.2.
                self.send("minecraft:keep_alive", body.to_vec()).await?;
                log::debug!("keepalive answered");
            }
            "minecraft:login" => self.joined(body).await?,
            "minecraft:disconnect" => return self.kicked(body).await,
            "minecraft:chat" => {
                let table = english(self.version);
                match with_english(table, || packets::chat(body, &self.players, &self.name)) {
                    Ok(line) if packets::chat_overlay(body) => self.show_overlay(line.spans).await,
                    Ok(line) => self.show(line).await,
                    Err(err) => log::debug!("unreadable chat: {err}"),
                }
            }
            "minecraft:set_title" => {
                if let Some(spans) = with_english(english(self.version), || packets::title(body)) {
                    self.show(ChatLine::system(spans)).await;
                }
            }
            "minecraft:player_info" => {
                match with_english(english(self.version), || self.players.apply(body)) {
                    Ok(()) => {
                        let (names, players) = self.players.listed();
                        let frame = self.link.frame;
                        self.emit(Event::Players {
                            names,
                            players,
                            frame,
                        })
                        .await;
                    }
                    Err(err) => log::debug!("unreadable player list: {err}"),
                }
            }
            "minecraft:boss_event" => {
                let decoded =
                    with_english(english(self.version), || board::boss(&mut self.bars, body));
                self.on_board(decoded).await;
            }
            "minecraft:set_objective" => {
                let decoded = board::objective(&mut self.board, body);
                self.on_board(decoded).await;
            }
            "minecraft:set_display_objective" => {
                let decoded = board::display(&mut self.board, body);
                self.on_board(decoded).await;
            }
            "minecraft:set_score" => {
                let decoded = board::score(&mut self.board, body);
                self.on_board(decoded).await;
            }
            "minecraft:set_player_team" => {
                let decoded = board::team(&mut self.board, body);
                self.on_board(decoded).await;
            }
            "minecraft:player_position" => {
                let (confirm, position) = self.motion.teleport(body)?;
                self.send("minecraft:accept_teleportation", confirm).await?;
                self.send("minecraft:move_player_pos_rot", position).await?;
            }
            "minecraft:level_chunk" => {
                self.motion.chunks_loaded = true;
            }
            "minecraft:player_abilities" => {
                if let Ok(flags) = Reader::new(body).u8() {
                    self.motion.flying = flags & 0x02 != 0;
                }
            }
            "minecraft:game_event" => {
                let mut r = Reader::new(body);
                // Reason 3 changes the game mode; its value is the mode id.
                if let (Ok(3), Ok(value)) = (r.u8(), r.f32()) {
                    self.motion.game_mode = value as i32;
                }
            }
            "minecraft:set_health" => self.health(body).await,
            "minecraft:player_combat" => {
                if let Some(message) = with_english(english(self.version), || packets::death(body))
                {
                    log::info!("died: {}", spans_to_plain(&message));
                    self.die(message).await;
                }
            }
            "minecraft:respawn" => {
                let mut r = Reader::new(body);
                if let (Ok(_dimension), Ok(_difficulty), Ok(mode)) = (r.i32(), r.u8(), r.u8()) {
                    self.motion.game_mode = i32::from(mode & 0x07);
                }
                self.motion.new_world();
                self.alive().await;
            }
            "minecraft:resource_pack_push" => {
                // Taken without fetching it: accepted, then successfully loaded.
                let mut r = Reader::new(body);
                let _url = r.string(32767)?;
                let hash = r.string(40)?;
                for result in [3, 0] {
                    let mut out = Writer::new();
                    if Quirks::of(self.version).pack_hash {
                        out.string(&hash);
                    }
                    out.varint(result);
                    self.send("minecraft:resource_pack", out.into_vec()).await?;
                }
            }
            "minecraft:command_suggestions" => self.suggestions(body).await,
            _ => {}
        }
        Ok(true)
    }

    async fn joined(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let mut r = Reader::new(body);
        let _entity = r.i32()?;
        let mode = r.u8()?;
        // A second join packet is a proxy moving us to another server.
        self.motion = Motion::new();
        self.motion.game_mode = i32::from(mode & 0x07);
        self.dead = false;
        self.players = TabList::default();
        self.board.clear();
        self.bars.clear();
        self.publish_board().await;
        self.play = true;
        log::info!("entered play");
        self.send_settings().await?;
        let mut brand = Writer::new();
        brand.string("MC|Brand");
        brand.string("mvmcc");
        self.send("minecraft:custom_payload", brand.into_vec())
            .await?;
        send_status(&self.events, "play", self.link.frame).await;
        for line in std::mem::take(&mut self.queued) {
            self.say(&line).await?;
        }
        Ok(())
    }

    async fn send_settings(&mut self) -> Result<(), SessionError> {
        let upper = Quirks::of(self.version).upper_locale;
        let body = packets::client_settings(&self.settings, upper);
        self.send("minecraft:client_information", body).await
    }

    async fn on_board(&mut self, result: Result<(), ProtoError>) {
        match result {
            Ok(()) => self.publish_board().await,
            Err(err) => log::debug!("unreadable scoreboard packet: {err}"),
        }
    }

    async fn publish_board(&mut self) {
        let frame = self.link.frame;
        if let Some(sidebar) = self.board.update() {
            self.emit(Event::Sidebar { sidebar, frame }).await;
        }
        if let Some(bars) = self.bars.update() {
            self.emit(Event::BossBars { bars, frame }).await;
        }
    }

    async fn show_overlay(&mut self, spans: Vec<Span>) {
        let plain = spans_to_plain(&spans);
        let frame = self.link.frame;
        self.emit(Event::Overlay {
            plain,
            spans,
            frame,
        })
        .await;
    }

    async fn show(&mut self, line: ChatLine) {
        let plain = spans_to_plain(&line.spans);
        if plain.is_empty() {
            return;
        }
        log::debug!("chat: {plain}");
        let content = line.content.filter(|r| {
            r.start <= r.end
                && r.end <= plain.len()
                && plain.is_char_boundary(r.start)
                && plain.is_char_boundary(r.end)
        });
        let source = if line.sender.is_some() {
            ChatSource::Player
        } else {
            ChatSource::System
        };
        let frame = self.link.frame;
        self.emit(Event::Chat {
            plain,
            spans: line.spans,
            source,
            sender: line.sender,
            content,
            chat_type: line.chat_type.map(str::to_string),
            target: line.target,
            frame,
        })
        .await;
    }

    /// A line of our own in the chat.
    async fn note(&mut self, text: &str) {
        let spans = vec![Span {
            text: text.into(),
            ..Span::default()
        }];
        self.show(ChatLine::system(spans)).await;
    }

    async fn kicked(&mut self, body: &[u8]) -> Result<bool, SessionError> {
        let (spans, key) = with_english(english(self.version), || packets::disconnect(body));
        let reason = spans_to_plain(&spans);
        log::warn!("kicked ({:?}): {reason}", self.state);
        let frame = self.link.frame;
        self.emit(Event::Kicked {
            reason,
            spans,
            key,
            frame,
        })
        .await;
        Ok(false)
    }

    async fn health(&mut self, body: &[u8]) {
        let mut r = Reader::new(body);
        let (Ok(health), Ok(food)) = (r.f32(), r.varint()) else {
            return;
        };
        let frame = self.link.frame;
        self.emit(Event::Vitals {
            health,
            food,
            frame,
        })
        .await;
        if health <= 0.0 {
            self.die(Vec::new()).await;
        } else {
            self.alive().await;
        }
    }

    async fn die(&mut self, message: Vec<Span>) {
        if !self.dead {
            self.dead = true;
            let frame = self.link.frame;
            self.emit(Event::Died { message, frame }).await;
        }
    }

    async fn alive(&mut self) {
        if self.dead {
            log::info!("alive again");
            self.dead = false;
            let frame = self.link.frame;
            self.emit(Event::Respawned { frame }).await;
        }
    }

    async fn suggestions(&mut self, body: &[u8]) {
        self.suggest_pending = self.suggest_pending.saturating_sub(1);
        if self.suggest_pending != 0 {
            return;
        }
        let Some((id, text)) = self.suggest.take() else {
            return;
        };
        match packets::completions(body) {
            Ok(matches) => {
                // Each match replaces the word being typed.
                let start = text.rfind(' ').map_or(0, |at| at + 1);
                let frame = self.link.frame;
                self.emit(Event::Suggestions {
                    id,
                    start,
                    end: text.len(),
                    matches,
                    frame,
                })
                .await;
            }
            Err(err) => log::debug!("unreadable completions: {err}"),
        }
    }

    /// Sends one typed line: chat or a command, which go the same way.
    async fn say(&mut self, text: &str) -> Result<(), SessionError> {
        // The server disconnects for control characters and the formatting sign.
        let text: String = text
            .chars()
            .filter(|&c| c >= ' ' && c != '\u{7f}' && c != '\u{a7}')
            .collect();
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        let max = Quirks::of(self.version).max_chat;
        if text.encode_utf16().count() > max {
            self.note(&format!(
                "Not sent: this server takes at most {max} characters."
            ))
            .await;
            return Ok(());
        }
        let mut out = Writer::new();
        out.string(text);
        self.send("minecraft:chat", out.into_vec()).await
    }

    /// Runs one command from the handle. `Ok(false)` ends the session.
    async fn command(&mut self, command: Option<Command>) -> Result<bool, SessionError> {
        match command {
            Some(Command::Chat(_) | Command::ClickCommand(_)) if self.dead => {
                self.note("You are dead. Respawn before chatting.").await;
            }
            Some(Command::Chat(text))
                if self.settings.chat_mode == ChatMode::Hidden
                    && !text.trim_start().starts_with('/') =>
            {
                let spans = with_english(english(self.version), || {
                    mvmcc_chat::format_translation("chat.cannotSend", &[])
                });
                self.show(ChatLine::system(spans)).await;
            }
            // Nothing is signed before 1.19, so a clicked command is a typed one.
            Some(Command::ClickCommand(text)) => {
                let text = mvmcc_common::clicked_line(&text);
                if self.play {
                    self.say(&text).await?;
                } else {
                    self.queued.push(text);
                }
            }
            Some(Command::Chat(text)) => {
                if self.play {
                    self.say(&text).await?;
                } else {
                    self.queued.push(text);
                }
            }
            Some(Command::Respawn) => {
                if self.dead {
                    log::info!("respawning");
                    let mut out = Writer::new();
                    out.varint(0); // perform respawn
                    self.send("minecraft:client_command", out.into_vec())
                        .await?;
                }
            }
            Some(Command::Suggest { id, text }) => {
                if self.play {
                    let body = packets::completion_request(&text);
                    self.suggest = Some((id, text));
                    self.suggest_pending += 1;
                    self.send("minecraft:command_suggestion", body).await?;
                }
            }
            Some(Command::ClientSettings(settings)) => {
                self.settings = settings;
                // Before the join packet they go out when it arrives.
                if self.play {
                    self.send_settings().await?;
                }
            }
            Some(Command::Disconnect) | None => return Ok(false),
            // The signing faults and chat variants of the tests: nothing is signed here.
            #[cfg(feature = "fault-injection")]
            Some(_) => log::warn!("command not supported before 26.3"),
        }
        Ok(true)
    }

    async fn tick(&mut self) -> Result<(), SessionError> {
        if self.link.last_read.elapsed() > READ_TIMEOUT {
            return Err(SessionError::TimedOut(format!(
                "no data from the server for {} s",
                READ_TIMEOUT.as_secs()
            )));
        }
        if !self.play {
            return Ok(());
        }
        match self.motion.tick(self.dead) {
            Some((name, body)) => self.send(name, body).await,
            None => Ok(()),
        }
    }

    fn log_idle(&mut self) {
        let mut counts: Vec<(i32, u32)> = self.link.recent.drain().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        counts.truncate(5);
        log::debug!(
            "{:?}: {} packets in, {} out, last packet in {:.1}s ago; inbound ids and counts: {counts:?}",
            self.state,
            self.link.frame,
            self.link.sent,
            self.link.last_read.elapsed().as_secs_f32(),
        );
    }

    /// Reads what the server sent before it closed. Returns true if that included
    /// a disconnect, which has then been reported.
    async fn drain_after_close(&mut self) -> bool {
        let deadline = Instant::now() + DRAIN_AFTER_CLOSE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let read = self.link.read_frame(self.state);
            let Ok(Ok(frame)) = tokio::time::timeout(left, read).await else {
                return false;
            };
            match self.handle(frame).await {
                Ok(true) => {}
                Ok(false) => return true,
                Err(_) => return false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_protocol_has_its_packets() {
        let used = [
            (State::Login, "minecraft:key"),
            (State::Play, "minecraft:accept_teleportation"),
            (State::Play, "minecraft:chat"),
            (State::Play, "minecraft:client_command"),
            (State::Play, "minecraft:command_suggestion"),
            (State::Play, "minecraft:move_player_status_only"),
            (State::Play, "minecraft:resource_pack"),
        ];
        for version in PROTOCOLS {
            for (state, name) in used {
                packet_id(version, state, Direction::Serverbound, name).unwrap();
            }
            assert!(!english(version).is_empty(), "{version} has no English");
        }
    }

    #[test]
    fn quirks_change_where_the_game_did() {
        assert_eq!(Quirks::of(110).max_chat, 100);
        assert_eq!(Quirks::of(315).max_chat, 256);
        assert!(Quirks::of(110).pack_hash);
        assert!(!Quirks::of(210).pack_hash);
    }
}
