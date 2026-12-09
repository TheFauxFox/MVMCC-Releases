//! Minecraft 26.3 (protocol 777): this version's packets, turned into the shared events
//! and commands of `mvmcc-common`. No other protocol uses anything in here.

mod client_information;
mod conn;
mod fault;
mod packets;

use std::sync::OnceLock;

use mvmcc_chat::{parse_lang, LangTable};
use mvmcc_data::{protocol, Direction, State};

pub use client_information::client_information;
#[cfg(feature = "fault-injection")]
pub use fault::{chat_body, faulted_packet_id};

// The shared items the modules here use, under `crate::`.
use mvmcc_common::{
    capture, dial, offline_uuid, send_status, services, unix_millis, ChatMode, ChatSender,
    ChatSource, ClientSettings, Command, Event, Join, Player, SessionError,
};

pub const PROTOCOL: i32 = 777;

/// This version's own English: keys and their arguments change between versions, so a
/// newer one's must not reach these servers.
fn english() -> &'static LangTable {
    static ENGLISH: OnceLock<LangTable> = OnceLock::new();
    ENGLISH.get_or_init(|| {
        protocol(PROTOCOL)
            .and_then(|p| parse_lang(p.en_us).ok())
            .unwrap_or_default()
    })
}

/// Runs a decoder with this version's English for translation keys.
fn in_english<T>(read: impl FnOnce() -> T) -> T {
    mvmcc_chat::with_english(english(), read)
}

/// Runs one session on an open connection until it ends.
pub async fn run(join: Join) -> Result<(), SessionError> {
    conn::run(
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
pub fn packet_id(state: State, direction: Direction, name: &str) -> Result<i32, SessionError> {
    protocol(PROTOCOL)
        .ok_or_else(|| SessionError::Message(format!("protocol {PROTOCOL} is not compiled in")))?
        .table(state, direction)
        .id(name)
        .map(|id| id as i32)
        .ok_or_else(|| SessionError::Message(format!("no packet id for {name}")))
}
