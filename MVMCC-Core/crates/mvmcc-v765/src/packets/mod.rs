//! Wire encoders and decoders for individual Minecraft packets.

pub(crate) mod board;
pub(crate) mod chat;
pub(crate) mod commands;
pub(crate) mod player_info;
pub(crate) mod spawn;
pub(crate) mod suggest;

use std::cell::Cell;

use mvmcc_chat::{styled_text, Span};
use mvmcc_proto::{ProtoError, Reader, Writer};

pub(crate) fn brand() -> Vec<u8> {
    let mut out = Writer::new();
    out.string("minecraft:brand");
    out.string("mvmcc");
    out.into_vec()
}

/// A JSON text component (login disconnect) as styled spans; plain text if it isn't JSON.
pub(crate) fn json_component_spans(body: &[u8]) -> Result<Vec<Span>, ProtoError> {
    let text = Reader::new(body).string(262144)?;
    Ok(mvmcc_chat::styled_json(&text).unwrap_or_else(|| vec![plain_span(&text)]))
}

thread_local! {
    static JSON_TEXT: Cell<bool> = const { Cell::new(false) };
}

/// Runs a decoder knowing whether this server writes components as JSON or NBT.
pub(crate) fn with_text_format<T>(json: bool, read: impl FnOnce() -> T) -> T {
    let before = JSON_TEXT.replace(json);
    let out = read();
    JSON_TEXT.set(before);
    out
}

pub(crate) fn component_spans(body: &[u8]) -> Result<Vec<Span>, ProtoError> {
    read_component_spans(&mut Reader::new(body))
}

pub(crate) fn read_component_spans(r: &mut Reader<'_>) -> Result<Vec<Span>, ProtoError> {
    if JSON_TEXT.get() {
        let text = r.string(262144)?;
        return Ok(mvmcc_chat::styled_json(&text).unwrap_or_else(|| vec![plain_span(&text)]));
    }
    let (spans, n) = styled_text(r.rest())?;
    r.skip(n)?;
    Ok(spans)
}

/// The translation key of a disconnect reason, if it is one.
pub(crate) fn reason_key(body: &[u8], json: bool) -> Option<String> {
    if !json {
        return mvmcc_chat::translation_key(body);
    }
    let text = Reader::new(body).string(262144).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(value.get("translate")?.as_str()?.to_string())
}

pub(crate) fn plain_span(text: impl Into<String>) -> Span {
    Span {
        text: text.into(),
        ..Default::default()
    }
}
