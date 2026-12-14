//! Minecraft 1.20.5 to 26.2 (protocols 766 to 776): this family's packets, turned into
//! the shared events and commands of `mvmcc-common`. No other protocol uses anything in
//! here. Packet ids, English and command argument parsers come from each protocol's
//! data; layout differences are spelled out in [`Quirks`].

mod client_information;
mod conn;
mod fault;
mod packets;

use std::sync::OnceLock;

use mvmcc_chat::{parse_lang, LangTable};
use mvmcc_data::{protocol, Direction, State};

use client_information::client_information;

// The shared items the modules here use, under `crate::`.
use mvmcc_common::{
    capture, dial, offline_uuid, send_status, services, unix_millis, ChatMode, ChatSender,
    ChatSource, ClientSettings, Command, Event, Join, Player, SessionError,
};

/// The protocols spoken here, oldest first.
pub const PROTOCOLS: [i32; 11] = [766, 767, 768, 769, 770, 771, 772, 773, 774, 775, 776];

/// Whether this crate speaks `protocol`.
pub fn speaks(protocol: i32) -> bool {
    PROTOCOLS.contains(&protocol)
}

/// What is laid out differently between the protocols spoken here.
#[derive(Clone, Copy)]
pub(crate) struct Quirks {
    /// From 1.21.2 a teleport leads with its id and carries a velocity.
    pub teleport_velocity: bool,
    /// From 1.21.2 client settings end with how many particles to draw.
    pub particle_setting: bool,
    /// From 1.21.5 the last-seen update with each message ends in a checksum.
    pub chat_checksum: bool,
    /// From 1.21.5 every `player_chat` is numbered, in front.
    pub chat_counter: bool,
    /// From 1.21 a chat type is sent as one more than its registry position, leaving 0
    /// for one written out in the packet.
    pub chat_type_from_one: bool,
    /// From 1.21.5 a team's name tag and collision settings are numbers, not words.
    pub team_enums: bool,
    /// From 26.2 a team's prefix and suffix come before its settings, and its colour
    /// is optional.
    pub team_text_first: bool,
}

impl Quirks {
    pub(crate) fn of(version: i32) -> Self {
        Self {
            teleport_velocity: version >= 768,
            particle_setting: version >= 768,
            chat_checksum: version >= 770,
            chat_counter: version >= 770,
            chat_type_from_one: version >= 767,
            team_enums: version >= 770,
            team_text_first: version >= 776,
        }
    }
}

/// Packets that had another name before 1.21.2.
fn name_in(version: i32, name: &str) -> &str {
    match name {
        "minecraft:login_finished" if version < 768 => "minecraft:game_profile",
        _ => name,
    }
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

/// Runs one session on an open connection until it ends.
pub async fn run(join: Join, version: i32) -> Result<(), SessionError> {
    conn::run(
        version,
        join.stream,
        join.host,
        join.port,
        join.name,
        join.fault,
        join.services,
        join.session,
        join.commands,
        join.events,
    )
    .await
}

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
        .id(name_in(version, name))
        .map(|id| id as i32)
        .ok_or_else(|| SessionError::Message(format!("no packet id for {name}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_protocol_has_its_data() {
        for version in PROTOCOLS {
            let data = protocol(version).unwrap();
            assert!(
                data.argument_types.contains(&"minecraft:message"),
                "{version}"
            );
            assert!(!english(version).is_empty(), "{version} has no English");
            // Both renamed ones, and what a session can't do without.
            for (state, direction, name) in [
                (
                    State::Login,
                    Direction::Clientbound,
                    "minecraft:login_finished",
                ),
                (State::Play, Direction::Clientbound, "minecraft:player_chat"),
                (
                    State::Play,
                    Direction::Clientbound,
                    "minecraft:player_position",
                ),
                (State::Play, Direction::Serverbound, "minecraft:chat"),
            ] {
                packet_id(version, state, direction, name).unwrap();
            }
        }
    }
}
