//! `player_info_update` packet decoder and tab-list player state.

use std::collections::HashMap;

use mvmcc_chat::{spans_to_plain, Span};
use mvmcc_proto::{ProtoError, Reader};

use super::{plain_span, read_component_spans};
use crate::Player;

pub(crate) struct TabPlayer {
    pub name: String,
    pub spans: Vec<Span>,
    pub listed: bool,
}

/// The listed players, sorted by name. `players` has one entry per UUID: two
/// people can share a display name (nicks), and both stay listed. `names` is the
/// same list as plain names, de-duplicated.
pub(crate) fn listed_players(tab: &HashMap<[u8; 16], TabPlayer>) -> (Vec<String>, Vec<Player>) {
    let mut players: Vec<Player> = tab
        .iter()
        .filter(|(_, player)| player.listed && !player.name.is_empty())
        .map(|(id, player)| Player {
            id: *id,
            name: player.name.clone(),
            spans: player.spans.clone(),
        })
        .collect();
    players.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    let mut names: Vec<String> = players.iter().map(|player| player.name.clone()).collect();
    names.dedup();
    (names, players)
}

/// A player id and the chat session id the server holds for them.
pub(crate) type ChatSessionOf = ([u8; 16], [u8; 16]);

/// Applies a `player_info_update` and returns the players whose chat session was
/// initialized by it, each with the session id the server now holds for them.
pub(crate) fn apply_player_info(
    players: &mut HashMap<[u8; 16], TabPlayer>,
    body: &[u8],
) -> Result<Vec<ChatSessionOf>, ProtoError> {
    let mut chat_ready = Vec::new();
    let mut reader = Reader::new(body);
    let actions = reader.u8()? as u32;
    let count = reader.varint()?;
    if !(0..=65_536).contains(&count) {
        return Err(ProtoError::OutOfRange);
    }
    for _ in 0..count {
        let id = reader.uuid()?;
        let entry = players.entry(id).or_insert(TabPlayer {
            name: String::new(),
            spans: Vec::new(),
            listed: true,
        });
        if actions & 1 != 0 {
            let base = reader.string(16)?;
            entry.name = base.clone();
            entry.spans = if base.is_empty() {
                Vec::new()
            } else {
                vec![plain_span(base)]
            };
            let properties = reader.varint()?;
            if !(0..=64).contains(&properties) {
                return Err(ProtoError::OutOfRange);
            }
            for _ in 0..properties {
                let _name = reader.string(64)?;
                let _value = reader.string(32767)?;
                if reader.bool()? {
                    let _signature = reader.string(32767)?;
                }
            }
        }
        if actions & 2 != 0 && reader.bool()? {
            chat_ready.push((id, reader.uuid()?));
            let _expires = reader.i64()?;
            let _key = reader.byte_array(4096)?;
            let _signature = reader.byte_array(4096)?;
        }
        if actions & 4 != 0 {
            let _game_mode = reader.varint()?;
        }
        if actions & 8 != 0 {
            entry.listed = reader.bool()?;
        }
        if actions & 16 != 0 {
            let _latency = reader.varint()?;
        }
        if actions & 32 != 0 && reader.bool()? {
            let display_spans = read_component_spans(&mut reader)?;
            let display = spans_to_plain(&display_spans);
            if !display.is_empty() {
                // The name stays the account's: whispers, completion and the ignore
                // list go by it. Only an entry without one is named by what it shows.
                if entry.name.is_empty() {
                    entry.name = display;
                }
                entry.spans = display_spans;
            }
        }
        if actions & 64 != 0 {
            let _order = reader.varint()?;
        }
        if actions & 128 != 0 {
            let _hat = reader.bool()?;
        }
    }
    Ok(chat_ready)
}

#[cfg(test)]
mod tests {
    use mvmcc_proto::Writer;

    use super::*;

    #[test]
    fn a_display_name_is_shown_but_does_not_rename_the_player() {
        let mut players = HashMap::new();
        let mut w = Writer::new();
        w.u8(1 | 32);
        w.varint(1);
        w.uuid(&[1; 16]);
        w.string("Faux");
        w.varint(0);
        w.bool(true);
        w.u8(8); // a string tag as the display name
        w.i16(13);
        w.bytes(b"Member | Faux");
        apply_player_info(&mut players, &w.into_vec()).unwrap();
        let player = &players[&[1; 16]];
        assert_eq!(player.name, "Faux");
        assert_eq!(spans_to_plain(&player.spans), "Member | Faux");
    }

    fn tab_player(name: &str) -> TabPlayer {
        TabPlayer {
            name: name.into(),
            spans: Vec::new(),
            listed: true,
        }
    }

    #[test]
    fn a_big_players_list_is_applied_not_dropped() {
        // More than one packet's worth on a large network: nothing may be refused.
        let mut w = Writer::new();
        w.u8(16); // update_latency
        w.varint(5000);
        for i in 0..5000u16 {
            let mut id = [0u8; 16];
            id[..2].copy_from_slice(&i.to_be_bytes());
            w.uuid(&id);
            w.varint(30);
        }
        let mut players = HashMap::new();
        assert!(apply_player_info(&mut players, &w.into_vec()).is_ok());
        assert_eq!(players.len(), 5000);
    }

    #[test]
    fn players_sharing_a_display_name_are_both_listed() {
        // Two nicked players with the same display name, plus one other and one unlisted.
        let tab = HashMap::from([
            ([1; 16], tab_player("[AFK] ~Faux")),
            ([2; 16], tab_player("[AFK] ~Faux")),
            ([3; 16], tab_player("InModeration")),
            (
                [4; 16],
                TabPlayer {
                    listed: false,
                    ..tab_player("Hidden")
                },
            ),
        ]);
        let (names, players) = listed_players(&tab);
        let ids: Vec<_> = players.iter().map(|player| player.id).collect();
        assert_eq!(ids, [[3; 16], [1; 16], [2; 16]]);
        assert_eq!(names, ["InModeration", "[AFK] ~Faux"]);
    }

    #[test]
    fn player_info_reports_initialized_chat_sessions() {
        let me = [7; 16];
        let mut body = Writer::new();
        body.u8(2); // INITIALIZE_CHAT only
        body.varint(2);
        body.uuid(&me);
        body.bool(true);
        body.uuid(&[1; 16]);
        body.i64(0);
        body.varint(3);
        body.bytes(&[1, 2, 3]);
        body.varint(2);
        body.bytes(&[4, 5]);
        body.uuid(&[9; 16]);
        body.bool(false); // a player without a chat session
        let mut players = HashMap::new();
        let ready = apply_player_info(&mut players, &body.into_vec()).unwrap();
        assert_eq!(
            ready.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![me]
        );
    }

    #[test]
    fn player_info_lists_the_added_name() {
        let mut body = Writer::new();
        body.u8(1);
        body.varint(1);
        body.uuid(&[0; 16]);
        body.string("Steve");
        body.varint(0);
        let mut players = HashMap::new();
        apply_player_info(&mut players, &body.into_vec()).unwrap();
        let names: Vec<_> = players
            .values()
            .map(|player| player.name.as_str())
            .collect();
        assert_eq!(names, ["Steve"]);
    }
}
