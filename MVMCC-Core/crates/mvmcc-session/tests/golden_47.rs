//! 1.8.9 (protocol 47), recorded: a scripted server takes an offline session through
//! login, play, chat, death and a kick, and every packet we send and every event we
//! raise is compared with `golden/47-offline.txt`.
//!
//! Work on another protocol, or on shared code, must leave that file alone. When 1.8's
//! behaviour is changed on purpose, rewrite it with `UPDATE_GOLDEN=1 cargo test`.

use std::time::Duration;

use mvmcc_data::{protocol, Direction, State};
use mvmcc_proto::{decode_frame, encode_frame, frame_wire_len, Compression, Writer};
use mvmcc_session::{connect_offline, ChatMode, ClientSettings, Event, Handle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/47-offline.txt");
const WAIT: Duration = Duration::from_secs(20);

fn id(state: State, direction: Direction, name: &str) -> i32 {
    protocol(47)
        .and_then(|p| p.table(state, direction).id(name))
        .unwrap_or_else(|| panic!("no id for {name}")) as i32
}

fn body(write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut out = Writer::new();
    write(&mut out);
    out.into_vec()
}

fn text(json: &str) -> Vec<u8> {
    body(|w| w.string(json))
}

/// The scripted server. Everything the client sends is written down.
struct Server {
    socket: TcpStream,
    buf: Vec<u8>,
    compression: Compression,
    state: State,
    sent: Vec<String>,
}

impl Server {
    async fn send(&mut self, name: &str, body: &[u8]) {
        let id = id(self.state, Direction::Clientbound, name);
        let frame = encode_frame(id, body, self.compression).unwrap();
        self.socket.write_all(&frame).await.unwrap();
    }

    async fn chat(&mut self, json: &str, position: u8) {
        let mut line = text(json);
        line.push(position);
        self.send("minecraft:chat", &line).await;
    }

    async fn next(&mut self) -> (i32, Vec<u8>) {
        loop {
            if frame_wire_len(&self.buf).unwrap().is_some() {
                let (frame, used) = decode_frame(&self.buf, self.compression).unwrap();
                self.buf.drain(..used);
                return (frame.id, frame.body);
            }
            let mut chunk = [0; 4096];
            let read = self.socket.read(&mut chunk).await.unwrap();
            assert!(read > 0, "client closed");
            self.buf.extend_from_slice(&chunk[..read]);
        }
    }

    /// The client's next packet, which must be `name`. The per-tick "still here" comes
    /// on a timer, so it is neither expected nor written down.
    async fn expect(&mut self, name: &str) {
        let (got, mut body) = loop {
            let (got, body) = tokio::time::timeout(WAIT, self.next())
                .await
                .unwrap_or_else(|_| panic!("waiting for {name}"));
            let tick = self.state == State::Play
                && got
                    == id(
                        State::Play,
                        Direction::Serverbound,
                        "minecraft:move_player_status_only",
                    );
            if !tick {
                break (got, body);
            }
        };
        let table = protocol(47)
            .unwrap()
            .table(self.state, Direction::Serverbound);
        let got_name = table.name(got as u32).unwrap_or("unknown");
        assert_eq!(got_name, name, "in {:?}", self.state);
        if name == "minecraft:intention" {
            let at = body.len() - 3;
            body[at..at + 2].fill(0); // the test port
        }
        let hex: String = body.iter().map(|b| format!("{b:02x}")).collect();
        self.sent.push(format!(
            "{:?} {} {hex}",
            self.state,
            name.trim_start_matches("minecraft:")
        ));
    }
}

fn player_info() -> Vec<u8> {
    body(|w| {
        w.varint(0); // add
        w.varint(2);
        for (uuid, name) in [([1; 16], "Steve"), ([2; 16], "Alex")] {
            w.uuid(&uuid);
            w.string(name);
            w.varint(0); // properties
            w.varint(0); // game mode
            w.varint(5); // ping
            w.bool(false);
        }
    })
}

async fn serve(listener: TcpListener) -> Vec<String> {
    // The status ping that picks the protocol.
    let (mut status, _) = listener.accept().await.unwrap();
    let mut request = [0; 256];
    let _ = status.read(&mut request).await.unwrap();
    let version = text(r#"{"version":{"name":"1.8.9","protocol":47}}"#);
    status
        .write_all(&encode_frame(0, &version, Compression::Off).unwrap())
        .await
        .unwrap();
    let pong = body(|w| w.i64(0x0C05_F00D));
    status
        .write_all(&encode_frame(1, &pong, Compression::Off).unwrap())
        .await
        .unwrap();

    let (socket, _) = listener.accept().await.unwrap();
    let mut s = Server {
        socket,
        buf: Vec::new(),
        compression: Compression::Off,
        state: State::Handshake,
        sent: Vec::new(),
    };
    s.expect("minecraft:intention").await;
    s.state = State::Login;
    s.expect("minecraft:hello").await;
    s.send("minecraft:login_compression", &body(|w| w.varint(64)))
        .await;
    s.compression = Compression::Threshold(64);
    let finished = body(|w| {
        w.string("a521fdba-1d6c-3812-b364-41fd7df928ca");
        w.string("Mvmcc");
    });
    s.send("minecraft:login_finished", &finished).await;
    s.state = State::Play;

    let join = body(|w| {
        w.i32(42);
        w.u8(0); // survival
        w.u8(0);
        w.u8(1);
        w.u8(20);
        w.string("flat");
        w.bool(false);
    });
    s.send("minecraft:login", &join).await;
    s.expect("minecraft:client_information").await;
    s.expect("minecraft:custom_payload").await;
    s.send("minecraft:keep_alive", &body(|w| w.varint(7))).await;
    s.expect("minecraft:keep_alive").await;
    s.send("minecraft:set_held_slot", &[3]).await;
    // Flying, so no gravity steps, whose number would depend on timing.
    s.send(
        "minecraft:player_abilities",
        &[0x02, 0, 0, 0, 0, 0, 0, 0, 0],
    )
    .await;
    let teleport = body(|w| {
        for v in [10.5, 64.0, -3.5] {
            w.f64(v);
        }
        w.f32(90.0);
        w.f32(0.0);
        w.u8(0);
    });
    s.send("minecraft:player_position", &teleport).await;
    s.expect("minecraft:move_player_pos_rot").await;
    let pack = body(|w| {
        w.string("http://example.invalid/pack.zip");
        w.string("0123456789012345678901234567890123456789");
    });
    s.send("minecraft:resource_pack_push", &pack).await;
    s.expect("minecraft:resource_pack").await;
    s.expect("minecraft:resource_pack").await;

    s.send("minecraft:player_info", &player_info()).await;
    let left = body(|w| {
        w.varint(4);
        w.varint(1);
        w.uuid(&[2; 16]);
    });
    s.send("minecraft:player_info", &left).await;
    // The sidebar: an objective, a team that decorates one name, and two scores.
    s.send(
        "minecraft:set_objective",
        &body(|w| {
            w.string("side");
            w.u8(0);
            w.string("\u{a7}eStats");
            w.string("integer");
        }),
    )
    .await;
    s.send(
        "minecraft:set_display_objective",
        &body(|w| {
            w.u8(1);
            w.string("side");
        }),
    )
    .await;
    s.send(
        "minecraft:set_player_team",
        &body(|w| {
            w.string("t1");
            w.u8(0);
            w.string("t1");
            w.string("\u{a7}aKills: ");
            w.string("");
            w.u8(0);
            w.string("always");
            w.u8(0);
            w.varint(1);
            w.string("Steve");
        }),
    )
    .await;
    for (owner, value) in [("Steve", 3), ("Alex", 5)] {
        s.send(
            "minecraft:set_score",
            &body(|w| {
                w.string(owner);
                w.u8(0);
                w.string("side");
                w.varint(value);
            }),
        )
        .await;
    }
    s.chat("{\"text\":\"\u{a7}cSystem line\"}", 1).await;
    s.chat(
        r#"{"translate":"chat.type.text","with":[{"insertion":"Steve","text":"Steve"},"hi all"]}"#,
        0,
    )
    .await;
    s.chat(
        r#"{"translate":"commands.message.display.incoming","color":"gray","with":[{"text":"Steve"},{"text":"psst"}]}"#,
        0,
    )
    .await;
    s.chat(
        r#"{"translate":"commands.message.display.outgoing","with":["Steve","back"]}"#,
        0,
    )
    .await;
    s.chat(
        r#"{"translate":"commands.generic.notFound","color":"red"}"#,
        1,
    )
    .await;
    s.chat(r#"{"text":"above the hotbar"}"#, 2).await;
    let mut title = body(|w| w.varint(0));
    title.extend(text(r#"{"text":"Big title"}"#));
    s.send("minecraft:set_title", &title).await;
    // Compression can also be changed during play.
    s.send("minecraft:set_compression", &body(|w| w.varint(256)))
        .await;
    s.compression = Compression::Threshold(256);

    let health = body(|w| {
        w.f32(7.5);
        w.varint(18);
        w.f32(1.0);
    });
    s.send("minecraft:set_health", &health).await;
    let mut death = body(|w| {
        w.varint(2);
        w.varint(42);
        w.i32(-1);
    });
    death.extend(text(r#"{"text":"Mvmcc fell"}"#));
    s.send("minecraft:player_combat", &death).await;
    s.expect("minecraft:client_command").await;
    let respawn = body(|w| {
        w.i32(0);
        w.u8(1);
        w.u8(0);
        w.string("flat");
    });
    s.send("minecraft:respawn", &respawn).await;

    s.expect("minecraft:chat").await;
    s.expect("minecraft:chat").await;
    s.expect("minecraft:command_suggestion").await;
    let completions = body(|w| {
        w.varint(2);
        w.string("Steve");
        w.string("Stevie");
    });
    s.send("minecraft:command_suggestions", &completions).await;
    s.expect("minecraft:client_information").await;
    s.send(
        "minecraft:disconnect",
        &text(r#"{"text":"You logged in from another location"}"#),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    s.sent
}

async fn react(handle: &Handle, event: &Event) {
    match event {
        Event::Died { .. } => handle.respawn().await.unwrap(),
        Event::Respawned { .. } => {
            handle.send_chat("  hello \u{a7}there  ").await.unwrap();
            handle.send_chat("long ".repeat(30)).await.unwrap();
            handle.send_chat("/list").await.unwrap();
            handle.suggest(4, "/tell St").await.unwrap();
        }
        Event::Suggestions { .. } => {
            let settings = ClientSettings {
                locale: "de_de".into(),
                chat_mode: ChatMode::CommandsOnly,
                ..ClientSettings::default()
            };
            handle.set_client_settings(settings).await.unwrap();
        }
        _ => {}
    }
}

#[tokio::test]
async fn an_offline_session_on_1_8_is_unchanged() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = tokio::spawn(serve(listener));
    let (handle, mut events) = connect_offline(&address, "Mvmcc").await.unwrap();
    let mut seen = Vec::new();
    while let Some(event) = tokio::time::timeout(WAIT, events.recv())
        .await
        .unwrap_or_else(|_| panic!("events stopped after {seen:#?}"))
    {
        react(&handle, &event).await;
        seen.push(format!("{event:?}"));
    }
    let sent = server.await.expect("scripted server");
    let transcript = format!(
        "# Sent to the server\n{}\n\n# Events\n{}\n",
        sent.join("\n"),
        seen.join("\n")
    );
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(GOLDEN, &transcript).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(GOLDEN)
        .expect("golden file")
        .replace("\r\n", "\n");
    for (line, (got, want)) in transcript.lines().zip(golden.lines()).enumerate() {
        assert_eq!(got, want, "line {} differs", line + 1);
    }
    assert_eq!(transcript, golden);
}
