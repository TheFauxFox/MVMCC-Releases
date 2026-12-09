//! NBT and JSON text-component walkers.

use mvmcc_proto::Nbt;
use serde_json::Value;

use crate::format::translate_spans;
use crate::lang;
use crate::style::{field, push_legacy, push_span, Style};
use crate::{spans_to_plain, Span};

pub(crate) fn collect_nbt(nbt: &Nbt, parent: Style, out: &mut Vec<Span>) {
    match nbt {
        Nbt::String(text) => push_legacy(out, text, &parent),
        // Translation arguments may be plain numbers (`/list` counts, scores, ...); the
        // server formats them with Java's String.valueOf.
        Nbt::Byte(n) => push_legacy(out, &n.to_string(), &parent),
        Nbt::Short(n) => push_legacy(out, &n.to_string(), &parent),
        Nbt::Int(n) => push_legacy(out, &n.to_string(), &parent),
        Nbt::Long(n) => push_legacy(out, &n.to_string(), &parent),
        Nbt::Float(n) => push_legacy(out, &java_float32(*n), &parent),
        Nbt::Double(n) => push_legacy(out, &java_float(*n), &parent),
        Nbt::List(items) => {
            for item in items {
                collect_nbt(item, parent.clone(), out);
            }
        }
        Nbt::Compound(fields) => {
            let style = parent.inherit_from_nbt(fields);
            if let Some(key) = field(fields, "translate").and_then(nbt_plain_str) {
                let args = field(fields, "with")
                    .map(|v| nbt_args(v, &style))
                    .unwrap_or_default();
                let fallback = field(fields, "fallback").and_then(nbt_plain_str);
                translate_spans(&key, fallback.as_deref(), &args, &style, out);
            } else if let Some(text) = field(fields, "text") {
                collect_nbt(text, style.clone(), out);
            } else if let Some(id) = field(fields, "keybind").and_then(nbt_plain_str) {
                push_legacy(out, &keybind(&id), &style);
            } else if field(fields, "sprite").is_some() || field(fields, "player").is_some() {
                // An `object` component: a picture we can't draw.
                if let Some(fallback) = field(fields, "fallback") {
                    collect_nbt(fallback, style.clone(), out);
                } else if let Some(sprite) = field(fields, "sprite").and_then(nbt_plain_str) {
                    let atlas = field(fields, "atlas").and_then(nbt_plain_str);
                    push_span(out, &sprite_text(&sprite, atlas.as_deref()), &style);
                } else {
                    let name = field(fields, "player").and_then(|player| match player {
                        Nbt::Compound(profile) => field(profile, "name").and_then(nbt_plain_str),
                        other => nbt_plain_str(other),
                    });
                    push_span(out, &head_text(name.as_deref()), &style);
                }
            } else if let Some(wrapped) = field(fields, "") {
                // Minecraft 1.21.5+ wraps non-compound elements of heterogeneous NBT lists
                // as single-entry compounds with an empty-string key `{ "": <value> }`.
                collect_nbt(wrapped, style.clone(), out);
            }
            if let Some(extra) = field(fields, "extra") {
                collect_nbt(extra, style, out);
            }
        }
        _ => {}
    }
}

fn nbt_plain_str(nbt: &Nbt) -> Option<String> {
    let mut spans = Vec::new();
    collect_nbt(nbt, Style::default(), &mut spans);
    Some(spans_to_plain(&spans))
}

fn nbt_args(nbt: &Nbt, parent: &Style) -> Vec<Vec<Span>> {
    match nbt {
        Nbt::List(items) => items
            .iter()
            .map(|item| {
                let mut spans = Vec::new();
                collect_nbt(item, parent.clone(), &mut spans);
                spans
            })
            .collect(),
        other => {
            let mut spans = Vec::new();
            collect_nbt(other, parent.clone(), &mut spans);
            vec![spans]
        }
    }
}

pub(crate) fn collect_json(value: &Value, parent: Style, out: &mut Vec<Span>) {
    match value {
        Value::String(text) => push_legacy(out, text, &parent),
        Value::Number(n) => push_legacy(out, &n.to_string(), &parent),
        Value::Bool(b) => push_legacy(out, &b.to_string(), &parent),
        Value::Array(items) => {
            for item in items {
                collect_json(item, parent.clone(), out);
            }
        }
        Value::Object(map) => {
            let style = parent.inherit_from_json(map);
            if let Some(key) = map.get("translate").and_then(Value::as_str) {
                let args = map
                    .get("with")
                    .map(|v| json_args(v, &style))
                    .unwrap_or_default();
                let fallback = map.get("fallback").and_then(Value::as_str);
                translate_spans(key, fallback, &args, &style, out);
            } else if let Some(text) = map.get("text") {
                collect_json(text, style.clone(), out);
            } else if let Some(id) = map.get("keybind").and_then(Value::as_str) {
                push_legacy(out, &keybind(id), &style);
            } else if map.contains_key("sprite") || map.contains_key("player") {
                if let Some(fallback) = map.get("fallback") {
                    collect_json(fallback, style.clone(), out);
                } else if let Some(sprite) = map.get("sprite").and_then(Value::as_str) {
                    let atlas = map.get("atlas").and_then(Value::as_str);
                    push_span(out, &sprite_text(sprite, atlas), &style);
                } else {
                    let name = map.get("player").and_then(|player| {
                        player.as_str().or_else(|| player.get("name")?.as_str())
                    });
                    push_span(out, &head_text(name), &style);
                }
            }
            if let Some(extra) = map.get("extra") {
                collect_json(extra, style, out);
            }
        }
        _ => {}
    }
}

fn json_args(value: &Value, parent: &Style) -> Vec<Vec<Span>> {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|item| {
                let mut spans = Vec::new();
                collect_json(item, parent.clone(), &mut spans);
                spans
            })
            .collect(),
        other => {
            let mut spans = Vec::new();
            collect_json(other, parent.clone(), &mut spans);
            vec![spans]
        }
    }
}

/// Vanilla shows the key bound to the action. We have no bindings, so name the action.
fn keybind(id: &str) -> String {
    lang::lookup(id).unwrap_or_else(|| id.to_string())
}

/// Vanilla's text for a sprite it can't draw: `[sprite]`, or `[sprite@atlas]` outside
/// the default (blocks) atlas, with `minecraft:` left off.
fn sprite_text(sprite: &str, atlas: Option<&str>) -> String {
    let short = |id: &str| id.strip_prefix("minecraft:").unwrap_or(id).to_string();
    match atlas.map(short) {
        Some(atlas) if atlas != "blocks" => format!("[{}@{atlas}]", short(sprite)),
        _ => format!("[{}]", short(sprite)),
    }
}

/// Vanilla's text for a player head it can't draw.
fn head_text(name: Option<&str>) -> String {
    match name {
        Some(name) => format!("[{name} head]"),
        None => "[unknown player head]".to_string(),
    }
}

/// Java's `Double.toString`: plain with at least one decimal between 10^-3 and 10^7,
/// else `d.dddE±n`. Digits are the shortest that round-trip, as in Java 19+.
pub(crate) fn java_float(v: f64) -> String {
    java_style(
        v.is_nan(),
        v.is_infinite(),
        v.abs(),
        format!("{v}"),
        format!("{v:e}"),
    )
}

/// Java's `Float.toString` (the same rules on `f32` digits).
pub(crate) fn java_float32(v: f32) -> String {
    java_style(
        v.is_nan(),
        v.is_infinite(),
        f64::from(v.abs()),
        format!("{v}"),
        format!("{v:e}"),
    )
}

fn java_style(nan: bool, infinite: bool, abs: f64, plain: String, sci: String) -> String {
    if nan {
        return "NaN".into();
    }
    if infinite {
        return if plain.starts_with('-') {
            "-Infinity"
        } else {
            "Infinity"
        }
        .into();
    }
    if abs == 0.0 || (1e-3..1e7).contains(&abs) {
        return if plain.contains('.') {
            plain
        } else {
            format!("{plain}.0")
        };
    }
    // "1.5e10" -> "1.5E10", "1e7" -> "1.0E7".
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let mantissa = if mantissa.contains('.') {
        mantissa.to_string()
    } else {
        format!("{mantissa}.0")
    };
    format!("{mantissa}E{exponent}")
}
