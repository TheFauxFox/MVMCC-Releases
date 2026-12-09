//! The reason for a kick must survive the connection reset that comes with it.
//!
//! A server that kicks has usually left our latest packets unread, so its close resets
//! the connection right behind the disconnect packet, and Windows drops what we haven't
//! read by then. Losing it turns "logged in from another location" into a network error,
//! which is reconnected, kicking that other login.

use std::time::Duration;

use mvmcc_data::{protocol, Direction, State};
use mvmcc_proto::{encode_frame, Compression, Writer};
use mvmcc_session::{connect_offline_as, Event};
use std::io::{Read, Write};
use std::net::TcpListener;

fn frame(state: State, name: &str, body: &[u8]) -> Vec<u8> {
    let id = protocol(340)
        .unwrap()
        .table(state, Direction::Clientbound)
        .id(name)
        .unwrap();
    encode_frame(id as i32, body, Compression::Off).unwrap()
}

/// A server that kicks as vanilla does: it has stopped reading, so what we sent is
/// unread when it closes, and the close resets the connection right behind the kick.
async fn kicked_once() -> bool {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut sink = [0; 512];
        let _ = socket.read(&mut sink);
        let mut w = Writer::new();
        w.string("a521fdba-1d6c-3812-b364-41fd7df928ca");
        w.string("Mvmcc");
        socket
            .write_all(&frame(
                State::Login,
                "minecraft:login_finished",
                &w.into_vec(),
            ))
            .unwrap();
        let mut w = Writer::new();
        w.i32(1);
        w.u8(0);
        socket
            .write_all(&frame(State::Play, "minecraft:login", &w.into_vec()))
            .unwrap();
        let mut w = Writer::new();
        for v in [0.0, 64.0, 0.0] {
            w.f64(v);
        }
        w.f32(0.0);
        w.f32(0.0);
        w.u8(0);
        w.varint(1);
        socket
            .write_all(&frame(
                State::Play,
                "minecraft:player_position",
                &w.into_vec(),
            ))
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let mut w = Writer::new();
        w.string(r#"{"text":"bye"}"#);
        socket
            .write_all(&frame(State::Play, "minecraft:disconnect", &w.into_vec()))
            .unwrap();
        drop(socket);
    });
    let (_handle, mut events) = connect_offline_as(&address, "Mvmcc", Some(340))
        .await
        .unwrap();
    // A busy machine: the session gets no time while the kick and the reset arrive.
    tokio::time::sleep(Duration::from_millis(150)).await;
    std::thread::sleep(Duration::from_millis(100));
    while let Some(event) = events.recv().await {
        match event {
            Event::Kicked { .. } => return true,
            Event::Error { .. } => return false,
            _ => {}
        }
    }
    false
}

#[tokio::test]
async fn the_kick_survives_the_reset_behind_it() {
    for attempt in 0..10 {
        assert!(kicked_once().await, "attempt {attempt} lost the reason");
    }
}
