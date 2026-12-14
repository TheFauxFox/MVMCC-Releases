//! This family's packet layouts, chat apart. Text components are JSON strings.

use std::collections::HashMap;
use std::ops::Range;

use mvmcc_chat::{spans_to_plain, styled_json, Span};
use mvmcc_common::{ChatMode, ChatSender, ClientSettings, MainHand, Player};
use mvmcc_proto::{ProtoError, Reader, Writer};
use serde_json::Value;

/// The longest text component a packet may carry.
pub(crate) const MAX_TEXT: usize = 262_144;
/// What a plugin may send, as plain text, to the older of two logins of one account.
const DUPLICATE_LOGIN: &str = "You logged in from another location";

/// A JSON component as styled spans; the string itself if it isn't JSON.
pub(crate) fn component(text: &str) -> Vec<Span> {
    styled_json(text).unwrap_or_else(|| {
        vec![Span {
            text: text.into(),
            ..Span::default()
        }]
    })
}

/// A chat line and what it was built from.
pub(crate) struct ChatLine {
    pub spans: Vec<Span>,
    /// Set for a player's message, which also sets `content`.
    pub sender: Option<ChatSender>,
    pub content: Option<Range<usize>>,
    /// The chat type's registry name, e.g. `minecraft:msg_command_incoming`.
    pub chat_type: Option<String>,
    pub target: Option<String>,
}

impl ChatLine {
    pub(crate) fn system(spans: Vec<Span>) -> Self {
        Self {
            spans,
            sender: None,
            content: None,
            chat_type: None,
            target: None,
        }
    }
}

/// `disconnect` (login and play). The key is the reason's translation key.
pub(crate) fn disconnect(body: &[u8]) -> (Vec<Span>, Option<String>) {
    let Ok(text) = Reader::new(body).string(MAX_TEXT) else {
        return (component("disconnected"), None);
    };
    let spans = component(&text);
    let key = if spans_to_plain(&spans) == DUPLICATE_LOGIN {
        // Under its newer name, so that reconnecting knows not to fight for the account.
        Some("multiplayer.disconnect.duplicate_login".to_string())
    } else {
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|json| Some(json.get("translate")?.as_str()?.to_string()))
    };
    (spans, key)
}

#[derive(Clone)]
struct Entry {
    name: String,
    display: Option<Vec<Span>>,
}

#[derive(Default)]
pub(crate) struct TabList(HashMap<[u8; 16], Entry>);

impl TabList {
    /// The account name of a listed player.
    pub(crate) fn name_of(&self, id: &[u8; 16]) -> Option<String> {
        self.0.get(id).map(|entry| entry.name.clone())
    }

    /// `player_info`: one action applied to several players.
    pub(crate) fn apply(&mut self, body: &[u8]) -> Result<(), ProtoError> {
        let mut r = Reader::new(body);
        let action = r.varint()?;
        let count = r.varint()?;
        if !(0..=65_536).contains(&count) {
            return Err(ProtoError::OutOfRange);
        }
        let display = |r: &mut Reader<'_>| -> Result<Option<Vec<Span>>, ProtoError> {
            Ok(if r.bool()? {
                Some(component(&r.string(MAX_TEXT)?))
            } else {
                None
            })
        };
        for _ in 0..count {
            let id = r.uuid()?;
            match action {
                0 => {
                    let name = r.string(16 * 4)?;
                    for _ in 0..r.varint()? {
                        r.string(32767)?; // property name
                        r.string(32767)?; // value
                        if r.bool()? {
                            r.string(32767)?; // signature
                        }
                    }
                    r.varint()?; // game mode
                    r.varint()?; // ping
                    let display = display(&mut r)?;
                    // Their chat signing key.
                    if r.bool()? {
                        r.i64()?; // expiry
                        r.byte_array(4096)?; // key
                        r.byte_array(4096)?; // its signature
                    }
                    self.0.insert(id, Entry { name, display });
                }
                1 | 2 => {
                    r.varint()?;
                }
                3 => {
                    let shown = display(&mut r)?;
                    if let Some(entry) = self.0.get_mut(&id) {
                        entry.display = shown;
                    }
                }
                4 => {
                    self.0.remove(&id);
                }
                _ => return Err(ProtoError::OutOfRange),
            }
        }
        Ok(())
    }

    /// Names sorted and de-duplicated, and the same people with their UUIDs.
    pub(crate) fn listed(&self) -> (Vec<String>, Vec<Player>) {
        let shown: HashMap<[u8; 16], Player> = self
            .0
            .iter()
            .map(|(id, entry)| {
                let spans = entry
                    .display
                    .clone()
                    .filter(|spans| !spans_to_plain(spans).is_empty())
                    .unwrap_or_else(|| {
                        vec![Span {
                            text: entry.name.clone(),
                            ..Span::default()
                        }]
                    });
                let name = spans_to_plain(&spans);
                (
                    *id,
                    Player {
                        id: *id,
                        name,
                        spans,
                    },
                )
            })
            .collect();
        let mut players: Vec<Player> = shown.into_values().collect();
        players.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let mut names: Vec<String> = players.iter().map(|player| player.name.clone()).collect();
        names.dedup();
        (names, players)
    }
}

/// `client_information`. At most 16 characters of locale.
pub(crate) fn client_settings(settings: &ClientSettings) -> Vec<u8> {
    let locale = if settings.locale.len() <= 16 {
        settings.locale.as_str()
    } else {
        "en_us"
    };
    let mut out = Writer::new();
    out.string(locale);
    out.u8(8); // view distance
    out.varint(match settings.chat_mode {
        ChatMode::Full => 0,
        ChatMode::CommandsOnly => 1,
        ChatMode::Hidden => 2,
    });
    out.bool(settings.chat_colors);
    out.u8(settings.skin_parts.0 & 0x7f);
    out.varint(match settings.main_hand {
        MainHand::Left => 0,
        MainHand::Right => 1,
    });
    out.bool(false); // text filtering
    out.bool(settings.allow_server_listing);
    out.into_vec()
}

/// Whether a `system_chat` packet is the action bar, which is not chat: type 2 in 1.19,
/// a flag from 1.19.1 (protocol 760).
pub(crate) fn chat_overlay(body: &[u8], version: i32) -> bool {
    let mut r = Reader::new(body);
    r.string(MAX_TEXT).is_ok()
        && match r.varint() {
            Ok(kind) if version >= 760 => kind != 0,
            Ok(kind) => kind == 2,
            Err(_) => false,
        }
}

/// A title or subtitle.
pub(crate) fn title_text(body: &[u8]) -> Option<Vec<Span>> {
    Some(component(&Reader::new(body).string(MAX_TEXT).ok()?))
}

/// The death message of `player_combat_kill`, after the player's and the killer's ids.
pub(crate) fn death_kill(body: &[u8]) -> Option<Vec<Span>> {
    let mut r = Reader::new(body);
    r.varint().ok()?; // player id
    r.i32().ok()?; // killer
    Some(component(&r.string(MAX_TEXT).ok()?))
}

/// `command_suggestion`: a request id and the whole input, with its slash.
pub(crate) fn completion_request(id: i32, text: &str) -> Vec<u8> {
    let text: String = text.chars().take(32_000).collect();
    let mut out = Writer::new();
    out.varint(id);
    out.string(&text);
    out.into_vec()
}

/// A completion reply. `start` and `length` count UTF-16 units of the request.
pub(crate) struct Completions {
    pub id: i32,
    pub start: usize,
    pub length: usize,
    pub matches: Vec<String>,
}

pub(crate) fn completions(body: &[u8]) -> Result<Completions, ProtoError> {
    let mut r = Reader::new(body);
    let id = r.varint()?;
    let start = usize::try_from(r.varint()?).map_err(|_| ProtoError::NegativeLength)?;
    let length = usize::try_from(r.varint()?).map_err(|_| ProtoError::NegativeLength)?;
    let count = r.varint()?;
    if !(0..=4096).contains(&count) {
        return Err(ProtoError::OutOfRange);
    }
    let matches = (0..count)
        .map(|_| {
            let text = r.string(32767)?;
            if r.bool()? {
                r.string(MAX_TEXT)?; // tooltip
            }
            Ok(text)
        })
        .collect::<Result<_, ProtoError>>()?;
    Ok(Completions {
        id,
        start,
        length,
        matches,
    })
}

/// The byte offset `units` UTF-16 units into `text`, or its end.
pub(crate) fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (at, ch) in text.char_indices() {
        if seen >= units {
            return at;
        }
        seen += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_big_players_list_is_applied_not_dropped() {
        // More than one packet's worth on a large network: nothing may be refused.
        let mut w = Writer::new();
        w.varint(4); // remove_player
        w.varint(5000);
        for i in 0..5000u16 {
            let mut id = [0u8; 16];
            id[..2].copy_from_slice(&i.to_be_bytes());
            w.uuid(&id);
        }
        assert!(TabList::default().apply(&w.into_vec()).is_ok());
    }

    #[test]
    fn only_the_hotbar_position_is_an_overlay() {
        let body = |tail: &[u8]| {
            let mut b = vec![2, b'h', b'i'];
            b.extend_from_slice(tail);
            b
        };
        assert!(chat_overlay(&body(&[2]), 759));
        assert!(!chat_overlay(&body(&[1]), 759));
        assert!(!chat_overlay(&body(&[]), 759));
        assert!(!chat_overlay(&[], 759));
        // 1.19.1 and later send a flag.
        assert!(chat_overlay(&body(&[1]), 760));
        assert!(!chat_overlay(&body(&[0]), 760));
    }
    use super::*;

    fn add(players: &mut TabList, id: u8, name: &str) {
        let mut out = Writer::new();
        out.varint(0);
        out.varint(1);
        out.uuid(&[id; 16]);
        out.string(name);
        out.varint(0);
        out.varint(0);
        out.varint(0);
        out.bool(false);
        out.bool(true);
        out.i64(0);
        out.byte_array(&[1]);
        out.byte_array(&[2]);
        players.apply(&out.into_vec()).unwrap();
    }

    #[test]
    fn the_player_list_follows_adds_and_removals() {
        let mut players = TabList::default();
        add(&mut players, 1, "Steve");
        add(&mut players, 2, "Alex");
        assert_eq!(players.listed().0, ["Alex", "Steve"]);
        assert_eq!(players.name_of(&[2; 16]).as_deref(), Some("Alex"));
        let mut out = Writer::new();
        out.varint(4);
        out.varint(1);
        out.uuid(&[2; 16]);
        players.apply(&out.into_vec()).unwrap();
        assert_eq!(players.listed().0, ["Steve"]);
    }

    #[test]
    fn death_messages_follow_the_killer() {
        let mut out = Writer::new();
        out.varint(1);
        out.i32(-1);
        out.string(r#"{"text":"fell"}"#);
        let spans = death_kill(&out.into_vec()).unwrap();
        assert_eq!(spans_to_plain(&spans), "fell");
    }

    #[test]
    fn truncated_packets_are_errors_not_panics() {
        let mut players = TabList::default();
        assert!(players.apply(&[1, 5, 1, 2]).is_err());
        assert!(completions(&[200]).is_err());
        assert!(death_kill(&[2]).is_none());
    }

    #[test]
    fn locales_fit_what_the_server_reads() {
        let with = |locale: &str| {
            let settings = ClientSettings {
                locale: locale.into(),
                ..ClientSettings::default()
            };
            Reader::new(&client_settings(&settings)).string(16).unwrap()
        };
        assert_eq!(with("de_de"), "de_de");
        assert_eq!(with("a_locale_far_too_long"), "en_us");
    }
}
