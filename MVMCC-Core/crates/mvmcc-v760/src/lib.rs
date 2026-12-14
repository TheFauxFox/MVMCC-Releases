//! Minecraft 1.19 to 1.19.2 (protocols 759 and 760): this family's packets, turned into
//! the shared events and commands of `mvmcc-common`. No other protocol uses anything in
//! here.
//!
//! Chat is signed in online mode with a key given at login. 1.19 signs each message on
//! its own; 1.19.1 chains them and expects received messages to be acknowledged. Packet
//! ids and the command argument parsers come from each protocol's data; the differences
//! are spelled out in [`Quirks`].

mod board;
mod commands;
mod incoming;
mod motion;
mod packets;
mod signing;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use mvmcc_auth::join_server;
use mvmcc_chat::{parse_lang, spans_to_plain, with_english, LangTable, Span};
use mvmcc_common::capture::Capture;
use mvmcc_common::services::{fetch_profile, fetch_profile_v1, post_join, undashed, Profile};
use mvmcc_common::{
    offline_uuid, send_status, BossBars, ChatMode, ChatSource, ClientSettings, Command, Event,
    Fault, Join, Link, Scoreboard, SessionError,
};
use mvmcc_data::{protocol, Direction, State};
use mvmcc_proto::{
    minecraft_hex_digest, random_bytes_16, rsa_pkcs1_encrypt, AesCfb8Decrypt, AesCfb8Encrypt,
    Compression, Frame, PlayerKey, ProtoError, Reader, Writer,
};
use tokio::sync::mpsc;

use incoming::ChatType;
use motion::Motion;
use packets::{ChatLine, TabList};
use signing::{ChatKind, Seen, SeenChat};

/// The protocols spoken here, oldest first. 1.19.1 and 1.19.2 are both 760.
pub const PROTOCOLS: [i32; 2] = [759, 760];

/// Whether this crate speaks `protocol`.
pub fn speaks(protocol: i32) -> bool {
    PROTOCOLS.contains(&protocol)
}

/// Where protocols of the family differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quirks {
    /// From 1.19.1: signatures form a chain over the messages seen, received messages
    /// are acknowledged, the login names our UUID, and the key's certificate does too.
    chained: bool,
}

impl Quirks {
    fn of(protocol: i32) -> Self {
        Self {
            chained: protocol >= 760,
        }
    }
}

/// How long to wait for the command tree before sending what was typed anyway.
const COMMANDS_GRACE: Duration = Duration::from_secs(3);
/// The longest line the server reads; a longer one disconnects us.
const MAX_CHAT: usize = 256;

/// The game mode a respawn packet gives: after the dimension, world and seed.
fn respawn_mode(body: &[u8]) -> Result<u8, SessionError> {
    let mut r = Reader::new(body);
    r.string(32767)?;
    r.string(32767)?;
    r.i64()?;
    Ok(r.u8()?)
}

/// One game tick (20 per second).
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
    queued: Vec<(String, ChatKind)>,
    /// Tests only: what to get wrong on purpose.
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    fault: Fault,
    /// Our signing key, with a signed-in account.
    profile: Option<Profile>,
    /// The server verified the account, so it checks signatures.
    authenticated: bool,
    /// Set from entering play until the command tree arrives, when we sign: a command
    /// sent before then would go without the signatures the server expects.
    awaiting_commands: Option<Instant>,
    /// Our last signature, which the next one is chained to (1.19.1).
    previous: Option<[u8; 256]>,
    /// The server's chat types; chat packets name them by id.
    chat_types: Vec<ChatType>,
    /// The server's command tree, to find the arguments a command must sign.
    commands: Option<commands::Tree>,
    entity_id: Option<i32>,
    /// Our operator level; 2 and up may use selectors.
    op_level: u8,
    seen_chat: SeenChat,
    players: TabList,
    board: Scoreboard,
    bars: BossBars,
    motion: Motion,
    dead: bool,
    settings: ClientSettings,
    /// The latest completion request, to map the reply's range back onto it.
    suggest: Option<(i32, String)>,
}

/// Runs one session on an open connection until it ends.
pub async fn run(join: Join, version: i32) -> Result<(), SessionError> {
    let Join {
        stream,
        host,
        port,
        name,
        fault,
        services,
        session,
        mut commands,
        events,
    } = join;
    let quirks = Quirks::of(version);
    // A signed-in player joins under their own name.
    let (name, player_id, access_token, profile) = match session {
        Some(session) => {
            let certificate = if quirks.chained {
                session.certificate
            } else {
                session.certificate_v1
            };
            let profile = if certificate.is_empty() {
                log::warn!("the saved sign-in has no certificate for 1.19: chat is unsigned");
                None
            } else {
                Some(Profile {
                    key: PlayerKey::from_minecraft_pem(&session.private_key_pem)?,
                    session: random_bytes_16(),
                    expires_ms: session.expires_ms,
                    certificate,
                    index: 0,
                })
            };
            (
                session.name,
                session.id,
                Some(session.access_token),
                profile,
            )
        }
        None => {
            let id = offline_uuid(&name);
            // Tests sign in against mock services, which hand out the signing key too.
            let profile = match &services {
                Some(services) => Some(
                    if quirks.chained {
                        fetch_profile(services, &name).await
                    } else {
                        fetch_profile_v1(services, &name).await
                    }
                    .map_err(|err| SessionError::Auth(err.to_string()))?,
                ),
                None => None,
            };
            (name, id, None, profile)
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
        fault,
        profile,
        authenticated: false,
        awaiting_commands: None,
        previous: None,
        chat_types: Vec::new(),
        commands: None,
        entity_id: None,
        op_level: 0,
        seen_chat: SeenChat::default(),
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
    let login = conn.login_start();
    conn.send("minecraft:hello", login).await?;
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

fn unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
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

    /// `hello`: our name, the signing key if we have one, and from 1.19.1 our UUID.
    fn login_start(&self) -> Vec<u8> {
        let mut out = Writer::new();
        out.string(&self.name);
        out.bool(self.profile.is_some());
        if let Some(profile) = &self.profile {
            out.i64(profile.expires_ms);
            out.byte_array(profile.key.spki());
            out.byte_array(&profile.certificate);
        }
        if Quirks::of(self.version).chained {
            out.bool(true);
            out.uuid(&self.player_id);
        }
        out.into_vec()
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
        match &self.profile {
            // Having given a key, we prove we hold it by signing the challenge.
            Some(profile) => {
                let salt = random_bytes_16();
                let mut signed = challenge;
                signed.extend_from_slice(&salt[..8]);
                out.bool(false);
                out.bytes(&salt[..8]);
                out.byte_array(&profile.key.sign(&signed)?);
            }
            None => {
                out.bool(true);
                out.byte_array(&rsa_pkcs1_encrypt(&public_key, &challenge)?);
            }
        }
        self.send("minecraft:key", out.into_vec()).await?;
        self.link.encrypt = Some(AesCfb8Encrypt::new(&secret, &secret)?);
        self.link.decrypt = Some(AesCfb8Decrypt::new(&secret, &secret)?);
        self.authenticated = true;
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
                self.send("minecraft:keep_alive", body.to_vec()).await?;
                log::debug!("keepalive answered");
            }
            "minecraft:login" => self.joined(body).await?,
            "minecraft:disconnect" => return self.kicked(body).await,
            "minecraft:system_chat" => {
                // The component, then whether it goes above the hotbar.
                if let Some(spans) =
                    with_english(english(self.version), || packets::title_text(body))
                {
                    if packets::chat_overlay(body, self.version) {
                        self.show_overlay(spans).await;
                    } else {
                        self.show(ChatLine::system(spans)).await;
                    }
                }
            }
            "minecraft:player_chat" => {
                let table = english(self.version);
                let chained = Quirks::of(self.version).chained;
                let read = with_english(table, || {
                    let read = if chained {
                        incoming::player_chat_760
                    } else {
                        incoming::player_chat_759
                    };
                    read(body, &self.chat_types, &self.players)
                });
                match read {
                    Ok((line, seen)) => {
                        self.show(line).await;
                        if let Some(seen) = seen.filter(|_| chained) {
                            self.acknowledge(seen).await?;
                        }
                    }
                    Err(err) => log::debug!("unreadable player chat: {err}"),
                }
            }
            "minecraft:player_info" => {
                match with_english(english(self.version), || self.players.apply(body)) {
                    Ok(()) => self.publish_players().await,
                    Err(err) => log::debug!("unreadable player list: {err}"),
                }
            }
            "minecraft:commands" => {
                let types = protocol(self.version).map_or(&[][..], |p| p.argument_types);
                // The time argument has no minimum before 1.19.4.
                self.commands = commands::decode(body, types, false);
                if self.commands.is_none() {
                    log::warn!("unreadable command tree: commands go out unsigned");
                }
                if self.awaiting_commands.take().is_some() {
                    self.flush_queued().await?;
                }
            }
            // Statuses 24 to 28 give our operator level.
            "minecraft:entity_event" => {
                let mut r = Reader::new(body);
                if let (Ok(entity), Ok(status @ 24..=28)) = (r.i32(), r.u8()) {
                    if Some(entity) == self.entity_id {
                        self.op_level = status - 24;
                    }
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
            "minecraft:respawn" => {
                match respawn_mode(body) {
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
        let entity = r.i32()?;
        r.bool()?; // hardcore
        let mode = r.u8()?;
        self.chat_types = incoming::chat_types(body).unwrap_or_else(|err| {
            log::warn!("unreadable chat types: {err}");
            Vec::new()
        });
        // A second join packet is a proxy moving us to another server.
        self.motion = Motion::new();
        self.motion.game_mode = i32::from(mode & 0x07);
        self.dead = false;
        self.players = TabList::default();
        self.board.clear();
        self.bars.clear();
        self.publish_board().await;
        self.commands = None;
        self.entity_id = Some(entity);
        self.op_level = 0;
        // The server's list of pending messages starts empty with each entry.
        self.seen_chat = SeenChat::default();
        self.previous = None;
        self.play = true;
        log::info!("entered play");
        self.awaiting_commands = (self.authenticated && self.profile.is_some()).then(Instant::now);
        self.send_settings().await?;
        let mut brand = Writer::new();
        brand.string("minecraft:brand");
        brand.string("mvmcc");
        self.send("minecraft:custom_payload", brand.into_vec())
            .await?;
        send_status(&self.events, "play", self.link.frame).await;
        if self.awaiting_commands.is_none() {
            self.flush_queued().await?;
        }
        Ok(())
    }

    /// Records a received signed message and sends `chat_ack` when enough have piled up.
    async fn acknowledge(&mut self, seen: Seen) -> Result<(), SessionError> {
        if !self.seen_chat.received(seen) {
            return Ok(());
        }
        #[cfg(feature = "fault-injection")]
        if self.fault == Fault::SkippedChatAck {
            return Ok(());
        }
        let body = signing::ack_body(self.seen_chat.list());
        self.seen_chat.sent();
        self.send("minecraft:chat_ack", body).await
    }

    async fn publish_players(&mut self) {
        let (names, players) = self.players.listed();
        let frame = self.link.frame;
        self.emit(Event::Players {
            names,
            players,
            frame,
        })
        .await;
    }

    async fn send_settings(&mut self) -> Result<(), SessionError> {
        let body = packets::client_settings(&self.settings);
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
            chat_type: line.chat_type,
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
        let start = packets::utf16_to_byte(&text, reply.start);
        let end = packets::utf16_to_byte(&text, reply.start + reply.length).max(start);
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

    /// Sends a typed line, or keeps it until we can.
    async fn chat(&mut self, text: &str, kind: ChatKind) -> Result<(), SessionError> {
        if !self.play || self.awaiting_commands.is_some() {
            self.queued.push((text.to_string(), kind));
            return Ok(());
        }
        self.say(text, kind).await
    }

    async fn flush_queued(&mut self) -> Result<(), SessionError> {
        for (line, kind) in std::mem::take(&mut self.queued) {
            self.say(&line, kind).await?;
        }
        Ok(())
    }

    /// Sends one typed line: chat, or a command.
    async fn say(&mut self, text: &str, kind: ChatKind) -> Result<(), SessionError> {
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
        #[cfg(feature = "fault-injection")]
        let kind = match self.fault {
            Fault::CorruptedSignature => ChatKind::Corrupt,
            Fault::WrongAck => ChatKind::BadAck,
            _ => kind,
        };
        let millis = unix_millis();
        let salt = i64::from_be_bytes(random_bytes_16()[..8].try_into().expect("8 bytes"));
        let signs = self.authenticated && kind != ChatKind::Unsigned && self.profile.is_some();
        // What we have seen goes out with the message, and is part of its signature.
        let seen = Quirks::of(self.version).chained.then(|| {
            let mut seen = self.seen_chat.list().to_vec();
            // A test of acknowledging: our messages must not do it either.
            #[cfg(feature = "fault-injection")]
            if self.fault == Fault::SkippedChatAck {
                seen.clear();
            }
            if kind == ChatKind::BadAck {
                seen.push(Seen {
                    sender: random_bytes_16(),
                    signature: vec![7; 256],
                });
            }
            seen
        });
        if seen.is_some() {
            self.seen_chat.sent();
        }
        if kind == ChatKind::SkippedIndex {
            self.previous = Some([7; 256]);
        }
        let seen = seen.as_deref();
        match text.strip_prefix('/') {
            Some(command) => {
                // Only message arguments are signed; most commands have none.
                let arguments = if signs {
                    self.commands
                        .as_ref()
                        .and_then(|tree| tree.signable(command, self.op_level >= 2))
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let mut signed = Vec::with_capacity(arguments.len());
                for argument in &arguments {
                    if let Some(signature) = self.sign(&argument.value, salt, millis, seen, kind)? {
                        signed.push((argument.name.as_str(), signature));
                    }
                }
                let body = signing::command_body(command, millis, salt, &signed, seen);
                self.send("minecraft:chat_command", body).await
            }
            None => {
                let signature = if signs {
                    self.sign(text, salt, millis, seen, kind)?
                } else {
                    None
                };
                let salt = if signature.is_some() { salt } else { 0 };
                let body = signing::chat_body(text, millis, salt, signature.as_ref(), seen);
                self.send("minecraft:chat", body).await
            }
        }
    }

    /// Signs `text` as our next message. `None` without a key. `seen` is `None` on
    /// 1.19, whose signatures stand alone.
    fn sign(
        &mut self,
        text: &str,
        salt: i64,
        millis: i64,
        seen: Option<&[Seen]>,
        kind: ChatKind,
    ) -> Result<Option<[u8; 256]>, SessionError> {
        let Some(profile) = self.profile.as_ref() else {
            return Ok(None);
        };
        let payload = match seen {
            Some(seen) => signing::chained_payload(
                self.previous.as_ref().map(|s| &s[..]),
                &self.player_id,
                salt,
                millis,
                text,
                seen,
            ),
            None => signing::plain_payload(&self.player_id, salt, millis, text),
        };
        let mut signature = profile.key.sign(&payload)?;
        if kind == ChatKind::Corrupt {
            signature[255] ^= 0xff;
        }
        self.previous = Some(signature);
        Ok(Some(signature))
    }

    /// Whether a clicked `/line` would carry our signature if sent like a typed one: it has
    /// a message argument, or the command tree that would tell isn't here yet.
    fn click_needs_signature(&self, line: &str) -> bool {
        if !(self.authenticated && self.profile.is_some()) {
            return false;
        }
        let command = line.strip_prefix('/').unwrap_or(line);
        match self.commands.as_ref() {
            None => true,
            Some(tree) => tree
                .signable(command, self.op_level >= 2)
                .is_some_and(|arguments| !arguments.is_empty()),
        }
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
            Some(Command::ClickCommand(text)) => {
                let line = mvmcc_common::clicked_line(&text);
                if self.click_needs_signature(&line) {
                    log::info!("clicked command held back: it would be signed");
                    let frame = self.link.frame;
                    self.emit(Event::CommandHeld {
                        command: line,
                        frame,
                    })
                    .await;
                } else {
                    self.chat(&line, ChatKind::Unsigned).await?;
                }
            }
            Some(Command::Chat(text)) => self.chat(&text, ChatKind::Signed).await?,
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
                    let body = packets::completion_request(id, &text);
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
            #[cfg(feature = "fault-injection")]
            Some(Command::ChatCorrupt(text)) => self.chat(&text, ChatKind::Corrupt).await?,
            #[cfg(feature = "fault-injection")]
            Some(Command::ChatUnsigned(text)) => self.chat(&text, ChatKind::Unsigned).await?,
            #[cfg(feature = "fault-injection")]
            Some(Command::ChatBadAck(text)) => self.chat(&text, ChatKind::BadAck).await?,
            #[cfg(feature = "fault-injection")]
            Some(Command::ChatSkippedIndex(text)) => {
                self.chat(&text, ChatKind::SkippedIndex).await?
            }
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
        if self
            .awaiting_commands
            .is_some_and(|since| since.elapsed() >= COMMANDS_GRACE)
        {
            self.awaiting_commands = None;
            self.flush_queued().await?;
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
            (State::Play, "minecraft:chat_command"),
            (State::Play, "minecraft:client_command"),
            (State::Play, "minecraft:command_suggestion"),
            (State::Play, "minecraft:move_player_status_only"),
            (State::Play, "minecraft:resource_pack"),
        ];
        let heard = [
            "minecraft:system_chat",
            "minecraft:player_chat",
            "minecraft:player_info",
            "minecraft:commands",
            "minecraft:entity_event",
            "minecraft:player_combat_kill",
        ];
        for version in PROTOCOLS {
            for (state, name) in used {
                packet_id(version, state, Direction::Serverbound, name).unwrap();
            }
            for name in heard {
                packet_id(version, State::Play, Direction::Clientbound, name).unwrap();
            }
            if Quirks::of(version).chained {
                packet_id(
                    version,
                    State::Play,
                    Direction::Serverbound,
                    "minecraft:chat_ack",
                )
                .unwrap();
            }
            let types = protocol(version).unwrap().argument_types;
            assert!(types.contains(&"minecraft:message"), "{version}");
            assert!(!english(version).is_empty(), "{version} has no English");
        }
    }

    #[test]
    fn respawns_give_the_game_mode() {
        let mut out = Writer::new();
        out.string("minecraft:overworld");
        out.string("minecraft:overworld");
        out.i64(9);
        out.u8(3);
        assert_eq!(respawn_mode(&out.into_vec()).unwrap(), 3);
        assert!(respawn_mode(&[5]).is_err());
    }
}
