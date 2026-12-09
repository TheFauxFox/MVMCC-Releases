use std::io::{Read, Write};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::{ProtoError, MAX_PACKET_LEN};

pub fn zlib_compress(data: &[u8]) -> Result<Vec<u8>, ProtoError> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data)
        .map_err(|e| ProtoError::Zlib(e.to_string()))?;
    enc.finish().map_err(|e| ProtoError::Zlib(e.to_string()))
}

pub fn zlib_decompress(data: &[u8], max_len: usize) -> Result<Vec<u8>, ProtoError> {
    if max_len > MAX_PACKET_LEN {
        return Err(ProtoError::PacketTooLarge(max_len));
    }
    let dec = ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut taken = dec.take(max_len as u64 + 1);
    taken
        .read_to_end(&mut out)
        .map_err(|e| ProtoError::Zlib(e.to_string()))?;
    if out.len() > max_len {
        return Err(ProtoError::PacketTooLarge(out.len()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let raw = b"hello minecraft chat component";
        let compressed = zlib_compress(raw).unwrap();
        assert_ne!(compressed, raw);
        assert_eq!(zlib_decompress(&compressed, 1024).unwrap(), raw);
    }

    #[test]
    fn refuses_output_past_the_declared_limit() {
        let compressed = zlib_compress(&[1, 2, 3, 4, 5]).unwrap();
        assert_eq!(
            zlib_decompress(&compressed, 2),
            Err(ProtoError::PacketTooLarge(3))
        );
    }
}
