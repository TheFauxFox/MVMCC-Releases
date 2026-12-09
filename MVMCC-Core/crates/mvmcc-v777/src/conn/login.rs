//! Login-phase packet handling and encryption handshake.

use mvmcc_auth::join_server;
use mvmcc_data::{Direction, State};
use mvmcc_proto::{
    minecraft_hex_digest, random_bytes_16, rsa_pkcs1_encrypt, AesCfb8Decrypt, AesCfb8Encrypt,
    Compression, Reader, Writer,
};
use tokio::sync::mpsc;

use super::Conn;
use mvmcc_chat::spans_to_plain;

use crate::packets::{brand, json_component_spans, plain_span};
use crate::services::{fetch_profile, post_join, undashed};
use crate::{packet_id, send_status, Event, SessionError};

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
                "minecraft:login_compression",
            )?
        {
            let mut r = Reader::new(body);
            let threshold = r.varint()?;
            self.link.compression = Compression::Threshold(threshold);
            log::debug!("compression threshold {threshold}");
            return Ok(true);
        }
        if id == packet_id(State::Login, Direction::Clientbound, "minecraft:hello")? {
            return self.answer_encryption(body).await;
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

    async fn answer_encryption(&mut self, body: &[u8]) -> Result<bool, SessionError> {
        if self.access_token.is_none() && self.services.is_none() {
            return Err(SessionError::Auth(
                "server asked for encryption; pass a services URL or a session file".into(),
            ));
        }
        let mut reader = Reader::new(body);
        let server_id = reader
            .string(20)
            .map_err(|err| SessionError::Message(err.to_string()))?;
        let public_key = reader
            .byte_array(1024)
            .map_err(|err| SessionError::Message(err.to_string()))?;
        let challenge = reader
            .byte_array(1024)
            .map_err(|err| SessionError::Message(err.to_string()))?;
        let should_authenticate = reader
            .bool()
            .map_err(|err| SessionError::Message(err.to_string()))?;
        let secret = random_bytes_16();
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
        let encrypted_secret = rsa_pkcs1_encrypt(&public_key, &secret)?;
        let encrypted_challenge = rsa_pkcs1_encrypt(&public_key, &challenge)?;
        if should_authenticate {
            let mut hashed = Vec::new();
            hashed.extend_from_slice(server_id.as_bytes());
            hashed.extend_from_slice(&secret);
            hashed.extend_from_slice(&public_key);
            let server_hash = minecraft_hex_digest(&hashed);
            let profile_id = undashed(&self.player_id);
            if let Some(token) = &self.access_token {
                join_server(token, &profile_id, &server_hash)
                    .await
                    .map_err(|err| SessionError::Auth(err.to_string()))?;
            } else {
                let services = self
                    .services
                    .clone()
                    .ok_or_else(|| SessionError::Auth("online join needs a services URL".into()))?;
                post_join(&services, &profile_id, &server_hash)
                    .await
                    .map_err(|err| SessionError::Auth(err.to_string()))?;
            }
            self.authenticated = true;
        }
        let mut out = Writer::new();
        out.byte_array(&encrypted_secret);
        out.byte_array(&encrypted_challenge);
        self.send(State::Login, "minecraft:key", out.into_vec())
            .await?;
        self.link.encrypt = Some(AesCfb8Encrypt::new(&secret, &secret)?);
        self.link.decrypt = Some(AesCfb8Decrypt::new(&secret, &secret)?);
        Ok(true)
    }
}
