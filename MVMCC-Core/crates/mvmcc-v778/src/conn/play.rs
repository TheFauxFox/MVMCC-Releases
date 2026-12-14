//! Play-phase packet handling.

use std::time::{Duration, Instant};

use mvmcc_chat::{spans_to_plain, styled_text};
use mvmcc_data::{Direction, State};
use mvmcc_proto::{random_bytes_16, ProtoError, Reader, Writer};
use tokio::sync::mpsc;

use super::Conn;
use crate::packets::board;
use crate::packets::chat::{disguised_chat, player_chat, SeenChat};
use crate::packets::player_info::apply_player_info;
use crate::packets::spawn::spawn_game_mode;
use crate::packets::{brand, read_component_spans};
use crate::{packet_id, send_status, Event, SessionError};

/// How long to wait for the server to confirm our chat session before chatting anyway.
const CHAT_SESSION_GRACE: Duration = Duration::from_secs(3);

impl Conn {
    async fn board_done(&mut self, decoded: Result<(), ProtoError>, events: &mpsc::Sender<Event>) {
        match decoded {
            Ok(()) => self.publish_board(events).await,
            Err(err) => log::debug!("unreadable scoreboard packet: {err}"),
        }
    }

    pub(super) async fn on_play(
        &mut self,
        id: i32,
        body: &[u8],
        events: &mpsc::Sender<Event>,
    ) -> Result<bool, SessionError> {
        if !self.play {
            log::info!("entered play");
            self.play = true;
            self.dead = false;
            self.reset_motion();
            self.board.clear();
            self.bars.clear();
            self.publish_board(events).await;
            self.chat_ready = true;
            self.session_sent = None;
            // The server's list of pending messages starts empty with each entry.
            self.seen_chat = SeenChat::default();
            if self.profile.is_some() && self.authenticated {
                // Every entry into play (join, transfer, or a proxy server switch) starts a
                // new chat session on the server, and the server numbers that session's
                // messages from 0 without being told the index. Do the same, or the first
                // message after a switch is signed with the wrong index and rejected.
                let profile = self.profile.as_mut().expect("profile");
                profile.session = random_bytes_16();
                profile.index = 0;
                log::debug!("sending chat session {}", short_id(&profile.session));
                let body = self.session_update();
                self.send(State::Play, "minecraft:chat_session_update", body)
                    .await?;
                self.chat_ready = false;
                self.session_sent = Some(Instant::now());
            }
            self.send(State::Play, "minecraft:player_loaded", Vec::new())
                .await?;
            send_status(events, "play", self.link.frame).await;
            // Lines typed during the switch wait for the server to confirm the new session
            // (or the grace period). Sent right behind the session update, the first one
            // can be checked before the backend has the session.
            if self.chat_ready {
                self.flush_queued().await?;
            }
        } else if !self.chat_ready
            && self
                .session_sent
                .is_some_and(|sent| sent.elapsed() >= CHAT_SESSION_GRACE)
        {
            // The server never echoed our session (some proxies drop it): send anyway.
            self.chat_ready = true;
            self.flush_queued().await?;
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:disconnect")? {
            return self.kicked(body, events).await;
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:cookie_request",
            )?
        {
            self.answer_cookie(State::Play, body).await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:store_cookie",
            )?
        {
            self.store_cookie(body)?;
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:transfer")? {
            self.note_transfer(body)?;
            return Ok(false);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:start_configuration",
            )?
        {
            self.send(
                State::Play,
                "minecraft:configuration_acknowledged",
                Vec::new(),
            )
            .await?;
            log::info!("server started reconfiguration (switching servers)");
            self.state = State::Configuration;
            self.play = false;
            self.reset_motion();
            self.players.clear();
            self.send(
                State::Configuration,
                "minecraft:client_information",
                crate::client_information(&self.settings),
            )
            .await?;
            self.send(State::Configuration, "minecraft:custom_payload", brand())
                .await?;
            send_status(events, "configuration", self.link.frame).await;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:command_suggestions",
            )?
        {
            self.suggestions(body, events).await;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:entity_event",
            )?
        {
            let mut r = Reader::new(body);
            if let (Ok(entity), Ok(event)) = (r.i32(), r.u8()) {
                if Some(entity) == self.entity_id && (24..=28).contains(&event) {
                    self.op_level = event - 24;
                    log::debug!("operator level {}", self.op_level);
                }
            }
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:commands")? {
            let types =
                mvmcc_data::protocol(crate::version()).map_or(&[][..], |p| p.argument_types);
            self.commands = crate::packets::commands::decode(body, types);
            if self.commands.is_none() {
                log::debug!("command tree not understood; commands go out unsigned");
            }
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:keep_alive")? {
            self.echo_keepalive(body).await?;
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:ping")? {
            self.echo_ping(body).await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:player_position",
            )?
        {
            self.teleport(body).await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:chunk_batch_finished",
            )?
        {
            self.motion.chunks_loaded = true;
            let mut out = Writer::new();
            out.f32(10.0);
            self.send(
                State::Play,
                "minecraft:chunk_batch_received",
                out.into_vec(),
            )
            .await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:resource_pack_push",
            )?
        {
            self.accept_pack(body).await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:player_info_update",
            )?
        {
            if let Ok(initialized) =
                crate::in_english(|| apply_player_info(&mut self.players, body))
            {
                self.publish_players(events).await;
                let ours = initialized
                    .iter()
                    .find(|(id, _)| *id == self.player_id)
                    .map(|(_, session)| *session);
                if let Some(session) = ours {
                    let sent = self.profile.as_ref().map(|profile| profile.session);
                    log::debug!(
                        "server holds chat session {} for us (ours: {})",
                        short_id(&session),
                        sent.as_ref().map_or("none".into(), short_id)
                    );
                }
                if !self.chat_ready && ours.is_some() {
                    self.chat_ready = true;
                    self.flush_queued().await?;
                }
            }
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:player_info_remove",
            )?
        {
            if self.remove_players(body).is_ok() {
                self.publish_players(events).await;
            }
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:set_title_text",
            )?
            || id
                == packet_id(
                    State::Play,
                    Direction::Clientbound,
                    "minecraft:set_subtitle_text",
                )?
        {
            self.show_component(body, events).await;
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:boss_event")? {
            let decoded = crate::in_english(|| board::boss(&mut self.bars, body));
            self.board_done(decoded, events).await;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:set_objective",
            )?
        {
            let decoded = crate::in_english(|| board::objective(&mut self.board, body));
            self.board_done(decoded, events).await;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:set_display_objective",
            )?
        {
            let decoded = board::display(&mut self.board, body);
            self.board_done(decoded, events).await;
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:set_score")? {
            let decoded = crate::in_english(|| board::score(&mut self.board, body));
            self.board_done(decoded, events).await;
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:reset_score")? {
            let decoded = board::reset_score(&mut self.board, body);
            self.board_done(decoded, events).await;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:set_player_team",
            )?
        {
            let decoded = crate::in_english(|| board::team(&mut self.board, body));
            self.board_done(decoded, events).await;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:set_action_bar_text",
            )?
        {
            if let Ok((spans, _)) = crate::in_english(|| styled_text(body)) {
                self.show_overlay(spans, events).await;
            }
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:player_combat_kill",
            )?
        {
            // The death screen's text. Vanilla shows it on the screen, not in chat (the
            // broadcast death message arrives separately as system chat).
            let mut reader = Reader::new(body);
            let message = match reader.varint() {
                Ok(_) => {
                    crate::in_english(|| read_component_spans(&mut reader)).unwrap_or_default()
                }
                Err(_) => Vec::new(),
            };
            log::info!("died: {}", spans_to_plain(&message));
            self.dead = true;
            events
                .send(Event::Died {
                    message,
                    frame: self.link.frame,
                })
                .await
                .ok();
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:set_health")? {
            let mut reader = Reader::new(body);
            if let (Ok(health), Ok(food)) = (reader.f32(), reader.varint()) {
                events
                    .send(Event::Vitals {
                        health,
                        food,
                        frame: self.link.frame,
                    })
                    .await
                    .ok();
                if health <= 0.0 && !self.dead {
                    log::info!("health reached zero");
                    self.dead = true;
                    events
                        .send(Event::Died {
                            message: Vec::new(),
                            frame: self.link.frame,
                        })
                        .await
                        .ok();
                } else if health > 0.0 {
                    self.alive(events).await;
                }
            }
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:respawn")? {
            if let Some(mode) = spawn_game_mode(body, false) {
                self.motion.game_mode = mode;
            }
            // The server places us with a position packet next; until then, don't fall.
            self.motion.have_pos = false;
            self.motion.falling = false;
            self.motion.grounded = false;
            self.motion.vy = 0.0;
            self.alive(events).await;
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:login")? {
            self.entity_id = Reader::new(body).i32().ok();
            self.op_level = 0;
            if let Some(mode) = spawn_game_mode(body, true) {
                log::debug!("game mode {mode}");
                self.motion.game_mode = mode;
            }
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:game_event")? {
            let mut reader = Reader::new(body);
            // Event 3 changes the game mode; its value is the mode id.
            if let (Ok(3), Ok(value)) = (reader.u8(), reader.f32()) {
                log::debug!("game mode {value}");
                self.motion.game_mode = value as i32;
            }
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:player_abilities",
            )?
        {
            if let Ok(flags) = Reader::new(body).u8() {
                self.motion.flying = flags & 0x02 != 0;
                log::debug!("abilities: flying {}", self.motion.flying);
            }
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:system_chat")? {
            if let Ok((spans, used)) = crate::in_english(|| styled_text(body)) {
                log::debug!("system chat: {}", spans_to_plain(&spans));
                if body.get(used).is_some_and(|b| *b != 0) {
                    self.show_overlay(spans, events).await;
                } else {
                    self.show_spans(spans, events).await;
                }
            }
            return Ok(true);
        }
        if id
            == packet_id(
                State::Play,
                Direction::Clientbound,
                "minecraft:disguised_chat",
            )?
        {
            if let Ok(line) = crate::in_english(|| disguised_chat(body, &self.chat_types)) {
                self.show_player_chat(line, events).await;
            }
            return Ok(true);
        }
        if id == packet_id(State::Play, Direction::Clientbound, "minecraft:player_chat")? {
            if let Ok(line) = crate::in_english(|| player_chat(body, &self.chat_types)) {
                self.show_player_chat(line, events).await;
            }
            self.acknowledge_chat(body).await?;
            return Ok(true);
        }
        Ok(true)
    }
}

/// The first 4 bytes of a UUID in hex: enough to tell chat sessions apart in a log.
pub(super) fn short_id(id: &[u8; 16]) -> String {
    id[..4].iter().map(|b| format!("{b:02x}")).collect()
}
