//! `mvmcc-headless load`: many offline connections in one process, for the budget check
//! (memory per idle connection, idle CPU). It measures nothing itself: the CI runner samples
//! this process from outside at the points announced here, so the numbers are what the
//! operating system reports.
//!
//! Output is one JSON object per line on stdout:
//!
//! - `{"event":"ready"}`: the runtime is up, nothing is connected yet (the baseline). Nothing
//!   connects until a `go` line arrives on stdin.
//! - `{"event":"all_joined", ...}`: every connection reached play or failed, or the timeout hit.
//! - `{"event":"report", ...}`: the counts right now, after a `report` line on stdin.
//! - `{"event":"done", ...}`: after a `quit` line on stdin, once every connection is closed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use mvmcc_core::{connect_offline_as, Event};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

#[derive(Default)]
struct Counts {
    /// Reached play.
    joined: AtomicUsize,
    /// Session over, however it ended.
    ended: AtomicUsize,
    /// Over after having been in play (kicked, timed out, closed): lost, not never-joined.
    lost: AtomicUsize,
}

impl Counts {
    fn json(&self, event: &str, count: usize) -> serde_json::Value {
        let joined = self.joined.load(Ordering::Relaxed);
        let ended = self.ended.load(Ordering::Relaxed);
        let lost = self.lost.load(Ordering::Relaxed);
        json!({
            "event": event,
            "count": count,
            "joined": joined,
            "alive": joined.saturating_sub(lost),
            "ended": ended,
            "lost": lost,
            "never_joined": ended.saturating_sub(lost),
        })
    }
}

pub async fn run(args: &[String]) -> i32 {
    let mut server = "127.0.0.1:25565".to_string();
    let mut count = 100usize;
    let mut stagger = Duration::from_millis(50);
    let mut prefix = "Load".to_string();
    let mut timeout = Duration::from_secs(120);
    let mut protocol = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().cloned();
        match arg.as_str() {
            "--server" => server = value().unwrap_or(server),
            "--count" => count = value().and_then(|v| v.parse().ok()).unwrap_or(count),
            "--stagger-ms" => {
                stagger = value()
                    .and_then(|v| v.parse().ok())
                    .map_or(stagger, Duration::from_millis)
            }
            "--prefix" => prefix = value().unwrap_or(prefix),
            "--timeout-secs" => {
                timeout = value()
                    .and_then(|v| v.parse().ok())
                    .map_or(timeout, Duration::from_secs)
            }
            "--protocol" => protocol = value().and_then(|v| v.parse::<i32>().ok()),
            other => {
                eprintln!("unknown argument {other}");
                eprintln!("mvmcc-headless load --server host:port [--count 100] [--stagger-ms 50] [--prefix Load] [--timeout-secs 120] [--protocol N]");
                return 2;
            }
        }
    }
    // A name is at most 16 characters: the prefix plus a 3-digit number.
    if prefix.len() + 3 > 16 || count > 999 {
        eprintln!("prefix must be at most 13 characters and count at most 999");
        return 2;
    }

    println!("{}", json!({"event": "ready"}));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    // The baseline is sampled now; connect only when told to.
    loop {
        match lines.next_line().await {
            Ok(Some(line)) if line.trim() == "go" => break,
            Ok(Some(line)) if line.trim() == "quit" => return 0,
            Ok(Some(_)) => {}
            _ => return 0,
        }
    }
    let counts = Arc::new(Counts::default());
    let (stop_tx, stop_rx) = watch::channel(false);
    let mut tasks = Vec::with_capacity(count);
    let connector = {
        let counts = Arc::clone(&counts);
        let stop_rx = stop_rx.clone();
        let server = server.clone();
        async move {
            let mut tasks = Vec::with_capacity(count);
            for i in 0..count {
                let name = format!("{prefix}{i:03}");
                tasks.push(tokio::spawn(connection(
                    server.clone(),
                    name,
                    protocol,
                    Arc::clone(&counts),
                    stop_rx.clone(),
                )));
                tokio::time::sleep(stagger).await;
            }
            tasks
        }
    };
    let connecting = tokio::spawn(connector);

    // Say when everything has either joined or failed, or give up waiting.
    let waiter = {
        let counts = Arc::clone(&counts);
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + timeout;
            loop {
                let settled = counts.joined.load(Ordering::Relaxed)
                    + counts.ended.load(Ordering::Relaxed)
                    - counts.lost.load(Ordering::Relaxed);
                if settled >= count || tokio::time::Instant::now() >= deadline {
                    let mut line = counts.json("all_joined", count);
                    line["timed_out"] = json!(settled < count);
                    println!("{line}");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
    };

    while let Ok(Some(line)) = lines.next_line().await {
        match line.trim() {
            "report" => println!("{}", counts.json("report", count)),
            "quit" => break,
            _ => {}
        }
    }
    let _ = stop_tx.send(true);
    waiter.abort();
    if let Ok(started) = connecting.await {
        tasks.extend(started);
    }
    for task in tasks {
        let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    }
    println!("{}", counts.json("done", count));
    0
}

/// One connection: join, then drain events (as a frontend would) until it ends or we stop.
async fn connection(
    server: String,
    name: String,
    protocol: Option<i32>,
    counts: Arc<Counts>,
    mut stop: watch::Receiver<bool>,
) {
    let (handle, mut events) = match connect_offline_as(&server, &name, protocol).await {
        Ok(pair) => pair,
        Err(err) => {
            eprintln!("{name}: {err}");
            counts.ended.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let mut in_play = false;
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(Event::Status { text, .. }) if text == "play" && !in_play => {
                    in_play = true;
                    counts.joined.fetch_add(1, Ordering::Relaxed);
                }
                Some(Event::Kicked { reason, .. }) => {
                    eprintln!("{name}: kicked: {reason}");
                    break;
                }
                Some(Event::Error { kind, message, .. }) => {
                    eprintln!("{name}: error ({kind:?}): {message}");
                    break;
                }
                Some(_) => {}
                None => break,
            },
            _ = stop.changed() => {
                let _ = handle.disconnect().await;
                break;
            }
        }
    }
    counts.ended.fetch_add(1, Ordering::Relaxed);
    if in_play && !*stop.borrow() {
        counts.lost.fetch_add(1, Ordering::Relaxed);
    }
}
