#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtoError {
    #[error("buffer ended early")]
    Truncated,
    #[error("varint is longer than the protocol allows")]
    VarIntTooLong,
    #[error("varlong is longer than the protocol allows")]
    VarLongTooLong,
    #[error("packet length {0} exceeds the limit")]
    PacketTooLarge(usize),
    #[error("negative packet length")]
    NegativeLength,
    #[error("a count, length or id is outside what the protocol allows")]
    OutOfRange,
    #[error("a string or array is longer than the protocol allows")]
    TooLong,
    #[error("text is not valid UTF-8")]
    BadUtf8,
    #[error("nbt tag {0} is not valid")]
    BadNbtTag(u8),
    #[error("nbt string is not valid modified utf-8")]
    BadNbtString,
    #[error("nbt nesting is too deep")]
    NbtTooDeep,
    #[error("nbt has too many values")]
    NbtTooLarge,
    #[error("aes key or iv must be 16 bytes")]
    BadAesKey,
    #[error("server public key could not encrypt the login secret")]
    BadRsa,
    #[error("zlib: {0}")]
    Zlib(String),
}
