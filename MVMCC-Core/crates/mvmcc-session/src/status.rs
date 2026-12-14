//! Server-list status ping (handshake intent 1, status request, ping/pong).

use mvmcc_data::{Direction, State};
use mvmcc_proto::{encode_frame, frame_wire_len, Compression, Reader, Writer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::{address::resolve, packet_id, SessionError, PROTOCOL};

pub struct StatusQuery {
    pub json: String,
    /// The payload the server echoed back in its pong (not a time).
    pub ping: i64,
    /// Round trip of the ping/pong exchange, in milliseconds.
    pub latency_ms: u64,
}

/// Server-list status ping. A separate connection from login: handshake intent 1, status request, ping.
/// The address is resolved as for a join (SRV record on the default port).
pub async fn query_status(server: &str) -> Result<StatusQuery, SessionError> {
    query_status_within(server, std::time::Duration::from_secs(15)).await
}

/// One deadline for the whole ping, so a server that drips a byte at a time can't hold it
/// (the per-read timeout alone restarts with every byte).
async fn query_status_within(
    server: &str,
    deadline: std::time::Duration,
) -> Result<StatusQuery, SessionError> {
    let ping = async {
        let (host, port) = resolve(server).await?;
        query_resolved(&host, port).await
    };
    tokio::time::timeout(deadline, ping)
        .await
        .map_err(|_| SessionError::TimedOut(format!("no status from {server} in time")))?
}

/// The status ping at an address already resolved.
pub(crate) async fn query_resolved(host: &str, port: u16) -> Result<StatusQuery, SessionError> {
    let mut stream = crate::dial(&mvmcc_common::join_host(host, port)).await?;
    let mut hello = Writer::new();
    hello.varint(PROTOCOL);
    hello.string(host);
    hello.i16(port as i16);
    hello.varint(1);
    let id = packet_id(
        State::Handshake,
        Direction::Serverbound,
        "minecraft:intention",
    )?;
    stream
        .write_all(&encode_frame(id, &hello.into_vec(), Compression::Off)?)
        .await?;
    let id = packet_id(
        State::Status,
        Direction::Serverbound,
        "minecraft:status_request",
    )?;
    stream
        .write_all(&encode_frame(id, &[], Compression::Off)?)
        .await?;
    let mut buf = Vec::new();
    let (response_id, body) = read_packet(&mut stream, &mut buf).await?;
    if response_id
        != packet_id(
            State::Status,
            Direction::Clientbound,
            "minecraft:status_response",
        )?
    {
        return Err(SessionError::Message(format!(
            "status response id {response_id}"
        )));
    }
    let json = Reader::new(&body)
        .string(1_048_576)
        .map_err(|err| SessionError::Message(err.to_string()))?;
    let ping = 0x0C05_F00D_i64;
    let mut payload = Writer::new();
    payload.i64(ping);
    let id = packet_id(
        State::Status,
        Direction::Serverbound,
        "minecraft:ping_request",
    )?;
    let sent = std::time::Instant::now();
    stream
        .write_all(&encode_frame(id, &payload.into_vec(), Compression::Off)?)
        .await?;
    let (pong_id, pong_body) = read_packet(&mut stream, &mut buf).await?;
    let latency_ms = sent.elapsed().as_millis() as u64;
    if pong_id
        != packet_id(
            State::Status,
            Direction::Clientbound,
            "minecraft:pong_response",
        )?
    {
        return Err(SessionError::Message(format!("pong id {pong_id}")));
    }
    let echoed = Reader::new(&pong_body)
        .i64()
        .map_err(|err| SessionError::Message(err.to_string()))?;
    if echoed != ping {
        return Err(SessionError::Message(format!("pong echoed {echoed}")));
    }
    Ok(StatusQuery {
        json,
        ping: echoed,
        latency_ms,
    })
}

async fn read_packet(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<(i32, Vec<u8>), SessionError> {
    loop {
        if let Some(total) = frame_wire_len(buf)? {
            let (frame, n) = mvmcc_proto::decode_frame(buf, Compression::Off)?;
            debug_assert_eq!(n, total);
            buf.drain(..n);
            return Ok((frame.id, frame.body));
        }
        let mut tmp = [0u8; 4096];
        let n = tokio::time::timeout(std::time::Duration::from_secs(10), stream.read(&mut tmp))
            .await
            .map_err(|_| SessionError::TimedOut("status ping timed out".into()))??;
        if n == 0 {
            return Err(SessionError::Closed("status connection closed".into()));
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server that sends its reply one byte at a time, each well inside the read timeout.
    #[tokio::test]
    async fn a_dripping_server_hits_the_overall_deadline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut out = Writer::new();
            out.string(&"x".repeat(200));
            let reply = encode_frame(0, &out.into_vec(), Compression::Off).unwrap();
            for byte in reply {
                if socket.write_all(&[byte]).await.is_err() {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });
        let started = std::time::Instant::now();
        let result = query_status_within(
            &format!("127.0.0.1:{port}"),
            std::time::Duration::from_millis(400),
        )
        .await;
        assert!(matches!(result, Err(SessionError::TimedOut(_))));
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    /// A fake server that answers the status request, then holds the pong for 60 ms.
    #[tokio::test]
    async fn status_query_reports_round_trip_time() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut frames = 0;
            let mut tmp = [0u8; 1024];
            loop {
                let n = socket.read(&mut tmp).await.unwrap();
                if n == 0 {
                    return;
                }
                buf.extend_from_slice(&tmp[..n]);
                while let Ok(Some(len)) = frame_wire_len(&buf) {
                    let (frame, _) =
                        mvmcc_proto::decode_frame(&buf[..len], Compression::Off).unwrap();
                    buf.drain(..len);
                    frames += 1;
                    match frames {
                        // handshake: nothing to send
                        1 => {}
                        2 => {
                            let mut out = Writer::new();
                            out.string(r#"{"description":"test"}"#);
                            let reply = encode_frame(0, &out.into_vec(), Compression::Off).unwrap();
                            socket.write_all(&reply).await.unwrap();
                        }
                        _ => {
                            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                            let reply = encode_frame(1, &frame.body, Compression::Off).unwrap();
                            socket.write_all(&reply).await.unwrap();
                        }
                    }
                }
            }
        });
        let status = query_status(&format!("127.0.0.1:{port}")).await.unwrap();
        assert_eq!(status.json, r#"{"description":"test"}"#);
        assert!(status.latency_ms >= 60, "latency {} ms", status.latency_ms);
        assert!(
            status.latency_ms < 5_000,
            "latency {} ms",
            status.latency_ms
        );
    }
}
