//! UDP query (GameSpy 4), for servers with `enable-query=true`.
//!
//! Unlike the status ping it lists every online player by name, plus the plugin list
//! and world name. Two exchanges on one UDP socket: a challenge (type 9), then a full
//! stat (type 0) with the challenge token, as vanilla's `QueryThreadGs4` expects.

use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use crate::{split_host, SessionError};

const MAGIC: [u8; 2] = [0xFE, 0xFD];
const HANDSHAKE: u8 = 9;
const STAT: u8 = 0;
/// Vanilla answers from a 1460-byte buffer; leave room for bigger servers.
const MAX_REPLY: usize = 65_535;
/// How long one request waits for its reply.
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
/// UDP can drop a datagram; one more try before giving up.
const ATTEMPTS: u32 = 2;

/// A server's full-stat reply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueryInfo {
    /// `hostname`: the MOTD as plain text (legacy `§` codes kept).
    pub motd: String,
    /// `gametype` (`SMP`).
    pub game_type: String,
    /// `game_id` (`MINECRAFT`).
    pub game_id: String,
    /// `version` (`26.3`).
    pub version: String,
    /// `plugins`: server software and plugins, e.g. `Paper on 26.3: LuckPerms 5.4`;
    /// empty on vanilla.
    pub plugins: String,
    /// `map`: the world name.
    pub map: String,
    pub players_online: u32,
    pub players_max: u32,
    /// `hostport`: the game port the server reports (not the query port).
    pub host_port: u16,
    /// `hostip`: the address the server reports for itself.
    pub host_ip: String,
    /// Every online player by name, as the server lists them.
    pub players: Vec<String>,
    /// All key/value pairs in the order sent, including any a server adds.
    pub rules: Vec<(String, String)>,
    /// Round trip of the stat request.
    pub latency_ms: u64,
}

/// Queries `host:port` (the server's `query.port`, often the game port) over UDP.
pub async fn query_udp(address: &str) -> Result<QueryInfo, SessionError> {
    split_host(address)?;
    let target = tokio::net::lookup_host(address)
        .await?
        .next()
        .ok_or_else(|| SessionError::Address(format!("{address} resolves to nothing")))?;
    let local = if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(local).await?;
    socket.connect(target).await?;
    let session = session_id();
    let mut last = None;
    for _ in 0..ATTEMPTS {
        match exchange(&socket, session).await {
            Ok(info) => return Ok(info),
            Err(err @ SessionError::TimedOut(_)) => last = Some(err),
            Err(err) => return Err(err),
        }
    }
    Err(last.unwrap_or_else(|| SessionError::TimedOut("no query reply".into())))
}

async fn exchange(socket: &UdpSocket, session: i32) -> Result<QueryInfo, SessionError> {
    let mut request = Vec::with_capacity(15);
    request.extend_from_slice(&MAGIC);
    request.push(HANDSHAKE);
    request.extend_from_slice(&session.to_be_bytes());
    socket.send(&request).await?;
    let reply = receive(socket, HANDSHAKE, session).await?;
    let token = challenge_token(&reply)?;

    let mut request = Vec::with_capacity(15);
    request.extend_from_slice(&MAGIC);
    request.push(STAT);
    request.extend_from_slice(&session.to_be_bytes());
    request.extend_from_slice(&token.to_be_bytes());
    // Four more bytes ask for the full stat (vanilla checks for a 15-byte packet).
    request.extend_from_slice(&[0; 4]);
    let sent = Instant::now();
    socket.send(&request).await?;
    let reply = receive(socket, STAT, session).await?;
    let mut info = full_stat(&reply)?;
    info.latency_ms = sent.elapsed().as_millis() as u64;
    Ok(info)
}

/// Waits for a reply of `kind` for our session; returns what follows the 5-byte header.
/// Stray datagrams (another session, another type) are skipped.
async fn receive(socket: &UdpSocket, kind: u8, session: i32) -> Result<Vec<u8>, SessionError> {
    let deadline = tokio::time::Instant::now() + REPLY_TIMEOUT;
    let mut buf = vec![0u8; MAX_REPLY];
    loop {
        let n = match tokio::time::timeout_at(deadline, socket.recv(&mut buf)).await {
            Ok(Ok(n)) => n,
            // ICMP port unreachable: Linux says refused, Windows says reset.
            Ok(Err(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
                ) =>
            {
                return Err(SessionError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "nothing answers queries on that port",
                )))
            }
            Ok(Err(err)) => return Err(err.into()),
            Err(_) => {
                return Err(SessionError::TimedOut(format!(
                    "no query reply in {} s (is enable-query on, and is this the query port?)",
                    REPLY_TIMEOUT.as_secs()
                )))
            }
        };
        let reply = &buf[..n];
        if reply.len() >= 5 && reply[0] == kind && reply[1..5] == session.to_be_bytes() {
            return Ok(reply[5..].to_vec());
        }
    }
}

/// The challenge reply carries the token as a NUL-terminated decimal string.
fn challenge_token(body: &[u8]) -> Result<i32, SessionError> {
    let mut r = Cursor { buf: body, at: 0 };
    let text = r.text()?;
    text.trim()
        .parse::<i64>()
        .ok()
        // The token is a Java int; parse wide in case it is written unsigned.
        .and_then(|n| {
            i32::try_from(n)
                .ok()
                .or(u32::try_from(n).ok().map(|u| u as i32))
        })
        .ok_or_else(|| bad(&format!("challenge token {text:?}")))
}

fn full_stat(body: &[u8]) -> Result<QueryInfo, SessionError> {
    let mut r = Cursor { buf: body, at: 0 };
    // "splitnum\0" 0x80 0x00
    if r.text()? != "splitnum" {
        return Err(bad("full stat without splitnum"));
    }
    r.skip(2)?;
    let mut info = QueryInfo::default();
    loop {
        let key = r.text()?;
        if key.is_empty() {
            break;
        }
        let value = r.text()?;
        match key.as_str() {
            "hostname" => info.motd = value.clone(),
            "gametype" => info.game_type = value.clone(),
            "game_id" => info.game_id = value.clone(),
            "version" => info.version = value.clone(),
            "plugins" => info.plugins = value.clone(),
            "map" => info.map = value.clone(),
            "numplayers" => info.players_online = value.trim().parse().unwrap_or(0),
            "maxplayers" => info.players_max = value.trim().parse().unwrap_or(0),
            "hostport" => info.host_port = value.trim().parse().unwrap_or(0),
            "hostip" => info.host_ip = value.clone(),
            _ => {}
        }
        info.rules.push((key, value));
    }
    // 0x01 "player_\0" 0x00, then names until an empty one.
    r.skip(1)?;
    if r.text()? != "player_" {
        return Err(bad("full stat without a player section"));
    }
    r.skip(1)?;
    loop {
        // Some servers end the packet without the final empty name.
        if r.at >= r.buf.len() {
            break;
        }
        let name = r.text()?;
        if name.is_empty() {
            break;
        }
        info.players.push(name);
    }
    Ok(info)
}

fn bad(what: &str) -> SessionError {
    SessionError::Message(format!("query reply not understood: {what}"))
}

/// A random session id; the low nibble of each byte only, as GameSpy clients send.
fn session_id() -> i32 {
    let bytes = mvmcc_proto::random_bytes_16();
    i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) & 0x0F0F_0F0F
}

struct Cursor<'a> {
    buf: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    /// A NUL-terminated UTF-8 string (invalid bytes replaced).
    fn text(&mut self) -> Result<String, SessionError> {
        let rest = self.buf.get(self.at..).unwrap_or_default();
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| bad("string without its terminator"))?;
        self.at += end + 1;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    fn skip(&mut self, n: usize) -> Result<(), SessionError> {
        if self.at + n > self.buf.len() {
            return Err(bad("reply ended early"));
        }
        self.at += n;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A full-stat body the way vanilla's `buildRuleResponse` writes it.
    fn vanilla_body(rules: &[(&str, &str)], players: &[&str]) -> Vec<u8> {
        let mut out = b"splitnum\0\x80\0".to_vec();
        for (k, v) in rules {
            out.extend_from_slice(k.as_bytes());
            out.push(0);
            out.extend_from_slice(v.as_bytes());
            out.push(0);
        }
        out.push(0);
        out.extend_from_slice(b"\x01player_\0\0");
        for p in players {
            out.extend_from_slice(p.as_bytes());
            out.push(0);
        }
        out.push(0);
        out
    }

    const RULES: &[(&str, &str)] = &[
        ("hostname", "§aA Minecraft Server ✓"),
        ("gametype", "SMP"),
        ("game_id", "MINECRAFT"),
        ("version", "26.3"),
        ("plugins", ""),
        ("map", "world"),
        ("numplayers", "2"),
        ("maxplayers", "20"),
        ("hostport", "25565"),
        ("hostip", "127.0.0.1"),
    ];

    #[test]
    fn reads_vanillas_full_stat() {
        let info = full_stat(&vanilla_body(RULES, &["Mvmcc", "Steve"])).unwrap();
        assert_eq!(info.motd, "§aA Minecraft Server ✓");
        assert_eq!(info.version, "26.3");
        assert_eq!(info.map, "world");
        assert_eq!((info.players_online, info.players_max), (2, 20));
        assert_eq!(info.host_port, 25565);
        assert_eq!(info.players, ["Mvmcc", "Steve"]);
        assert_eq!(info.rules.len(), 10);
    }

    #[test]
    fn challenge_tokens_parse_signed_and_unsigned() {
        assert_eq!(challenge_token(b"9513307\0").unwrap(), 9_513_307);
        assert_eq!(challenge_token(b"-12\0").unwrap(), -12);
        assert_eq!(challenge_token(b"4294967295\0").unwrap(), -1);
        assert!(challenge_token(b"abc\0").is_err());
        assert!(challenge_token(b"123").is_err());
    }

    #[test]
    fn truncated_replies_are_errors_not_panics() {
        let body = vanilla_body(RULES, &["Mvmcc"]);
        for cut in 0..body.len() - 1 {
            // Every prefix either parses (the final terminators are optional) or errs.
            let _ = full_stat(&body[..cut]);
        }
        assert!(full_stat(b"").is_err());
        assert!(full_stat(b"nonsense\0\0\0").is_err());
    }

    /// A fake query server: answers the challenge, then checks the token and the
    /// 15-byte full-stat request before replying, like vanilla.
    #[tokio::test]
    async fn talks_to_a_query_server() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            let token: i32 = 9_513_307;
            loop {
                let Ok((n, from)) = server.recv_from(&mut buf).await else {
                    return;
                };
                let req = &buf[..n];
                if req[..2] != MAGIC {
                    continue;
                }
                let mut reply = vec![req[2]];
                reply.extend_from_slice(&req[3..7]);
                match req[2] {
                    HANDSHAKE => {
                        reply.extend_from_slice(format!("{token}\0").as_bytes());
                    }
                    STAT if n == 15 && req[7..11] == token.to_be_bytes() => {
                        reply.extend_from_slice(&vanilla_body(RULES, &["Mvmcc"]));
                    }
                    _ => continue,
                }
                let _ = server.send_to(&reply, from).await;
            }
        });
        let info = query_udp(&address).await.unwrap();
        assert_eq!(info.version, "26.3");
        assert_eq!(info.players, ["Mvmcc"]);
    }

    #[tokio::test]
    async fn a_closed_port_is_refused() {
        let gone = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = gone.local_addr().unwrap().to_string();
        drop(gone);
        let err = query_udp(&address).await.unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Refused, "{err}");
    }

    #[tokio::test]
    async fn a_silent_port_times_out() {
        // A bound socket that never answers.
        let quiet = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = quiet.local_addr().unwrap().to_string();
        let err = query_udp(&address).await.unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::TimedOut, "{err}");
    }
}
