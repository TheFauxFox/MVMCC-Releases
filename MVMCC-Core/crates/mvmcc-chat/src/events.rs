//! `hover_event` and `click_event` on text components.
//!
//! NBT components (play state, 1.21.5+) use the snake_case form:
//! `{action:"open_url", url:"..."}`, `{action:"show_text", value:<component>}`.
//! JSON components also accept the older camelCase form (`clickEvent` / `hoverEvent`
//! with `value` or `contents`), which plugins and status responses still send.

use std::sync::Arc;

use mvmcc_proto::Nbt;
use serde_json::Value;

use crate::format::translate_spans;
use crate::lang;
use crate::parse::{collect_json, collect_nbt};
use crate::style::{extend_spans, field, push_span, Style};
use crate::{Click, Span};

const GRAY: u32 = 0xAAAAAA;

pub(crate) fn nbt_click(nbt: &Nbt) -> Option<Click> {
    let Nbt::Compound(fields) = nbt else {
        return None;
    };
    let action = nbt_str(field(fields, "action")?)?;
    let arg = |key: &str| {
        field(fields, key)
            .or_else(|| field(fields, "value"))
            .and_then(nbt_str)
    };
    click(&action, arg)
}

pub(crate) fn json_click(value: &Value) -> Option<Click> {
    let map = value.as_object()?;
    let action = map.get("action")?.as_str()?;
    click(action, |key| {
        map.get(key)
            .or_else(|| map.get("value"))
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

fn click(action: &str, arg: impl Fn(&str) -> Option<String>) -> Option<Click> {
    Some(match action {
        "open_url" => {
            let url = arg("url")?;
            // Same rule as vanilla: only web links open.
            let lower = url.to_ascii_lowercase();
            if !(lower.starts_with("http://") || lower.starts_with("https://")) {
                return None;
            }
            Click::OpenUrl(url)
        }
        "run_command" => Click::RunCommand(arg("command")?),
        "suggest_command" => Click::SuggestCommand(arg("command")?),
        "copy_to_clipboard" => Click::CopyToClipboard(arg("value")?),
        _ => return None,
    })
}

pub(crate) fn nbt_hover(nbt: &Nbt) -> Option<Arc<[Span]>> {
    let Nbt::Compound(fields) = nbt else {
        return None;
    };
    let mut out = Vec::new();
    // Before 1.21.5 the payload sits in `contents` (or `value`).
    let contents = field(fields, "contents").or_else(|| field(fields, "value"));
    let nested = match contents {
        Some(Nbt::Compound(nested)) => Some(nested),
        _ => None,
    };
    match nbt_str(field(fields, "action")?)?.as_str() {
        "show_text" => collect_nbt(contents?, Style::default(), &mut out),
        "show_item" => {
            let fields = nested.unwrap_or(fields);
            let id = nbt_str(field(fields, "id")?)?;
            let count = match field(fields, "count") {
                Some(Nbt::Int(n)) => *n,
                Some(Nbt::Byte(n)) => i32::from(*n),
                _ => 1,
            };
            item(&id, count, &mut out);
        }
        "show_entity" => {
            // Older: contents {type, id: uuid, name}. Newer: {id: type, uuid, name}.
            let (kind, uuid, fields) = match nested {
                Some(c) => (field(c, "type")?, field(c, "id"), c),
                None => (field(fields, "id")?, field(fields, "uuid"), fields),
            };
            let kind = nbt_str(kind)?;
            let name = field(fields, "name").map(|name| {
                let mut spans = Vec::new();
                collect_nbt(name, Style::default(), &mut spans);
                spans
            });
            let uuid = uuid.and_then(nbt_uuid);
            entity(&kind, name, uuid, &mut out);
        }
        _ => return None,
    }
    (!out.is_empty()).then(|| out.into())
}

pub(crate) fn json_hover(value: &Value) -> Option<Arc<[Span]>> {
    let map = value.as_object()?;
    // Legacy hovers put the payload in `contents` (or `value`); 1.21.5+ puts it inline.
    let contents = map.get("contents").or_else(|| map.get("value"));
    let mut out = Vec::new();
    match map.get("action")?.as_str()? {
        "show_text" => collect_json(contents?, Style::default(), &mut out),
        "show_item" => {
            let payload = contents.and_then(Value::as_object).unwrap_or(map);
            let id = payload.get("id")?.as_str()?;
            let count = payload.get("count").and_then(Value::as_i64).unwrap_or(1);
            item(id, i32::try_from(count).unwrap_or(1), &mut out);
        }
        "show_entity" => {
            // Legacy: contents {type, id: uuid, name}. New: {id: type, uuid, name}.
            let (kind, uuid, payload) = match contents.and_then(Value::as_object) {
                Some(c) => (c.get("type")?.as_str()?, c.get("id"), c),
                None => (map.get("id")?.as_str()?, map.get("uuid"), map),
            };
            let name = payload.get("name").map(|name| {
                let mut spans = Vec::new();
                collect_json(name, Style::default(), &mut spans);
                spans
            });
            entity(kind, name, uuid.and_then(json_uuid), &mut out);
        }
        _ => return None,
    }
    (!out.is_empty()).then(|| out.into())
}

/// The item's name from the language file (`item.minecraft.x` or `block.minecraft.x`),
/// with ` x2` after it when there is more than one.
fn item(id: &str, count: i32, out: &mut Vec<Span>) {
    let path = registry_path(id);
    let name = ["item", "block"]
        .iter()
        .find_map(|kind| lang::lookup(&format!("{kind}.{path}")))
        .unwrap_or_else(|| id.to_string());
    push_span(out, &name, &Style::default());
    if count > 1 {
        push_span(out, &format!(" x{count}"), &Style::default());
    }
}

/// Name, then type and UUID in grey: the lines vanilla shows with advanced tooltips.
fn entity(kind: &str, name: Option<Vec<Span>>, uuid: Option<String>, out: &mut Vec<Span>) {
    let path = registry_path(kind);
    let type_name = lang::lookup(&format!("entity.{path}")).unwrap_or_else(|| kind.to_string());
    match name {
        Some(name) if !name.is_empty() => extend_spans(out, &name),
        _ => push_span(out, &type_name, &Style::default()),
    }
    let gray = Style {
        color: Some(GRAY),
        ..Style::default()
    };
    push_span(out, "\n", &gray);
    let type_span = vec![Span {
        text: type_name,
        color: Some(GRAY),
        ..Span::default()
    }];
    translate_spans("gui.entity_tooltip.type", None, &[type_span], &gray, out);
    if let Some(uuid) = uuid {
        push_span(out, &format!("\n{uuid}"), &gray);
    }
}

/// `minecraft:diamond_sword` -> `minecraft.diamond_sword`, the language-key form.
fn registry_path(id: &str) -> String {
    match id.split_once(':') {
        Some((ns, path)) => format!("{ns}.{path}"),
        None => format!("minecraft.{id}"),
    }
}

fn nbt_str(nbt: &Nbt) -> Option<String> {
    match nbt {
        Nbt::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn nbt_uuid(nbt: &Nbt) -> Option<String> {
    match nbt {
        Nbt::IntArray(ints) if ints.len() == 4 => {
            let mut bytes = [0u8; 16];
            for (i, n) in ints.iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&n.to_be_bytes());
            }
            Some(hyphenated(&bytes))
        }
        Nbt::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn json_uuid(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) if items.len() == 4 => {
            let mut bytes = [0u8; 16];
            for (i, n) in items.iter().enumerate() {
                let n = i32::try_from(n.as_i64()?).ok()?;
                bytes[i * 4..i * 4 + 4].copy_from_slice(&n.to_be_bytes());
            }
            Some(hyphenated(&bytes))
        }
        _ => None,
    }
}

fn hyphenated(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}
