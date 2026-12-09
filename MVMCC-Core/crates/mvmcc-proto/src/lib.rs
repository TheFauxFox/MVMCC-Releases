mod buf;
mod crypt;
mod error;
mod frame;
mod nbt;
mod varint;
mod zlib_stream;

pub use buf::{Reader, Writer};
pub use crypt::{
    minecraft_hex_digest, random_bytes_16, rsa_pkcs1_encrypt, AesCfb8Decrypt, AesCfb8Encrypt,
    PlayerKey,
};
pub use error::ProtoError;
pub use frame::{decode_frame, encode_frame, frame_wire_len, Compression, Frame};
pub use nbt::{read_named, read_nameless, Nbt};
pub use varint::{read_varint, read_varlong, write_varint, write_varlong};
pub use zlib_stream::{zlib_compress, zlib_decompress};

pub const MAX_PACKET_LEN: usize = 8 * 1024 * 1024;
