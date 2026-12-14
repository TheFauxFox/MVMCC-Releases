//! This family's packet layouts. Text components are JSON strings.

use std::collections::HashMap;
use std::ops::Range;

use mvmcc_chat::{format_translation_marked, spans_to_plain, styled_json, Span};
use mvmcc_common::{ChatMode, ChatSender, ClientSettings, MainHand, Player};
use mvmcc_proto::{ProtoError, Reader, Writer};
use serde_json::Value;

/// The longest text component a packet may carry.
const MAX_TEXT: usize = 262_144;
/// What an older server sends, as plain text, to the older of two logins of one account.
const DUPLICATE_LOGIN: &str = "You logged in from another location";

/// A JSON component as styled spans; the string itself if it isn't JSON.
fn component(text: &str) -> Vec<Span> {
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
    /// The name newer versions give this kind of message, so frontends treat both alike.
    pub chat_type: Option<&'static str>,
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

/// `chat`: the component, then where to show it. It doesn't say who spoke; the
/// translation key of vanilla's own messages does.
/// `me` is our own name.
pub(crate) fn chat(body: &[u8], players: &TabList, me: &str) -> Result<ChatLine, ProtoError> {
    let text = Reader::new(body).string(MAX_TEXT)?;
    let mut line = ChatLine::system(component(&text));
    let Ok(Value::Object(root)) = serde_json::from_str(&text) else {
        return Ok(line);
    };
    let Some(key) = root.get("translate").and_then(Value::as_str) else {
        return Ok(line);
    };
    // Which argument is the message, and which names the other party.
    let chat_type = match key {
        "chat.type.text" => "minecraft:chat",
        "chat.type.emote" => "minecraft:emote_command",
        "chat.type.announcement" => "minecraft:say_command",
        "commands.message.display.incoming" => "minecraft:msg_command_incoming",
        "commands.message.display.outgoing" => "minecraft:msg_command_outgoing",
        _ => return Ok(line),
    };
    let Some([who, said]) = root
        .get("with")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return Ok(line);
    };
    let args: Vec<Vec<Span>> = [who, said]
        .iter()
        .map(|value| match value {
            Value::String(plain) => vec![Span {
                text: plain.clone(),
                ..Span::default()
            }],
            other => component(&other.to_string()),
        })
        .collect();
    let named = spans_to_plain(&args[0]);
    line.content = format_translation_marked(key, &args, 1).1;
    line.chat_type = Some(chat_type);
    if chat_type == "minecraft:msg_command_outgoing" {
        // The argument is who we whispered; the sender is us.
        line.target = Some(named);
        line.sender = Some(ChatSender {
            name: me.into(),
            display: me.into(),
        });
    } else {
        // `insertion` is the account name; the text may be a nickname with a rank.
        let account = who
            .get("insertion")
            .and_then(Value::as_str)
            .filter(|name| players.has(name))
            .map(str::to_string)
            .unwrap_or_else(|| named.clone());
        line.sender = Some(ChatSender {
            name: account,
            display: named,
        });
    }
    Ok(line)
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

/// Whether a `chat` packet is the action bar (position 2), which is not chat.
pub(crate) fn chat_overlay(body: &[u8]) -> bool {
    let mut r = Reader::new(body);
    r.string(MAX_TEXT).is_ok() && r.u8() == Ok(2)
}

/// A title or subtitle (actions 0 and 1); the others only time or clear it.
pub(crate) fn title(body: &[u8]) -> Option<Vec<Span>> {
    let mut r = Reader::new(body);
    if !(0..=1).contains(&r.varint().ok()?) {
        return None;
    }
    Some(component(&r.string(MAX_TEXT).ok()?))
}

/// The death message of a `player_combat` "entity died" event.
pub(crate) fn death(body: &[u8]) -> Option<Vec<Span>> {
    let mut r = Reader::new(body);
    if r.varint().ok()? != 2 {
        return None;
    }
    r.varint().ok()?; // player id
    r.i32().ok()?; // killer
    Some(component(&r.string(MAX_TEXT).ok()?))
}

#[derive(Clone)]
struct Entry {
    name: String,
    display: Option<Vec<Span>>,
}

#[derive(Default)]
pub(crate) struct TabList(HashMap<[u8; 16], Entry>);

impl TabList {
    fn has(&self, name: &str) -> bool {
        self.0.values().any(|entry| entry.name == name)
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
pub(crate) fn client_settings(
    settings: &ClientSettings,
    text_filtering: bool,
    server_listing: bool,
) -> Vec<u8> {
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
    if text_filtering {
        out.bool(false);
    }
    if server_listing {
        out.bool(settings.allow_server_listing);
    }
    out.into_vec()
}

/// A title, subtitle (from 1.17, a packet each).
pub(crate) fn title_text(body: &[u8]) -> Option<Vec<Span>> {
    Some(component(&Reader::new(body).string(MAX_TEXT).ok()?))
}

/// The death message of `player_combat_kill` (from 1.17).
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
        assert!(chat_overlay(&body(&[2])));
        assert!(!chat_overlay(&body(&[1])));
        assert!(!chat_overlay(&body(&[])));
        assert!(!chat_overlay(&[]));
    }
    use super::*;

    fn chat_body(json: &str) -> Vec<u8> {
        let mut out = Writer::new();
        out.string(json);
        out.u8(0);
        out.into_vec()
    }

    fn add(players: &mut TabList, id: u8, name: &str, display: Option<&str>) {
        let mut out = Writer::new();
        out.varint(0);
        out.varint(1);
        out.uuid(&[id; 16]);
        out.string(name);
        out.varint(1);
        out.string("textures");
        out.string("abc");
        out.bool(true);
        out.string("sig");
        out.varint(0);
        out.varint(20);
        out.bool(display.is_some());
        if let Some(display) = display {
            out.string(display);
        }
        players.apply(&out.into_vec()).unwrap();
    }

    #[test]
    fn vanilla_player_chat_names_sender_and_content() {
        let mut players = TabList::default();
        add(&mut players, 1, "Faux", None);
        let json = r#"{"translate":"chat.type.text","with":[{"insertion":"Faux","text":"[Mod] ~F"},"hi there"]}"#;
        let line = chat(&chat_body(json), &players, "Mvmcc").unwrap();
        let plain = spans_to_plain(&line.spans);
        assert_eq!(plain, "<[Mod] ~F> hi there");
        assert_eq!(&plain[line.content.unwrap()], "hi there");
        assert_eq!(line.chat_type, Some("minecraft:chat"));
        let sender = line.sender.unwrap();
        assert_eq!(
            (sender.name.as_str(), sender.display.as_str()),
            ("Faux", "[Mod] ~F")
        );
    }

    #[test]
    fn whispers_keep_their_direction() {
        let players = TabList::default();
        let json = r#"{"translate":"commands.message.display.outgoing","color":"gray","with":[{"text":"Steve"},{"text":"psst"}]}"#;
        let line = chat(&chat_body(json), &players, "Mvmcc").unwrap();
        assert_eq!(spans_to_plain(&line.spans), "You whisper to Steve: psst");
        assert_eq!(line.chat_type, Some("minecraft:msg_command_outgoing"));
        assert_eq!(line.target.as_deref(), Some("Steve"));
        assert_eq!(line.sender.unwrap().name, "Mvmcc");
    }

    #[test]
    fn plugin_text_is_a_system_line() {
        let line = chat(
            &chat_body(r#"{"text":"§a[Faux] hello"}"#),
            &TabList::default(),
            "Mvmcc",
        )
        .unwrap();
        assert!(line.sender.is_none());
        assert_eq!(spans_to_plain(&line.spans), "[Faux] hello");
        assert_eq!(line.spans[0].color, Some(0x55FF55));
    }

    #[test]
    fn the_second_login_kick_is_recognised() {
        let mut out = Writer::new();
        out.string(r#"{"text":"You logged in from another location"}"#);
        let (_, key) = disconnect(&out.into_vec());
        assert_eq!(
            key.as_deref(),
            Some("multiplayer.disconnect.duplicate_login")
        );
    }

    #[test]
    fn the_player_list_follows_adds_renames_and_removals() {
        let mut players = TabList::default();
        add(&mut players, 1, "Steve", None);
        add(&mut players, 2, "Alex", Some(r#"{"text":"[VIP] Alex"}"#));
        assert_eq!(players.listed().0, ["Steve", "[VIP] Alex"]);
        let mut out = Writer::new();
        out.varint(4);
        out.varint(1);
        out.uuid(&[2; 16]);
        players.apply(&out.into_vec()).unwrap();
        assert_eq!(players.listed().0, ["Steve"]);
    }

    #[test]
    fn truncated_packets_are_errors_not_panics() {
        let mut players = TabList::default();
        assert!(players.apply(&[0, 5, 1, 2]).is_err());
        assert!(chat(&[9], &players, "Mvmcc").is_err());
        assert!(completions(&[200]).is_err());
        assert!(death_kill(&[2]).is_none());
        assert!(death(&[2]).is_none());
        assert!(title(&[]).is_none());
    }

    #[test]
    fn locales_fit_what_the_server_reads() {
        let with = |locale: &str| {
            let settings = ClientSettings {
                locale: locale.into(),
                ..ClientSettings::default()
            };
            Reader::new(&client_settings(&settings, false, false))
                .string(16)
                .unwrap()
        };
        assert_eq!(with("de_de"), "de_de");
        assert_eq!(with("a_locale_far_too_long"), "en_us");
    }
}
