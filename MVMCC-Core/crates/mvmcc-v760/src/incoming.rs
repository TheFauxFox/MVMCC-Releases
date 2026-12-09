//! Chat coming in: the server's chat types (in the join packet's registries), and the
//! two layouts of `player_chat`, which refers to them.

use std::ops::Range;

use mvmcc_chat::{format_translation_marked, spans_to_plain, Span};
use mvmcc_common::ChatSender;
use mvmcc_proto::{read_named, Nbt, ProtoError, Reader};

use crate::packets::{component, ChatLine, TabList, MAX_TEXT};
use crate::signing::Seen;

/// One entry of the `minecraft:chat_type` registry: the translation (or the server's own
/// format string) and which values fill it, in order.
pub(crate) struct ChatType {
    id: i32,
    name: String,
    key: String,
    params: Vec<Param>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Param {
    Sender,
    Target,
    Content,
}

fn field<'a>(nbt: &'a Nbt, name: &str) -> Option<&'a Nbt> {
    match nbt {
        Nbt::Compound(fields) => fields.iter().find(|(key, _)| key == name).map(|(_, v)| v),
        _ => None,
    }
}

fn text(nbt: &Nbt) -> Option<&str> {
    match nbt {
        Nbt::String(text) => Some(text),
        _ => None,
    }
}

fn chat_type(entry: &Nbt) -> Option<ChatType> {
    // 1.19 has one type for each kind of whisper, and only sends it to the receiver;
    // 1.19.1 split them by direction. The newer name is what the app looks for.
    let name = match text(field(entry, "name")?)? {
        "minecraft:msg_command" => "minecraft:msg_command_incoming",
        "minecraft:team_msg_command" => "minecraft:team_msg_command_incoming",
        name => name,
    };
    let Nbt::Int(id) = field(entry, "id")? else {
        return None;
    };
    let chat = field(field(entry, "element")?, "chat")?;
    // 1.19 wraps the format in `decoration`.
    let chat = field(chat, "decoration").unwrap_or(chat);
    let params = match field(chat, "parameters") {
        Some(Nbt::List(items)) => items
            .iter()
            .filter_map(|item| match text(item)? {
                "sender" => Some(Param::Sender),
                // `team_name` in 1.19.
                "target" | "team_name" => Some(Param::Target),
                "content" => Some(Param::Content),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(ChatType {
        id: *id,
        name: name.into(),
        key: text(field(chat, "translation_key")?)?.into(),
        params,
    })
}

/// The chat types of a join packet: after the entity id, hardcore flag, two game modes
/// and the world names comes one compound holding every registry.
pub(crate) fn chat_types(join: &[u8]) -> Result<Vec<ChatType>, ProtoError> {
    let mut r = Reader::new(join);
    r.i32()?;
    r.bool()?;
    r.u8()?;
    r.u8()?;
    for _ in 0..r.varint()?.clamp(0, 1024) {
        r.string(32767)?;
    }
    let ((_, registries), _) = read_named(r.rest())?;
    let entries = field(&registries, "minecraft:chat_type").and_then(|r| field(r, "value"));
    Ok(match entries {
        Some(Nbt::List(entries)) => entries.iter().filter_map(chat_type).collect(),
        _ => Vec::new(),
    })
}

/// The line as the client shows it. A type the server never described shows the bare
/// message behind the sender's name.
fn decorate(
    types: &[ChatType],
    type_id: i32,
    sender: Vec<Span>,
    target: Option<Vec<Span>>,
    content: Vec<Span>,
) -> (Vec<Span>, Option<Range<usize>>, Option<String>) {
    let Some(entry) = types.iter().find(|entry| entry.id == type_id) else {
        let args = [sender, content];
        let (spans, range) = format_translation_marked("chat.type.text", &args, 1);
        return (spans, range, None);
    };
    let args: Vec<Vec<Span>> = entry
        .params
        .iter()
        .map(|param| match param {
            Param::Sender => sender.clone(),
            Param::Target => target.clone().unwrap_or_default(),
            Param::Content => content.clone(),
        })
        .collect();
    let mark = entry.params.iter().position(|p| *p == Param::Content);
    let (spans, range) = format_translation_marked(&entry.key, &args, mark.unwrap_or(usize::MAX));
    (spans, range, Some(entry.name.clone()))
}

/// The line, from who spoke, what they said and the type it was said as.
fn line(
    types: &[ChatType],
    players: &TabList,
    sender_id: [u8; 16],
    type_id: i32,
    name: Vec<Span>,
    target: Option<Vec<Span>>,
    message: Vec<Span>,
) -> ChatLine {
    let display = spans_to_plain(&name);
    let (spans, content, chat_type) = decorate(types, type_id, name, target.clone(), message);
    let sender = match (players.name_of(&sender_id), display.is_empty()) {
        (Some(name), _) => Some(ChatSender { name, display }),
        (None, false) => Some(ChatSender {
            name: display.clone(),
            display,
        }),
        (None, true) => None,
    };
    ChatLine {
        spans,
        sender,
        content,
        chat_type,
        target: target.map(|spans| spans_to_plain(&spans)),
    }
}

fn optional_component(r: &mut Reader<'_>) -> Result<Option<Vec<Span>>, ProtoError> {
    Ok(if r.bool()? {
        Some(component(&r.string(MAX_TEXT)?))
    } else {
        None
    })
}

/// What the server would have us show, if it sent anything readable of its own.
fn instead(unsigned: Option<Vec<Span>>, signed: impl FnOnce() -> Vec<Span>) -> Vec<Span> {
    unsigned
        .filter(|spans| !spans_to_plain(spans).is_empty())
        .unwrap_or_else(signed)
}

/// A signed message's name for the list of seen ones. System messages carry no signature.
fn seen(sender: [u8; 16], signature: Vec<u8>) -> Option<Seen> {
    (!signature.is_empty()).then_some(Seen { sender, signature })
}

/// 1.19's `player_chat`: the content as a component, then who, when and the signature.
pub(crate) fn player_chat_759(
    body: &[u8],
    types: &[ChatType],
    players: &TabList,
) -> Result<(ChatLine, Option<Seen>), ProtoError> {
    let mut r = Reader::new(body);
    let signed = component(&r.string(MAX_TEXT)?);
    let unsigned = optional_component(&mut r)?;
    let type_id = r.varint()?;
    let sender = r.uuid()?;
    let name = component(&r.string(MAX_TEXT)?);
    let team = optional_component(&mut r)?;
    let _timestamp = r.i64()?;
    let _salt = r.i64()?;
    let signature = r.byte_array(4096)?;
    let message = instead(unsigned, || signed);
    let line = line(types, players, sender, type_id, name, team, message);
    Ok((line, seen(sender, signature)))
}

/// 1.19.1's `player_chat`: the chain header, the signed body, then how to show it.
pub(crate) fn player_chat_760(
    body: &[u8],
    types: &[ChatType],
    players: &TabList,
) -> Result<(ChatLine, Option<Seen>), ProtoError> {
    let mut r = Reader::new(body);
    if r.bool()? {
        r.byte_array(4096)?; // the sender's previous signature
    }
    let sender = r.uuid()?;
    let signature = r.byte_array(4096)?;
    let plain = r.string(256 * 4)?;
    let formatted = optional_component(&mut r)?;
    let _timestamp = r.i64()?;
    let _salt = r.i64()?;
    let count = r.varint()?;
    if !(0..=5).contains(&count) {
        return Err(ProtoError::NegativeLength);
    }
    for _ in 0..count {
        r.uuid()?;
        r.byte_array(4096)?;
    }
    let unsigned = optional_component(&mut r)?;
    // Filtering: nothing, everything, or a mask of the characters.
    if r.varint()? == 2 {
        let longs = r.varint()?;
        if !(0..=16).contains(&longs) {
            return Err(ProtoError::NegativeLength);
        }
        r.skip(longs as usize * 8)?;
    }
    let type_id = r.varint()?;
    let name = component(&r.string(MAX_TEXT)?);
    let target = optional_component(&mut r)?;
    let message = instead(unsigned, || {
        formatted.unwrap_or_else(|| {
            vec![Span {
                text: plain,
                ..Span::default()
            }]
        })
    });
    let line = line(types, players, sender, type_id, name, target, message);
    Ok((line, seen(sender, signature)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mvmcc_proto::Writer;

    fn name(out: &mut Vec<u8>, tag: u8, name: &str) {
        out.push(tag);
        out.extend_from_slice(&(name.len() as u16).to_be_bytes());
        out.extend_from_slice(name.as_bytes());
    }

    fn string(out: &mut Vec<u8>, key: &str, value: &str) {
        name(out, 8, key);
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(value.as_bytes());
    }

    /// A join packet up to its registries, with one chat type, id 3.
    fn join(type_name: &str, decorated: bool) -> Vec<u8> {
        let mut head = Writer::new();
        head.i32(1);
        head.bool(false);
        head.u8(0);
        head.u8(255);
        head.varint(1);
        head.string("minecraft:overworld");
        let mut out = head.into_vec();
        name(&mut out, 10, "");
        name(&mut out, 10, "minecraft:chat_type");
        name(&mut out, 9, "value");
        out.push(10);
        out.extend_from_slice(&1i32.to_be_bytes());
        string(&mut out, "name", type_name);
        name(&mut out, 3, "id");
        out.extend_from_slice(&3i32.to_be_bytes());
        name(&mut out, 10, "element");
        name(&mut out, 10, "chat");
        if decorated {
            name(&mut out, 10, "decoration");
        }
        string(&mut out, "translation_key", "[%s] %s");
        name(&mut out, 9, "parameters");
        out.push(8);
        out.extend_from_slice(&2i32.to_be_bytes());
        for param in ["sender", "content"] {
            out.extend_from_slice(&(param.len() as u16).to_be_bytes());
            out.extend_from_slice(param.as_bytes());
        }
        // Closes chat (and decoration), element, the entry, the registry and the root.
        out.extend_from_slice(&vec![0; if decorated { 6 } else { 5 }]);
        out
    }

    #[test]
    fn chat_in_the_1_19_layout() {
        let types = chat_types(&join("minecraft:msg_command", true)).unwrap();
        let mut out = Writer::new();
        out.string(r#"{"text":"hi"}"#);
        out.bool(false);
        out.varint(3);
        out.uuid(&[1; 16]);
        out.string(r#"{"text":"Faux"}"#);
        out.bool(false);
        out.i64(0);
        out.i64(0);
        out.byte_array(&[7; 256]);
        let (line, seen) = player_chat_759(&out.into_vec(), &types, &TabList::default()).unwrap();
        let plain = spans_to_plain(&line.spans);
        assert_eq!(plain, "[Faux] hi");
        assert_eq!(&plain[line.content.unwrap()], "hi");
        assert_eq!(
            line.chat_type.as_deref(),
            Some("minecraft:msg_command_incoming")
        );
        assert_eq!(seen.unwrap().signature, [7; 256]);
    }

    #[test]
    fn chat_in_the_1_19_1_layout() {
        let types = chat_types(&join("plugin:ranked", false)).unwrap();
        let mut out = Writer::new();
        out.bool(false);
        out.uuid(&[1; 16]);
        out.byte_array(&[]);
        out.string("hi");
        out.bool(false);
        out.i64(0);
        out.i64(0);
        out.varint(1);
        out.uuid(&[2; 16]);
        out.byte_array(&[3; 256]);
        out.bool(false);
        out.varint(0);
        out.varint(3);
        out.string(r#"{"text":"Faux"}"#);
        out.bool(false);
        let (line, seen) = player_chat_760(&out.into_vec(), &types, &TabList::default()).unwrap();
        assert_eq!(spans_to_plain(&line.spans), "[Faux] hi");
        assert_eq!(line.sender.unwrap().name, "Faux");
        assert_eq!(seen, None, "an unsigned message is not acknowledged");
    }

    #[test]
    fn truncated_chat_is_an_error() {
        let players = TabList::default();
        assert!(player_chat_759(&[9; 20], &[], &players).is_err());
        assert!(player_chat_760(&[9; 20], &[], &players).is_err());
        assert!(chat_types(&[0; 3]).is_err());
    }
}
