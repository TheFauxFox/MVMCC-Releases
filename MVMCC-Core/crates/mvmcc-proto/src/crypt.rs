use aes::Aes128;
use base64::Engine;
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
    signer: SigningKey<Sha256>,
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
        Ok(Self {
            signer: SigningKey::<Sha256>::new(key),
            spki,
        })
    }

    pub fn generate() -> Result<Self, ProtoError> {
        let key = PrivateKey::new(&mut rand::rng(), 2048).map_err(|_| ProtoError::BadRsa)?;
        let spki = key
            .to_public_key()
            .to_public_key_der()
            .map_err(|_| ProtoError::BadRsa)?
            .as_bytes()
            .to_vec();
        Ok(Self {
            signer: SigningKey::<Sha256>::new(key),
            spki,
        })
    }

    pub fn spki(&self) -> &[u8] {
        &self.spki
    }

    pub fn sign(&self, data: &[u8]) -> Result<[u8; 256], ProtoError> {
        // Blinded, so how long signing takes says nothing about the key. The signature
        // is the same either way: PKCS#1 v1.5 is deterministic.
        let signature = self.signer.sign_with_rng(&mut rand::rng(), data);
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

fn pem_base64(pem: &str) -> Result<Vec<u8>, ProtoError> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("-----"))
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(body)
        .map_err(|_| ProtoError::BadRsa)
}

/// PKCS#1 v1.5 encryption of `data` under an X.509 SubjectPublicKeyInfo RSA key.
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
    fn pem_bodies_are_strict_base64() {
        let pem = concat!(
            "-----BEGIN PRIVATE ",
            "KEY-----\nAQID\nBAU=\n-----END PRIVATE ",
            "KEY-----"
        );
        assert_eq!(pem_base64(pem).unwrap(), vec![1, 2, 3, 4, 5]);
        // A padding sign in the middle was accepted by the old hand-written decoder.
        assert!(pem_base64("AQ==AQID").is_err());
        assert!(pem_base64("AQI").is_err());
    }

    #[test]
    fn aes_rejects_short_key() {
        assert!(AesCfb8Encrypt::new(&[0; 15], &[0; 16]).is_err());
    }
}
