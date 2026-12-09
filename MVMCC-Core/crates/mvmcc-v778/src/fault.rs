//! What each [`Fault`] does to 26.4's packets.

use mvmcc_proto::Writer;

pub(crate) use mvmcc_common::Fault;

#[cfg(feature = "fault-injection")]
pub fn faulted_packet_id(id: i32, packet: &str, fault: Fault) -> i32 {
    if fault == Fault::SwappedPacketId && packet == "minecraft:chat" {
        id.wrapping_add(1)
    } else {
        id
    }
}

#[cfg(not(feature = "fault-injection"))]
pub(crate) fn faulted_packet_id(id: i32, _packet: &str, _fault: Fault) -> i32 {
    id
}

#[cfg(feature = "fault-injection")]
pub fn chat_body(text: &str, millis: i64, fault: Fault) -> Vec<u8> {
    offline_chat_body(text, millis, fault)
}

pub(crate) fn offline_chat_body(text: &str, millis: i64, fault: Fault) -> Vec<u8> {
    let mut out = Writer::new();
    out.string(text);
    out.i64(millis);
    out.i64(0);
    #[cfg(feature = "fault-injection")]
    if fault == Fault::CorruptedSignature {
        out.bool(true);
        out.bytes(&[0xAB; 256]);
    } else {
        out.bool(false);
    }
    #[cfg(not(feature = "fault-injection"))]
    {
        let _ = fault;
        out.bool(false);
    }
    #[cfg(feature = "fault-injection")]
    out.varint(if fault == Fault::WrongAck { 7 } else { 0 });
    #[cfg(not(feature = "fault-injection"))]
    out.varint(0);
    out.bytes(&[0, 0, 0]);
    #[cfg(feature = "fault-injection")]
    out.u8(if fault == Fault::CorruptedSignature {
        0x5A
    } else {
        0
    });
    #[cfg(not(feature = "fault-injection"))]
    out.u8(0);
    out.into_vec()
}

#[cfg(all(test, feature = "fault-injection"))]
mod tests {
    use mvmcc_proto::{encode_frame, frame_wire_len, Compression};

    use super::*;

    #[test]
    fn faults_change_the_chat_packet() {
        let plain = chat_body("hi", 1, Fault::None);
        let swapped = faulted_packet_id(10, "minecraft:chat", Fault::SwappedPacketId);
        assert_eq!(swapped, 11);
        assert_eq!(
            faulted_packet_id(10, "minecraft:keep_alive", Fault::SwappedPacketId),
            10
        );

        let bad_sig = chat_body("hi", 1, Fault::CorruptedSignature);
        assert!(bad_sig.windows(4).any(|w| w == [0xAB, 0xAB, 0xAB, 0xAB]));
        assert!(!plain.windows(4).any(|w| w == [0xAB, 0xAB, 0xAB, 0xAB]));

        let bad_ack = chat_body("hi", 1, Fault::WrongAck);
        assert_ne!(bad_ack, plain);
        assert!(bad_ack.ends_with(&[7, 0, 0, 0, 0]));
        assert!(plain.ends_with(&[0, 0, 0, 0, 0]));
    }

    #[test]
    fn bad_varint_sets_the_length_continuation_bit() {
        let body = chat_body("hi", 1, Fault::None);
        let frame = encode_frame(1, &body, Compression::Off).unwrap();
        assert!(frame_wire_len(&frame).unwrap().is_some());
        let mut broken = frame.clone();
        broken[0] |= 0x80;
        assert_eq!(frame_wire_len(&broken).unwrap(), None);
    }
}
