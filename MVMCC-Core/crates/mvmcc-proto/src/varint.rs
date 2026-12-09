use crate::ProtoError;

pub fn read_varint(buf: &[u8]) -> Result<(i32, usize), ProtoError> {
    let mut value: u32 = 0;
    for i in 0..5 {
        let byte = *buf.get(i).ok_or(ProtoError::Truncated)?;
        value |= u32::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok((value as i32, i + 1));
        }
    }
    Err(ProtoError::VarIntTooLong)
}

pub fn write_varint(value: i32, out: &mut Vec<u8>) {
    let mut value = value as u32;
    loop {
        if value & !0x7F == 0 {
            out.push(value as u8);
            return;
        }
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
}

pub fn read_varlong(buf: &[u8]) -> Result<(i64, usize), ProtoError> {
    let mut value: u64 = 0;
    for i in 0..10 {
        let byte = *buf.get(i).ok_or(ProtoError::Truncated)?;
        value |= u64::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            return Ok((value as i64, i + 1));
        }
    }
    Err(ProtoError::VarLongTooLong)
}

pub fn write_varlong(value: i64, out: &mut Vec<u8>) {
    let mut value = value as u64;
    loop {
        if value & !0x7F == 0 {
            out.push(value as u8);
            return;
        }
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_varint(value: i32) {
        let mut buf = Vec::new();
        write_varint(value, &mut buf);
        let (got, n) = read_varint(&buf).unwrap();
        assert_eq!(got, value);
        assert_eq!(n, buf.len());
    }

    #[test]
    fn varint_edges() {
        let cases = [
            (0, vec![0x00]),
            (1, vec![0x01]),
            (127, vec![0x7F]),
            (128, vec![0x80, 0x01]),
            (255, vec![0xFF, 0x01]),
            (25565, vec![0xDD, 0xC7, 0x01]),
            (i32::MAX, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x07]),
            (-1, vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
            (i32::MIN, vec![0x80, 0x80, 0x80, 0x80, 0x08]),
        ];
        for (value, bytes) in cases {
            let mut buf = Vec::new();
            write_varint(value, &mut buf);
            assert_eq!(buf, bytes, "{value}");
            assert_eq!(read_varint(&bytes).unwrap(), (value, bytes.len()));
        }
    }

    #[test]
    fn varint_rejects_overlong_and_truncated() {
        assert_eq!(
            read_varint(&[0x80, 0x80, 0x80, 0x80, 0x80]),
            Err(ProtoError::VarIntTooLong)
        );
        assert_eq!(read_varint(&[0x80]), Err(ProtoError::Truncated));
        assert_eq!(read_varint(&[]), Err(ProtoError::Truncated));
    }

    #[test]
    fn varlong_edges() {
        for value in [0, 1, 127, 128, -1, i64::MAX, i64::MIN] {
            let mut buf = Vec::new();
            write_varlong(value, &mut buf);
            assert!(buf.len() <= 10);
            assert_eq!(read_varlong(&buf).unwrap(), (value, buf.len()));
        }
        let mut minus_one = Vec::new();
        write_varlong(-1, &mut minus_one);
        assert_eq!(minus_one.len(), 10);
        assert_eq!(
            read_varlong(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80]),
            Err(ProtoError::VarLongTooLong)
        );
    }

    #[test]
    fn varint_roundtrip_sample() {
        for value in [0, 1, 2, 127, 128, 255, 2097151, 2147483647, -1, -2147483648] {
            roundtrip_varint(value);
        }
    }
}
