//! Text styles, colour parsing, and legacy `§` formatting codes.

use std::cell::Cell;
use std::sync::Arc;

use mvmcc_proto::Nbt;
use serde_json::Value;

use crate::events;
use crate::{Click, Span};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub color: Option<u32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underlined: Option<bool>,
    pub strikethrough: Option<bool>,
    pub hover: Option<Arc<[Span]>>,
    /// Shared, so the children of a component with a long command don't each copy it.
    pub click: Option<Arc<Click>>,
}

impl Style {
    fn span(&self, text: &str) -> Span {
        Span {
            text: text.to_string(),
            color: self.color,
            bold: self.bold.unwrap_or(false),
            italic: self.italic.unwrap_or(false),
            underlined: self.underlined.unwrap_or(false),
            strikethrough: self.strikethrough.unwrap_or(false),
            hover: self.hover.clone(),
            click: self.click.as_deref().cloned(),
        }
    }

    /// Whether a span of this style would join `span` (`Span::same_style`), without
    /// making one.
    fn looks_like(&self, span: &Span) -> bool {
        self.color == span.color
            && self.bold.unwrap_or(false) == span.bold
            && self.italic.unwrap_or(false) == span.italic
            && self.underlined.unwrap_or(false) == span.underlined
            && self.strikethrough.unwrap_or(false) == span.strikethrough
            && self.hover == span.hover
            && self.click.as_deref() == span.click.as_ref()
    }

    /// A legacy `§` colour code: new colour, formatting reset, events kept.
    fn recolored(&self, rgb: u32) -> Self {
        Self {
            color: Some(rgb),
            bold: Some(false),
            italic: Some(false),
            underlined: Some(false),
            strikethrough: Some(false),
            hover: self.hover.clone(),
            click: self.click.clone(),
        }
    }

    pub(crate) fn inherit_from_nbt(self, fields: &[(String, Nbt)]) -> Self {
        Self {
            color: field(fields, "color")
                .and_then(|v| match v {
                    Nbt::String(s) => parse_color(s),
                    _ => None,
                })
                .or(self.color),
            bold: nbt_bool(field(fields, "bold")).or(self.bold),
            italic: nbt_bool(field(fields, "italic")).or(self.italic),
            underlined: nbt_bool(field(fields, "underlined")).or(self.underlined),
            strikethrough: nbt_bool(field(fields, "strikethrough")).or(self.strikethrough),
            hover: field(fields, "hover_event")
                .or_else(|| field(fields, "hoverEvent"))
                .and_then(events::nbt_hover)
                .or(self.hover),
            click: field(fields, "click_event")
                .or_else(|| field(fields, "clickEvent"))
                .and_then(events::nbt_click)
                .map(Arc::new)
                .or(self.click),
        }
    }

    pub(crate) fn inherit_from_json(self, map: &serde_json::Map<String, Value>) -> Self {
        Self {
            color: map
                .get("color")
                .and_then(Value::as_str)
                .and_then(parse_color)
                .or(self.color),
            bold: map.get("bold").and_then(Value::as_bool).or(self.bold),
            italic: map.get("italic").and_then(Value::as_bool).or(self.italic),
            underlined: map
                .get("underlined")
                .and_then(Value::as_bool)
                .or(self.underlined),
            strikethrough: map
                .get("strikethrough")
                .and_then(Value::as_bool)
                .or(self.strikethrough),
            hover: map
                .get("hover_event")
                .or_else(|| map.get("hoverEvent"))
                .and_then(events::json_hover)
                .or(self.hover),
            click: map
                .get("click_event")
                .or_else(|| map.get("clickEvent"))
                .and_then(events::json_click)
                .map(Arc::new)
                .or(self.click),
        }
    }
}

/// The most one component may produce, in bytes of text plus what each new span costs
/// (with its copy of any click): far more than any chat line. Without a cap, a translation
/// that repeats an argument (`%1$s%1$s...`) nested a few levels deep turns a few hundred
/// bytes from a server into gigabytes. Past it, the rest of the text is dropped.
pub(crate) const MAX_OUTPUT: usize = 256 * 1024;

/// What a new span costs beyond its text, so many tiny spans can't add up unchecked.
const SPAN_COST: usize = 32;

thread_local! {
    /// What is left for the component being read; `None` outside `budgeted`.
    static BUDGET: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Runs `read` with `MAX_OUTPUT` to spend. Calls made inside it share that budget.
pub(crate) fn budgeted<R>(read: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            BUDGET.set(None);
        }
    }
    if BUDGET.get().is_some() {
        return read();
    }
    BUDGET.set(Some(MAX_OUTPUT));
    let _reset = Reset;
    read()
}

/// The part of `text` that fits in what is left after `extra`, taken from the budget.
/// `None` when nothing fits.
fn spend(text: &str, extra: usize) -> Option<&str> {
    let Some(left) = BUDGET.get() else {
        return Some(text);
    };
    let Some(room) = left.checked_sub(extra) else {
        BUDGET.set(Some(0));
        return None;
    };
    if text.len() <= room {
        BUDGET.set(Some(room - text.len()));
        return Some(text);
    }
    BUDGET.set(Some(0));
    let mut cut = room;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    (cut > 0).then(|| &text[..cut])
}

/// What starting a new span with this click costs: the span, and its own copy of the click.
fn new_span_cost(click: Option<&Click>) -> usize {
    SPAN_COST
        + match click {
            Some(
                Click::OpenUrl(text)
                | Click::RunCommand(text)
                | Click::SuggestCommand(text)
                | Click::CopyToClipboard(text),
            ) => text.len(),
            None => 0,
        }
}

pub(crate) fn push_span(out: &mut Vec<Span>, text: &str, style: &Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut() {
        if style.looks_like(last) {
            if let Some(text) = spend(text, 0) {
                last.text.push_str(text);
            }
            return;
        }
    }
    if let Some(text) = spend(text, new_span_cost(style.click.as_deref())) {
        out.push(style.span(text));
    }
}

pub(crate) fn extend_spans(out: &mut Vec<Span>, spans: &[Span]) {
    // Spent: return at once, so repeating an argument costs nothing past the cap.
    if BUDGET.get() == Some(0) {
        return;
    }
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        if let Some(last) = out.last_mut() {
            if last.same_style(span) {
                if let Some(text) = spend(&span.text, 0) {
                    last.text.push_str(text);
                }
                continue;
            }
        }
        if let Some(text) = spend(&span.text, new_span_cost(span.click.as_ref())) {
            out.push(Span {
                text: text.to_string(),
                ..span.clone()
            });
        }
    }
}

/// Emits a literal string, interpreting any embedded legacy `§` formatting codes
/// (including `§x§R§R§G§G§B§B` hex colours).
pub(crate) fn push_legacy(out: &mut Vec<Span>, text: &str, base: &Style) {
    if !text.contains('§') {
        push_span(out, text, base);
        return;
    }
    let mut cur = base.clone();
    let mut chunk = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '§' {
            chunk.push(ch);
            continue;
        }
        let Some(code) = chars.next() else {
            break;
        };
        if !chunk.is_empty() {
            push_span(out, &chunk, &cur);
            chunk.clear();
        }
        let lower = code.to_ascii_lowercase();
        if lower == 'x' {
            // Spigot/BungeeCord hex format: §x§R§R§G§G§B§B
            let mut hex = String::with_capacity(6);
            let mut ok = true;
            for _ in 0..6 {
                if chars.peek() == Some(&'§') {
                    chars.next();
                    if let Some(d) = chars.next() {
                        if d.is_ascii_hexdigit() {
                            hex.push(d);
                            continue;
                        }
                    }
                }
                ok = false;
                break;
            }
            if ok {
                if let Ok(rgb) = u32::from_str_radix(&hex, 16) {
                    cur = cur.recolored(rgb);
                }
            }
        } else if let Some(rgb) = legacy_color(lower) {
            cur = cur.recolored(rgb);
        } else {
            match lower {
                'l' => cur.bold = Some(true),
                'o' => cur.italic = Some(true),
                'n' => cur.underlined = Some(true),
                'm' => cur.strikethrough = Some(true),
                'r' => cur = base.clone(),
                _ => {}
            }
        }
    }
    if !chunk.is_empty() {
        push_span(out, &chunk, &cur);
    }
}

pub(crate) fn parse_color(name: &str) -> Option<u32> {
    if let Some(hex) = name.strip_prefix('#') {
        if hex.len() == 6 {
            return u32::from_str_radix(hex, 16).ok();
        }
    }
    match name.to_ascii_lowercase().as_str() {
        "black" => Some(0x000000),
        "dark_blue" => Some(0x0000AA),
        "dark_green" => Some(0x00AA00),
        "dark_aqua" => Some(0x00AAAA),
        "dark_red" => Some(0xAA0000),
        "dark_purple" => Some(0xAA00AA),
        "gold" => Some(0xFFAA00),
        "gray" => Some(0xAAAAAA),
        "dark_gray" => Some(0x555555),
        "blue" => Some(0x5555FF),
        "green" => Some(0x55FF55),
        "aqua" => Some(0x55FFFF),
        "red" => Some(0xFF5555),
        "light_purple" => Some(0xFF55FF),
        "yellow" => Some(0xFFFF55),
        "white" => Some(0xFFFFFF),
        _ => None,
    }
}

fn legacy_color(code: char) -> Option<u32> {
    match code {
        '0' => Some(0x000000),
        '1' => Some(0x0000AA),
        '2' => Some(0x00AA00),
        '3' => Some(0x00AAAA),
        '4' => Some(0xAA0000),
        '5' => Some(0xAA00AA),
        '6' => Some(0xFFAA00),
        '7' => Some(0xAAAAAA),
        '8' => Some(0x555555),
        '9' => Some(0x5555FF),
        'a' => Some(0x55FF55),
        'b' => Some(0x55FFFF),
        'c' => Some(0xFF5555),
        'd' => Some(0xFF55FF),
        'e' => Some(0xFFFF55),
        'f' => Some(0xFFFFFF),
        _ => None,
    }
}

fn nbt_bool(nbt: Option<&Nbt>) -> Option<bool> {
    match nbt {
        Some(Nbt::Byte(b)) => Some(*b != 0),
        _ => None,
    }
}

pub(crate) fn field<'a>(fields: &'a [(String, Nbt)], name: &str) -> Option<&'a Nbt> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}
