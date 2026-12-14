use std::fs::{self, OpenOptions};
use std::io::Write;
use std::time::Duration;

use mvmcc_auth::load_session;
use mvmcc_core::{
    connect_account, connect_offline_faulted, connect_online, connect_online_faulted, query_status,
    query_udp, server_version, ChatMode, Click, ClientSettings, Event, Fault, QueryInfo, SkinParts,
    Span, PROTOCOL,
};
use serde_json::{json, Value};

pub async fn run(args: &[String]) -> i32 {
    let mut scenario_path = None;
    let mut out_path = None;
    let mut events_path = None;
    let mut fault = Fault::None;
    let mut capture_dir = None;
    let mut capture_full = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--out" => out_path = rest.next().cloned(),
            "--events" => events_path = rest.next().cloned(),
            "--capture" => capture_dir = rest.next().cloned(),
            "--capture-full" => capture_full = true,
            "--fault" => {
                let name = rest.next().map(String::as_str).unwrap_or("");
                fault = match Fault::parse(name) {
                    Some(fault) => fault,
                    None => {
                        eprintln!("unknown fault {name}");
                        return 2;
                    }
                };
            }
            other if other.starts_with('-') => {
                eprintln!("unknown argument {other}");
                return 2;
            }
            other => scenario_path = Some(other.to_string()),
        }
    }
    let Some(scenario_path) = scenario_path else {
        eprintln!("usage: mvmcc-headless conformance <scenario.json> --out results.json [--events steps.jsonl] [--fault swapped-packet-id] [--capture DIR [--capture-full]]");
        return 2;
    };
    crate::capture(capture_dir, capture_full);
    let scenario: Value = match fs::read_to_string(&scenario_path).and_then(|text| {
        serde_json::from_str(&text)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }) {
        Ok(value) => value,
        Err(err) => {
            eprintln!("scenario: {err}");
            return 2;
        }
    };
    let server = scenario["server"].as_str().unwrap_or("127.0.0.1:25565");
    let name = scenario["name"].as_str().unwrap_or("Mvmcc");
    let services = scenario["services"].as_str();
    let session_path = scenario["session"].as_str();
    let steps = scenario["steps"].as_array().cloned().unwrap_or_default();

    let connected = if let Some(path) = session_path {
        match load_session(path) {
            Ok(session) => connect_account(server, session).await,
            Err(err) => Err(mvmcc_core::SessionError::Message(err.to_string())),
        }
    } else if let Some(services) = services {
        if fault != Fault::None {
            connect_online_faulted(server, name, services, fault).await
        } else {
            connect_online(server, name, services).await
        }
    } else {
        connect_offline_faulted(server, name, fault).await
    };
    let (handle, mut events) = match connected {
        Ok(pair) => pair,
        Err(err) => {
            let report = json!({
                "pass": false,
                "fault": fault_name(fault),
                "steps": [{ "step": 0, "action": "connect", "pass": false, "evidence": null, "error": err.to_string() }]
            });
            write_report(&out_path, &report);
            return 1;
        }
    };

    let mut report_steps = Vec::new();
    let mut pass = true;
    for (index, step) in steps.iter().enumerate() {
        let (ok, evidence, action) = if step["query"].as_str() == Some("status") {
            match query_status(server).await {
                Ok(query) => {
                    // The server under test; the newest we speak unless the step says.
                    let expected = step["protocol"]
                        .as_i64()
                        .unwrap_or_else(|| i64::from(PROTOCOL));
                    let protocol_ok = server_version(&query.json)
                        .is_some_and(|v| i64::from(v.protocol) == expected);
                    (
                        protocol_ok,
                        Some(
                            json!({ "json": query.json, "ping": query.ping, "latency_ms": query.latency_ms }),
                        ),
                        "query status".into(),
                    )
                }
                Err(err) => (false, None, format!("query status: {err}")),
            }
        } else if step["query"].as_str() == Some("udp") {
            // { "query": "udp", "address": "127.0.0.1:25565" }
            let address = step["address"].as_str().unwrap_or(server);
            match query_udp(address).await {
                Ok(info) => (true, Some(query_json(&info)), "query udp".into()),
                Err(err) => (false, None, format!("query udp: {err}")),
            }
        } else if step["client_settings"].is_object() {
            // { "client_settings": { "locale": "de_de", "chat_mode": "hidden", "skin_parts": 64 } }
            let fields = &step["client_settings"];
            let ok = match client_settings(fields) {
                Some(settings) => handle.set_client_settings(settings).await.is_ok(),
                None => false,
            };
            (
                ok,
                ok.then(|| json!({ "client_settings": fields })),
                "client settings".to_string(),
            )
        } else if let Some(wait_ms) = step["wait_ms"].as_u64() {
            let quiet = wait_alive(&mut events, Duration::from_millis(wait_ms)).await;
            (
                quiet,
                quiet.then_some(json!({ "waited_ms": wait_ms })),
                format!("wait {wait_ms}"),
            )
        } else if let Some(text) = step["send"].as_str() {
            let sent = match step["signature"].as_str() {
                Some("corrupt") => handle.send_chat_corrupt(text).await.is_ok(),
                Some("unsigned") => handle.send_chat_unsigned(text).await.is_ok(),
                Some("bad-ack") => handle.send_chat_bad_ack(text).await.is_ok(),
                Some("skip-index") => handle.send_chat_skipped_index(text).await.is_ok(),
                // As if clicked in a chat line: unsigned, or held back (`expect: held`).
                Some("click") => handle.run_clicked_command(text).await.is_ok(),
                _ => handle.send_chat(text).await.is_ok(),
            };
            (
                sent,
                if sent {
                    Some(json!({ "sent": text }))
                } else {
                    None
                },
                format!("send {text}"),
            )
        } else if let Some(kind) = step["expect_none"].as_str() {
            // Passes when no matching event arrives within for_ms and the session stays up.
            let window = step["for_ms"].as_u64().unwrap_or(2_000);
            let contains = step["contains"].as_str().unwrap_or("");
            let quiet =
                expect_none(&mut events, kind, contains, Duration::from_millis(window)).await;
            (
                quiet,
                quiet.then(|| json!({ "absent_ms": window, "contains": contains })),
                format!("expect no {kind}"),
            )
        } else if let Some(kind) = step["expect"].as_str() {
            let timeout = step["timeout_ms"].as_u64().unwrap_or(15_000);
            let equals = step["equals"].as_str();
            let contains = step["contains"].as_str();
            // "spans": true adds the chat line's styled spans to the evidence.
            let spans = step["spans"].as_bool() == Some(true);
            match wait_for(
                &mut events,
                kind,
                equals,
                contains,
                spans,
                Duration::from_millis(timeout),
            )
            .await
            {
                Some(evidence) => (true, Some(evidence), format!("expect {kind}")),
                None => (false, None, format!("expect {kind}")),
            }
        } else {
            (false, None, "unknown step".into())
        };
        if evidence.is_none() {
            pass = false;
        }
        if !ok {
            pass = false;
        }
        let row = json!({
            "step": index,
            "action": action,
            "pass": ok && evidence.is_some(),
            "evidence": evidence,
        });
        append_event(&events_path, &row);
        report_steps.push(row);
        if !ok {
            break;
        }
    }
    let _ = handle.disconnect().await;
    let report = json!({
        "pass": pass,
        "fault": fault_name(fault),
        "steps": report_steps,
    });
    write_report(&out_path, &report);
    if pass {
        0
    } else {
        1
    }
}

async fn wait_alive(events: &mut tokio::sync::mpsc::Receiver<Event>, duration: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + duration;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        match tokio::time::timeout(left, events.recv()).await {
            Err(_) => return true,
            Ok(None) => return false,
            Ok(Some(Event::Kicked { .. } | Event::Error { .. })) => return false,
            Ok(Some(
                Event::Status { .. }
                | Event::Chat { .. }
                | Event::Overlay { .. }
                | Event::Players { .. }
                | Event::BossBars { .. }
                | Event::Sidebar { .. }
                | Event::Died { .. }
                | Event::Respawned { .. }
                | Event::Vitals { .. }
                | Event::Suggestions { .. }
                | Event::CommandHeld { .. },
            )) => {}
        }
    }
}

/// The title, then one `name: score` line each.
fn sidebar_text(sidebar: Option<&mvmcc_core::Sidebar>) -> String {
    let Some(sidebar) = sidebar else {
        return String::new();
    };
    let mut out = mvmcc_core::spans_to_plain(&sidebar.title);
    for line in &sidebar.lines {
        out.push('\n');
        out.push_str(&mvmcc_core::spans_to_plain(&line.spans));
        if let Some(score) = &line.score {
            out.push_str(": ");
            out.push_str(score);
        }
    }
    out
}

async fn wait_for(
    events: &mut tokio::sync::mpsc::Receiver<Event>,
    kind: &str,
    equals: Option<&str>,
    contains: Option<&str>,
    with_spans: bool,
    timeout: Duration,
) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let event = tokio::time::timeout(left, events.recv()).await.ok()??;
        let mut spans = None;
        let (got_kind, decoded, frame) = match event {
            Event::Status { text, frame } => ("status", text, frame),
            Event::Chat {
                plain,
                frame,
                spans: styled,
                ..
            } => {
                spans = with_spans.then_some(styled);
                ("chat", plain, frame)
            }
            Event::Overlay { plain, frame, .. } => ("overlay", plain, frame),
            Event::Kicked { reason, frame, .. } => ("kick", reason, frame),
            Event::Error { message, frame, .. } => ("error", message, frame),
            Event::CommandHeld { command, frame } => ("held", command, frame),
            Event::Sidebar { sidebar, frame } => ("sidebar", sidebar_text(sidebar.as_ref()), frame),
            Event::BossBars { bars, frame } => {
                let titles: Vec<String> = bars
                    .iter()
                    .map(|bar| mvmcc_core::spans_to_plain(&bar.title))
                    .collect();
                ("bossbar", titles.join("\n"), frame)
            }
            Event::Players { .. }
            | Event::Died { .. }
            | Event::Respawned { .. }
            | Event::Vitals { .. }
            | Event::Suggestions { .. } => continue,
        };
        if got_kind != kind {
            continue;
        }
        if let Some(equals) = equals {
            if decoded != equals {
                continue;
            }
        }
        if let Some(contains) = contains {
            if !decoded.contains(contains) {
                continue;
            }
        }
        let mut evidence = json!({ "frame": frame, "decoded": decoded });
        if let Some(spans) = spans {
            evidence["spans"] = spans_json(&spans);
        }
        return Some(evidence);
    }
}

fn append_event(path: &Option<String>, row: &Value) {
    let Some(path) = path else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{row}");
    }
}

fn write_report(path: &Option<String>, report: &Value) {
    let text = serde_json::to_string_pretty(report).unwrap_or_else(|_| "{}".into());
    if let Some(path) = path {
        if let Err(err) = fs::write(path, &text) {
            eprintln!("write {path}: {err}");
        }
    }
    println!("{text}");
}

fn fault_name(fault: Fault) -> Option<&'static str> {
    Some(match fault {
        Fault::None => return None,
        Fault::SwappedPacketId => "swapped-packet-id",
        Fault::CorruptedSignature => "corrupted-signature",
        Fault::WrongAck => "wrong-ack",
        Fault::SkippedKeepalive => "skipped-keepalive",
        Fault::BadVarint => "bad-varint",
        Fault::SkippedChatAck => "skipped-chat-ack",
        Fault::DeclinedPack => "declined-resource-pack",
    })
}

/// Settings from a scenario step; unnamed fields keep Core's defaults. `None` for an
/// unknown chat mode.
fn client_settings(fields: &Value) -> Option<ClientSettings> {
    let mut settings = ClientSettings::default();
    if let Some(locale) = fields["locale"].as_str() {
        settings.locale = locale.to_string();
    }
    if let Some(mode) = fields["chat_mode"].as_str() {
        settings.chat_mode = match mode {
            "full" => ChatMode::Full,
            "commands_only" => ChatMode::CommandsOnly,
            "hidden" => ChatMode::Hidden,
            _ => return None,
        };
    }
    if let Some(parts) = fields["skin_parts"].as_u64() {
        settings.skin_parts = SkinParts(u8::try_from(parts).ok()?);
    }
    Some(settings)
}

/// True when, for `window`, no `kind` event containing `contains` arrives and the
/// session neither ends nor reports a kick or error.
async fn expect_none(
    events: &mut tokio::sync::mpsc::Receiver<Event>,
    kind: &str,
    contains: &str,
    window: Duration,
) -> bool {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = match tokio::time::timeout(left, events.recv()).await {
            Err(_) => return true,
            Ok(None) => return false,
            Ok(Some(event)) => event,
        };
        match event {
            Event::Kicked { .. } | Event::Error { .. } => return false,
            Event::Chat { plain, .. } if kind == "chat" && plain.contains(contains) => {
                return false
            }
            _ => {}
        }
    }
}

/// Spans as JSON, leaving out everything that is unset.
fn spans_json(spans: &[Span]) -> Value {
    let span = |span: &Span| {
        let mut out = json!({ "text": span.text });
        if let Some(rgb) = span.color {
            out["color"] = json!(format!("#{rgb:06x}"));
        }
        for (name, set) in [
            ("bold", span.bold),
            ("italic", span.italic),
            ("underlined", span.underlined),
            ("strikethrough", span.strikethrough),
        ] {
            if set {
                out[name] = json!(true);
            }
        }
        if let Some(hover) = &span.hover {
            out["hover"] = spans_json(hover);
        }
        if let Some(click) = &span.click {
            out["click"] = match click {
                Click::OpenUrl(url) => json!({ "open_url": url }),
                Click::RunCommand(command) => json!({ "run_command": command }),
                Click::SuggestCommand(command) => json!({ "suggest_command": command }),
                Click::CopyToClipboard(value) => json!({ "copy_to_clipboard": value }),
            };
        }
        out
    };
    Value::Array(spans.iter().map(span).collect())
}

/// A query reply as JSON (also what `mvmcc-headless query` prints).
pub(crate) fn query_json(info: &QueryInfo) -> Value {
    json!({
        "motd": info.motd,
        "game_type": info.game_type,
        "game_id": info.game_id,
        "version": info.version,
        "plugins": info.plugins,
        "map": info.map,
        "players_online": info.players_online,
        "players_max": info.players_max,
        "host_port": info.host_port,
        "host_ip": info.host_ip,
        "players": info.players,
        "rules": info.rules,
        "latency_ms": info.latency_ms,
    })
}
