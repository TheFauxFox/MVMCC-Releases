//! Wire encoders and decoders for individual Minecraft packets.

pub(crate) mod board;
pub(crate) mod chat;
pub(crate) mod commands;
pub(crate) mod player_info;
pub(crate) mod spawn;
pub(crate) mod suggest;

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

pub(crate) fn component_spans(body: &[u8]) -> Result<Vec<Span>, ProtoError> {
    styled_text(body).map(|(spans, _)| spans)
}

pub(crate) fn read_component_spans(r: &mut Reader<'_>) -> Result<Vec<Span>, ProtoError> {
    let (spans, n) = styled_text(r.rest())?;
    r.skip(n)?;
    Ok(spans)
}

pub(crate) fn plain_span(text: impl Into<String>) -> Span {
    Span {
        text: text.into(),
        ..Default::default()
    }
}
