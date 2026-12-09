//! 26.4's login encryption: an X25519 exchange, keys from HKDF-SHA256, and AES-CFB8
//! with a separate key and IV for each direction.
//!
//! "a" is the server and "b" is us. Both peers are bound into every derived key by
//! name, and the server checks an HMAC over the whole exchange before going on.

use mvmcc_common::SessionError;
use ring::{agreement, hkdf, hmac, rand::SystemRandom};

/// What an X.509-encoded X25519 public key starts with, before its 32 bytes.
const X509_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];

/// Added to the server's salt for HKDF; the same in every client and server.
const FIXED_SALT: [i64; 3] = [
    3_195_254_534_265_565_831,
    8_302_438_179_253_405_948,
    6_794_457_759_077_931_664,
];

const SEPARATOR: &[u8] = b"+";

/// What the server said in its `key` packet, and who we are.
pub(crate) struct Offer<'a> {
    pub protocol: i32,
    pub salt: i64,
    pub server_name: &'a str,
    pub server_key: &'a [u8],
    pub authenticate: bool,
    pub username: &'a str,
}

/// Everything the exchange gives us.
pub(crate) struct Keys {
    pub to_server: [u8; 16],
    pub to_client: [u8; 16],
    pub iv_to_server: [u8; 16],
    pub iv_to_client: [u8; 16],
    /// The `serverId` the session service is told we joined.
    pub join_hash: String,
    /// Our proof, sent with our public key, that we saw the same exchange.
    pub integrity: [u8; 32],
}

/// Makes our key pair and derives the session: our encoded public key and the keys.
pub(crate) fn exchange(offer: &Offer<'_>) -> Result<(Vec<u8>, Keys), SessionError> {
    let failed = |what: &str| SessionError::Message(format!("key exchange: {what}"));
    let server = offer
        .server_key
        .strip_prefix(&X509_PREFIX)
        .filter(|raw| raw.len() == 32)
        .ok_or_else(|| failed("the server's key is not X25519"))?;
    let private =
        agreement::EphemeralPrivateKey::generate(&agreement::X25519, &SystemRandom::new())
            .map_err(|_| failed("no key pair"))?;
    let public = private
        .compute_public_key()
        .map_err(|_| failed("no public key"))?;
    let client_key = [&X509_PREFIX[..], public.as_ref()].concat();
    let server = agreement::UnparsedPublicKey::new(&agreement::X25519, server);
    let keys = agreement::agree_ephemeral(private, &server, |shared| {
        derive(offer, shared, &client_key)
    })
    .map_err(|_| failed("agreement failed"))?
    .ok_or_else(|| failed("derivation failed"))?;
    Ok((client_key, keys))
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive(offer: &Offer<'_>, shared: &[u8], client_key: &[u8]) -> Option<Keys> {
    let mut salt = offer.salt.to_be_bytes().to_vec();
    salt.extend(FIXED_SALT.iter().flat_map(|part| part.to_be_bytes()));
    let master = hkdf::Salt::new(hkdf::HKDF_SHA256, &salt).extract(shared);

    let peers = format!("a={};b={}", offer.server_name, offer.username);
    let connection = format!("{peers};protocol={}", offer.protocol);
    let expand = |label: &str, out: &mut [u8]| -> Option<()> {
        master
            .expand(&[label.as_bytes()], Length(out.len()))
            .ok()?
            .fill(out)
            .ok()
    };
    let (mut to_server, mut to_client) = ([0; 16], [0; 16]);
    let (mut authenticate, mut verify) = ([0; 32], [0; 32]);
    expand(&format!("a_to_b;{connection}"), &mut to_client)?;
    expand(&format!("b_to_a;{connection}"), &mut to_server)?;
    expand(&format!("authenticate;{peers}"), &mut authenticate)?;
    expand(&format!("verify;{peers}"), &mut verify)?;

    let sign = |key: &[u8], parts: &[&[u8]]| -> Option<[u8; 32]> {
        let mut mac = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, key));
        parts.iter().for_each(|part| mac.update(part));
        mac.sign().as_ref().try_into().ok()
    };
    let join = sign(&authenticate, &[offer.server_key, SEPARATOR, client_key])?;
    let integrity = sign(
        &verify,
        &[
            &offer.protocol.to_be_bytes(),
            SEPARATOR,
            &offer.salt.to_be_bytes(),
            SEPARATOR,
            &[if offer.authenticate { 1 } else { 2 }],
            SEPARATOR,
            offer.server_name.as_bytes(),
            SEPARATOR,
            offer.server_key,
            SEPARATOR,
            offer.username.as_bytes(),
            SEPARATOR,
            client_key,
        ],
    )?;
    let (iv_to_client, iv_to_server) = initial_vectors(&integrity);
    Some(Keys {
        to_server,
        to_client,
        iv_to_server,
        iv_to_client,
        join_hash: base32_hex(&join[..25]),
        integrity,
    })
}

/// The two IVs, which vanilla draws from a `java.util.Random` seeded with
/// `Arrays.hashCode` of the integrity digest: server to client first.
fn initial_vectors(integrity: &[u8]) -> ([u8; 16], [u8; 16]) {
    let seed = integrity.iter().fold(1i32, |hash, &byte| {
        hash.wrapping_mul(31).wrapping_add(i32::from(byte as i8))
    });
    let mut random = JavaRandom::new(i64::from(seed));
    (random.block(), random.block())
}

struct JavaRandom(u64);

impl JavaRandom {
    const MULTIPLIER: u64 = 0x5_DEEC_E66D;
    const MASK: u64 = (1 << 48) - 1;

    fn new(seed: i64) -> Self {
        Self((seed as u64 ^ Self::MULTIPLIER) & Self::MASK)
    }

    /// `nextBytes` for 16 bytes: four ints, each from its low byte up.
    fn block(&mut self) -> [u8; 16] {
        let mut out = [0; 16];
        for chunk in out.chunks_exact_mut(4) {
            self.0 = (self.0.wrapping_mul(Self::MULTIPLIER).wrapping_add(0xB)) & Self::MASK;
            chunk.copy_from_slice(&((self.0 >> 16) as u32).to_le_bytes());
        }
        out
    }
}

/// RFC 4648 "base32hex". 25 bytes come out as 40 characters, with no padding.
fn base32_hex(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let (mut out, mut buffer, mut bits) = (String::new(), 0u32, 0);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect()
    }

    /// Every value here was produced by the classes in the 26.4 server jar.
    #[test]
    fn derivation_matches_the_server() {
        let server_key = bytes("302a300506032b656e03210045c4473cbf541b219245390d7dad46bb1c32f2ec4ef9b940aba8d2bc03c37644");
        let client_key = bytes("302a300506032b656e03210096898b109ae57acb4558da2816f5fb5ee563038dbce31d9bc4bbe7802af91a4c");
        let shared = bytes("c135ec01c358c03d518412458aafe06764a1ec5b9ca211e350dfa42afbd99825");
        let offer = Offer {
            protocol: 778,
            salt: 0x0123_4567_89ab_cdef,
            server_name: "server",
            server_key: &server_key,
            authenticate: true,
            username: "Mvmcc_Test",
        };
        let keys = derive(&offer, &shared, &client_key).expect("derives");
        assert_eq!(
            keys.to_server.to_vec(),
            bytes("17576a8bfa2e3cd8f1d7126499214f93")
        );
        assert_eq!(
            keys.to_client.to_vec(),
            bytes("f33edcc53e4016cbc6160079134a9a19")
        );
        assert_eq!(keys.join_hash, "J2FVN8U0FGQRG7B8SUUURACAU7GEBUJA1HNQT6MS");
        assert_eq!(
            keys.integrity.to_vec(),
            bytes("1e27812eb1375591fb380cdd473c42c93bd7954584f405e32ecb75829db0d3e5")
        );
        assert_eq!(
            keys.iv_to_server.to_vec(),
            bytes("2bf9dd7563a93d966046fad133e5df92")
        );
        assert_eq!(
            keys.iv_to_client.to_vec(),
            bytes("5c39cd71e5e7d59768415aae18b94644")
        );
    }

    #[test]
    fn a_key_of_another_kind_is_refused() {
        let offer = Offer {
            protocol: 778,
            salt: 1,
            server_name: "server",
            server_key: &[0; 44],
            authenticate: true,
            username: "Mvmcc",
        };
        assert!(exchange(&offer).is_err());
    }
}
