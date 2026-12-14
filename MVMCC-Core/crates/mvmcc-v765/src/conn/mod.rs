//! Live connection state machine, framing, and shared packet handlers.

mod chat;
mod config;
mod login;
mod motion;
mod play;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use mvmcc_auth::SavedSession;
use mvmcc_chat::{spans_to_plain, with_english, Span};
use mvmcc_common::services::Profile;
use mvmcc_common::Link;
use mvmcc_data::{protocol, Direction, State};
use mvmcc_proto::{random_bytes_16, PlayerKey, ProtoError, Reader, Writer};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use crate::fault::{faulted_packet_id, Fault};
use crate::packets::chat::{ChatKind, ChatType, Decorated, SeenChat};
use crate::packets::player_info::{listed_players, TabPlayer};
use crate::packets::{component_spans, plain_span, reason_key, suggest, with_text_format};
use crate::{offline_uuid, send_status, ChatSender, ChatSource, Command, Event, SessionError};
use motion::{Motion, Pos};

/// How often the debug log notes the connection is still up.
const IDLE_LOG: Duration = Duration::from_secs(5);

/// One game tick (20 per second).
const CLIENT_TICK: Duration = Duration::from_millis(50);

/// How long to keep reading after the server closed the connection on a write.
const DRAIN_AFTER_CLOSE: Duration = Duration::from_secs(2);
/// Silence after which the connection counts as dead, as in vanilla.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

struct Conn {
    version: i32,
    link: Link,
    state: State,
    pos: Pos,
    play: bool,
    /// False between sending `chat_session_update` and the server confirming it
    /// (our own `player_info_update` with a chat session). Chat waits until then,
    /// because a signed message that arrives first is rejected.
    chat_ready: bool,
    session_sent: Option<Instant>,
    queued: Vec<(String, ChatKind)>,
    name: String,
    player_id: [u8; 16],
    access_token: Option<String>,
    fault: Fault,
    services: Option<String>,
    profile: Option<Profile>,
    authenticated: bool,
    cookies: HashMap<String, Vec<u8>>,
    transfer: Option<(String, u16)>,
    players: HashMap<[u8; 16], TabPlayer>,
    board: mvmcc_common::Scoreboard,
    bars: mvmcc_common::BossBars,
    /// The server's `minecraft:chat_type` registry; chat packets index into it.
    chat_types: Vec<ChatType>,
    /// Dead until the server respawns us (a `respawn` packet, or health above zero).
    dead: bool,
    motion: Motion,
    /// The latest suggestion request (id, text), so its reply's range can be mapped back.
    suggest: Option<(i32, String)>,
    /// What `client_information` says; kept across transfers.
    settings: crate::ClientSettings,
    /// The server's command tree, to find the arguments `/text` must sign.
    commands: Option<crate::packets::commands::Tree>,
    /// Our entity id in this world (`login`), to spot our own `entity_event`s.
    entity_id: Option<i32>,
    /// Our operator level (0-4, `entity_event` 24-28); 2 and up may use selectors.
    op_level: u8,
    /// Signed messages received and not yet acknowledged.
    seen_chat: SeenChat,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run(
    version: i32,
    stream: TcpStream,
    host: String,
    port: u16,
    name: String,
    fault: Fault,
    services: Option<String>,
    session: Option<SavedSession>,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
) -> Result<(), SessionError> {
    let player_id = session
        .as_ref()
        .map(|session| session.id)
        .unwrap_or_else(|| offline_uuid(&name));
    let access_token = session.as_ref().map(|session| session.access_token.clone());
    let profile = match &session {
        Some(session) => Some(Profile {
            key: PlayerKey::from_minecraft_pem(&session.private_key_pem)?,
            session: random_bytes_16(),
            expires_ms: session.expires_ms,
            certificate: session.certificate.clone(),
            index: 0,
        }),
        None => None,
    };
    let mut carried_profile = profile;
    let mut carried_cookies = HashMap::new();
    let mut carried_settings = crate::ClientSettings::default();
    let mut carried_capture = crate::capture::Capture::open(&host, port, version);
    let mut current = Some(stream);
    let mut host = host;
    let mut port = port;
    loop {
        let stream = match current.take() {
            Some(stream) => stream,
            None => crate::dial(&mvmcc_common::join_host(&host, port)).await?,
        };
        let mut conn = Conn {
            version,
            link: Link::new(stream, carried_capture.take())?,
            state: State::Handshake,
            pos: Pos::default(),
            play: false,
            chat_ready: true,
            session_sent: None,
            queued: Vec::new(),
            name: name.clone(),
            player_id,
            access_token: access_token.clone(),
            fault,
            services: services.clone(),
            profile: carried_profile.take(),
            authenticated: false,
            cookies: std::mem::take(&mut carried_cookies),
            transfer: None,
            players: HashMap::new(),
            board: mvmcc_common::Scoreboard::default(),
            bars: mvmcc_common::BossBars::default(),
            chat_types: Vec::new(),
            dead: false,
            motion: Motion::new(),
            suggest: None,
            settings: carried_settings.clone(),
            commands: None,
            entity_id: None,
            op_level: 0,
            seen_chat: SeenChat::default(),
        };
        send_status(&events, "connecting", 0).await;
        let mut hello = Writer::new();
        hello.varint(version);
        hello.string(&host);
        hello.i16(port as i16);
        hello.varint(2);
        conn.send(State::Handshake, "minecraft:intention", hello.into_vec())
            .await?;

        let mut login = Writer::new();
        login.string(&name);
        login.uuid(&conn.player_id);
        conn.send(State::Login, "minecraft:hello", login.into_vec())
            .await?;
        conn.state = State::Login;
        send_status(&events, "login", 0).await;
        log::info!("connecting to {host}:{port} as {name} (protocol {version})");

        // A steady heartbeat in the debug log: if a connection goes quiet, these lines
        // show whether packets stopped arriving or we stopped answering.
        let mut idle = tokio::time::interval_at(tokio::time::Instant::now() + IDLE_LOG, IDLE_LOG);
        idle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // The vanilla client ends every game tick with `client_tick_end`. Besides telling
        // the server the tick is over, it is a steady stream of traffic: proxies such as
        // Velocity drop a client that sends nothing for 30 seconds.
        let mut tick_end = tokio::time::interval(CLIENT_TICK);
        tick_end.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let step = tokio::select! {
                frame = conn.read_frame() => match frame {
                    Ok(frame) => conn.handle_frame(frame.id, &frame.body, &events).await,
                    Err(err) => Err(err),
                },
                cmd = commands.recv() => conn.command(cmd, &events).await,
                _ = idle.tick() => {
                    let top = conn.top_inbound();
                    log::debug!(
                        "{:?}: {} packets in, {} out, last packet in {:.1}s ago; inbound: {top}",
                        conn.state,
                        conn.link.frame,
                        conn.link.sent,
                        conn.link.last_read.elapsed().as_secs_f32(),
                    );
                    Ok(true)
                }
                _ = tick_end.tick() => match conn.physics_tick().await {
                    // Vanilla gives up after 30 s without a packet; servers send a
                    // keep-alive every 15 s, so silence this long means the link is dead.
                    Ok(()) if conn.link.last_read.elapsed() > READ_TIMEOUT => {
                        Err(SessionError::TimedOut(format!(
                            "no data from the server for {} s",
                            READ_TIMEOUT.as_secs()
                        )))
                    }
                    Ok(()) => conn.client_tick_end().await.map(|()| true),
                    Err(err) => Err(err),
                },
            };
            match step {
                Ok(true) => {}
                Ok(false) => break,
                // The server closed on us mid-write, usually right after sending a
                // disconnect. That packet may still be unread: report the real reason.
                Err(err) if closed_by_peer(&err) => {
                    if conn.drain_after_close(&events).await {
                        break;
                    }
                    return Err(err);
                }
                Err(err) => return Err(err),
            }
        }
        let redirect = conn.transfer.take();
        carried_profile = conn.profile.take();
        carried_cookies = std::mem::take(&mut conn.cookies);
        carried_settings = std::mem::take(&mut conn.settings);
        carried_capture = conn.link.capture.take();
        match redirect {
            Some((next_host, next_port)) => {
                host = next_host;
                port = next_port;
            }
            None => return Ok(()),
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
    /// Runs one command from the handle. `Ok(false)` ends the session.
    async fn command(
        &mut self,
        cmd: Option<Command>,
        events: &mpsc::Sender<Event>,
    ) -> Result<bool, SessionError> {
        match cmd {
            // A dead player has no chat box; vanilla can't send anything until it respawns.
            Some(Command::Chat(_) | Command::ClickCommand(_)) if self.dead => {
                log::debug!("chat refused: we are dead");
                self.show_spans(
                    vec![plain_span("You are dead. Respawn before chatting.")],
                    events,
                )
                .await;
            }
            // Chat hidden in our own settings: vanilla's client keeps plain chat back, and
            // the server would refuse it before reading its signature, so sending it would
            // spend a message index the server never sees and break the next signature.
            // Commands still go out.
            Some(Command::Chat(text))
                if self.settings.chat_mode == crate::ChatMode::Hidden
                    && !text.trim_start().starts_with('/') =>
            {
                log::debug!("chat kept back: chat is hidden in client settings");
                self.show_spans(
                    self.in_english(|| {
                        mvmcc_chat::format_translation("chat.disabled.options", &[])
                    }),
                    events,
                )
                .await;
            }
            // Refused with a note rather than cut or split: a longer message is a kick.
            Some(Command::Chat(text)) if chat::too_long(&text) => {
                let note = format!(
                    "Not sent: this server takes at most {} characters.",
                    chat::MAX_CHAT
                );
                self.show_spans(vec![plain_span(&note)], events).await;
            }
            Some(Command::Respawn) => {
                if self.dead {
                    log::info!("respawning");
                    let mut out = Writer::new();
                    // ServerboundClientCommandPacket.Action: 0 = PERFORM_RESPAWN.
                    out.varint(0);
                    self.send(State::Play, "minecraft:client_command", out.into_vec())
                        .await?;
                } else {
                    log::debug!("respawn ignored: we are alive");
                }
            }
            Some(Command::Suggest { id, text }) => {
                if self.play {
                    let body = suggest::request(id, &text);
                    self.suggest = Some((id, text));
                    self.send(State::Play, "minecraft:command_suggestion", body)
                        .await?;
                } else {
                    log::debug!("suggestion request ignored outside play");
                }
            }
            // The server wrote it, so it never carries our signature (as in vanilla).
            Some(Command::ClickCommand(text)) => {
                let line = mvmcc_common::clicked_line(&text);
                if chat::too_long(&line) {
                    let note = format!(
                        "Not sent: this server takes at most {} characters.",
                        chat::MAX_CHAT
                    );
                    self.show_spans(vec![plain_span(&note)], events).await;
                    return Ok(true);
                }
                if self.click_needs_signature(&line) {
                    log::info!("clicked command held back: it would be signed");
                    events
                        .send(Event::CommandHeld {
                            command: line,
                            frame: self.link.frame,
                        })
                        .await
                        .ok();
                } else {
                    self.chat(&line, ChatKind::Unsigned).await?;
                }
            }
            Some(Command::Chat(text)) => self.chat(&text, ChatKind::Signed).await?,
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
            Some(Command::ClientSettings(settings)) => {
                log::info!(
                    "client settings: locale {}, chat {:?}",
                    settings.locale,
                    settings.chat_mode
                );
                self.settings = settings;
                // Before login_finished the first client_information carries them.
                if matches!(self.state, State::Configuration | State::Play) {
                    let body = crate::client_information(&self.settings);
                    self.send(self.state, "minecraft:client_information", body)
                        .await?;
                }
            }
            Some(Command::Disconnect) | None => {
                self.transfer = None;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Reads what the server sent before it closed. Returns true if that included
    /// a packet that ends the session (a disconnect), which has then been reported.
    async fn drain_after_close(&mut self, events: &mpsc::Sender<Event>) -> bool {
        let deadline = Instant::now() + DRAIN_AFTER_CLOSE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(Ok(frame)) = tokio::time::timeout(left, self.read_frame()).await else {
                return false;
            };
            match self.handle_frame(frame.id, &frame.body, events).await {
                Ok(true) => {}
                Ok(false) => return true,
                Err(_) => return false,
            }
        }
    }

    pub(super) fn packet_id(
        &self,
        state: State,
        direction: Direction,
        name: &str,
    ) -> Result<i32, SessionError> {
        crate::packet_id(self.version, state, direction, name)
    }

    /// Whether `id`, from the server, is this packet. Not every version has every one.
    pub(super) fn is(&self, id: i32, state: State, name: &str) -> bool {
        self.packet_id(state, Direction::Clientbound, name)
            .is_ok_and(|packet| packet == id)
    }

    /// Sends an empty packet that only some versions have.
    pub(super) async fn signal(&mut self, name: &str) -> Result<(), SessionError> {
        if self
            .packet_id(State::Play, Direction::Serverbound, name)
            .is_err()
        {
            return Ok(());
        }
        self.send(State::Play, name, Vec::new()).await
    }

    pub(super) fn quirks(&self) -> crate::Quirks {
        crate::Quirks::of(self.version)
    }

    /// Runs a decoder with this version's English for translation keys.
    pub(super) fn in_english<T>(&self, read: impl FnOnce() -> T) -> T {
        let json = self.quirks().json_text;
        with_english(crate::english(self.version), || {
            with_text_format(json, read)
        })
    }

    pub(super) async fn send(
        &mut self,
        state: State,
        name: &str,
        body: Vec<u8>,
    ) -> Result<(), SessionError> {
        let id = faulted_packet_id(
            self.packet_id(state, Direction::Serverbound, name)?,
            name,
            self.fault,
        );
        #[cfg(feature = "fault-injection")]
        let corrupt_length = self.fault == Fault::BadVarint && name == "minecraft:chat";
        let len = self
            .link
            .send(state, id, &body, |bytes| {
                #[cfg(feature = "fault-injection")]
                if corrupt_length {
                    if let Some(first) = bytes.first_mut() {
                        *first |= 0x80;
                    }
                }
                #[cfg(not(feature = "fault-injection"))]
                let _ = bytes;
            })
            .await?;
        log::trace!("-> {name} ({len} bytes)");
        Ok(())
    }

    async fn read_frame(&mut self) -> Result<mvmcc_proto::Frame, SessionError> {
        self.link.read_frame(self.state).await
    }

    async fn handle_frame(
        &mut self,
        id: i32,
        body: &[u8],
        events: &mpsc::Sender<Event>,
    ) -> Result<bool, SessionError> {
        match self.state {
            State::Login => self.on_login(id, body, events).await,
            State::Configuration => self.on_config(id, body, events).await,
            State::Play => self.on_play(id, body, events).await,
            _ => Ok(true),
        }
    }

    /// The most frequent inbound packets since the last call, for the debug log.
    fn top_inbound(&mut self) -> String {
        let state = self.state;
        let mut counts: Vec<(i32, u32)> = self.link.recent.drain().collect();
        counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let names: Vec<String> = counts
            .iter()
            .take(5)
            .map(|(id, n)| {
                let name = protocol(self.version)
                    .and_then(|p| p.table(state, Direction::Clientbound).name(*id as u32))
                    .unwrap_or("unknown");
                format!("{} x{n}", name.trim_start_matches("minecraft:"))
            })
            .collect();
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    }

    pub(super) fn remove_players(&mut self, body: &[u8]) -> Result<(), ProtoError> {
        let mut reader = Reader::new(body);
        let count = reader.varint()?;
        if !(0..=65_536).contains(&count) {
            return Err(ProtoError::OutOfRange);
        }
        for _ in 0..count {
            self.players.remove(&reader.uuid()?);
        }
        Ok(())
    }

    /// Sends the sidebar and boss bars, when they changed.
    pub(super) async fn publish_board(&mut self, events: &mpsc::Sender<Event>) {
        let frame = self.link.frame;
        if let Some(sidebar) = self.board.update() {
            events.send(Event::Sidebar { sidebar, frame }).await.ok();
        }
        if let Some(bars) = self.bars.update() {
            events.send(Event::BossBars { bars, frame }).await.ok();
        }
    }

    pub(super) async fn publish_players(&self, events: &mpsc::Sender<Event>) {
        let (names, players) = listed_players(&self.players);
        events
            .send(Event::Players {
                names,
                players,
                frame: self.link.frame,
            })
            .await
            .ok();
    }

    /// Reports a `command_suggestions` reply to the latest request; older ones are stale.
    pub(super) async fn suggestions(&self, body: &[u8], events: &mpsc::Sender<Event>) {
        let reply = match self.in_english(|| suggest::reply(body)) {
            Ok(reply) => reply,
            Err(err) => {
                log::debug!("unreadable command_suggestions: {err}");
                return;
            }
        };
        let Some((id, text)) = &self.suggest else {
            return;
        };
        if reply.id != *id {
            log::debug!("stale suggestions {} (latest {id})", reply.id);
            return;
        }
        let start = suggest::utf16_to_byte(text, reply.start);
        let end = suggest::utf16_to_byte(text, reply.start + reply.length).max(start);
        events
            .send(Event::Suggestions {
                id: reply.id,
                start,
                end,
                matches: reply.matches,
                frame: self.link.frame,
            })
            .await
            .ok();
    }

    pub(super) async fn show_component(&self, body: &[u8], events: &mpsc::Sender<Event>) {
        if let Ok(spans) = self.in_english(|| component_spans(body)) {
            self.show_spans(spans, events).await;
        }
    }

    pub(super) async fn alive(&mut self, events: &mpsc::Sender<Event>) {
        if self.dead {
            log::info!("alive again");
            self.dead = false;
            events
                .send(Event::Respawned {
                    frame: self.link.frame,
                })
                .await
                .ok();
        }
    }

    pub(super) async fn show_overlay(&self, spans: Vec<Span>, events: &mpsc::Sender<Event>) {
        let plain = spans_to_plain(&spans);
        events
            .send(Event::Overlay {
                plain,
                spans,
                frame: self.link.frame,
            })
            .await
            .ok();
    }

    pub(super) async fn show_spans(&self, spans: Vec<Span>, events: &mpsc::Sender<Event>) {
        let line = Decorated {
            spans,
            sender_id: None,
            sender: None,
            target: None,
            content: None,
            chat_type: None,
        };
        self.show_chat(line, ChatSource::System, None, events).await;
    }

    /// A `player_chat` / `disguised_chat` line: names the sender (its profile name from
    /// the tab list when the UUID is listed) and where the message sits in the line.
    pub(super) async fn show_player_chat(&self, line: Decorated, events: &mpsc::Sender<Event>) {
        let display = line
            .sender
            .as_deref()
            .map(spans_to_plain)
            .unwrap_or_default();
        let profile = line
            .sender_id
            .and_then(|id| self.players.get(&id))
            .map(|p| p.name.clone());
        let sender = match (profile, display.is_empty()) {
            (Some(name), _) => Some(ChatSender { name, display }),
            (None, false) => Some(ChatSender {
                name: display.clone(),
                display,
            }),
            (None, true) => None,
        };
        self.show_chat(line, ChatSource::Player, sender, events)
            .await;
    }

    async fn show_chat(
        &self,
        line: Decorated,
        source: ChatSource,
        sender: Option<ChatSender>,
        events: &mpsc::Sender<Event>,
    ) {
        let Decorated {
            spans,
            content,
            chat_type,
            target,
            ..
        } = line;
        let target = target.map(|t| spans_to_plain(&t));
        let plain = spans_to_plain(&spans);
        if plain.is_empty() {
            return;
        }
        // Only a range that fits this text, on character boundaries.
        let content = content.filter(|r| {
            r.start <= r.end
                && r.end <= plain.len()
                && plain.is_char_boundary(r.start)
                && plain.is_char_boundary(r.end)
        });
        events
            .send(Event::Chat {
                plain,
                spans,
                source,
                sender,
                content,
                chat_type,
                target,
                frame: self.link.frame,
            })
            .await
            .ok();
    }

    pub(super) async fn kicked(
        &self,
        body: &[u8],
        events: &mpsc::Sender<Event>,
    ) -> Result<bool, SessionError> {
        let spans = self
            .in_english(|| component_spans(body))
            .unwrap_or_else(|_| vec![plain_span("disconnected")]);
        let reason = spans_to_plain(&spans);
        log::warn!("kicked ({:?}): {reason}", self.state);
        events
            .send(Event::Kicked {
                reason,
                spans,
                key: reason_key(body, self.quirks().json_text),
                frame: self.link.frame,
            })
            .await
            .ok();
        Ok(false)
    }

    pub(super) async fn echo_keepalive(&mut self, body: &[u8]) -> Result<(), SessionError> {
        #[cfg(feature = "fault-injection")]
        if self.fault == Fault::SkippedKeepalive {
            return Ok(());
        }
        let id = Reader::new(body).i64()?;
        log::debug!("keepalive {id} received ({:?})", self.state);
        let mut out = Writer::new();
        out.i64(id);
        self.send(self.state, "minecraft:keep_alive", out.into_vec())
            .await?;
        log::debug!("keepalive {id} answered");
        Ok(())
    }

    pub(super) async fn echo_ping(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let id = Reader::new(body).i32()?;
        log::debug!("ping {id} received, answering with pong");
        let mut out = Writer::new();
        out.i32(id);
        self.send(self.state, "minecraft:pong", out.into_vec())
            .await
    }

    /// Reports a pushed resource pack as taken, forced or not, without fetching it:
    /// accepted, downloaded, then successfully loaded.
    pub(super) async fn accept_pack(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let id = if self.quirks().pack_id {
            Some(Reader::new(body).uuid()?)
        } else {
            None
        };
        // Accepted, (from 1.20.3) downloaded, loaded.
        let actions: &[i32] = if id.is_some() { &[3, 4, 0] } else { &[3, 0] };
        // 1 is "declined".
        #[cfg(feature = "fault-injection")]
        let actions = if self.fault == Fault::DeclinedPack {
            &[1]
        } else {
            actions
        };
        for &action in actions {
            let mut out = Writer::new();
            if let Some(id) = &id {
                out.uuid(id);
            }
            out.varint(action);
            self.send(self.state, "minecraft:resource_pack", out.into_vec())
                .await?;
        }
        Ok(())
    }

    pub(super) async fn answer_cookie(
        &mut self,
        state: State,
        body: &[u8],
    ) -> Result<(), SessionError> {
        let key = Reader::new(body).string(32767)?;
        let mut out = Writer::new();
        out.string(&key);
        if let Some(payload) = self.cookies.get(&key) {
            out.bool(true);
            out.byte_array(payload);
        } else {
            out.bool(false);
        }
        self.send(state, "minecraft:cookie_response", out.into_vec())
            .await
    }

    pub(super) fn store_cookie(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let mut reader = Reader::new(body);
        let key = reader.string(32767)?;
        let payload = reader.byte_array(5120)?;
        remember_cookie(&mut self.cookies, key, payload);
        Ok(())
    }

    pub(super) fn note_transfer(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let mut reader = Reader::new(body);
        let host = reader.string(255)?;
        let port = reader.varint()?;
        if !(1..=65535).contains(&port) {
            return Err(SessionError::Message(format!("transfer port {port}")));
        }
        log::info!("server transferred us to {host}:{port}");
        self.transfer = Some((host, port as u16));
        Ok(())
    }
}

/// Most cookies kept (they are carried across transfers); a server that sends more gets
/// the new ones ignored, an existing key is still replaced.
const MAX_COOKIES: usize = 64;

fn remember_cookie(cookies: &mut HashMap<String, Vec<u8>>, key: String, payload: Vec<u8>) {
    if cookies.len() >= MAX_COOKIES && !cookies.contains_key(&key) {
        log::warn!("cookie {key:?} ignored: {MAX_COOKIES} are already stored");
        return;
    }
    cookies.insert(key, payload);
}

#[cfg(test)]
mod cookie_tests {
    use super::*;

    #[test]
    fn cookies_stop_at_a_limit_but_existing_ones_update() {
        let mut cookies = HashMap::new();
        for i in 0..MAX_COOKIES + 10 {
            remember_cookie(&mut cookies, format!("k{i}"), vec![1]);
        }
        assert_eq!(cookies.len(), MAX_COOKIES);
        remember_cookie(&mut cookies, "k0".into(), vec![2]);
        assert_eq!(cookies["k0"], vec![2]);
        assert!(!cookies.contains_key(&format!("k{MAX_COOKIES}")));
    }
}
