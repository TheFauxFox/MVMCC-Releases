//! Command suggestions: `command_suggestion` (serverbound) and `command_suggestions`
//! (clientbound).

use mvmcc_proto::{ProtoError, Reader, Writer};

use super::read_component_spans;

/// Brigadier's limit on the text a suggestion request may carry.
const MAX_TEXT: usize = 32_500;

/// Body of `minecraft:command_suggestion`: the transaction id and the whole input,
/// leading `/` included (the server skips it).
pub(crate) fn request(id: i32, text: &str) -> Vec<u8> {
    let text: String = text.chars().take(MAX_TEXT).collect();
    let mut out = Writer::new();
    out.varint(id);
    out.string(&text);
    out.into_vec()
}

/// A decoded `minecraft:command_suggestions`. `start` and `length` count UTF-16 code
/// units of the request text, as Brigadier's `StringRange` does.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reply {
    pub id: i32,
    pub start: usize,
    pub length: usize,
    pub matches: Vec<String>,
}

pub(crate) fn reply(body: &[u8]) -> Result<Reply, ProtoError> {
    let mut r = Reader::new(body);
    let id = r.varint()?;
    let start = usize::try_from(r.varint()?).unwrap_or(0);
    let length = usize::try_from(r.varint()?).unwrap_or(0);
    let count = usize::try_from(r.varint()?).unwrap_or(0);
    let mut matches = Vec::with_capacity(count.min(256));
    for _ in 0..count {
        matches.push(r.string(MAX_TEXT)?);
        if r.bool()? {
            // Tooltip component; a chat box has nowhere to show it.
            read_component_spans(&mut r)?;
        }
    }
    Ok(Reply {
        id,
        start,
        length,
        matches,
    })
}

/// Converts a UTF-16 offset into `text` to a byte offset, clamped to the text.
pub(crate) fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (byte, ch) in text.char_indices() {
        if seen >= units {
            return byte;
        }
        seen += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_reads_matches_and_skips_tooltips() {
        let mut body = Writer::new();
        body.varint(7); // id
        body.varint(1); // start
        body.varint(2); // length
        body.varint(2); // count
        body.string("give");
        body.bool(false);
        body.string("gamemode");
        body.bool(true);
        // tooltip: NBT string tag "Change mode"
        body.u8(0x08);
        let tip = b"Change mode";
        body.u8(0);
        body.u8(tip.len() as u8);
        let mut bytes = body.into_vec();
        bytes.extend_from_slice(tip);
        assert_eq!(
            reply(&bytes).unwrap(),
            Reply {
                id: 7,
                start: 1,
                length: 2,
                matches: vec!["give".into(), "gamemode".into()],
            }
        );
    }

    #[test]
    fn truncated_reply_is_an_error_not_a_panic() {
        let mut body = Writer::new();
        body.varint(1);
        body.varint(0);
        body.varint(0);
        body.varint(3);
        body.string("only one");
        body.bool(false);
        assert!(reply(&body.into_vec()).is_err());
    }

    #[test]
    fn utf16_offsets_become_byte_offsets() {
        assert_eq!(utf16_to_byte("/tell Bob", 6), 6);
        // é is 1 UTF-16 unit and 2 bytes; 😀 is 2 units and 4 bytes.
        assert_eq!(utf16_to_byte("/é x", 3), 4);
        assert_eq!(utf16_to_byte("😀ab", 2), 4);
        assert_eq!(utf16_to_byte("ab", 99), 2);
    }

    #[test]
    fn request_carries_id_and_text() {
        let body = request(5, "/gi");
        let mut r = Reader::new(&body);
        assert_eq!(r.varint().unwrap(), 5);
        assert_eq!(r.string(MAX_TEXT).unwrap(), "/gi");
    }
}
