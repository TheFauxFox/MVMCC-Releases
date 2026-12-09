//! Login-phase packet handling and encryption handshake.

use mvmcc_auth::join_server;
use mvmcc_data::{Direction, State};
use mvmcc_proto::{AesCfb8Decrypt, AesCfb8Encrypt, Compression, Reader, Writer};
use tokio::sync::mpsc;

use super::Conn;
use crate::key_exchange::{exchange, Offer};
use mvmcc_chat::spans_to_plain;

use crate::packets::{brand, json_component_spans, plain_span};
use crate::services::{fetch_profile, post_join, undashed};
use crate::{packet_id, send_status, Event, SessionError};

/// Bits of the options byte in `apply_options` and `login_finished`.
const ENCRYPTION: u8 = 1;
const COMPRESSION: u8 = 2;

impl Conn {
    pub(super) async fn on_login(
        &mut self,
        id: i32,
        body: &[u8],
        events: &mpsc::Sender<Event>,
    ) -> Result<bool, SessionError> {
        if id
            == packet_id(
                State::Login,
                Direction::Clientbound,
                "minecraft:login_disconnect",
            )?
        {
            let spans = crate::in_english(|| json_component_spans(body))
                .unwrap_or_else(|_| vec![plain_span("login disconnect")]);
            let reason = spans_to_plain(&spans);
            log::warn!("refused at login: {reason}");
            events
                .send(Event::Kicked {
                    reason,
                    spans,
                    key: None,
                    frame: self.link.frame,
                })
                .await
                .ok();
            return Ok(false);
        }
        if id
            == packet_id(
                State::Login,
                Direction::Clientbound,
                "minecraft:setup_compression",
            )?
        {
            // Only the setting: `login_finished` says when compression starts.
            let threshold = Reader::new(body).varint()?;
            self.compression_threshold = Some(threshold);
            log::debug!("compression threshold {threshold}");
            return Ok(true);
        }
        if id == packet_id(State::Login, Direction::Clientbound, "minecraft:key")? {
            return self.answer_key(body).await;
        }
        if id
            == packet_id(
                State::Login,
                Direction::Clientbound,
                "minecraft:apply_options",
            )?
        {
            let options = Reader::new(body).u8()?;
            // Answered in the open: both sides switch once it has crossed.
            self.send(State::Login, "minecraft:options_applied", Vec::new())
                .await?;
            self.apply_options(options)?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Login,
                Direction::Clientbound,
                "minecraft:cookie_request",
            )?
        {
            self.answer_cookie(State::Login, body).await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Login,
                Direction::Clientbound,
                "minecraft:custom_query",
            )?
        {
            let tx = Reader::new(body).varint()?;
            let mut out = Writer::new();
            out.varint(tx);
            out.bool(false);
            self.send(
                State::Login,
                "minecraft:custom_query_answer",
                out.into_vec(),
            )
            .await?;
            return Ok(true);
        }
        if id
            == packet_id(
                State::Login,
                Direction::Clientbound,
                "minecraft:login_finished",
            )?
        {
            log::info!("logged in as {}", self.name);
            self.send(State::Login, "minecraft:login_acknowledged", Vec::new())
                .await?;
            // The options byte ends the packet, after the profile and session id.
            self.apply_options(body.last().copied().unwrap_or_default() & COMPRESSION)?;
            self.state = State::Configuration;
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
        Ok(true)
    }

    /// Turns on what the options byte names, for every packet from here on.
    fn apply_options(&mut self, options: u8) -> Result<(), SessionError> {
        if options & ENCRYPTION != 0 {
            let keys = self.keys.take().ok_or_else(|| {
                SessionError::Message("server turned on encryption without keys".into())
            })?;
            self.link.encrypt = Some(AesCfb8Encrypt::new(&keys.to_server, &keys.iv_to_server)?);
            self.link.decrypt = Some(AesCfb8Decrypt::new(&keys.to_client, &keys.iv_to_client)?);
        }
        if options & COMPRESSION != 0 {
            let threshold = self.compression_threshold.ok_or_else(|| {
                SessionError::Message("server turned on compression without a threshold".into())
            })?;
            self.link.compression = Compression::Threshold(threshold);
        }
        Ok(())
    }

    async fn answer_key(&mut self, body: &[u8]) -> Result<bool, SessionError> {
        if self.access_token.is_none() && self.services.is_none() {
            return Err(SessionError::Auth(
                "server asked for encryption; pass a services URL or a session file".into(),
            ));
        }
        let mut reader = Reader::new(body);
        let salt = reader.i64()?;
        let server_name = reader.string(20)?;
        let server_key = reader.byte_array(128)?;
        let should_authenticate = reader.bool()?;
        if self.profile.is_none() {
            let services = self
                .services
                .clone()
                .ok_or_else(|| SessionError::Auth("online join needs a services URL".into()))?;
            self.profile = Some(
                fetch_profile(&services, &self.name)
                    .await
                    .map_err(|err| SessionError::Auth(err.to_string()))?,
            );
        }
        let (client_key, keys) = exchange(&Offer {
            protocol: crate::version(),
            salt,
            server_name: &server_name,
            server_key: &server_key,
            authenticate: should_authenticate,
            username: &self.name,
        })?;
        if should_authenticate {
            let profile_id = undashed(&self.player_id);
            if let Some(token) = &self.access_token {
                join_server(token, &profile_id, &keys.join_hash)
                    .await
                    .map_err(|err| SessionError::Auth(err.to_string()))?;
            } else {
                let services = self
                    .services
                    .clone()
                    .ok_or_else(|| SessionError::Auth("online join needs a services URL".into()))?;
                post_join(&services, &profile_id, &keys.join_hash)
                    .await
                    .map_err(|err| SessionError::Auth(err.to_string()))?;
            }
            self.authenticated = true;
        }
        let mut out = Writer::new();
        out.byte_array(&client_key);
        out.bytes(&keys.integrity);
        self.keys = Some(keys);
        self.send(State::Login, "minecraft:key", out.into_vec())
            .await?;
        Ok(true)
    }
}
