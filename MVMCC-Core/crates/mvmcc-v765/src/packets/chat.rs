//! Chat packets: `registry_data` (`minecraft:chat_type`), `player_chat`,
//! `disguised_chat`, and signed serverbound `chat` payloads.

use std::ops::Range;

use mvmcc_chat::{format_translation_marked, spans_to_plain, Span};
use mvmcc_proto::{read_nameless, Nbt, ProtoError, Reader, Writer};

use super::{plain_span, read_component_spans};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatKind {
    Signed,
    Corrupt,
    Unsigned,
    BadAck,
    /// Signed with the message index after the one due.
    SkippedIndex,
}

/// What a chat-type decoration puts in each `%s` slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChatParam {
    Sender,
    Target,
    Content,
}

/// One entry of the server's `minecraft:chat_type` registry: the translation (or
/// custom format string) and which values it takes, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatType {
    /// The registry id, e.g. `minecraft:msg_command_incoming`.
    pub id: String,
    pub key: String,
    pub params: Vec<ChatParam>,
}

fn chat_type(key: &str, params: &[ChatParam]) -> ChatType {
    ChatType {
        id: String::new(),
        key: key.into(),
        params: params.to_vec(),
    }
}

/// The vanilla decoration for a registry entry, used when the server sent the entry
/// without data (it relies on the built-in data pack).
fn vanilla_chat_type(id: &str) -> ChatType {
    use ChatParam::{Content, Sender, Target};
    match id.trim_start_matches("minecraft:") {
        "emote_command" => chat_type("chat.type.emote", &[Sender, Content]),
        "msg_command_incoming" => {
            chat_type("commands.message.display.incoming", &[Sender, Content])
        }
        "msg_command_outgoing" => {
            chat_type("commands.message.display.outgoing", &[Target, Content])
        }
        "say_command" => chat_type("chat.type.announcement", &[Sender, Content]),
        "team_msg_command_incoming" => chat_type("chat.type.team.text", &[Target, Sender, Content]),
        "team_msg_command_outgoing" => chat_type("chat.type.team.sent", &[Target, Sender, Content]),
        _ => chat_type("chat.type.text", &[Sender, Content]),
    }
}

fn nbt_field<'a>(fields: &'a [(String, Nbt)], name: &str) -> Option<&'a Nbt> {
    fields.iter().find(|(key, _)| key == name).map(|(_, v)| v)
}

fn chat_type_from_nbt(nbt: &Nbt) -> Option<ChatType> {
    let Nbt::Compound(root) = nbt else {
        return None;
    };
    let Nbt::Compound(chat) = nbt_field(root, "chat")? else {
        return None;
    };
    let Nbt::String(key) = nbt_field(chat, "translation_key")? else {
        return None;
    };
    let params = match nbt_field(chat, "parameters") {
        Some(Nbt::List(items)) => items
            .iter()
            .filter_map(|item| match item {
                Nbt::String(name) => match name.as_str() {
                    "sender" => Some(ChatParam::Sender),
                    "target" => Some(ChatParam::Target),
                    "content" => Some(ChatParam::Content),
                    _ => None,
                },
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(ChatType {
        id: String::new(),
        key: key.clone(),
        params,
    })
}

/// Reads a `registry_data` packet, which holds every registry in one compound. Returns
/// the chat types in registry order; a chat packet refers to them by position.
pub(crate) fn parse_chat_types(body: &[u8]) -> Result<Option<Vec<ChatType>>, ProtoError> {
    let (registries, _) = read_nameless(body)?;
    let Nbt::Compound(registries) = &registries else {
        return Ok(None);
    };
    let Some(Nbt::Compound(registry)) = nbt_field(registries, "minecraft:chat_type") else {
        return Ok(None);
    };
    let Some(Nbt::List(entries)) = nbt_field(registry, "value") else {
        return Ok(None);
    };
    let mut types: Vec<(i32, ChatType)> = entries
        .iter()
        .filter_map(|entry| {
            let Nbt::Compound(entry) = entry else {
                return None;
            };
            let Nbt::String(id) = nbt_field(entry, "name")? else {
                return None;
            };
            let Nbt::Int(position) = nbt_field(entry, "id")? else {
                return None;
            };
            let mut chat_type = nbt_field(entry, "element")
                .and_then(chat_type_from_nbt)
                .unwrap_or_else(|| vanilla_chat_type(id));
            chat_type.id = id.clone();
            Some((*position, chat_type))
        })
        .collect();
    types.sort_by_key(|(position, _)| *position);
    Ok(Some(types.into_iter().map(|(_, entry)| entry).collect()))
}

/// A player's chat line as the client shows it, plus what it was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Decorated {
    pub spans: Vec<Span>,
    /// The sender's UUID (`player_chat` only).
    pub sender_id: Option<[u8; 16]>,
    /// The sender component the server sent (a display name, maybe with a rank).
    pub sender: Option<Vec<Span>>,
    /// The other party, for formats that name one (`/msg` echoes, `/teammsg`).
    pub target: Option<Vec<Span>>,
    /// Where the message itself sits in the line's plain text (byte range). `None` when
    /// the format doesn't place it (the server baked the whole line into the sender).
    pub content: Option<Range<usize>>,
    /// The chat type's registry id (`minecraft:chat`, `minecraft:msg_command_incoming`,
    /// a plugin's own); `None` for a line sent without one.
    pub chat_type: Option<String>,
}

/// Vanilla's chat-type registry, in order: what a holder means when the server never
/// sent the registry (or sent it without this entry).
const VANILLA_CHAT_TYPES: [&str; 7] = [
    "minecraft:chat",
    "minecraft:say_command",
    "minecraft:msg_command_incoming",
    "minecraft:msg_command_outgoing",
    "minecraft:team_msg_command_incoming",
    "minecraft:team_msg_command_outgoing",
    "minecraft:emote_command",
];

/// The registry id of chat type `holder` (1-based; 0 means none).
fn chat_type_id(types: &[ChatType], holder: i32) -> Option<String> {
    let index = usize::try_from(holder - 1).ok()?;
    match types.get(index) {
        Some(entry) if !entry.id.is_empty() => Some(entry.id.clone()),
        _ => VANILLA_CHAT_TYPES.get(index).map(|id| (*id).to_string()),
    }
}

impl Decorated {
    /// A line whose whole text is the message: no decoration.
    fn bare(content: Vec<Span>, sender_id: Option<[u8; 16]>) -> Self {
        let len = spans_to_plain(&content).len();
        Self {
            spans: content,
            sender_id,
            sender: None,
            target: None,
            content: Some(0..len),
            chat_type: None,
        }
    }
}

/// Builds the chat line the way the client does: the registry entry's format with the
/// sender, target and content slotted in. Without a matching entry it falls back to the
/// vanilla layout for that registry position. Also returns where the content landed.
pub(crate) fn decorate_chat(
    types: &[ChatType],
    holder: i32,
    sender: Vec<Span>,
    target: Option<Vec<Span>>,
    content: Vec<Span>,
) -> (Vec<Span>, Option<Range<usize>>) {
    let entry = usize::try_from(holder - 1).ok().and_then(|i| types.get(i));
    let Some(entry) = entry else {
        return decorate_vanilla(holder, sender, target, content);
    };
    let Some(mark) = entry.params.iter().position(|p| *p == ChatParam::Content) else {
        let args: Vec<Vec<Span>> = entry
            .params
            .iter()
            .map(|param| match param {
                ChatParam::Sender => sender.clone(),
                ChatParam::Target => target.clone().unwrap_or_default(),
                ChatParam::Content => content.clone(),
            })
            .collect();
        return (
            format_translation_marked(&entry.key, &args, usize::MAX).0,
            None,
        );
    };
    let args: Vec<Vec<Span>> = entry
        .params
        .iter()
        .map(|param| match param {
            ChatParam::Sender => sender.clone(),
            ChatParam::Target => target.clone().unwrap_or_default(),
            ChatParam::Content => content.clone(),
        })
        .collect();
    format_translation_marked(&entry.key, &args, mark)
}

/// Vanilla registry order, for servers whose chat types we never saw.
fn decorate_vanilla(
    holder: i32,
    sender: Vec<Span>,
    target: Option<Vec<Span>>,
    content: Vec<Span>,
) -> (Vec<Span>, Option<Range<usize>>) {
    let name = match holder {
        4 => target.unwrap_or(sender),
        _ => sender,
    };
    let content_len = spans_to_plain(&content).len();
    // Every vanilla layout ends with the content.
    let spans = decorate_vanilla_spans(holder, name, content);
    let total = spans_to_plain(&spans).len();
    (spans, Some(total - content_len..total))
}

fn decorate_vanilla_spans(holder: i32, name: Vec<Span>, content: Vec<Span>) -> Vec<Span> {
    if spans_to_plain(&name).is_empty() {
        return content;
    }
    match holder {
        2 => {
            let mut v = vec![plain_span("[")];
            v.extend(name);
            v.push(plain_span("] "));
            v.extend(content);
            v
        }
        3 => {
            let mut v = name;
            v.push(plain_span(" whispers to you: "));
            v.extend(content);
            v
        }
        4 => {
            let mut v = vec![plain_span("You whisper to ")];
            v.extend(name);
            v.push(plain_span(": "));
            v.extend(content);
            v
        }
        7 => {
            let mut v = vec![plain_span("* ")];
            v.extend(name);
            v.push(plain_span(" "));
            v.extend(content);
            v
        }
        _ => wrap_chat_spans(name, content),
    }
}

fn wrap_chat_spans(name: Vec<Span>, message: Vec<Span>) -> Vec<Span> {
    let plain_name = spans_to_plain(&name);
    if plain_name.is_empty() {
        return message;
    }
    let mut out = Vec::with_capacity(name.len() + message.len() + 2);
    if plain_name.starts_with('<') && plain_name.ends_with('>') {
        out.extend(name);
        out.push(plain_span(" "));
    } else {
        out.push(plain_span("<"));
        out.extend(name);
        out.push(plain_span("> "));
    }
    out.extend(message);
    out
}

fn read_target(r: &mut Reader<'_>) -> Option<Vec<Span>> {
    if r.bool().ok()? {
        read_component_spans(r).ok()
    } else {
        None
    }
}

/// Vanilla's client acknowledges once more than this many messages are unacknowledged.
const ACK_AFTER: i32 = 64;

/// Counts the signed messages received, to tell the server we have them. It keeps
/// every one it sent pending until then, and disconnects past 4096.
#[derive(Default)]
pub(crate) struct SeenChat {
    unacknowledged: i32,
    last: Option<[u8; 256]>,
}

impl SeenChat {
    /// Records a signature. Returns the count to send in `chat_ack` when one is due.
    pub(crate) fn received(&mut self, signature: [u8; 256]) -> Option<i32> {
        // Client and server both count a repeat of the previous signature (the two
        // copies of a whisper to yourself) once. Counting it twice would acknowledge
        // more than the server holds, which is a kick too.
        if self.last == Some(signature) {
            return None;
        }
        self.last = Some(signature);
        self.unacknowledged += 1;
        (self.unacknowledged > ACK_AFTER).then(|| std::mem::take(&mut self.unacknowledged))
    }
}

/// The signature of a `player_chat`, if it is a signed message.
pub(crate) fn player_chat_signature(body: &[u8]) -> Result<Option<[u8; 256]>, ProtoError> {
    let mut r = Reader::new(body);
    let _sender = r.uuid()?;
    let _index = r.varint()?;
    if !r.bool()? {
        return Ok(None);
    }
    let mut signature = [0; 256];
    signature.copy_from_slice(r.bytes(256)?);
    Ok(Some(signature))
}

/// The chat type of a packet, 1-based as [`decorate_chat`] takes it: these versions
/// send its position in the registry.
fn holder_of(sent: i32) -> i32 {
    sent.saturating_add(1)
}

pub(crate) fn player_chat(body: &[u8], types: &[ChatType]) -> Result<Decorated, ProtoError> {
    let mut r = Reader::new(body);
    let sender_id = r.uuid()?;
    let _index = r.varint()?;
    if r.bool()? {
        r.skip(256)?;
    }
    let signed = r.string(256)?;
    let _timestamp = r.i64()?;
    let _salt = r.i64()?;
    let seen = r.varint()?;
    if !(0..=20).contains(&seen) {
        return Err(ProtoError::NegativeLength);
    }
    for _ in 0..seen {
        let id = r.varint()?;
        if id == 0 {
            r.skip(256)?;
        }
    }
    let unsigned = if r.bool()? {
        Some(read_component_spans(&mut r)?)
    } else {
        None
    };
    match r.varint()? {
        0 | 1 => {}
        2 => {
            let longs = r.varint()?;
            if !(0..=16).contains(&longs) {
                return Err(ProtoError::NegativeLength);
            }
            r.skip(longs as usize * 8)?;
        }
        _ => return Err(ProtoError::NegativeLength),
    }
    let holder = holder_of(r.varint()?);
    let message = unsigned
        .filter(|spans| !spans_to_plain(spans).is_empty())
        .unwrap_or_else(|| {
            if signed.is_empty() {
                Vec::new()
            } else {
                vec![plain_span(signed)]
            }
        });
    if holder == 0 {
        return Ok(Decorated::bare(message, Some(sender_id)));
    }
    let name = read_component_spans(&mut r)?;
    let target = read_target(&mut r);
    log::debug!(
        "player chat: type {holder}, sender {:?}, target {:?}, content {:?}",
        spans_to_plain(&name),
        target.as_ref().map(|t| spans_to_plain(t)),
        spans_to_plain(&message),
    );
    let (spans, content) = decorate_chat(types, holder, name.clone(), target.clone(), message);
    Ok(Decorated {
        spans,
        sender_id: Some(sender_id),
        sender: Some(name),
        target,
        content,
        chat_type: chat_type_id(types, holder),
    })
}

pub(crate) fn disguised_chat(body: &[u8], types: &[ChatType]) -> Result<Decorated, ProtoError> {
    let mut reader = Reader::new(body);
    let message = read_component_spans(&mut reader)?;
    let Ok(holder) = reader.varint() else {
        return Ok(Decorated::bare(message, None));
    };
    let holder = holder_of(holder);
    if holder == 0 {
        return Ok(Decorated::bare(message, None));
    }
    let Ok(name) = read_component_spans(&mut reader) else {
        return Ok(Decorated::bare(message, None));
    };
    let target = read_target(&mut reader);
    log::debug!(
        "disguised chat: type {holder}, sender {:?}, target {:?}, content {:?}",
        spans_to_plain(&name),
        target.as_ref().map(|t| spans_to_plain(t)),
        spans_to_plain(&message),
    );
    let (spans, content) = decorate_chat(types, holder, name.clone(), target.clone(), message);
    Ok(Decorated {
        spans,
        sender_id: None,
        sender: Some(name),
        target,
        content,
        chat_type: chat_type_id(types, holder),
    })
}

pub(crate) fn chat_signature(
    sender: &[u8; 16],
    session: &[u8; 16],
    index: i32,
    salt: i64,
    millis: i64,
    text: &str,
) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&1i32.to_be_bytes());
    data.extend_from_slice(sender);
    data.extend_from_slice(session);
    data.extend_from_slice(&index.to_be_bytes());
    data.extend_from_slice(&salt.to_be_bytes());
    data.extend_from_slice(&millis.div_euclid(1000).to_be_bytes());
    let bytes = text.as_bytes();
    data.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
    data.extend_from_slice(bytes);
    data.extend_from_slice(&0i32.to_be_bytes());
    data
}

pub(crate) fn signed_chat_body(
    text: &str,
    millis: i64,
    salt: i64,
    signature: &[u8; 256],
    offset: i32,
) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(text);
    out.i64(millis);
    out.i64(salt);
    out.bool(true);
    out.bytes(signature);
    out.varint(offset);
    out.bytes(&[0, 0, 0]);
    out.into_vec()
}

/// Body of `minecraft:chat_command_signed`: the command, time, salt, one signature per
/// message argument (by node name), then the same last-seen update as chat.
pub(crate) fn signed_command_body(
    command: &str,
    millis: i64,
    salt: i64,
    signatures: &[(&str, [u8; 256])],
    offset: i32,
) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(command);
    out.i64(millis);
    out.i64(salt);
    out.varint(signatures.len() as i32);
    for (name, signature) in signatures {
        out.string(name);
        out.bytes(signature);
    }
    out.varint(offset);
    out.bytes(&[0, 0, 0]);
    out.into_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_messages_are_acknowledged_in_batches() {
        let signature = |n: u16| {
            let mut s = [0; 256];
            s[..2].copy_from_slice(&n.to_be_bytes());
            s
        };
        let mut seen = SeenChat::default();
        for n in 0..64 {
            assert_eq!(seen.received(signature(n)), None);
            assert_eq!(seen.received(signature(n)), None, "a repeat counts once");
        }
        assert_eq!(seen.received(signature(64)), Some(65));
        assert_eq!(seen.received(signature(64)), None, "still a repeat");
        for n in 65..129 {
            assert_eq!(seen.received(signature(n)), None);
        }
        assert_eq!(seen.received(signature(129)), Some(65));
    }

    #[test]
    fn only_signed_player_chat_has_a_signature() {
        let mut out = Writer::new();
        out.uuid(&[0; 16]);
        out.varint(0);
        out.bool(true);
        out.bytes(&[7; 256]);
        assert_eq!(player_chat_signature(&out.into_vec()), Ok(Some([7; 256])));
        let unsigned = chat_packet(0, &text_component("Faux"), "hi");
        assert_eq!(player_chat_signature(&unsigned), Ok(None));
    }

    #[test]
    fn signed_command_body_layout() {
        let body = signed_command_body("msg Bob hi", 1_000, -2, &[("message", [7; 256])], 0);
        let mut r = Reader::new(&body);
        assert_eq!(r.string(256).unwrap(), "msg Bob hi");
        assert_eq!(r.i64().unwrap(), 1_000);
        assert_eq!(r.i64().unwrap(), -2);
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(r.string(16).unwrap(), "message");
        assert_eq!(r.bytes(256).unwrap(), &[7; 256][..]);
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.bytes(3).unwrap(), &[0, 0, 0][..]);
        assert_eq!(r.remaining(), 0);
    }

    fn player_chat_text(body: &[u8]) -> Result<String, ProtoError> {
        player_chat(body, &[]).map(|line| spans_to_plain(&line.spans))
    }

    /// The registries as these versions send them: one compound, in which the chat
    /// types are a list of `{name, id, element}`.
    fn custom_chat_type_registry(key: &str, params: &[&str]) -> Vec<u8> {
        fn named(out: &mut Vec<u8>, tag: u8, name: &str) {
            out.push(tag);
            out.extend_from_slice(&(name.len() as u16).to_be_bytes());
            out.extend_from_slice(name.as_bytes());
        }
        fn string(out: &mut Vec<u8>, text: &str) {
            out.extend_from_slice(&(text.len() as u16).to_be_bytes());
            out.extend_from_slice(text.as_bytes());
        }
        let mut out = vec![0x0A];
        named(&mut out, 0x0A, "minecraft:chat_type");
        named(&mut out, 0x09, "value");
        out.push(0x0A);
        out.extend_from_slice(&2i32.to_be_bytes());
        // Listed out of order: the id is what places an entry.
        named(&mut out, 0x08, "name");
        string(&mut out, "minecraft:emote_command");
        named(&mut out, 0x03, "id");
        out.extend_from_slice(&1i32.to_be_bytes());
        out.push(0x00);
        named(&mut out, 0x08, "name");
        string(&mut out, "minecraft:chat");
        named(&mut out, 0x03, "id");
        out.extend_from_slice(&0i32.to_be_bytes());
        named(&mut out, 0x0A, "element");
        named(&mut out, 0x0A, "chat");
        named(&mut out, 0x08, "translation_key");
        string(&mut out, key);
        named(&mut out, 0x09, "parameters");
        out.push(0x08);
        out.extend_from_slice(&(params.len() as i32).to_be_bytes());
        for p in params {
            string(&mut out, p);
        }
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00]);
        out
    }

    fn chat_packet(holder: i32, name: &[u8], content: &str) -> Vec<u8> {
        let mut out = Writer::new();
        out.uuid(&[0; 16]);
        out.varint(0);
        out.bool(false);
        out.string(content);
        out.i64(0);
        out.i64(0);
        out.varint(0);
        out.bool(false);
        out.varint(0);
        out.varint(holder);
        out.bytes(name);
        out.bool(false);
        out.into_vec()
    }

    fn text_component(text: &str) -> Vec<u8> {
        let mut out = vec![0x0A, 0x08, 0x00, 0x04];
        out.extend_from_slice(b"text");
        out.extend_from_slice(&(text.len() as u16).to_be_bytes());
        out.extend_from_slice(text.as_bytes());
        out.push(0x00);
        out
    }

    #[test]
    fn chat_uses_the_servers_decoration() {
        let types = parse_chat_types(&custom_chat_type_registry("%s", &["sender"]))
            .unwrap()
            .unwrap();
        assert_eq!(types.len(), 2);
        assert_eq!(types[1].key, "chat.type.emote");

        // The server's decoration is only the sender, which already carries the line.
        let body = chat_packet(0, &text_component("<~Faux> supperoni"), "supperoni");
        let line = player_chat(&body, &types).unwrap();
        assert_eq!(spans_to_plain(&line.spans), "<~Faux> supperoni");
        assert_eq!(line.content, None, "the format never places the content");

        let types = parse_chat_types(&custom_chat_type_registry(
            "[%s] %s",
            &["sender", "content"],
        ))
        .unwrap()
        .unwrap();
        let body = chat_packet(0, &text_component("Faux"), "hi");
        let line = player_chat(&body, &types).unwrap();
        let plain = spans_to_plain(&line.spans);
        assert_eq!(plain, "[Faux] hi");
        assert_eq!(&plain[line.content.unwrap()], "hi");
        assert_eq!(line.sender_id, Some([0; 16]));
        assert_eq!(spans_to_plain(&line.sender.unwrap()), "Faux");
    }

    #[test]
    fn rank_formats_in_the_template_split_exactly() {
        for (format, line) in [
            (
                "[Rank] %s [Suffix]: %s",
                "[Rank] Faux [Suffix]: hello there",
            ),
            ("||Rank|| %s %s", "||Rank|| Faux hello there"),
            ("{Rank} %s » %s", "{Rank} Faux » hello there"),
        ] {
            let types =
                parse_chat_types(&custom_chat_type_registry(format, &["sender", "content"]))
                    .unwrap()
                    .unwrap();
            let body = chat_packet(0, &text_component("Faux"), "hello there");
            let got = player_chat(&body, &types).unwrap();
            let plain = spans_to_plain(&got.spans);
            assert_eq!(plain, line);
            assert_eq!(&plain[got.content.unwrap()], "hello there", "{format}");
        }
    }

    #[test]
    fn chat_lines_name_their_chat_type() {
        let types = parse_chat_types(&custom_chat_type_registry(
            "[%s] %s",
            &["sender", "content"],
        ))
        .unwrap()
        .unwrap();
        assert_eq!(types[1].id, "minecraft:emote_command");
        let line = player_chat(&chat_packet(1, &text_component("Faux"), "waves"), &types).unwrap();
        assert_eq!(line.chat_type.as_deref(), Some("minecraft:emote_command"));
        // Without the registry, holders mean vanilla's order.
        let line = player_chat(&chat_packet(2, &text_component("Faux"), "psst"), &[]).unwrap();
        assert_eq!(
            line.chat_type.as_deref(),
            Some("minecraft:msg_command_incoming")
        );
    }

    #[test]
    fn an_outgoing_whisper_names_its_target() {
        let mut packet = chat_packet(3, &text_component("Faux"), "psst");
        // Swap the "no target" flag at the end for a target component.
        assert_eq!(packet.pop(), Some(0));
        packet.push(1);
        packet.extend_from_slice(&text_component("Steve"));
        let line = player_chat(&packet, &[]).unwrap();
        assert_eq!(
            line.chat_type.as_deref(),
            Some("minecraft:msg_command_outgoing")
        );
        assert_eq!(spans_to_plain(&line.target.unwrap()), "Steve");
    }

    #[test]
    fn vanilla_fallback_layouts_mark_the_content() {
        for holder in [1, 2, 3, 4, 7] {
            let (spans, range) = decorate_chat(
                &[],
                holder,
                vec![plain_span("Faux")],
                None,
                vec![plain_span("yo")],
            );
            assert_eq!(
                &spans_to_plain(&spans)[range.unwrap()],
                "yo",
                "holder {holder}"
            );
        }
    }

    #[test]
    fn other_registries_are_not_chat_types() {
        // A compound with no registry we want, and one that isn't there at all.
        assert!(parse_chat_types(&[0x0A, 0x00]).unwrap().is_none());
    }

    #[test]
    fn player_chat_prefixes_the_sender() {
        let mut out = Writer::new();
        out.uuid(&[0; 16]);
        out.varint(0);
        out.bool(false);
        out.string("hello");
        out.i64(0);
        out.i64(0);
        out.varint(0);
        out.bool(false);
        out.varint(0);
        out.varint(0);
        out.bytes(&[
            0x0A, 0x08, 0x00, 0x04, b't', b'e', b'x', b't', 0x00, 0x05, b'M', b'v', b'm', b'c',
            b'c', 0x00,
        ]);
        out.bool(false);
        assert_eq!(player_chat_text(&out.into_vec()).unwrap(), "<Mvmcc> hello");
    }
}
