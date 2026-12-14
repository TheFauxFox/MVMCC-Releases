//! 1.21 to 26.2, recorded: a scripted server takes an offline session through login,
//! configuration, play, a server switch, a transfer and a kick, and every packet we
//! send and every event we raise is compared with `golden/<protocol>-offline.txt`. The
//! oldest and the newest protocol of the family are recorded, as their layouts differ.
//!
//! Work on another protocol, or on shared code, must leave those files alone. When
//! this family's behaviour is changed on purpose, rewrite them with
//! `UPDATE_GOLDEN=1 cargo test`.

use std::time::Duration;

use mvmcc_data::{protocol, Direction, State};
use mvmcc_proto::{decode_frame, encode_frame, frame_wire_len, Compression, Writer};
use mvmcc_session::{connect_offline_as, ChatMode, ClientSettings, Event, Handle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const WAIT: Duration = Duration::from_secs(20);

/// A packet's name before 1.21.2, where it had another one.
fn named(version: i32, name: &str) -> &str {
    match name {
        "minecraft:login_finished" if version < 768 => "minecraft:game_profile",
        "minecraft:set_held_slot" if version < 768 => "minecraft:set_carried_item",
        _ => name,
    }
}

fn find(version: i32, state: State, direction: Direction, name: &str) -> Option<i32> {
    protocol(version)
        .and_then(|p| p.table(state, direction).id(named(version, name)))
        .map(|id| id as i32)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn body(write: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut out = Writer::new();
    write(&mut out);
    out.into_vec()
}

/// A text component as network NBT: a bare string tag.
fn nbt_text(text: &str) -> Vec<u8> {
    let mut out = vec![0x08];
    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    out
}

/// `{"translate": key}` as network NBT.
fn nbt_translate(key: &str) -> Vec<u8> {
    let mut out = vec![0x0A, 0x08];
    for text in ["translate", key] {
        out.extend_from_slice(&(text.len() as u16).to_be_bytes());
        out.extend_from_slice(text.as_bytes());
    }
    out.push(0x00);
    out
}

/// One connection of the scripted server. Everything the client sends is written down.
struct Server {
    version: i32,
    socket: TcpStream,
    buf: Vec<u8>,
    compression: Compression,
    state: State,
    sent: Vec<String>,
}

impl Server {
    fn new(version: i32, socket: TcpStream) -> Self {
        Self {
            version,
            socket,
            buf: Vec::new(),
            compression: Compression::Off,
            state: State::Handshake,
            sent: Vec::new(),
        }
    }

    async fn send(&mut self, name: &str, body: &[u8]) {
        let id = find(self.version, self.state, Direction::Clientbound, name)
            .unwrap_or_else(|| panic!("no id for {name}"));
        let frame = encode_frame(id, body, self.compression).unwrap();
        self.socket.write_all(&frame).await.unwrap();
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

    /// The client's next packet, which must be `name`. Tick ends come on a timer, so
    /// they are neither expected nor written down.
    async fn expect(&mut self, name: &str) {
        let (got, mut body) = loop {
            let (got, body) = tokio::time::timeout(WAIT, self.next())
                .await
                .unwrap_or_else(|_| panic!("waiting for {name}"));
            let tick = self.state == State::Play
                && Some(got)
                    == find(
                        self.version,
                        State::Play,
                        Direction::Serverbound,
                        "minecraft:client_tick_end",
                    );
            if !tick {
                break (got, body);
            }
        };
        let table = protocol(self.version)
            .unwrap()
            .table(self.state, Direction::Serverbound);
        let got_name = table.name(got as u32).unwrap_or("unknown");
        assert_eq!(got_name, name, "in {:?}", self.state);
        // Mask what differs between runs: the test port and the chat timestamp.
        if name == "minecraft:intention" {
            let at = body.len() - 3;
            body[at..at + 2].fill(0);
        }
        if name == "minecraft:chat" {
            let at = 1 + usize::from(body[0] >= 0x80) + {
                let low = usize::from(body[0] & 0x7f);
                if body[0] >= 0x80 {
                    low | usize::from(body[1]) << 7
                } else {
                    low
                }
            };
            body[at..at + 8].fill(0);
        }
        self.sent.push(format!(
            "{:?} {} {}",
            self.state,
            name.trim_start_matches("minecraft:"),
            hex(&body)
        ));
    }

    /// Handshake and login start, then compression on.
    async fn open_login(&mut self) {
        self.expect("minecraft:intention").await;
        self.state = State::Login;
        self.expect("minecraft:hello").await;
        self.send("minecraft:login_compression", &body(|w| w.varint(64)))
            .await;
        self.compression = Compression::Threshold(64);
    }

    async fn finish_login(&mut self) {
        self.send("minecraft:login_finished", &[]).await;
        self.expect("minecraft:login_acknowledged").await;
        self.state = State::Configuration;
        self.expect("minecraft:client_information").await;
        self.expect("minecraft:custom_payload").await;
    }

    async fn finish_configuration(&mut self) {
        self.send("minecraft:finish_configuration", &[]).await;
        self.expect("minecraft:finish_configuration").await;
        self.state = State::Play;
    }

    async fn resource_pack(&mut self) {
        self.send("minecraft:resource_pack_push", &body(|w| w.uuid(&[5; 16])))
            .await;
        for _ in 0..3 {
            self.expect("minecraft:resource_pack").await;
        }
    }

    async fn pings(&mut self) {
        self.send("minecraft:keep_alive", &body(|w| w.i64(0x1122_3344)))
            .await;
        self.expect("minecraft:keep_alive").await;
        self.send("minecraft:ping", &body(|w| w.i32(77))).await;
        self.expect("minecraft:pong").await;
    }

    /// The play-state `login` packet, which also puts the client into play.
    async fn enter_play(&mut self) {
        let login = body(|w| {
            w.i32(42); // entity id
            w.bool(false);
            w.varint(1);
            w.string("minecraft:overworld");
            w.varint(20);
            w.varint(10);
            w.varint(10);
            w.bytes(&[0, 1, 0]);
            w.varint(0);
            w.string("minecraft:overworld");
            w.i64(0);
            w.varint(0); // survival
        });
        self.send("minecraft:login", &login).await;
        if self.version >= 769 {
            self.expect("minecraft:player_loaded").await;
        }
    }
}

fn player_info() -> Vec<u8> {
    body(|w| {
        w.u8(1 | 4 | 8); // add, game mode, listed
        w.varint(2);
        for (uuid, name) in [([1; 16], "Steve"), ([2; 16], "Alex")] {
            w.uuid(&uuid);
            w.string(name);
            w.varint(0); // properties
            w.varint(0); // game mode
            w.bool(true);
        }
    })
}

fn player_chat(
    version: i32,
    signature: Option<u8>,
    holder: i32,
    text: &str,
    target: Option<&str>,
) -> Vec<u8> {
    body(|w| {
        if version >= 770 {
            w.varint(1); // numbered from 1.21.5
        }
        w.uuid(&[1; 16]);
        w.varint(0);
        w.bool(signature.is_some());
        if let Some(byte) = signature {
            w.bytes(&[byte; 256]);
        }
        w.string(text);
        w.i64(0);
        w.i64(0);
        w.varint(0); // last seen
        w.bool(false); // unsigned content
        w.varint(0); // filter mask
        w.varint(holder);
        w.bytes(&nbt_text("Steve"));
        w.bool(target.is_some());
        if let Some(target) = target {
            w.bytes(&nbt_text(target));
        }
    })
}

async fn serve(version: i32, listener: TcpListener) -> Vec<String> {
    let port = listener.local_addr().unwrap().port();
    let (socket, _) = listener.accept().await.unwrap();
    let mut s = Server::new(version, socket);
    s.open_login().await;
    let query = body(|w| {
        w.varint(9);
        w.string("velocity:player_info");
    });
    s.send("minecraft:custom_query", &query).await;
    s.expect("minecraft:custom_query_answer").await;
    s.send(
        "minecraft:cookie_request",
        &body(|w| w.string("mvmcc:none")),
    )
    .await;
    s.expect("minecraft:cookie_response").await;
    s.finish_login().await;

    let cookie = body(|w| {
        w.string("mvmcc:k");
        w.byte_array(b"kept");
    });
    s.send("minecraft:store_cookie", &cookie).await;
    s.send("minecraft:cookie_request", &body(|w| w.string("mvmcc:k")))
        .await;
    s.expect("minecraft:cookie_response").await;
    s.pings().await;
    s.resource_pack().await;
    s.send("minecraft:select_known_packs", &[0]).await;
    s.expect("minecraft:select_known_packs").await;
    let registry = body(|w| {
        w.string("minecraft:chat_type");
        w.varint(3);
        for id in ["minecraft:chat", "minecraft:say_command"] {
            w.string(id);
            w.bool(false);
        }
        w.string("minecraft:msg_command_incoming");
        w.bool(false);
    });
    s.send("minecraft:registry_data", &registry).await;
    if version >= 773 {
        s.send("minecraft:code_of_conduct", &body(|w| w.string("be nice")))
            .await;
        s.expect("minecraft:accept_code_of_conduct").await;
    }
    s.finish_configuration().await;

    s.enter_play().await;
    s.send("minecraft:set_held_slot", &body(|w| w.varint(3)))
        .await;
    let op = body(|w| {
        w.i32(42);
        w.u8(28);
    });
    s.send("minecraft:entity_event", &op).await;
    // Flying, so no gravity ticks, whose number would depend on timing.
    s.send("minecraft:player_abilities", &[0x02]).await;
    // 1.21.2 moved the teleport id to the front and added a velocity.
    let teleport = body(|w| {
        if version >= 768 {
            w.varint(11);
        }
        for v in [10.5, 64.0, -3.5] {
            w.f64(v);
        }
        if version >= 768 {
            for _ in 0..3 {
                w.f64(0.0);
            }
        }
        w.f32(90.0);
        w.f32(0.0);
        if version >= 768 {
            w.i32(0);
        } else {
            w.u8(0);
            w.varint(11);
        }
    });
    s.send("minecraft:player_position", &teleport).await;
    s.expect("minecraft:accept_teleportation").await;
    s.expect("minecraft:move_player_pos_rot").await;
    s.send("minecraft:chunk_batch_finished", &body(|w| w.varint(1)))
        .await;
    s.expect("minecraft:chunk_batch_received").await;
    s.send("minecraft:player_info_update", &player_info()).await;
    let left = body(|w| {
        w.varint(1);
        w.uuid(&[2; 16]);
    });
    s.send("minecraft:player_info_remove", &left).await;
    s.pings().await;
    s.resource_pack().await;

    // A sidebar with a fixed number text and a hidden one, and a boss bar.
    s.send(
        "minecraft:set_objective",
        &body(|w| {
            w.string("side");
            w.u8(0);
            w.bytes(&nbt_text("Stats"));
            w.varint(0);
            w.bool(false);
        }),
    )
    .await;
    s.send(
        "minecraft:set_display_objective",
        &body(|w| {
            w.varint(1);
            w.string("side");
        }),
    )
    .await;
    s.send(
        "minecraft:set_score",
        &body(|w| {
            w.string("Steve");
            w.string("side");
            w.varint(3);
            w.bool(true);
            w.bytes(&nbt_text("Steve!"));
            w.bool(true);
            w.varint(2);
            w.bytes(&nbt_text("three"));
        }),
    )
    .await;
    s.send(
        "minecraft:set_score",
        &body(|w| {
            w.string("Alex");
            w.string("side");
            w.varint(5);
            w.bool(false);
            w.bool(true);
            w.varint(0);
        }),
    )
    .await;
    let bar = [7; 16];
    s.send(
        "minecraft:boss_event",
        &body(|w| {
            w.uuid(&bar);
            w.varint(0);
            w.bytes(&nbt_text("Dragon"));
            w.f32(1.0);
            w.varint(2);
            w.varint(3);
            w.u8(0);
        }),
    )
    .await;
    s.send(
        "minecraft:boss_event",
        &body(|w| {
            w.uuid(&bar);
            w.varint(2);
            w.f32(0.25);
        }),
    )
    .await;
    s.send(
        "minecraft:reset_score",
        &body(|w| {
            w.string("Alex");
            w.bool(true);
            w.string("side");
        }),
    )
    .await;
    let mut system = nbt_text("\u{a7}cSystem line");
    system.push(0);
    s.send("minecraft:system_chat", &system).await;
    let mut above = nbt_text("above the hotbar by flag");
    above.push(1);
    s.send("minecraft:system_chat", &above).await;
    for name in [
        "minecraft:set_title_text",
        "minecraft:set_subtitle_text",
        "minecraft:set_action_bar_text",
    ] {
        s.send(name, &nbt_text(name)).await;
    }
    let mut disguised = nbt_text("said by the server");
    disguised.push(2);
    disguised.extend(nbt_text("Server"));
    disguised.push(0);
    s.send("minecraft:disguised_chat", &disguised).await;
    s.send(
        "minecraft:player_chat",
        &player_chat(s.version, None, 1, "hi all", None),
    )
    .await;
    s.send(
        "minecraft:player_chat",
        &player_chat(s.version, Some(7), 3, "psst", Some("Mvmcc")),
    )
    .await;
    // 65 different signatures make the client acknowledge.
    for n in 0..64 {
        s.send(
            "minecraft:player_chat",
            &player_chat(s.version, Some(100 + n), 0, "", None),
        )
        .await;
    }
    s.expect("minecraft:chat_ack").await;

    let health = body(|w| {
        w.f32(7.5);
        w.varint(18);
        w.f32(1.0);
    });
    s.send("minecraft:set_health", &health).await;
    let mut death = body(|w| w.varint(42));
    death.extend(nbt_text("Mvmcc fell"));
    s.send("minecraft:player_combat_kill", &death).await;
    s.expect("minecraft:client_command").await;
    let respawn = body(|w| {
        w.varint(0);
        w.string("minecraft:overworld");
        w.i64(0);
        w.varint(0);
    });
    s.send("minecraft:respawn", &respawn).await;

    s.expect("minecraft:chat").await;
    s.expect("minecraft:chat").await;
    s.expect("minecraft:chat_command").await;
    s.expect("minecraft:chat_command").await;
    s.expect("minecraft:command_suggestion").await;
    let suggestions = body(|w| {
        w.varint(4);
        w.varint(1);
        w.varint(2);
        w.varint(1);
        w.string("list");
        w.bool(false);
    });
    s.send("minecraft:command_suggestions", &suggestions).await;
    s.expect("minecraft:client_information").await;

    // A proxy's server switch.
    s.send("minecraft:start_configuration", &[]).await;
    s.expect("minecraft:configuration_acknowledged").await;
    s.state = State::Configuration;
    s.expect("minecraft:client_information").await;
    s.expect("minecraft:custom_payload").await;
    s.finish_configuration().await;
    // Time for the line typed during the switch to arrive and be queued.
    tokio::time::sleep(Duration::from_millis(300)).await;
    s.enter_play().await;
    s.expect("minecraft:chat").await;
    // The new server's list must not carry the old one's players.
    let arrived = body(|w| {
        w.u8(1 | 8); // add, listed
        w.varint(1);
        w.uuid(&[3; 16]);
        w.string("Newcomer");
        w.varint(0);
        w.bool(true);
    });
    s.send("minecraft:player_info_update", &arrived).await;
    s.pings().await;

    let transfer = body(|w| {
        w.string("127.0.0.1");
        w.varint(i32::from(port));
    });
    s.send("minecraft:transfer", &transfer).await;
    let mut sent = std::mem::take(&mut s.sent);

    let (socket, _) = listener.accept().await.unwrap();
    let mut s = Server::new(version, socket);
    sent.push("-- transferred".into());
    s.open_login().await;
    s.send("minecraft:cookie_request", &body(|w| w.string("mvmcc:k")))
        .await;
    s.expect("minecraft:cookie_response").await;
    s.finish_login().await;
    s.send(
        "minecraft:disconnect",
        &nbt_translate("multiplayer.disconnect.kicked"),
    )
    .await;
    sent.append(&mut s.sent);
    tokio::time::sleep(Duration::from_millis(200)).await;
    sent
}

async fn react(handle: &Handle, event: &Event, configurations: &mut u32) {
    match event {
        Event::Died { .. } => handle.respawn().await.unwrap(),
        Event::Respawned { .. } => {
            handle.send_chat("  hello there  ").await.unwrap();
            handle.send_chat("long ".repeat(40)).await.unwrap();
            handle.send_chat("/list").await.unwrap();
            handle.send_chat("/msg Steve hi").await.unwrap();
            handle.suggest(4, "/li").await.unwrap();
        }
        Event::Suggestions { .. } => {
            let settings = ClientSettings {
                locale: "de_de".into(),
                chat_mode: ChatMode::CommandsOnly,
                ..ClientSettings::default()
            };
            handle.set_client_settings(settings).await.unwrap();
        }
        Event::Status { text, .. } if text == "configuration" => {
            *configurations += 1;
            if *configurations == 2 {
                handle.send_chat("typed during the switch").await.unwrap();
            }
        }
        _ => {}
    }
}

async fn recorded(version: i32) {
    let golden_file = format!(
        "{}/tests/golden/{version}-offline.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let server = tokio::spawn(serve(version, listener));
    let (handle, mut events) = connect_offline_as(&address, "Mvmcc", Some(version))
        .await
        .unwrap();
    let mut seen = Vec::new();
    let mut configurations = 0;
    while let Some(event) = tokio::time::timeout(WAIT, events.recv())
        .await
        .unwrap_or_else(|_| panic!("events stopped after {seen:#?}"))
    {
        react(&handle, &event, &mut configurations).await;
        seen.push(format!("{event:?}"));
    }
    let sent = server.await.expect("scripted server");
    let transcript = format!(
        "# Sent to the server\n{}\n\n# Events\n{}\n",
        sent.join("\n"),
        seen.join("\n")
    );
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&golden_file, &transcript).unwrap();
        return;
    }
    let golden = std::fs::read_to_string(&golden_file)
        .expect("golden file")
        .replace("\r\n", "\n");
    for (line, (got, want)) in transcript.lines().zip(golden.lines()).enumerate() {
        assert_eq!(got, want, "line {} differs", line + 1);
    }
    assert_eq!(transcript, golden);
}

#[tokio::test]
async fn an_offline_session_on_1_21_is_unchanged() {
    recorded(767).await;
}

#[tokio::test]
async fn an_offline_session_on_26_2_is_unchanged() {
    recorded(776).await;
}
