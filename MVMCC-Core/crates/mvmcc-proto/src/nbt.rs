use crate::ProtoError;

const MAX_DEPTH: usize = 512;
/// Values (list items and compound fields) one read may build. An `Nbt` is 32 bytes, so a
/// one-byte list element costs 32 times its size in memory; this is about 32 MiB at most.
const MAX_NODES: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq)]
pub enum Nbt {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Nbt>),
    Compound(Vec<(String, Nbt)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

struct R<'a> {
    buf: &'a [u8],
    i: usize,
    nodes: usize,
}

impl<'a> R<'a> {
    fn u8(&mut self) -> Result<u8, ProtoError> {
        let b = *self.buf.get(self.i).ok_or(ProtoError::Truncated)?;
        self.i += 1;
        Ok(b)
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        let end = self.i.checked_add(n).ok_or(ProtoError::Truncated)?;
        let slice = self.buf.get(self.i..end).ok_or(ProtoError::Truncated)?;
        self.i = end;
        Ok(slice)
    }

    fn i16(&mut self) -> Result<i16, ProtoError> {
        let b = self.bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    fn u16(&mut self) -> Result<u16, ProtoError> {
        Ok(self.i16()? as u16)
    }

    fn i32(&mut self) -> Result<i32, ProtoError> {
        let b = self.bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, ProtoError> {
        let b = self.bytes(8)?;
        Ok(i64::from_be_bytes(b.try_into().unwrap()))
    }

    fn f32(&mut self) -> Result<f32, ProtoError> {
        Ok(f32::from_bits(self.i32()? as u32))
    }

    fn f64(&mut self) -> Result<f64, ProtoError> {
        Ok(f64::from_bits(self.i64()? as u64))
    }
}

/// Root tag with a name, as in classic NBT. Tag id 0 is an error here.
pub fn read_named(buf: &[u8]) -> Result<((String, Nbt), usize), ProtoError> {
    let mut r = R {
        buf,
        i: 0,
        nodes: 0,
    };
    let tag = r.u8()?;
    if tag == 0 {
        return Err(ProtoError::BadNbtTag(0));
    }
    let name = read_string(&mut r)?;
    let value = read_payload(&mut r, tag, 0)?;
    Ok(((name, value), r.i))
}

/// Root tag without a name. Used by network NBT on 1.20.2+.
pub fn read_nameless(buf: &[u8]) -> Result<(Nbt, usize), ProtoError> {
    let mut r = R {
        buf,
        i: 0,
        nodes: 0,
    };
    let tag = r.u8()?;
    if tag == 0 {
        return Err(ProtoError::BadNbtTag(0));
    }
    let value = read_payload(&mut r, tag, 0)?;
    Ok((value, r.i))
}

fn read_payload(r: &mut R<'_>, tag: u8, depth: usize) -> Result<Nbt, ProtoError> {
    if depth > MAX_DEPTH {
        return Err(ProtoError::NbtTooDeep);
    }
    r.nodes += 1;
    if r.nodes > MAX_NODES {
        return Err(ProtoError::NbtTooLarge);
    }
    Ok(match tag {
        1 => Nbt::Byte(r.u8()? as i8),
        2 => Nbt::Short(r.i16()?),
        3 => Nbt::Int(r.i32()?),
        4 => Nbt::Long(r.i64()?),
        5 => Nbt::Float(r.f32()?),
        6 => Nbt::Double(r.f64()?),
        7 => {
            let len = usize_len(r.i32()?)?;
            Nbt::ByteArray(r.bytes(len)?.to_vec())
        }
        8 => Nbt::String(read_string(r)?),
        9 => {
            let elem = r.u8()?;
            let len = usize_len(r.i32()?)?;
            if elem == 0 {
                if len != 0 {
                    return Err(ProtoError::BadNbtTag(0));
                }
                Nbt::List(Vec::new())
            } else {
                let mut items = Vec::with_capacity(len.min(64));
                for _ in 0..len {
                    items.push(read_payload(r, elem, depth + 1)?);
                }
                Nbt::List(items)
            }
        }
        10 => {
            let mut fields = Vec::new();
            loop {
                let field_tag = r.u8()?;
                if field_tag == 0 {
                    break;
                }
                let name = read_string(r)?;
                fields.push((name, read_payload(r, field_tag, depth + 1)?));
            }
            Nbt::Compound(fields)
        }
        11 => {
            let len = usize_len(r.i32()?)?;
            let mut items = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                items.push(r.i32()?);
            }
            Nbt::IntArray(items)
        }
        12 => {
            let len = usize_len(r.i32()?)?;
            let mut items = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                items.push(r.i64()?);
            }
            Nbt::LongArray(items)
        }
        other => return Err(ProtoError::BadNbtTag(other)),
    })
}

fn read_string(r: &mut R<'_>) -> Result<String, ProtoError> {
    let len = r.u16()? as usize;
    decode_modified_utf8(r.bytes(len)?)
}

fn usize_len(len: i32) -> Result<usize, ProtoError> {
    if len < 0 {
        Err(ProtoError::NegativeLength)
    } else {
        Ok(len as usize)
    }
}

fn decode_modified_utf8(bytes: &[u8]) -> Result<String, ProtoError> {
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 == 0x00 {
            return Err(ProtoError::BadNbtString);
        } else if b0 < 0x80 {
            out.push(b0 as char);
            i += 1;
        } else if b0 & 0xE0 == 0xC0 {
            let b1 = *bytes.get(i + 1).ok_or(ProtoError::BadNbtString)?;
            if b0 == 0xC0 && b1 == 0x80 {
                out.push('\0');
            } else {
                let cp = (u32::from(b0 & 0x1F) << 6) | u32::from(b1 & 0x3F);
                out.push(char::from_u32(cp).ok_or(ProtoError::BadNbtString)?);
            }
            i += 2;
        } else if b0 & 0xF0 == 0xE0 {
            let b1 = *bytes.get(i + 1).ok_or(ProtoError::BadNbtString)?;
            let b2 = *bytes.get(i + 2).ok_or(ProtoError::BadNbtString)?;
            if b0 == 0xED && b1 >= 0xA0 {
                // A surrogate. A pair is one character; a lone one (a plugin cut a string
                // through an emoji) is kept by Java and shows as U+FFFD here.
                match (bytes.get(i + 3), bytes.get(i + 4), bytes.get(i + 5)) {
                    (Some(0xED), Some(b4), Some(b5))
                        if (0xA0..=0xAF).contains(&b1) && (0xB0..=0xBF).contains(b4) =>
                    {
                        let high = (u32::from(b1 & 0x0F) << 6) | u32::from(b2 & 0x3F);
                        let low = (u32::from(b4 & 0x0F) << 6) | u32::from(b5 & 0x3F);
                        let cp = 0x10000 + (high << 10) + low;
                        out.push(char::from_u32(cp).ok_or(ProtoError::BadNbtString)?);
                        i += 6;
                    }
                    _ => {
                        out.push('\u{FFFD}');
                        i += 3;
                    }
                }
            } else {
                let cp = (u32::from(b0 & 0x0F) << 12)
                    | (u32::from(b1 & 0x3F) << 6)
                    | u32::from(b2 & 0x3F);
                out.push(char::from_u32(cp).ok_or(ProtoError::BadNbtString)?);
                i += 3;
            }
        } else {
            return Err(ProtoError::BadNbtString);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_compound() {
        let bytes = [
            0x0A, 0x00, 0x00, // compound, empty name
            0x08, 0x00, 0x01, b'a', 0x00, 0x01, b'z', // string a = z
            0x03, 0x00, 0x01, b'b', 0x00, 0x00, 0x00, 0x2A, // int b = 42
            0x00,
        ];
        let ((name, value), n) = read_named(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(name, "");
        assert_eq!(
            value,
            Nbt::Compound(vec![
                ("a".into(), Nbt::String("z".into())),
                ("b".into(), Nbt::Int(42)),
            ])
        );
    }

    #[test]
    fn nameless_compound_ignores_trailing_bytes() {
        let mut bytes = vec![0x0A, 0x00];
        bytes.push(0xFF);
        let (value, n) = read_nameless(&bytes).unwrap();
        assert_eq!(n, 2);
        assert_eq!(value, Nbt::Compound(vec![]));
    }

    fn string_tag(bytes: &[u8]) -> Result<Nbt, ProtoError> {
        let mut tag = vec![0x08, 0x00, bytes.len() as u8];
        tag.extend_from_slice(bytes);
        read_nameless(&tag).map(|(value, _)| value)
    }

    #[test]
    fn a_lone_surrogate_becomes_a_replacement_character() {
        let text = |s: &str| Ok(Nbt::String(s.into()));
        // A cut emoji: the high half alone, at the end and in the middle.
        assert_eq!(string_tag(&[b'a', 0xED, 0xA0, 0xBD]), text("a\u{FFFD}"));
        assert_eq!(string_tag(&[0xED, 0xA0, 0xBD, b'b']), text("\u{FFFD}b"));
        // A low half alone, and a high half followed by something else.
        assert_eq!(string_tag(&[0xED, 0xB8, 0x80]), text("\u{FFFD}"));
        assert_eq!(
            string_tag(&[0xED, 0xA0, 0xBD, 0xC3, 0xA9]),
            text("\u{FFFD}\u{e9}")
        );
        // A proper pair is still one character (U+1F600).
        assert_eq!(
            string_tag(&[0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80]),
            text("\u{1F600}")
        );
    }

    #[test]
    fn a_list_of_a_million_tiny_values_is_refused() {
        // 8 MiB of one-byte elements would become 256 MiB of values.
        let mut bytes = vec![0x09, 0x01];
        bytes.extend((MAX_NODES as i32 + 10).to_be_bytes());
        bytes.extend(std::iter::repeat_n(0u8, MAX_NODES + 10));
        assert_eq!(read_nameless(&bytes), Err(ProtoError::NbtTooLarge));
        let mut fine = vec![0x09, 0x01];
        fine.extend(1000i32.to_be_bytes());
        fine.extend(std::iter::repeat_n(0u8, 1000));
        assert!(read_nameless(&fine).is_ok());
    }

    #[test]
    fn modified_utf8_nul_and_truncated_tag() {
        let bytes = [0x08, 0x00, 0x02, 0xC0, 0x80];
        let (value, _) = read_nameless(&bytes).unwrap();
        assert_eq!(value, Nbt::String("\0".into()));
        assert_eq!(read_named(&[0x0A]), Err(ProtoError::Truncated));
        assert_eq!(read_nameless(&[0x7F]), Err(ProtoError::BadNbtTag(0x7F)));
    }
}
