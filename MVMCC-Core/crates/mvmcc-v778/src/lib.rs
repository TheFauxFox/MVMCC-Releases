//! Minecraft 26.4 (protocol 778) onwards: these packets, turned into the shared events
//! and commands of `mvmcc-common`. No other protocol uses anything in here.
//!
//! A later release that only changes packet ids or text is spoken here too: the update
//! pipeline adds its data with `"family": 778`, and no code changes.

mod client_information;
mod conn;
mod fault;
mod key_exchange;
mod packets;

use std::collections::HashMap;
use std::sync::OnceLock;

use mvmcc_chat::{parse_lang, LangTable};
use mvmcc_data::{protocol, Direction, State, NEWEST, PROTOCOLS};

pub use client_information::client_information;
#[cfg(feature = "fault-injection")]
pub use fault::{chat_body, faulted_packet_id};

// The shared items the modules here use, under `crate::`.
use mvmcc_common::{
    capture, dial, offline_uuid, send_status, services, unix_millis, ChatMode, ChatSender,
    ChatSource, ClientSettings, Command, Event, Join, Player, SessionError,
};

/// The first protocol spoken here.
const FAMILY: i32 = 778;

/// Whether this crate speaks `version`.
pub fn speaks(version: i32) -> bool {
    protocol(version).is_some_and(|p| p.family == FAMILY)
}

tokio::task_local! {
    /// The protocol of the session running on this task.
    static VERSION: i32;
}

/// That protocol; outside a session, the newest one.
fn version() -> i32 {
    VERSION.try_with(|v| *v).unwrap_or(NEWEST)
}

/// This version's own English: keys and their arguments change between versions, so a
/// newer one's must not reach these servers.
fn english() -> &'static LangTable {
    static ENGLISH: OnceLock<HashMap<i32, LangTable>> = OnceLock::new();
    static NONE: OnceLock<LangTable> = OnceLock::new();
    ENGLISH
        .get_or_init(|| {
            PROTOCOLS
                .iter()
                .filter(|&&p| speaks(p))
                .filter_map(|&p| Some((p, parse_lang(protocol(p)?.en_us).ok()?)))
                .collect()
        })
        .get(&version())
        .unwrap_or_else(|| NONE.get_or_init(LangTable::default))
}

/// Runs a decoder with this version's English for translation keys.
fn in_english<T>(read: impl FnOnce() -> T) -> T {
    mvmcc_chat::with_english(english(), read)
}

/// Runs one session on an open connection until it ends, speaking `version`.
pub async fn run(join: Join, version: i32) -> Result<(), SessionError> {
    let session = conn::run(
        join.stream,
        join.host,
        join.port,
        join.name,
        join.fault,
        join.services,
        join.session,
        join.commands,
        join.events,
    );
    VERSION.scope(version, session).await
}

/// The id of a packet in this protocol.
pub fn packet_id(state: State, direction: Direction, name: &str) -> Result<i32, SessionError> {
    let version = version();
    protocol(version)
        .ok_or_else(|| SessionError::Message(format!("protocol {version} is not compiled in")))?
        .table(state, direction)
        .id(name)
        .map(|id| id as i32)
        .ok_or_else(|| SessionError::Message(format!("no packet id for {name}")))
}
