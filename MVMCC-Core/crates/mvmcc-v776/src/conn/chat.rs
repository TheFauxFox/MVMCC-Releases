//! Outbound chat queueing, signing, and `chat_session_update` payloads.

use mvmcc_data::State;
use mvmcc_proto::{random_bytes_16, Writer};

use super::Conn;
use crate::fault::{offline_chat_body, Fault};
use crate::packets::chat::{
    chat_signature, player_chat_signature, signed_chat_body, signed_command_body, ChatKind,
};
use crate::{unix_millis, SessionError};

/// The longest chat message the server reads, in UTF-16 units.
pub(super) const MAX_CHAT: usize = 256;
/// The longest command it reads (without the slash): past it the packet is refused, and
/// past 8 MiB the session ends.
pub(super) const MAX_COMMAND: usize = 32767;

/// A typed line without what the server disconnects for: control characters and the
/// formatting sign.
fn sendable(text: &str) -> String {
    text.chars()
        .filter(|&c| c >= ' ' && c != '\u{7f}' && c != '\u{a7}')
        .collect()
}

/// The limit a line goes over, if it is chat or a command the server would disconnect us
/// for sending.
pub(super) fn too_long(text: &str) -> Option<usize> {
    let text = sendable(text);
    let text = text.trim();
    let (body, limit) = match text.strip_prefix('/') {
        Some(command) => (command, MAX_COMMAND),
        None => (text, MAX_CHAT),
    };
    (body.encode_utf16().count() > limit).then_some(limit)
}

impl Conn {
    pub(super) async fn flush_queued(&mut self) -> Result<(), SessionError> {
        let queued = std::mem::take(&mut self.queued);
        for (line, kind) in queued {
            self.send_chat_line(&line, kind).await?;
        }
        Ok(())
    }

    pub(super) async fn chat(&mut self, text: &str, kind: ChatKind) -> Result<(), SessionError> {
        if !self.play || !self.chat_ready {
            self.queued.push((text.to_string(), kind));
            return Ok(());
        }
        self.send_chat_line(text, kind).await
    }

    async fn send_chat_line(&mut self, text: &str, kind: ChatKind) -> Result<(), SessionError> {
        let text = sendable(text);
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "fault-injection")]
        let kind = match self.fault {
            Fault::CorruptedSignature => ChatKind::Corrupt,
            Fault::WrongAck => ChatKind::BadAck,
            _ => kind,
        };
        if kind == ChatKind::SkippedIndex {
            if let Some(profile) = self.profile.as_mut() {
                profile.index += 1;
            }
        }
        if let Some(command) = text.strip_prefix('/') {
            if let Some(body) = self.sign_command(command, kind)? {
                return self
                    .send(State::Play, "minecraft:chat_command_signed", body)
                    .await;
            }
            let mut out = Writer::new();
            out.string(command);
            self.send(State::Play, "minecraft:chat_command", out.into_vec())
                .await
        } else if self.profile.is_some() {
            let body = self.sign_chat(text, kind)?;
            self.send(State::Play, "minecraft:chat", body).await
        } else if kind != ChatKind::Signed {
            Err(SessionError::Message(
                "that chat check needs a profile key".into(),
            ))
        } else {
            let mut out = Writer::new();
            out.bytes(&offline_chat_body(
                text,
                unix_millis(),
                self.fault,
                self.quirks().chat_checksum,
            ));
            self.send(State::Play, "minecraft:chat", out.into_vec())
                .await
        }
    }

    fn sign_chat(&mut self, text: &str, kind: ChatKind) -> Result<Vec<u8>, SessionError> {
        if kind == ChatKind::Unsigned {
            let checksum = self.quirks().chat_checksum;
            return Ok(offline_chat_body(
                text,
                unix_millis(),
                Fault::None,
                checksum,
            ));
        }
        let sender = self.player_id;
        let session = self.profile.as_ref().expect("profile").session;
        let index = self.profile.as_ref().expect("profile").index;
        let millis = unix_millis();
        let salt = i64::from_be_bytes(random_bytes_16()[..8].try_into().expect("8 bytes"));
        let payload = chat_signature(&sender, &session, index, salt, millis, text);
        let profile = self.profile.as_mut().expect("profile");
        let mut signature = profile.key.sign(&payload)?;
        if kind == ChatKind::Corrupt {
            signature[255] ^= 0xff;
        }
        log::debug!(
            "signed chat #{index} in session {}",
            super::play::short_id(&session)
        );
        profile.index += 1;
        let offset = if kind == ChatKind::BadAck { 7 } else { 0 };
        let checksum = self.quirks().chat_checksum;
        Ok(signed_chat_body(
            text, millis, salt, &signature, offset, checksum,
        ))
    }

    /// Whether a clicked `/line` would carry our signature if sent like a typed one: it has
    /// a message argument, or the command tree that would tell isn't here yet.
    pub(super) fn click_needs_signature(&self, line: &str) -> bool {
        if self.profile.is_none() {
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

    /// The `chat_command_signed` body for a command with message arguments (`/msg`,
    /// `/say`, `/me`, `/teammsg`), each signed like a chat message with its own index.
    /// `None` sends it unsigned: no profile key, no tree yet, the line doesn't parse,
    /// or nothing in it is signable (as the vanilla client does).
    fn sign_command(
        &mut self,
        command: &str,
        kind: ChatKind,
    ) -> Result<Option<Vec<u8>>, SessionError> {
        if kind == ChatKind::Unsigned || self.profile.is_none() {
            return Ok(None);
        }
        let Some(arguments) = self
            .commands
            .as_ref()
            .and_then(|t| t.signable(command, self.op_level >= 2))
        else {
            return Ok(None);
        };
        if arguments.is_empty() {
            return Ok(None);
        }
        let sender = self.player_id;
        let millis = unix_millis();
        let salt = i64::from_be_bytes(random_bytes_16()[..8].try_into().expect("8 bytes"));
        let profile = self.profile.as_mut().expect("profile");
        let mut signed = Vec::with_capacity(arguments.len());
        for argument in &arguments {
            let payload = chat_signature(
                &sender,
                &profile.session,
                profile.index,
                salt,
                millis,
                &argument.value,
            );
            let mut signature = profile.key.sign(&payload)?;
            if kind == ChatKind::Corrupt {
                signature[255] ^= 0xff;
            }
            log::debug!(
                "signed command argument {} #{} in session {}",
                argument.name,
                profile.index,
                super::play::short_id(&profile.session)
            );
            profile.index += 1;
            signed.push((argument.name.as_str(), signature));
        }
        let offset = if kind == ChatKind::BadAck { 7 } else { 0 };
        let checksum = self.quirks().chat_checksum;
        Ok(Some(signed_command_body(
            command, millis, salt, &signed, offset, checksum,
        )))
    }

    /// Counts a received `player_chat` and sends `chat_ack` when enough have piled up.
    pub(super) async fn acknowledge_chat(&mut self, body: &[u8]) -> Result<(), SessionError> {
        let Ok(Some(signature)) = player_chat_signature(body, self.quirks().chat_counter) else {
            return Ok(());
        };
        let Some(count) = self.seen_chat.received(signature) else {
            return Ok(());
        };
        #[cfg(feature = "fault-injection")]
        if self.fault == Fault::SkippedChatAck {
            return Ok(());
        }
        let mut out = Writer::new();
        out.varint(count);
        self.send(State::Play, "minecraft:chat_ack", out.into_vec())
            .await
    }

    pub(super) fn session_update(&self) -> Vec<u8> {
        let profile = self.profile.as_ref().expect("profile");
        let mut out = Writer::new();
        out.uuid(&profile.session);
        out.i64(profile.expires_ms);
        out.byte_array(profile.key.spki());
        out.byte_array(&profile.certificate);
        out.into_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_and_commands_have_their_own_limits() {
        assert_eq!(too_long(&"a".repeat(MAX_CHAT)), None);
        assert_eq!(too_long(&"a".repeat(MAX_CHAT + 1)), Some(MAX_CHAT));
        // Over the chat limit, still a command the server reads.
        assert_eq!(too_long(&format!("/{}", "a".repeat(1000))), None);
        assert_eq!(too_long(&format!("/{}", "a".repeat(MAX_COMMAND))), None);
        assert_eq!(
            too_long(&format!("/{}", "a".repeat(MAX_COMMAND + 1))),
            Some(MAX_COMMAND)
        );
    }
}
