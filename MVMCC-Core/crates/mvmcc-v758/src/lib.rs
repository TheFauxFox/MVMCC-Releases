//! Minecraft 1.13 to 1.18.2 (protocols 393 to 758): this family's packets, turned into the
//! shared events and commands of `mvmcc-common`. No other protocol uses anything in here.
//!
//! Chat is still one plain, unsigned string. Packet ids come from each protocol's data
//! (which also says whether titles and deaths have packets of their own, as from 1.17);
//! layout differences are spelled out in [`Quirks`]. Online mode encrypts the connection
//! and proves the account once, at login.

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
    minecraft_hex_digest, random_bytes_16, read_named, rsa_pkcs1_encrypt, AesCfb8Decrypt,
    AesCfb8Encrypt, Compression, Frame, ProtoError, Reader, Writer,
};
use tokio::sync::mpsc;

use motion::Motion;
use packets::{ChatLine, TabList};

/// The protocols spoken here, oldest first.
pub const PROTOCOLS: [i32; 20] = [
    393, 401, 404, 477, 480, 485, 490, 498, 573, 575, 578, 735, 736, 751, 753, 754, 755, 756, 757,
    758,
];

/// Whether this crate speaks `protocol`.
pub fn speaks(protocol: i32) -> bool {
    PROTOCOLS.contains(&protocol)
}

/// What a respawn packet has before the game mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Respawn {
    /// Dimension number, difficulty (1.13).
    Difficulty,
    /// Dimension number (1.14).
    Dimension,
    /// Dimension number, world seed (1.15).
    Seed,
    /// Dimension and world names, world seed (1.16).
    Names,
    /// Dimension as NBT, world name, world seed (from 1.16.2).
    Nbt,
}

/// Where protocols of the family differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quirks {
    /// The join packet says "hardcore" before the game mode (from 1.16.2).
    hardcore_first: bool,
    respawn: Respawn,
    /// The client settings say whether chat is filtered (from 1.17)...
    text_filtering: bool,
    /// ...and whether we may be listed (from 1.18).
    server_listing: bool,
    /// The server steps over the `/` of a command to complete (from 1.13.1).
    completes_slash: bool,
}

impl Quirks {
    fn of(protocol: i32) -> Self {
        Self {
            hardcore_first: protocol >= 751,
            respawn: match protocol {
                ..477 => Respawn::Difficulty,
                477..573 => Respawn::Dimension,
                573..735 => Respawn::Seed,
                735..751 => Respawn::Names,
                _ => Respawn::Nbt,
            },
            text_filtering: protocol >= 755,
            server_listing: protocol >= 757,
            completes_slash: protocol >= 401,
        }
    }

    /// What to ask the server to complete, and how many bytes of `text` were left off
    /// the front: 1.13 reads a `/` as part of the command's name and finds nothing.
    fn completion_text(self, text: &str) -> (&str, usize) {
        match text.strip_prefix('/') {
            Some(rest) if !self.completes_slash => (rest, 1),
            _ => (text, 0),
        }
    }
}

/// The longest line the server reads; a longer one disconnects us.
const MAX_CHAT: usize = 256;

/// The game mode a respawn packet gives.
fn respawn_mode(layout: Respawn, body: &[u8]) -> Result<u8, SessionError> {
    let start = match layout {
        Respawn::Nbt => read_named(body)?.1,
        _ => 0,
    };
    let mut r = Reader::new(body.get(start..).unwrap_or_default());
    match layout {
        Respawn::Difficulty => {
            r.i32()?;
            r.u8()?;
        }
        Respawn::Dimension => {
            r.i32()?;
        }
        Respawn::Seed => {
            r.i32()?;
            r.i64()?;
        }
        Respawn::Names => {
            r.string(32767)?;
            r.string(32767)?;
            r.i64()?;
        }
        Respawn::Nbt => {
            r.string(32767)?;
            r.i64()?;
        }
    }
    Ok(r.u8()?)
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
            // A server or proxy plugin asking something of its own: we understand none.
            "minecraft:custom_query" => {
                let mut out = Writer::new();
                out.varint(Reader::new(body).varint()?);
                out.bool(false);
                self.send("minecraft:custom_query_answer", out.into_vec())
                    .await?;
            }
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
                let decoded = with_english(english(self.version), || {
                    board::objective(&mut self.board, body)
                });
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
                let decoded =
                    with_english(english(self.version), || board::team(&mut self.board, body));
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
            "minecraft:ping" => self.send("minecraft:pong", body.to_vec()).await?,
            "minecraft:set_action_bar_text" => {
                if let Some(spans) =
                    with_english(english(self.version), || packets::title_text(body))
                {
                    self.show_overlay(spans).await;
                }
            }
            "minecraft:set_title_text" | "minecraft:set_subtitle_text" => {
                let table = english(self.version);
                if let Some(spans) = with_english(table, || packets::title_text(body)) {
                    self.show(ChatLine::system(spans)).await;
                }
            }
            "minecraft:player_combat_kill" => {
                let table = english(self.version);
                if let Some(message) = with_english(table, || packets::death_kill(body)) {
                    log::info!("died: {}", spans_to_plain(&message));
                    self.die(message).await;
                }
            }
            "minecraft:player_combat" => {
                if let Some(message) = with_english(english(self.version), || packets::death(body))
                {
                    log::info!("died: {}", spans_to_plain(&message));
                    self.die(message).await;
                }
            }
            "minecraft:respawn" => {
                match respawn_mode(Quirks::of(self.version).respawn, body) {
                    Ok(mode) => self.motion.game_mode = i32::from(mode & 0x07),
                    Err(err) => log::debug!("unreadable respawn: {err}"),
                }
                self.motion.new_world();
                self.alive().await;
            }
            "minecraft:resource_pack_push" => {
                // Taken without fetching it: accepted, then successfully loaded.
                let mut r = Reader::new(body);
                let _url = r.string(32767)?;
                let _hash = r.string(40)?;
                for result in [3, 0] {
                    let mut out = Writer::new();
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
        if Quirks::of(self.version).hardcore_first {
            r.bool()?;
        }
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
        brand.string("minecraft:brand");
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
        let quirks = Quirks::of(self.version);
        let body =
            packets::client_settings(&self.settings, quirks.text_filtering, quirks.server_listing);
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
        let reply = match with_english(english(self.version), || packets::completions(body)) {
            Ok(reply) => reply,
            Err(err) => {
                log::debug!("unreadable completions: {err}");
                return;
            }
        };
        let Some((_, text)) = self.suggest.take_if(|(id, _)| *id == reply.id) else {
            return;
        };
        // The range counts in what was sent; the event's counts in what was typed.
        let (sent, left_off) = Quirks::of(self.version).completion_text(&text);
        let start = packets::utf16_to_byte(sent, reply.start);
        let end = packets::utf16_to_byte(sent, reply.start + reply.length).max(start);
        let (start, end) = (start + left_off, end + left_off);
        let frame = self.link.frame;
        self.emit(Event::Suggestions {
            id: reply.id,
            start,
            end,
            matches: reply.matches,
            frame,
        })
        .await;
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
        if text.encode_utf16().count() > MAX_CHAT {
            self.note(&format!(
                "Not sent: this server takes at most {MAX_CHAT} characters."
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
                    let (sent, _) = Quirks::of(self.version).completion_text(&text);
                    let body = packets::completion_request(id, sent);
                    self.suggest = Some((id, text));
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
            (State::Login, "minecraft:custom_query_answer"),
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
            // Titles and deaths: one packet each until 1.17, their own from then.
            let incoming = |name| packet_id(version, State::Play, Direction::Clientbound, name);
            assert_eq!(incoming("minecraft:set_title").is_ok(), version < 755);
            assert_eq!(incoming("minecraft:set_title_text").is_ok(), version >= 755);
            assert_eq!(
                incoming("minecraft:player_combat_kill").is_ok(),
                version >= 755
            );
            assert!(!english(version).is_empty(), "{version} has no English");
        }
    }

    #[test]
    fn only_1_13_is_asked_without_the_slash() {
        assert_eq!(Quirks::of(393).completion_text("/tell Al"), ("tell Al", 1));
        assert_eq!(Quirks::of(401).completion_text("/tell Al"), ("/tell Al", 0));
        assert_eq!(Quirks::of(393).completion_text("tell Al"), ("tell Al", 0));
    }

    #[test]
    fn respawns_give_the_game_mode_in_every_layout() {
        let layouts = [393, 477, 573, 735, 758].map(|p| Quirks::of(p).respawn);
        let before: [&dyn Fn(&mut Writer); 5] = [
            &|w| {
                w.i32(0);
                w.u8(1);
            },
            &|w| w.i32(0),
            &|w| {
                w.i32(0);
                w.i64(9);
            },
            &|w| {
                w.string("minecraft:overworld");
                w.string("world");
                w.i64(9);
            },
            &|w| {
                // An empty compound with an empty name.
                for byte in [10, 0, 0, 0] {
                    w.u8(byte);
                }
                w.string("world");
                w.i64(9);
            },
        ];
        for (layout, write) in layouts.into_iter().zip(before) {
            let mut body = Writer::new();
            write(&mut body);
            body.u8(3);
            assert_eq!(
                respawn_mode(layout, &body.into_vec()).unwrap(),
                3,
                "{layout:?}"
            );
        }
        assert!(respawn_mode(Respawn::Nbt, &[10]).is_err());
    }
}
