//! Refusing servers on a protocol Core has no data for, before logging in.

use serde_json::Value;

/// What a server says it runs, from the `version` object of its status JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerVersion {
    /// `version.name` with `§` formatting codes removed, e.g. `Paper 26.4`.
    pub name: String,
    pub protocol: i32,
}

/// Reads `version.name` and `version.protocol` from a status response.
pub fn server_version(status_json: &str) -> Option<ServerVersion> {
    let json: Value = serde_json::from_str(status_json).ok()?;
    let version = json.get("version")?;
    let protocol = i32::try_from(version.get("protocol")?.as_i64()?).ok()?;
    let name = strip_formatting(version.get("name").and_then(Value::as_str).unwrap_or(""));
    Some(ServerVersion { name, protocol })
}

/// Minecraft versions Core can join, oldest first.
pub fn supported_versions() -> Vec<&'static str> {
    let mut protocols = mvmcc_data::PROTOCOLS.to_vec();
    protocols.sort_unstable();
    protocols
        .iter()
        .filter_map(|id| mvmcc_data::protocol(*id))
        .flat_map(|p| p.versions.iter().copied())
        .collect()
}

/// `Err` with a message for the user when Core can't speak the server's protocol.
///
/// A protocol of 0 or below is let through: networks use fake values to put custom
/// text in the server list, so it says nothing about what they accept.
pub fn check_version(server: &ServerVersion) -> Result<(), String> {
    let protocol = server.protocol;
    if protocol <= 0 || mvmcc_data::protocol(protocol).is_some() {
        return Ok(());
    }
    let supported = supported_versions();
    let (Some(oldest), Some(newest)) = (supported.first(), supported.last()) else {
        return Err("no Minecraft versions are supported".into());
    };
    let shown = if server.name.is_empty() {
        format!("protocol {protocol}")
    } else {
        server.name.clone()
    };
    let max = mvmcc_data::PROTOCOLS.iter().copied().max().unwrap_or(0);
    let min = mvmcc_data::PROTOCOLS.iter().copied().min().unwrap_or(0);
    Err(if protocol > max {
        format!("server is {shown}, newest supported is {newest}")
    } else if protocol < min {
        format!("server is {shown}, oldest supported is {oldest}")
    } else {
        format!("server is {shown}, which MVMCC doesn't support")
    })
}

fn strip_formatting(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            chars.next();
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(name: &str, protocol: i32) -> ServerVersion {
        ServerVersion {
            name: name.into(),
            protocol,
        }
    }

    /// The newest release in the protocol data, so a new one needs no change here.
    fn newest() -> &'static str {
        mvmcc_data::protocol(crate::PROTOCOL)
            .and_then(|p| p.versions.last())
            .expect("the newest protocol has data")
    }

    #[test]
    fn reads_the_version_object() {
        let json = r#"{"version":{"name":"§6Paper §r99.1","protocol":9999},"description":"x"}"#;
        assert_eq!(server_version(json), Some(version("Paper 99.1", 9999)));
        assert_eq!(server_version(r#"{"description":"x"}"#), None);
        assert_eq!(server_version("not json"), None);
    }

    #[test]
    fn supported_protocol_passes() {
        assert_eq!(check_version(&version("Paper 26.3", 777)), Ok(()));
    }

    #[test]
    fn newer_and_older_servers_are_refused_with_the_range() {
        assert_eq!(
            check_version(&version("Paper 99.1", 9999)).unwrap_err(),
            format!("server is Paper 99.1, newest supported is {}", newest())
        );
        assert_eq!(
            check_version(&version("1.7.10", 5)).unwrap_err(),
            "server is 1.7.10, oldest supported is 1.8"
        );
        assert_eq!(check_version(&version("1.8.9", 47)), Ok(()));
        // Between the two: not "too old" or "too new", just not one of ours.
        assert_eq!(
            check_version(&version("15w40b", 76)).unwrap_err(),
            "server is 15w40b, which MVMCC doesn't support"
        );
        assert_eq!(
            check_version(&version("", 9999)).unwrap_err(),
            format!("server is protocol 9999, newest supported is {}", newest())
        );
    }

    /// A fake server that answers every status ping with protocol 9999 and counts
    /// connections. `connect_offline` must refuse after the status connection alone.
    #[tokio::test]
    async fn connect_refuses_before_login() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        use mvmcc_proto::{decode_frame, encode_frame, frame_wire_len, Compression, Writer};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let counter = accepted.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                counter.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut frames = 0;
                    let mut tmp = [0u8; 1024];
                    loop {
                        let Ok(n) = socket.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        while let Ok(Some(len)) = frame_wire_len(&buf) {
                            let (frame, _) = decode_frame(&buf[..len], Compression::Off).unwrap();
                            buf.drain(..len);
                            frames += 1;
                            let reply = match frames {
                                1 => continue,
                                2 => {
                                    let mut out = Writer::new();
                                    out.string(
                                        r#"{"version":{"name":"Paper 99.1","protocol":9999}}"#,
                                    );
                                    encode_frame(0, &out.into_vec(), Compression::Off).unwrap()
                                }
                                _ => encode_frame(1, &frame.body, Compression::Off).unwrap(),
                            };
                            let _ = socket.write_all(&reply).await;
                        }
                    }
                });
            }
        });

        let err = crate::connect_offline(&format!("127.0.0.1:{port}"), "Mvmcc")
            .await
            .err()
            .expect("connect must refuse");
        assert!(
            matches!(err, crate::SessionError::UnsupportedVersion(_)),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            format!("server is Paper 99.1, newest supported is {}", newest())
        );
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "login connection was opened"
        );
    }

    #[test]
    fn fake_protocols_are_let_through() {
        assert_eq!(check_version(&version("Maintenance", -1)), Ok(()));
        assert_eq!(check_version(&version("", 0)), Ok(()));
    }
}
