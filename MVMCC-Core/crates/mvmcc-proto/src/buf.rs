use crate::{read_varint, write_varint, ProtoError};

/// Cursor over one packet body.
pub struct Reader<'a> {
    data: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, i: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.i)
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.i..]
    }

    pub fn u8(&mut self) -> Result<u8, ProtoError> {
        let b = *self.data.get(self.i).ok_or(ProtoError::Truncated)?;
        self.i += 1;
        Ok(b)
    }

    pub fn bool(&mut self) -> Result<bool, ProtoError> {
        Ok(self.u8()? != 0)
    }

    pub fn i16(&mut self) -> Result<i16, ProtoError> {
        let b = self.bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    pub fn i32(&mut self) -> Result<i32, ProtoError> {
        let b = self.bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i64(&mut self) -> Result<i64, ProtoError> {
        let b = self.bytes(8)?;
        Ok(i64::from_be_bytes(b.try_into().expect("8 bytes")))
    }

    pub fn f32(&mut self) -> Result<f32, ProtoError> {
        Ok(f32::from_bits(self.i32()? as u32))
    }

    pub fn f64(&mut self) -> Result<f64, ProtoError> {
        Ok(f64::from_bits(self.i64()? as u64))
    }

    pub fn varint(&mut self) -> Result<i32, ProtoError> {
        let (value, n) = read_varint(&self.data[self.i..])?;
        self.i += n;
        Ok(value)
    }

    pub fn byte_array(&mut self, max: usize) -> Result<Vec<u8>, ProtoError> {
        let len = self.varint()?;
        if len < 0 {
            return Err(ProtoError::NegativeLength);
        }
        if len as usize > max {
            return Err(ProtoError::TooLong);
        }
        Ok(self.bytes(len as usize)?.to_vec())
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], ProtoError> {
        let end = self.i.checked_add(n).ok_or(ProtoError::Truncated)?;
        let slice = self.data.get(self.i..end).ok_or(ProtoError::Truncated)?;
        self.i = end;
        Ok(slice)
    }

    pub fn skip(&mut self, n: usize) -> Result<(), ProtoError> {
        self.bytes(n).map(|_| ())
    }

    /// Minecraft protocol string: VarInt byte length, then UTF-8.
    pub fn string(&mut self, max_chars: usize) -> Result<String, ProtoError> {
        let len = self.varint()?;
        if len < 0 {
            return Err(ProtoError::NegativeLength);
        }
        let bytes = self.bytes(len as usize)?;
        let text = std::str::from_utf8(bytes).map_err(|_| ProtoError::BadUtf8)?;
        if text.chars().count() > max_chars {
            return Err(ProtoError::TooLong);
        }
        Ok(text.to_string())
    }

    pub fn uuid(&mut self) -> Result<[u8; 16], ProtoError> {
        let bytes = self.bytes(16)?;
        let mut out = [0u8; 16];
        out.copy_from_slice(bytes);
        Ok(out)
    }
}

pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.buf
    }

    pub fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    pub fn i16(&mut self, value: i16) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub fn i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub fn i64(&mut self, value: i64) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub fn f32(&mut self, value: f32) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub fn f64(&mut self, value: f64) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub fn varint(&mut self, value: i32) {
        write_varint(value, &mut self.buf);
    }

    pub fn string(&mut self, value: &str) {
        let bytes = value.as_bytes();
        self.varint(bytes.len() as i32);
        self.buf.extend_from_slice(bytes);
    }

    pub fn uuid(&mut self, value: &[u8; 16]) {
        self.buf.extend_from_slice(value);
    }

    pub fn bytes(&mut self, value: &[u8]) {
        self.buf.extend_from_slice(value);
    }

    pub fn byte_array(&mut self, value: &[u8]) {
        self.varint(value.len() as i32);
        self.buf.extend_from_slice(value);
    }
}

impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_was_wrong() {
        // 5 bytes where at most 4 are allowed, a string over its limit, and bad UTF-8.
        assert_eq!(
            Reader::new(&[5, 1, 2, 3, 4, 5]).byte_array(4),
            Err(ProtoError::TooLong)
        );
        assert_eq!(
            Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]).byte_array(4),
            Err(ProtoError::NegativeLength)
        );
        assert_eq!(
            Reader::new(&[3, b'a', b'b', b'c']).string(2),
            Err(ProtoError::TooLong)
        );
        assert_eq!(Reader::new(&[1, 0xFF]).string(8), Err(ProtoError::BadUtf8));
    }

    #[test]
    fn string_and_uuid_roundtrip() {
        let mut w = Writer::new();
        w.string("localhost");
        w.i16(25565);
        let id = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        w.uuid(&id);
        let buf = w.into_vec();
        let mut r = Reader::new(&buf);
        assert_eq!(r.string(64).unwrap(), "localhost");
        assert_eq!(r.i16().unwrap(), 25565);
        assert_eq!(r.uuid().unwrap(), id);
        assert_eq!(r.remaining(), 0);
    }
}
