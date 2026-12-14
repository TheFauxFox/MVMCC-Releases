mod config;
mod conformance;
mod load;
mod login;

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mvmcc_auth::load_session;
use mvmcc_core::{
    connect_account_as, connect_offline_as, connect_online_as, retryable_kick, set_capture,
    spans_to_plain, Backoff, CaptureConfig, Event, SessionError, STABLE_AFTER,
};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::main]
async fn main() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("conformance") {
        args.remove(0);
        let code = conformance::run(&args).await;
        std::process::exit(code);
    }
    if args.first().map(String::as_str) == Some("query") {
        // mvmcc-headless query host:port  (UDP query; the server needs enable-query=true)
        let address = args
            .get(1)
            .cloned()
            .unwrap_or_else(|| "127.0.0.1:25565".into());
        match mvmcc_core::query_udp(&address).await {
            Ok(info) => {
                println!("{:#}", conformance::query_json(&info));
                std::process::exit(0);
            }
            Err(err) => {
                eprintln!("error ({:?}): {err}", err.kind());
                std::process::exit(1);
            }
        }
    }
    if args.first().map(String::as_str) == Some("load") {
        // mvmcc-headless load --server host:port --count 100  (budget check, see load.rs)
        args.remove(0);
        let code = load::run(&args).await;
        std::process::exit(code);
    }
    if args.first().map(String::as_str) == Some("login") {
        args.remove(0);
        let code = login::run(&args).await;
        std::process::exit(code);
    }

    let mut server = "127.0.0.1:25565".to_string();
    let mut name = "Mvmcc".to_string();
    let mut log_path = None;
    let mut config_path = None;
    let mut session_path = None;
    let mut services = None;
    let mut protocol = None;
    let mut capture_dir = None;
    let mut capture_full = false;
    let mut rest = args.into_iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--server" => server = rest.next().unwrap_or(server),
            "--name" => name = rest.next().unwrap_or(name),
            "--log" => log_path = rest.next(),
            "--config" => config_path = rest.next(),
            "--session" => session_path = rest.next(),
            // Online mode against mock services, for tests.
            "--services" => services = rest.next(),
            "--capture" => capture_dir = rest.next(),
            "--capture-full" => capture_full = true,
            // For a server behind a proxy, whose status ping can't say.
            "--protocol" => protocol = rest.next().and_then(|n| n.parse::<i32>().ok()),
            "--help" | "-h" => {
                eprintln!(
                    "mvmcc-headless --server 127.0.0.1:25565 --name Mvmcc [--log chat.jsonl] [--session session.json] [--protocol 47|777] [--capture DIR [--capture-full]]"
                );
                eprintln!("mvmcc-headless --config client.toml");
                eprintln!("mvmcc-headless conformance scenario.json --out results.json [--fault swapped-packet-id]");
                eprintln!("mvmcc-headless login [--out session.json]");
                eprintln!("mvmcc-headless load --server host:port [--count 100] [--stagger-ms 50]   (many offline connections; `report` and `quit` on stdin)");
                eprintln!("mvmcc-headless query host:port   (UDP query, needs enable-query=true)");
                eprintln!("Type a line to chat. A leading / sends a command. ?/text asks the server to complete /text. quit closes.");
                return;
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    if let Some(path) = config_path {
        match config::load(&path) {
            Ok(join) => {
                server = join.server;
                name = join.name;
                if log_path.is_none() {
                    log_path = join.log;
                }
            }
            Err(err) => {
                eprintln!("{err}");
                std::process::exit(2);
            }
        }
    }

    capture(capture_dir, capture_full);
    let quit = Arc::new(AtomicBool::new(false));
    // Retry any end but a login elsewhere, on Core's backoff; a session that stayed in
    // play for a while starts the count again.
    let backoff = Backoff {
        attempts: Some(3),
        ..Backoff::default()
    };
    let mut attempt = 0u32;
    loop {
        let end = session(
            &server,
            &name,
            log_path.as_deref(),
            session_path.as_deref(),
            services.as_deref(),
            protocol,
            &quit,
        )
        .await;
        let retry = match end {
            Ok(end) => {
                if end.joined.is_some_and(|at| at.elapsed() >= STABLE_AFTER) {
                    attempt = 0;
                }
                end.retry
            }
            Err(err) => {
                eprintln!("{err}");
                false
            }
        };
        if quit.load(Ordering::Relaxed) || !retry {
            break;
        }
        attempt += 1;
        let Some(delay) = backoff.delay(attempt) else {
            eprintln!("giving up after {} retries", attempt - 1);
            break;
        };
        eprintln!(
            "reconnect in {:.1}s (retry {attempt}/3)",
            delay.as_secs_f64()
        );
        tokio::time::sleep(delay).await;
    }
}

/// Frame capture into `dir` (one JSONL file per session); `full` keeps large bodies.
pub(crate) fn capture(dir: Option<String>, full: bool) {
    if let Some(dir) = dir {
        eprintln!("capturing frames to {dir}");
        set_capture(Some(CaptureConfig {
            dir: dir.into(),
            full,
        }));
    }
}

/// How a session ended.
struct End {
    /// Worth trying again (see `retryable_kick`).
    retry: bool,
    /// When it got into play.
    joined: Option<std::time::Instant>,
}

#[allow(clippy::too_many_arguments)]
async fn session(
    server: &str,
    name: &str,
    log_path: Option<&str>,
    session_path: Option<&str>,
    services: Option<&str>,
    protocol: Option<i32>,
    quit: &Arc<AtomicBool>,
) -> Result<End, String> {
    if let Some(path) = log_path {
        if let Some(parent) = std::path::Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
        }
    }
    let (handle, mut events, shown) = if let Some(path) = session_path {
        let saved = load_session(path).map_err(|err| err.to_string())?;
        let shown = saved.name.clone();
        match connect_account_as(server, saved, protocol).await {
            Ok(pair) => (pair.0, pair.1, shown),
            Err(err) => return Ok(failed(&err)),
        }
    } else if let Some(services) = services {
        match connect_online_as(server, name, services, protocol).await {
            Ok(pair) => (pair.0, pair.1, name.to_string()),
            Err(err) => return Ok(failed(&err)),
        }
    } else {
        match connect_offline_as(server, name, protocol).await {
            Ok(pair) => (pair.0, pair.1, name.to_string()),
            Err(err) => return Ok(failed(&err)),
        }
    };
    eprintln!("connecting to {server} as {shown}");
    let quit_flag = Arc::clone(quit);
    let input = tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        let mut suggest_id = 0;
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(text) = line.strip_prefix('?') {
                suggest_id += 1;
                if let Err(err) = handle.suggest(suggest_id, text).await {
                    eprintln!("{err}");
                    break;
                }
                continue;
            }
            if line == "!respawn" {
                let _ = handle.respawn().await;
                continue;
            }
            if line == "quit" {
                quit_flag.store(true, Ordering::Relaxed);
                let _ = handle.disconnect().await;
                break;
            }
            if let Err(err) = handle.send_chat(line).await {
                eprintln!("{err}");
                break;
            }
        }
    });

    let mut end = End {
        retry: false,
        joined: None,
    };
    while let Some(event) = events.recv().await {
        if let Some(path) = log_path {
            append_jsonl(path, &event);
        }
        match event {
            Event::Status { text, frame } => {
                if text == "play" {
                    end.joined.get_or_insert_with(std::time::Instant::now);
                }
                eprintln!("status: {text} (frame {frame})");
            }
            Event::Chat { plain, .. } => println!("{plain}"),
            Event::Overlay { .. } | Event::BossBars { .. } | Event::Sidebar { .. } => {}
            Event::Kicked {
                reason, key, frame, ..
            } => {
                eprintln!("kicked: {reason} (frame {frame})");
                end.retry = retryable_kick(key.as_deref());
                break;
            }
            Event::Error {
                kind,
                message,
                frame,
            } => {
                eprintln!("error ({kind:?}): {message} (frame {frame})");
                end.retry = true;
                break;
            }
            Event::Players { .. } => {}
            Event::Died { frame, .. } => eprintln!("died (frame {frame})"),
            Event::Respawned { frame } => eprintln!("respawned (frame {frame})"),
            Event::Vitals { .. } => {}
            Event::Suggestions {
                start,
                end,
                matches,
                ..
            } => eprintln!("suggestions for {start}..{end}: {}", matches.join(" ")),
            Event::CommandHeld { command, frame } => {
                eprintln!("clicked command held back, would be signed: {command} (frame {frame})")
            }
        }
    }
    input.abort();
    Ok(end)
}

/// A connect that failed before the session started (Core's status ping or dial).
fn failed(err: &SessionError) -> End {
    eprintln!("error ({:?}): {err}", err.kind());
    End {
        retry: true,
        joined: None,
    }
}

fn append_jsonl(path: &str, event: &Event) {
    let line = match event {
        Event::Status { text, frame } => json!({"kind": "status", "text": text, "frame": frame}),
        Event::Chat { plain, frame, .. } => json!({"kind": "chat", "plain": plain, "frame": frame}),
        Event::Overlay { plain, frame, .. } => {
            json!({"kind": "overlay", "plain": plain, "frame": frame})
        }
        Event::Kicked { reason, frame, .. } => {
            json!({"kind": "kicked", "reason": reason, "frame": frame})
        }
        Event::Error {
            kind,
            message,
            frame,
        } => {
            json!({"kind": "error", "error": format!("{kind:?}"), "message": message, "frame": frame})
        }
        Event::Players { names, frame, .. } => {
            json!({"kind": "players", "names": names, "frame": frame})
        }
        Event::BossBars { bars, frame } => {
            let bars: Vec<_> = bars
                .iter()
                .map(|bar| {
                    json!({
                        "title": spans_to_plain(&bar.title),
                        "health": bar.health,
                        "color": format!("{:?}", bar.color),
                        "notches": bar.notches,
                    })
                })
                .collect();
            json!({"kind": "bossbars", "bars": bars, "frame": frame})
        }
        Event::Sidebar { sidebar, frame } => {
            let sidebar = sidebar.as_ref().map(|sidebar| {
                let lines: Vec<_> = sidebar
                    .lines
                    .iter()
                    .map(|line| json!({"text": spans_to_plain(&line.spans), "score": line.score}))
                    .collect();
                json!({"title": spans_to_plain(&sidebar.title), "lines": lines})
            });
            json!({"kind": "sidebar", "sidebar": sidebar, "frame": frame})
        }
        Event::Died { frame, .. } => json!({"kind": "died", "frame": frame}),
        Event::Respawned { frame } => json!({"kind": "respawned", "frame": frame}),
        Event::Vitals {
            health,
            food,
            frame,
        } => json!({"kind": "vitals", "health": health, "food": food, "frame": frame}),
        Event::Suggestions {
            start,
            end,
            matches,
            frame,
            ..
        } => {
            json!({"kind": "suggestions", "start": start, "end": end, "matches": matches, "frame": frame})
        }
        Event::CommandHeld { command, frame } => {
            json!({"kind": "held", "command": command, "frame": frame})
        }
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}
