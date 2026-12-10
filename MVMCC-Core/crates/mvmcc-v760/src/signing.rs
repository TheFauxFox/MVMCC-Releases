//! Signing what we send, in this family's two schemes, and keeping track of the signed
//! messages received.
//!
//! 1.19 signs each message on its own. 1.19.1 and 1.19.2 chain them: a signature covers
//! the one before it and the messages the sender has seen, and the server holds every
//! message it sent until one of ours says we saw it.

use mvmcc_proto::Writer;
use sha2::{Digest, Sha256};

/// How a typed line is to be signed. Everything but `Signed` is a test's deliberate
/// mistake, which a secure-chat server must refuse.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatKind {
    Signed,
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    Corrupt,
    /// Sent without a signature: clicked commands, and the tests' unsigned chat.
    Unsigned,
    /// Claims to have seen a message the server never sent (1.19.1 and later).
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    BadAck,
    /// Chained to a signature we never made (1.19.1 and later).
    #[cfg_attr(not(feature = "fault-injection"), allow(dead_code))]
    SkippedIndex,
}

/// A signed message we received, named by who sent it and its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    pub sender: [u8; 16],
    pub signature: Vec<u8>,
}

/// What 1.19 signs: the salt, who, when (in seconds) and the text as a JSON component.
pub(crate) fn plain_payload(sender: &[u8; 16], salt: i64, millis: i64, text: &str) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&salt.to_be_bytes());
    data.extend_from_slice(sender);
    data.extend_from_slice(&millis.div_euclid(1000).to_be_bytes());
    // The server writes its component back as JSON to check, escaping these two.
    let json = serde_json::json!({ "text": text })
        .to_string()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    data.extend_from_slice(json.as_bytes());
    data
}

/// What 1.19.1 signs: the previous signature of ours, who, and a hash of the message
/// with the messages seen.
pub(crate) fn chained_payload(
    previous: Option<&[u8]>,
    sender: &[u8; 16],
    salt: i64,
    millis: i64,
    text: &str,
    seen: &[Seen],
) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update(salt.to_be_bytes());
    hash.update(millis.div_euclid(1000).to_be_bytes());
    hash.update(text.as_bytes());
    hash.update([70]);
    for entry in seen {
        hash.update([70]);
        hash.update(entry.sender);
        hash.update(&entry.signature);
    }
    let mut data = previous.unwrap_or_default().to_vec();
    data.extend_from_slice(sender);
    data.extend_from_slice(&hash.finalize());
    data
}

/// The end of the 1.19.1 chat packets: the messages seen, and no rejected one.
fn last_seen(out: &mut Writer, seen: &[Seen]) {
    out.varint(seen.len() as i32);
    for entry in seen {
        out.uuid(&entry.sender);
        out.byte_array(&entry.signature);
    }
    out.bool(false);
}

/// `chat`. An empty signature, and a salt of zero, when we have no key to sign with.
/// `seen` is `None` on 1.19, which has no such list.
pub(crate) fn chat_body(
    text: &str,
    millis: i64,
    salt: i64,
    signature: Option<&[u8; 256]>,
    seen: Option<&[Seen]>,
) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(text);
    out.i64(millis);
    out.i64(salt);
    out.byte_array(signature.map_or(&[][..], |s| &s[..]));
    out.bool(false); // not a signed preview
    if let Some(seen) = seen {
        last_seen(&mut out, seen);
    }
    out.into_vec()
}

/// `chat_command`: every command, with a signature for each message argument it has.
pub(crate) fn command_body(
    command: &str,
    millis: i64,
    salt: i64,
    signatures: &[(&str, [u8; 256])],
    seen: Option<&[Seen]>,
) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(command);
    out.i64(millis);
    out.i64(salt);
    out.varint(signatures.len() as i32);
    for (name, signature) in signatures {
        out.string(name);
        out.byte_array(signature);
    }
    out.bool(false); // not a signed preview
    if let Some(seen) = seen {
        last_seen(&mut out, seen);
    }
    out.into_vec()
}

/// `chat_ack`.
pub(crate) fn ack_body(seen: &[Seen]) -> Vec<u8> {
    let mut out = Writer::new();
    last_seen(&mut out, seen);
    out.into_vec()
}

/// Vanilla's client acknowledges once more than this many messages are unacknowledged.
const ACK_AFTER: i32 = 64;
/// How many senders' latest messages the list of seen ones holds.
const REMEMBERED: usize = 5;

/// The latest signed message of each recent sender, newest first, as vanilla keeps it.
#[derive(Default)]
pub(crate) struct SeenChat {
    latest: Vec<Seen>,
    unacknowledged: i32,
}

impl SeenChat {
    pub(crate) fn list(&self) -> &[Seen] {
        &self.latest
    }

    /// Records a message. True when it is time to send `chat_ack`.
    pub(crate) fn received(&mut self, message: Seen) -> bool {
        // Both copies of a whisper to yourself are one message.
        if self.latest.first() == Some(&message) {
            return false;
        }
        self.latest.retain(|seen| seen.sender != message.sender);
        self.latest.insert(0, message);
        self.latest.truncate(REMEMBERED);
        self.unacknowledged += 1;
        self.unacknowledged > ACK_AFTER
    }

    /// The list went out, in a message or an acknowledgement.
    pub(crate) fn sent(&mut self) {
        self.unacknowledged = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(sender: u8, signature: u8) -> Seen {
        Seen {
            sender: [sender; 16],
            signature: vec![signature; 256],
        }
    }

    #[test]
    fn one_message_per_sender_newest_first() {
        let mut chat = SeenChat::default();
        for n in 1..=6 {
            chat.received(seen(n, n));
        }
        chat.received(seen(4, 40));
        let senders: Vec<u8> = chat.list().iter().map(|s| s.sender[0]).collect();
        assert_eq!(senders, [4, 6, 5, 3, 2]);
        assert_eq!(chat.list()[0].signature[0], 40);
    }

    #[test]
    fn acknowledgement_falls_due_after_a_batch() {
        let mut chat = SeenChat::default();
        for n in 0..64 {
            assert!(!chat.received(seen(1, n)));
            assert!(!chat.received(seen(1, n)), "a repeat counts once");
        }
        assert!(chat.received(seen(1, 64)));
        chat.sent();
        assert!(!chat.received(seen(1, 65)));
    }

    #[test]
    fn chat_packets_in_both_layouts() {
        let old = chat_body("hi", 5, 0, None, None);
        let new = chat_body("hi", 5, 0, None, Some(&[]));
        // The list's length and "no rejected message".
        assert_eq!(new[..old.len()], old[..]);
        assert_eq!(new[old.len()..], [0, 0]);
    }

    #[test]
    fn payloads_cover_what_the_server_checks() {
        let plain = plain_payload(&[1; 16], 2, 3_999, "a\u{2028}\"b");
        assert_eq!(plain[24..32], 3i64.to_be_bytes());
        assert_eq!(&plain[32..], br#"{"text":"a\u2028\"b"}"#);
        let first = chained_payload(None, &[1; 16], 2, 3_000, "a", &[]);
        let next = chained_payload(Some(&[9; 256]), &[1; 16], 2, 3_000, "a", &[]);
        assert_eq!(first.len(), 16 + 32);
        assert_eq!(next[256..], first[..]);
        let after = chained_payload(None, &[1; 16], 2, 3_000, "a", &[seen(2, 2)]);
        assert_ne!(after, first);
    }
}
