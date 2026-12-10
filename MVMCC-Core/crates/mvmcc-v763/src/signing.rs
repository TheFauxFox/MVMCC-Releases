//! What we send to chat with a profile key, and counting what must be acknowledged.

use mvmcc_proto::Writer;

/// How a typed line is to be signed. Everything but `Signed` is a test's deliberate
/// mistake, which a secure-chat server must refuse.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatKind {
    Signed,
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    Corrupt,
    /// Sent without a signature: clicked commands, and the tests' unsigned chat.
    Unsigned,
    /// Acknowledges more messages than the server holds.
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    BadAck,
    /// Signed with the message index after the one due.
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    SkippedIndex,
}

/// What a message's signature covers. We sign no previously seen messages.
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
    data.extend_from_slice(&(text.len() as i32).to_be_bytes());
    data.extend_from_slice(text.as_bytes());
    data.extend_from_slice(&0i32.to_be_bytes());
    data
}

/// The "last seen" end of both chat packets: how far we have read, and which of the
/// last twenty messages we signed over (none).
fn last_seen(out: &mut Writer, offset: i32) {
    out.varint(offset);
    out.bytes(&[0, 0, 0]);
}

/// `chat`. No signature, and a salt of zero, when we have no key to sign with.
pub(crate) fn chat_body(
    text: &str,
    millis: i64,
    salt: i64,
    signature: Option<&[u8; 256]>,
    offset: i32,
) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(text);
    out.i64(millis);
    out.i64(salt);
    out.bool(signature.is_some());
    if let Some(signature) = signature {
        out.bytes(signature);
    }
    last_seen(&mut out, offset);
    out.into_vec()
}

/// `chat_command`: every command, with a signature for each message argument it has.
pub(crate) fn command_body(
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
    last_seen(&mut out, offset);
    out.into_vec()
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
        // copies of a whisper to yourself) once.
        if self.last == Some(signature) {
            return None;
        }
        self.last = Some(signature);
        self.unacknowledged += 1;
        (self.unacknowledged > ACK_AFTER).then(|| std::mem::take(&mut self.unacknowledged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mvmcc_proto::Reader;

    #[test]
    fn chat_ends_with_what_we_have_seen() {
        let body = chat_body("hi", 5, 0, None, 0);
        let mut r = Reader::new(&body);
        assert_eq!(r.string(256).unwrap(), "hi");
        assert_eq!((r.i64().unwrap(), r.i64().unwrap()), (5, 0));
        assert!(!r.bool().unwrap());
        assert_eq!(r.bytes(4).unwrap(), &[0, 0, 0, 0][..]);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn commands_carry_their_signatures() {
        let body = command_body("msg Bob hi", 1_000, -2, &[("message", [7; 256])], 0);
        let mut r = Reader::new(&body);
        assert_eq!(r.string(256).unwrap(), "msg Bob hi");
        assert_eq!((r.i64().unwrap(), r.i64().unwrap()), (1_000, -2));
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(r.string(16).unwrap(), "message");
        assert_eq!(r.bytes(256).unwrap(), &[7; 256][..]);
        assert_eq!(r.bytes(4).unwrap(), &[0, 0, 0, 0][..]);
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn signed_messages_are_acknowledged_in_batches() {
        let signature = |n: u8| [n; 256];
        let mut seen = SeenChat::default();
        for n in 0..64 {
            assert_eq!(seen.received(signature(n)), None);
            assert_eq!(seen.received(signature(n)), None, "a repeat counts once");
        }
        assert_eq!(seen.received(signature(64)), Some(65));
    }
}
