//! Lightweight HTTP client for local/mock online session services (CI & testing).

use mvmcc_proto::{random_bytes_16, PlayerKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::{offline_uuid, split_host, SessionError};

/// Our chat signing key and where its message chain stands.
pub struct Profile {
    pub key: PlayerKey,
    pub session: [u8; 16],
    pub expires_ms: i64,
    pub certificate: Vec<u8>,
    pub index: i32,
}

const ACCESS_TOKEN: &str = "mvmcc";

pub async fn fetch_profile(services: &str, name: &str) -> Result<Profile, SessionError> {
    request_profile(services, name, "").await
}

/// The same with the certificate in 1.19's own form, which doesn't name the player.
pub async fn fetch_profile_v1(services: &str, name: &str) -> Result<Profile, SessionError> {
    request_profile(services, name, r#","format":1"#).await
}

async fn request_profile(services: &str, name: &str, extra: &str) -> Result<Profile, SessionError> {
    let key = PlayerKey::generate()?;
    let uuid = offline_uuid(name);
    let body = format!(
        r#"{{"uuid":"{}","publicKey":"{}"{extra}}}"#,
        undashed(&uuid),
        base64_encode(key.spki())
    );
    let (status, response) = http_post(services, "/player/certificate", &body).await?;
    if status != 200 {
        return Err(SessionError::Message(format!(
            "certificate request returned {status}: {response}"
        )));
    }
    let expires_ms = json_i64(&response, "expiresAt").ok_or_else(|| {
        SessionError::Message(format!("certificate response missing expiry: {response}"))
    })?;
    let certificate = base64_decode(&json_string(&response, "signature").ok_or_else(|| {
        SessionError::Message(format!(
            "certificate response missing signature: {response}"
        ))
    })?)
    .map_err(SessionError::Message)?;
    Ok(Profile {
        key,
        session: random_bytes_16(),
        expires_ms,
        certificate,
        index: 0,
    })
}

pub async fn post_join(
    services: &str,
    profile: &str,
    server_hash: &str,
) -> Result<(), SessionError> {
    let body = format!(
        r#"{{"accessToken":"{ACCESS_TOKEN}","selectedProfile":"{profile}","serverId":"{server_hash}"}}"#
    );
    let (status, _) = http_post(services, "/session/join", &body).await?;
    if status == 200 || status == 204 {
        Ok(())
    } else {
        Err(SessionError::Message(format!(
            "session join returned {status}"
        )))
    }
}

pub fn undashed(uuid: &[u8; 16]) -> String {
    uuid.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn http_post(services: &str, path: &str, body: &str) -> Result<(u16, String), SessionError> {
    let rest = services
        .strip_prefix("http://")
        .ok_or_else(|| SessionError::Message("services URL must start with http://".into()))?;
    let (host, port) = split_host(rest)?;
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(format!("{host}:{port}")).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut incoming = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        incoming.extend_from_slice(&tmp[..n]);
    }
    let text = String::from_utf8_lossy(&incoming);
    let status = text
        .split_whitespace()
        .nth(1)
        .unwrap_or("0")
        .parse::<u16>()
        .unwrap_or(0);
    let response = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    Ok((status, response))
}

fn json_string(json: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\":\"");
    let start = json.find(&pattern)? + pattern.len();
    let end = json[start..].find('"')? + start;
    Some(json[start..end].to_string())
}

fn json_i64(json: &str, key: &str) -> Option<i64> {
    let pattern = format!("\"{key}\":");
    let start = json.find(&pattern)? + pattern.len();
    let rest = json[start..].trim_start();
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit() && ch != '-')
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | bytes[i + 2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    if bytes.len() - i == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if bytes.len() - i == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Result<u8, String> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("bad base64".into()),
        }
    }
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("bad base64 length".into());
    }
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|byte| **byte == b'=').count();
        let mut n = 0u32;
        for (i, byte) in chunk.iter().enumerate() {
            if *byte == b'=' {
                continue;
            }
            n |= (value(*byte)? as u32) << (18 - 6 * i);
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
