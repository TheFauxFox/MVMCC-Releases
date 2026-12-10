use aes::Aes128;
use cfb8::cipher::inout::InOutBuf;
use cfb8::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use cfb8::{Decryptor, Encryptor};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use rsa::signature::{RandomizedSigner, SignatureEncoding};
use rsa::{pkcs1v15::SigningKey, Pkcs1v15Encrypt, PrivateKey, PublicKey};
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::ProtoError;

pub struct AesCfb8Encrypt {
    cipher: Encryptor<Aes128>,
}

pub struct AesCfb8Decrypt {
    cipher: Decryptor<Aes128>,
}

impl AesCfb8Encrypt {
    pub fn new(key: &[u8], iv: &[u8]) -> Result<Self, ProtoError> {
        let cipher =
            Encryptor::<Aes128>::new_from_slices(key, iv).map_err(|_| ProtoError::BadAesKey)?;
        Ok(Self { cipher })
    }

    pub fn apply(&mut self, buf: &mut [u8]) {
        let (blocks, _) = InOutBuf::from(buf).into_chunks();
        self.cipher.encrypt_blocks_inout_mut(blocks);
    }
}

impl AesCfb8Decrypt {
    pub fn new(key: &[u8], iv: &[u8]) -> Result<Self, ProtoError> {
        let cipher =
            Decryptor::<Aes128>::new_from_slices(key, iv).map_err(|_| ProtoError::BadAesKey)?;
        Ok(Self { cipher })
    }

    pub fn apply(&mut self, buf: &mut [u8]) {
        let (blocks, _) = InOutBuf::from(buf).into_chunks();
        self.cipher.decrypt_blocks_inout_mut(blocks);
    }
}

pub struct PlayerKey {
    key: PrivateKey,
    spki: Vec<u8>,
}

impl PlayerKey {
    pub fn from_minecraft_pem(pem: &str) -> Result<Self, ProtoError> {
        let der = pem_base64(pem)?;
        let key = PrivateKey::from_pkcs8_der(&der).map_err(|_| ProtoError::BadRsa)?;
        let spki = key
            .to_public_key()
            .to_public_key_der()
            .map_err(|_| ProtoError::BadRsa)?
            .as_bytes()
            .to_vec();
        Ok(Self { key, spki })
    }

    pub fn generate() -> Result<Self, ProtoError> {
        let key = PrivateKey::new(&mut rand::rng(), 2048).map_err(|_| ProtoError::BadRsa)?;
        let spki = key
            .to_public_key()
            .to_public_key_der()
            .map_err(|_| ProtoError::BadRsa)?
            .as_bytes()
            .to_vec();
        Ok(Self { key, spki })
    }

    pub fn spki(&self) -> &[u8] {
        &self.spki
    }

    pub fn sign(&self, data: &[u8]) -> Result<[u8; 256], ProtoError> {
        let signer = SigningKey::<Sha256>::new(self.key.clone());
        // Blinded, so how long signing takes says nothing about the key. The signature
        // is the same either way: PKCS#1 v1.5 is deterministic.
        let signature = signer.sign_with_rng(&mut rand::rng(), data);
        let bytes = signature.to_vec();
        let array: [u8; 256] = bytes.try_into().map_err(|_| ProtoError::BadRsa)?;
        Ok(array)
    }
}

pub fn random_bytes_16() -> [u8; 16] {
    let mut secret = [0u8; 16];
    rand::fill(&mut secret);
    secret
}

/// PKCS#1 v1.5 encryption of `data` under an X.509 SubjectPublicKeyInfo RSA key.
fn pem_base64(pem: &str) -> Result<Vec<u8>, ProtoError> {
    let mut body = String::new();
    for line in pem.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("-----") {
            continue;
        }
        body.push_str(line);
    }
    fn value(byte: u8) -> Result<u8, ProtoError> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(ProtoError::BadRsa),
        }
    }
    let bytes = body.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Err(ProtoError::BadRsa);
    }
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|byte| **byte == b'=').count();
        let mut n = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                continue;
            }
            n |= u32::from(value(*byte)?) << (18 - 6 * index);
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

pub fn rsa_pkcs1_encrypt(spki: &[u8], data: &[u8]) -> Result<Vec<u8>, ProtoError> {
    let key = PublicKey::from_public_key_der(spki).map_err(|_| ProtoError::BadRsa)?;
    key.encrypt(&mut rand::rng(), Pkcs1v15Encrypt, data)
        .map_err(|_| ProtoError::BadRsa)
}

/// Minecraft session-server hash: SHA-1, then signed big-endian hex with no padding.
pub fn minecraft_hex_digest(data: &[u8]) -> String {
    let hash = Sha1::digest(data);
    let negative = hash[0] & 0x80 != 0;
    let mut bytes = hash.to_vec();
    if negative {
        let mut carry = true;
        for byte in bytes.iter_mut().rev() {
            *byte = !*byte;
            if carry {
                let (next, overflow) = byte.overflowing_add(1);
                *byte = next;
                carry = overflow;
            }
        }
    }
    let hex = hex_encode(&bytes);
    let trimmed = hex.trim_start_matches('0');
    let body = if trimmed.is_empty() { "0" } else { trimmed };
    if negative {
        format!("-{body}")
    } else {
        body.to_string()
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn nist_sp800_38a_cfb8_aes128() {
        // F.3.7 CFB8-AES128.Encrypt. Plaintext is the first 18 octets of the CFB example.
        let key = unhex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = unhex("000102030405060708090a0b0c0d0e0f");
        let plain = unhex("6bc1bee22e409f96e93d7e117393172aae2d");
        let cipher = unhex("3b79424c9c0dd436bace9e0ed4586a4f32b9");

        let mut enc = AesCfb8Encrypt::new(&key, &iv).unwrap();
        let mut buf = plain.clone();
        enc.apply(&mut buf);
        assert_eq!(buf, cipher);

        let mut dec = AesCfb8Decrypt::new(&key, &iv).unwrap();
        dec.apply(&mut buf);
        assert_eq!(buf, plain);

        let mut split = plain.clone();
        let mut enc = AesCfb8Encrypt::new(&key, &iv).unwrap();
        enc.apply(&mut split[..7]);
        enc.apply(&mut split[7..]);
        assert_eq!(split, cipher);
    }

    #[test]
    fn minecraft_hex_digest_vectors() {
        assert_eq!(
            minecraft_hex_digest(b"Notch"),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            minecraft_hex_digest(b"jeb_"),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            minecraft_hex_digest(b"simon"),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
    }

    #[test]
    fn aes_rejects_short_key() {
        assert!(AesCfb8Encrypt::new(&[0; 15], &[0; 16]).is_err());
    }
}
