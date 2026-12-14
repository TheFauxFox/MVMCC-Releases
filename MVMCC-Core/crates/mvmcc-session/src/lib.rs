//! The front door: connects to a server and hands the session to the crate that speaks
//! its protocol. Frontends use the names here; the protocol crates stay out of sight.

mod address;
mod query;
mod reconnect;
mod status;
mod version;

use std::time::Duration;

use address::resolve;
use mvmcc_auth::SavedSession;
use mvmcc_common::{dial, split_host, Join};
use mvmcc_v778::packet_id;
use tokio::sync::mpsc;

#[cfg(not(feature = "fault-injection"))]
use mvmcc_common::Fault;
#[cfg(feature = "fault-injection")]
pub use mvmcc_common::Fault;
pub use mvmcc_common::{
    clicked_line, offline_uuid, read_capture, set_capture, BossBar, BossColor, CaptureConfig,
    CapturedFrame, ChatMode, ChatSender, ChatSource, Click, ClientSettings, Command, ErrorKind,
    Event, Handle, MainHand, Player, SessionError, Sidebar, SidebarLine, SkinParts, Span, MAX_BODY,
};
/// The newest protocol spoken.
pub use mvmcc_data::NEWEST as PROTOCOL;
#[cfg(feature = "fault-injection")]
pub use mvmcc_v778::{chat_body, faulted_packet_id};
pub use query::{query_udp, QueryInfo};
pub use reconnect::{barred_kick, retryable_kick, Backoff, DUPLICATE_LOGIN_KEY, STABLE_AFTER};
pub use status::{query_status, StatusQuery};
pub use version::{check_version, server_version, supported_versions, ServerVersion};

/// How long `connect` waits for the status ping that checks the server's version.
const VERSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

pub async fn connect_offline(
    server: &str,
    name: &str,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    connect_offline_as(server, name, None).await
}

/// [`connect_offline`], speaking `protocol` instead of what the server's status says.
///
/// For servers behind a proxy: BungeeCord and Velocity answer a status ping with the
/// asker's own protocol, so it says nothing about the server behind them.
pub async fn connect_offline_as(
    server: &str,
    name: &str,
    protocol: Option<i32>,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    connect(server, name, Fault::None, None, None, protocol).await
}

pub async fn connect_online(
    server: &str,
    name: &str,
    services: &str,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    connect_online_as(server, name, services, None).await
}

/// [`connect_online`] with the protocol chosen, as [`connect_offline_as`].
pub async fn connect_online_as(
    server: &str,
    name: &str,
    services: &str,
    protocol: Option<i32>,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    let services = Some(services.to_string());
    connect(server, name, Fault::None, services, None, protocol).await
}

pub async fn connect_account(
    server: &str,
    session: SavedSession,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    connect_account_as(server, session, None).await
}

/// [`connect_account`] with the protocol chosen, as [`connect_offline_as`].
pub async fn connect_account_as(
    server: &str,
    session: SavedSession,
    protocol: Option<i32>,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    let name = session.name.clone();
    connect(server, &name, Fault::None, None, Some(session), protocol).await
}

#[cfg(feature = "fault-injection")]
pub async fn connect_offline_faulted(
    server: &str,
    name: &str,
    fault: Fault,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    connect(server, name, fault, None, None, None).await
}

#[cfg(feature = "fault-injection")]
pub async fn connect_online_faulted(
    server: &str,
    name: &str,
    services: &str,
    fault: Fault,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    connect(server, name, fault, Some(services.to_string()), None, None).await
}

async fn connect(
    server: &str,
    name: &str,
    fault: Fault,
    services: Option<String>,
    session: Option<SavedSession>,
    chosen: Option<i32>,
) -> Result<(Handle, mpsc::Receiver<Event>), SessionError> {
    if !(3..=16).contains(&name.chars().count()) {
        return Err(SessionError::Message(
            "offline name must be 3 to 16 characters".into(),
        ));
    }
    let (host, port) = resolve(server).await?;
    let target = mvmcc_common::join_host(&host, port);
    let protocol = match chosen {
        Some(protocol) if mvmcc_data::protocol(protocol).is_some() => Some(protocol),
        Some(protocol) => {
            return Err(SessionError::UnsupportedVersion(format!(
                "protocol {protocol} isn't supported"
            )))
        }
        None => precheck_version(&host, port).await?,
    };
    let stream = dial(&target).await?;
    let (tx, rx_cmd) = mpsc::channel(32);
    let (tx_ev, rx_ev) = mpsc::channel(64);
    let name = name.to_string();
    tokio::spawn(async move {
        let join = Join {
            stream,
            host,
            port,
            name,
            fault,
            services,
            session,
            commands: rx_cmd,
            events: tx_ev.clone(),
        };
        // A server that didn't say gets the newest, which is what proxies expect.
        let ended = match protocol {
            Some(mvmcc_v47::PROTOCOL) => mvmcc_v47::run(join).await,
            Some(older) if mvmcc_v340::speaks(older) => mvmcc_v340::run(join, older).await,
            Some(older) if mvmcc_v758::speaks(older) => mvmcc_v758::run(join, older).await,
            Some(older) if mvmcc_v760::speaks(older) => mvmcc_v760::run(join, older).await,
            Some(older) if mvmcc_v763::speaks(older) => mvmcc_v763::run(join, older).await,
            Some(older) if mvmcc_v765::speaks(older) => mvmcc_v765::run(join, older).await,
            Some(older) if mvmcc_v776::speaks(older) => mvmcc_v776::run(join, older).await,
            Some(mvmcc_v777::PROTOCOL) => mvmcc_v777::run(join).await,
            Some(newer) if mvmcc_v778::speaks(newer) => mvmcc_v778::run(join, newer).await,
            _ => mvmcc_v778::run(join, PROTOCOL).await,
        };
        if let Err(err) = ended {
            log::warn!("session ended with an error ({:?}): {err}", err.kind());
            let _ = tx_ev
                .send(Event::Error {
                    kind: err.kind(),
                    message: err.to_string(),
                    frame: 0,
                })
                .await;
        } else {
            log::info!("session ended");
        }
    });
    Ok((Handle::new(tx), rx_ev))
}

/// The protocol the server's status reports, refusing before login when it is one we
/// can't speak. A failed or slow status ping, or a status without a version, lets the
/// join go ahead (`None`): the server then decides.
async fn precheck_version(host: &str, port: u16) -> Result<Option<i32>, SessionError> {
    let server = mvmcc_common::join_host(host, port);
    let status =
        match tokio::time::timeout(VERSION_CHECK_TIMEOUT, status::query_resolved(host, port)).await
        {
            Ok(Ok(status)) => status,
            Ok(Err(err)) => {
                log::info!("version check skipped for {server}: status ping failed ({err})");
                return Ok(None);
            }
            Err(_) => {
                log::info!("version check skipped for {server}: status ping timed out");
                return Ok(None);
            }
        };
    let Some(version) = server_version(&status.json) else {
        log::info!("version check skipped for {server}: status has no version");
        return Ok(None);
    };
    check_version(&version).map_err(|message| {
        log::warn!(
            "refusing {server}: protocol {} ({})",
            version.protocol,
            version.name
        );
        SessionError::UnsupportedVersion(message)
    })?;
    Ok(Some(version.protocol))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mvmcc_data::{Direction, State};
    use mvmcc_v777::client_information;
    use std::time::Duration;

    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_chosen_protocol_is_used_without_asking() {
        use tokio::io::AsyncReadExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let first = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut start = [0; 3];
            socket.read_exact(&mut start).await.unwrap();
            start
        });
        let _session = connect_offline_as(&address, "Mvmcc", Some(47))
            .await
            .unwrap();
        // Length, packet id 0, protocol: the first connection is the login itself.
        assert_eq!(first.await.unwrap()[1..], [0, 47]);
        let refused = connect_offline_as(&address, "Mvmcc", Some(5)).await;
        assert!(matches!(refused, Err(SessionError::UnsupportedVersion(_))));
    }

    /// The first event of a session, or the connect error's kind.
    async fn outcome(server: &str) -> Result<Event, ErrorKind> {
        let (_handle, mut events) = connect_offline(server, "Mvmcc")
            .await
            .map_err(|err| err.kind())?;
        loop {
            match tokio::time::timeout(Duration::from_secs(20), events.recv()).await {
                Ok(Some(Event::Status { .. })) => continue,
                Ok(Some(event)) => return Ok(event),
                other => panic!("no ending event: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn nothing_listening_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        drop(listener);
        assert_eq!(outcome(&address).await.unwrap_err(), ErrorKind::Refused);
    }

    #[tokio::test]
    async fn unknown_hosts_are_named_as_such() {
        // `.invalid` never resolves (RFC 2606).
        assert_eq!(
            outcome("mvmcc-test.invalid:25565").await.unwrap_err(),
            ErrorKind::UnknownHost
        );
        assert_eq!(
            outcome("no-port-here").await.unwrap_err(),
            ErrorKind::Address
        );
    }

    #[tokio::test]
    async fn a_server_that_hangs_up_is_an_error_not_a_kick() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });
        match outcome(&address).await {
            Ok(Event::Error { kind, .. }) => assert_eq!(kind, ErrorKind::Closed),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn login_kicks_keep_their_colours() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let id = packet_id(
            State::Login,
            Direction::Clientbound,
            "minecraft:login_disconnect",
        )
        .unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let json = r#"{"text":"You are banned","color":"red","extra":["\nReason: ",{"text":"spam","bold":true}]}"#;
                let mut body = mvmcc_proto::Writer::new();
                body.varint(id);
                body.string(json);
                let body = body.into_vec();
                let mut frame = mvmcc_proto::Writer::new();
                frame.varint(body.len() as i32);
                let mut bytes = frame.into_vec();
                bytes.extend_from_slice(&body);
                let _ = socket.write_all(&bytes).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        match outcome(&address).await {
            Ok(Event::Kicked { reason, spans, .. }) => {
                assert_eq!(reason, "You are banned\nReason: spam");
                assert_eq!(spans[0].color, Some(0xFF5555));
                assert!(spans.last().unwrap().bold);
            }
            other => panic!("{other:?}"),
        }
    }

    /// One uncompressed frame: length, packet id, body.
    fn frame(id: i32, body: &[u8]) -> Vec<u8> {
        let mut packet = mvmcc_proto::Writer::new();
        packet.varint(id);
        packet.bytes(body);
        let packet = packet.into_vec();
        let mut out = mvmcc_proto::Writer::new();
        out.varint(packet.len() as i32);
        let mut bytes = out.into_vec();
        bytes.extend_from_slice(&packet);
        bytes
    }

    #[tokio::test]
    async fn a_shutdown_kick_says_so_and_may_be_retried() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let finished = packet_id(
            State::Login,
            Direction::Clientbound,
            "minecraft:login_finished",
        )
        .unwrap();
        let disconnect = packet_id(
            State::Configuration,
            Direction::Clientbound,
            "minecraft:disconnect",
        )
        .unwrap();
        // {"translate": "multiplayer.disconnect.duplicate_login"} as network NBT.
        let mut nbt = vec![0x0A, 0x08];
        nbt.extend_from_slice(&(b"translate".len() as u16).to_be_bytes());
        nbt.extend_from_slice(b"translate");
        nbt.extend_from_slice(&(DUPLICATE_LOGIN_KEY.len() as u16).to_be_bytes());
        nbt.extend_from_slice(DUPLICATE_LOGIN_KEY.as_bytes());
        nbt.push(0x00);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut bytes = frame(finished, &[]);
                bytes.extend_from_slice(&frame(disconnect, &nbt));
                let _ = socket.write_all(&bytes).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        match outcome(&address).await {
            Ok(Event::Kicked { reason, key, .. }) => {
                assert_eq!(reason, "You logged in from another location");
                assert_eq!(key.as_deref(), Some(DUPLICATE_LOGIN_KEY));
                assert!(!retryable_kick(key.as_deref()));
            }
            other => panic!("{other:?}"),
        }
    }

    /// Reads one uncompressed, unencrypted frame: (packet id, body).
    async fn read_frame(socket: &mut tokio::net::TcpStream) -> std::io::Result<(i32, Vec<u8>)> {
        use tokio::io::AsyncReadExt;
        let mut len = 0usize;
        for shift in (0..35).step_by(7) {
            let byte = socket.read_u8().await?;
            len |= usize::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                break;
            }
        }
        let mut packet = vec![0; len];
        socket.read_exact(&mut packet).await?;
        let mut r = mvmcc_proto::Reader::new(&packet);
        let id = r.varint().map_err(std::io::Error::other)?;
        Ok((id, r.rest().to_vec()))
    }

    #[tokio::test]
    async fn client_settings_go_out_at_login_and_as_updates() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let finished = packet_id(
            State::Login,
            Direction::Clientbound,
            "minecraft:login_finished",
        )
        .unwrap();
        let info = packet_id(
            State::Configuration,
            Direction::Serverbound,
            "minecraft:client_information",
        )
        .unwrap();
        let (seen_tx, mut seen) = mpsc::channel::<Vec<u8>>(4);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                // The handshake's last field says status (1) or login (2).
                let Ok((_, handshake)) = read_frame(&mut socket).await else {
                    continue;
                };
                if handshake.last() != Some(&2) {
                    continue;
                }
                let _ = read_frame(&mut socket).await; // login_start
                                                       // Give the client time to queue its settings before login finishes.
                tokio::time::sleep(Duration::from_millis(300)).await;
                let _ = socket.write_all(&frame(finished, &[])).await;
                while let Ok((id, body)) = read_frame(&mut socket).await {
                    if id == info {
                        let _ = seen_tx.send(body).await;
                    }
                }
            }
        });
        let (handle, _events) = connect_offline(&address, "Mvmcc").await.unwrap();
        let german = ClientSettings {
            locale: "de_de".into(),
            chat_mode: ChatMode::CommandsOnly,
            skin_parts: SkinParts(SkinParts::HAT),
            ..ClientSettings::default()
        };
        handle.set_client_settings(german.clone()).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), seen.recv())
                .await
                .unwrap()
                .unwrap(),
            client_information(&german),
            "at login"
        );
        let hidden = ClientSettings {
            chat_mode: ChatMode::Hidden,
            ..german
        };
        handle.set_client_settings(hidden.clone()).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), seen.recv())
                .await
                .unwrap()
                .unwrap(),
            client_information(&hidden),
            "update"
        );
        let bad = ClientSettings {
            locale: "x".repeat(17),
            ..ClientSettings::default()
        };
        assert!(handle.set_client_settings(bad).await.is_err());
    }

    #[tokio::test]
    async fn capture_records_frames_in_order_and_redacts_secrets() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let port = listener.local_addr().unwrap().port();
        let id = |state, direction, name| packet_id(state, direction, name).unwrap();
        let finished = id(
            State::Login,
            Direction::Clientbound,
            "minecraft:login_finished",
        );
        let store = id(
            State::Configuration,
            Direction::Clientbound,
            "minecraft:store_cookie",
        );
        let request = id(
            State::Configuration,
            Direction::Clientbound,
            "minecraft:cookie_request",
        );
        let payload = id(
            State::Configuration,
            Direction::Clientbound,
            "minecraft:custom_payload",
        );
        let disconnect = id(
            State::Configuration,
            Direction::Clientbound,
            "minecraft:disconnect",
        );
        let response = id(
            State::Configuration,
            Direction::Serverbound,
            "minecraft:cookie_response",
        );
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let Ok((_, handshake)) = read_frame(&mut socket).await else {
                    continue;
                };
                if handshake.last() != Some(&2) {
                    continue;
                }
                let _ = read_frame(&mut socket).await; // login_start
                let _ = socket.write_all(&frame(finished, &[])).await;
                let mut cookie = mvmcc_proto::Writer::new();
                cookie.string("mvmcc:k");
                cookie.byte_array(b"s3cret-cookie");
                let mut ask = mvmcc_proto::Writer::new();
                ask.string("mvmcc:k");
                let mut bytes = frame(store, &cookie.into_vec());
                bytes.extend_from_slice(&frame(request, &ask.into_vec()));
                let _ = socket.write_all(&bytes).await;
                while let Ok((got, _)) = read_frame(&mut socket).await {
                    if got == response {
                        break;
                    }
                }
                let mut big = mvmcc_proto::Writer::new();
                big.string("mvmcc:big");
                big.bytes(&vec![7u8; MAX_BODY + 1]);
                let mut bytes = frame(payload, &big.into_vec());
                bytes.extend_from_slice(&frame(disconnect, &[0x08, 0x00, 0x03, b'b', b'y', b'e']));
                let _ = socket.write_all(&bytes).await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        let dir = std::env::temp_dir().join(format!("mvmcc-capture-{}-{port}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        set_capture(Some(CaptureConfig {
            dir: dir.clone(),
            full: false,
        }));
        let result = outcome(&address).await;
        set_capture(None);
        assert!(matches!(result, Ok(Event::Kicked { .. })), "{result:?}");

        // Other tests may connect while capture is on; ours is the file for this port.
        let path = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| {
                p.to_string_lossy()
                    .ends_with(&format!("-127.0.0.1-{port}.jsonl"))
            })
            .expect("capture file");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains(&to_hex_for_test(b"s3cret-cookie")),
            "cookie leaked"
        );
        let (header, frames) = read_capture(&path).unwrap();
        assert_eq!(header["protocol"], PROTOCOL);
        let seen: Vec<(bool, &str, &str)> = frames
            .iter()
            .map(|f| (f.inbound, f.state.as_str(), f.name.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (false, "handshake", "minecraft:intention"),
                (false, "login", "minecraft:hello"),
                (true, "login", "minecraft:login_finished"),
                (false, "login", "minecraft:login_acknowledged"),
                (false, "configuration", "minecraft:client_information"),
                (false, "configuration", "minecraft:custom_payload"),
                (true, "configuration", "minecraft:store_cookie"),
                (true, "configuration", "minecraft:cookie_request"),
                (false, "configuration", "minecraft:cookie_response"),
                (true, "configuration", "minecraft:custom_payload"),
                (true, "configuration", "minecraft:disconnect"),
            ]
        );
        let by_name = |inbound: bool, name: &str| {
            frames
                .iter()
                .find(|f| f.inbound == inbound && f.name == name)
                .unwrap()
        };
        // Bodies round-trip exactly; redacted and oversized ones keep only their length.
        assert_eq!(
            by_name(false, "minecraft:client_information").body,
            Some(client_information(&ClientSettings::default()))
        );
        assert_eq!(by_name(true, "minecraft:store_cookie").body, None);
        assert_eq!(by_name(false, "minecraft:cookie_response").body, None);
        let big = by_name(true, "minecraft:custom_payload");
        assert_eq!(big.body, None);
        assert!(big.len > MAX_BODY);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn to_hex_for_test(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
