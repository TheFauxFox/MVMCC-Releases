use crate::{
    read_varint, write_varint, zlib_compress, zlib_decompress, ProtoError, MAX_PACKET_LEN,
};

/// `Off` is the connection before Set Compression. `Threshold` is the packet size at which the
/// payload is zlib-compressed. A threshold of 0 compresses every packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compression {
    Off,
    Threshold(i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: i32,
    pub body: Vec<u8>,
}

/// How many bytes of `buf` the next frame occupies, once the length prefix and body are both present.
pub fn frame_wire_len(buf: &[u8]) -> Result<Option<usize>, ProtoError> {
    let (len, prefix) = match read_varint(buf) {
        Err(ProtoError::Truncated) => return Ok(None),
        other => other?,
    };
    if len < 0 {
        return Err(ProtoError::NegativeLength);
    }
    let len = len as usize;
    if len > MAX_PACKET_LEN {
        return Err(ProtoError::PacketTooLarge(len));
    }
    let total = prefix + len;
    if buf.len() < total {
        Ok(None)
    } else {
        Ok(Some(total))
    }
}

pub fn encode_frame(id: i32, body: &[u8], compression: Compression) -> Result<Vec<u8>, ProtoError> {
    let mut raw = Vec::new();
    write_varint(id, &mut raw);
    raw.extend_from_slice(body);
    if raw.len() > MAX_PACKET_LEN {
        return Err(ProtoError::PacketTooLarge(raw.len()));
    }

    let payload = match compression {
        Compression::Off => raw,
        Compression::Threshold(threshold) => {
            let mut payload = Vec::new();
            if raw.len() >= threshold.max(0) as usize {
                write_varint(raw.len() as i32, &mut payload);
                payload.extend(zlib_compress(&raw)?);
            } else {
                write_varint(0, &mut payload);
                payload.extend(raw);
            }
            payload
        }
    };

    if payload.len() > MAX_PACKET_LEN {
        return Err(ProtoError::PacketTooLarge(payload.len()));
    }
    let mut out = Vec::new();
    write_varint(payload.len() as i32, &mut out);
    out.extend(payload);
    Ok(out)
}

/// Reads one length-prefixed frame. The returned length is the number of bytes consumed, so the
/// caller skips the packet by advancing that far and never parses past it.
pub fn decode_frame(buf: &[u8], compression: Compression) -> Result<(Frame, usize), ProtoError> {
    let (len, len_size) = read_varint(buf)?;
    if len < 0 {
        return Err(ProtoError::NegativeLength);
    }
    let len = len as usize;
    if len > MAX_PACKET_LEN {
        return Err(ProtoError::PacketTooLarge(len));
    }
    let rest = buf
        .get(len_size..len_size + len)
        .ok_or(ProtoError::Truncated)?;
    let decompressed;
    let raw: &[u8] = match compression {
        Compression::Off => rest,
        Compression::Threshold(_) => {
            let (data_len, data_len_size) = read_varint(rest)?;
            if data_len < 0 {
                return Err(ProtoError::NegativeLength);
            }
            let data_len = data_len as usize;
            if data_len > MAX_PACKET_LEN {
                return Err(ProtoError::PacketTooLarge(data_len));
            }
            let payload = rest.get(data_len_size..).ok_or(ProtoError::Truncated)?;
            if data_len == 0 {
                payload
            } else {
                decompressed = zlib_decompress(payload, data_len)?;
                &decompressed
            }
        }
    };
    let (id, id_size) = read_varint(raw)?;
    let body = raw.get(id_size..).ok_or(ProtoError::Truncated)?.to_vec();
    Ok((Frame { id, body }, len_size + len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uncompressed_roundtrip_and_skip() {
        let frame = encode_frame(0x2A, &[1, 2, 3], Compression::Off).unwrap();
        let mut wire = frame.clone();
        wire.extend_from_slice(&[9, 9, 9]);
        let (decoded, n) = decode_frame(&wire, Compression::Off).unwrap();
        assert_eq!(decoded.id, 0x2A);
        assert_eq!(decoded.body, vec![1, 2, 3]);
        assert_eq!(n, frame.len());
        assert_eq!(&wire[n..], &[9, 9, 9]);
    }

    #[test]
    fn compression_threshold_skips_small_packets() {
        let frame = encode_frame(1, &[7], Compression::Threshold(256)).unwrap();
        let (decoded, _) = decode_frame(&frame, Compression::Threshold(256)).unwrap();
        assert_eq!(
            decoded,
            Frame {
                id: 1,
                body: vec![7]
            }
        );
        assert_eq!(frame[1], 0, "data length is 0 when under the threshold");
    }

    #[test]
    fn compression_roundtrip() {
        let body = vec![0xAB; 64];
        let frame = encode_frame(5, &body, Compression::Threshold(1)).unwrap();
        let (decoded, n) = decode_frame(&frame, Compression::Threshold(1)).unwrap();
        assert_eq!(n, frame.len());
        assert_eq!(decoded.id, 5);
        assert_eq!(decoded.body, body);
    }

    #[test]
    fn truncated_frame_is_an_error() {
        assert_eq!(
            decode_frame(&[0x0A, 0x01], Compression::Off),
            Err(ProtoError::Truncated)
        );
        assert_eq!(
            decode_frame(&[], Compression::Off),
            Err(ProtoError::Truncated)
        );
    }
}
