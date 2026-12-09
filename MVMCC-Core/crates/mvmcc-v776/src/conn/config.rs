//! Configuration-phase packet handling.

use mvmcc_data::State;
use tokio::sync::mpsc;

use super::Conn;
use crate::packets::chat::parse_chat_types;
use crate::{Event, SessionError};

impl Conn {
    pub(super) async fn on_config(
        &mut self,
        id: i32,
        body: &[u8],
        events: &mpsc::Sender<Event>,
    ) -> Result<bool, SessionError> {
        if self.is(id, State::Configuration, "minecraft:disconnect") {
            return self.kicked(body, events).await;
        }
        if self.is(id, State::Configuration, "minecraft:keep_alive") {
            self.echo_keepalive(body).await?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:ping") {
            self.echo_ping(body).await?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:registry_data") {
            match parse_chat_types(body) {
                Ok(Some(types)) => {
                    log::debug!(
                        "chat types: {}",
                        types
                            .iter()
                            .map(|t| t.key.as_str())
                            .collect::<Vec<_>>()
                            .join(" | ")
                    );
                    self.chat_types = types;
                }
                Ok(None) => {}
                Err(err) => log::warn!("could not read the chat type registry: {err}"),
            }
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:select_known_packs") {
            self.send(
                State::Configuration,
                "minecraft:select_known_packs",
                vec![0],
            )
            .await?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:code_of_conduct") {
            self.send(
                State::Configuration,
                "minecraft:accept_code_of_conduct",
                Vec::new(),
            )
            .await?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:cookie_request") {
            self.answer_cookie(State::Configuration, body).await?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:store_cookie") {
            self.store_cookie(body)?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:transfer") {
            self.note_transfer(body)?;
            return Ok(false);
        }
        if self.is(id, State::Configuration, "minecraft:resource_pack_push") {
            self.accept_pack(body).await?;
            return Ok(true);
        }
        if self.is(id, State::Configuration, "minecraft:finish_configuration") {
            self.send(
                State::Configuration,
                "minecraft:finish_configuration",
                Vec::new(),
            )
            .await?;
            log::info!("configuration finished");
            // Stay quiet until a play packet arrives. Velocity still has the
            // configuration queue installed until it has processed this ack,
            // and a play packet sent in that gap is dropped.
            self.state = State::Play;
            return Ok(true);
        }
        Ok(true)
    }
}
