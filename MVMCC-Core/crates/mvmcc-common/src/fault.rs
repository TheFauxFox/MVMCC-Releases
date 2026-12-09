/// Deliberate breakage for the CI mutation canaries. A run with a fault must fail the step that fault targets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
    #[default]
    None,
    #[cfg(feature = "fault-injection")]
    SwappedPacketId,
    #[cfg(feature = "fault-injection")]
    CorruptedSignature,
    #[cfg(feature = "fault-injection")]
    WrongAck,
    #[cfg(feature = "fault-injection")]
    SkippedKeepalive,
    #[cfg(feature = "fault-injection")]
    BadVarint,
    #[cfg(feature = "fault-injection")]
    SkippedChatAck,
    #[cfg(feature = "fault-injection")]
    DeclinedPack,
}

impl Fault {
    #[cfg(feature = "fault-injection")]
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "swapped-packet-id" => Self::SwappedPacketId,
            "corrupted-signature" => Self::CorruptedSignature,
            "wrong-ack" => Self::WrongAck,
            "skipped-keepalive" => Self::SkippedKeepalive,
            "bad-varint" => Self::BadVarint,
            "skipped-chat-ack" => Self::SkippedChatAck,
            "declined-resource-pack" => Self::DeclinedPack,
            _ => return None,
        })
    }
}
