//! Chat coming in: the server's chat types (in the join packet's registries), and the
//! two packets that refer to them.

use std::ops::Range;

use mvmcc_chat::{format_translation_marked, spans_to_plain, Span};
use mvmcc_common::ChatSender;
use mvmcc_proto::{read_named, Nbt, ProtoError, Reader};

use crate::packets::{component, ChatLine, TabList, MAX_TEXT};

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
    let name = text(field(entry, "name")?)?;
    let Nbt::Int(id) = field(entry, "id")? else {
        return None;
    };
    let chat = field(field(entry, "element")?, "chat")?;
    let params = match field(chat, "parameters") {
        Some(Nbt::List(items)) => items
            .iter()
            .filter_map(|item| match text(item)? {
                "sender" => Some(Param::Sender),
                "target" => Some(Param::Target),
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

/// The type, sender name and target that end both packets, around `message`.
fn bound(
    r: &mut Reader<'_>,
    types: &[ChatType],
    sender_id: Option<[u8; 16]>,
    message: Vec<Span>,
    players: &TabList,
) -> Result<ChatLine, ProtoError> {
    let type_id = r.varint()?;
    let name = component(&r.string(MAX_TEXT)?);
    let target = if r.bool()? {
        Some(component(&r.string(MAX_TEXT)?))
    } else {
        None
    };
    let display = spans_to_plain(&name);
    let (spans, content, chat_type) = decorate(types, type_id, name, target.clone(), message);
    let account = sender_id.and_then(|id| players.name_of(&id));
    let sender = match (account, display.is_empty()) {
        (Some(name), _) => Some(ChatSender { name, display }),
        (None, false) => Some(ChatSender {
            name: display.clone(),
            display,
        }),
        (None, true) => None,
    };
    Ok(ChatLine {
        spans,
        sender,
        content,
        chat_type,
        target: target.map(|spans| spans_to_plain(&spans)),
    })
}

/// A `player_chat`: the line, and its signature if it is a signed message.
pub(crate) fn player_chat(
    body: &[u8],
    types: &[ChatType],
    players: &TabList,
) -> Result<(ChatLine, Option<[u8; 256]>), ProtoError> {
    let mut r = Reader::new(body);
    let sender = r.uuid()?;
    let _index = r.varint()?;
    let signature = if r.bool()? {
        let mut signature = [0; 256];
        signature.copy_from_slice(r.bytes(256)?);
        Some(signature)
    } else {
        None
    };
    let signed = r.string(256 * 4)?;
    let _timestamp = r.i64()?;
    let _salt = r.i64()?;
    let seen = r.varint()?;
    if !(0..=20).contains(&seen) {
        return Err(ProtoError::NegativeLength);
    }
    for _ in 0..seen {
        // A message already known by number, or its whole signature.
        if r.varint()? == 0 {
            r.skip(256)?;
        }
    }
    // What the server would have us show instead of what was signed.
    let unsigned = if r.bool()? {
        Some(component(&r.string(MAX_TEXT)?))
    } else {
        None
    };
    // Filtering: nothing, everything, or a mask of the characters.
    if r.varint()? == 2 {
        let longs = r.varint()?;
        if !(0..=16).contains(&longs) {
            return Err(ProtoError::NegativeLength);
        }
        r.skip(longs as usize * 8)?;
    }
    let message = unsigned
        .filter(|spans| !spans_to_plain(spans).is_empty())
        .unwrap_or_else(|| {
            vec![Span {
                text: signed,
                ..Span::default()
            }]
        });
    let line = bound(&mut r, types, Some(sender), message, players)?;
    Ok((line, signature))
}

/// A `disguised_chat`: chat from something that isn't a player's signed message.
pub(crate) fn disguised_chat(
    body: &[u8],
    types: &[ChatType],
    players: &TabList,
) -> Result<ChatLine, ProtoError> {
    let mut r = Reader::new(body);
    let message = component(&r.string(MAX_TEXT)?);
    bound(&mut r, types, None, message, players)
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

    /// A join packet up to its registries, with one chat type: `[%s] %s`, id 3.
    fn join() -> Vec<u8> {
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
        string(&mut out, "name", "plugin:ranked");
        name(&mut out, 3, "id");
        out.extend_from_slice(&3i32.to_be_bytes());
        name(&mut out, 10, "element");
        name(&mut out, 10, "chat");
        string(&mut out, "translation_key", "[%s] %s");
        name(&mut out, 9, "parameters");
        out.push(8);
        out.extend_from_slice(&2i32.to_be_bytes());
        for param in ["sender", "content"] {
            out.extend_from_slice(&(param.len() as u16).to_be_bytes());
            out.extend_from_slice(param.as_bytes());
        }
        // Closes chat, element, the entry, the registry and the root.
        out.extend_from_slice(&[0; 5]);
        out
    }

    #[test]
    fn chat_uses_the_servers_chat_type() {
        let types = chat_types(&join()).unwrap();
        assert_eq!(types.len(), 1);
        let mut out = Writer::new();
        out.uuid(&[0; 16]);
        out.varint(0);
        out.bool(true);
        out.bytes(&[7; 256]);
        out.string("hi");
        out.i64(0);
        out.i64(0);
        out.varint(0);
        out.bool(false);
        out.varint(0);
        out.varint(3);
        out.string(r#"{"text":"Faux"}"#);
        out.bool(false);
        let (line, signature) = player_chat(&out.into_vec(), &types, &TabList::default()).unwrap();
        let plain = spans_to_plain(&line.spans);
        assert_eq!(plain, "[Faux] hi");
        assert_eq!(&plain[line.content.unwrap()], "hi");
        assert_eq!(line.chat_type.as_deref(), Some("plugin:ranked"));
        assert_eq!(line.sender.unwrap().name, "Faux");
        assert_eq!(signature, Some([7; 256]));
    }

    #[test]
    fn truncated_chat_is_an_error() {
        assert!(player_chat(&[0; 20], &[], &TabList::default()).is_err());
        assert!(chat_types(&[0; 3]).is_err());
    }
}
