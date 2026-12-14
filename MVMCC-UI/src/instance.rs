//! One running copy per data folder. A second launch asks the first to come forward and
//! exits. The two talk over a loopback port that depends on the data folder, so copies
//! with their own `MVMCC_HOME` don't meet.

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use iced::futures::{SinkExt, Stream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::app::Message;

const HELLO: &str = "MVMCC focus";
const REPLY: &str = "ok";
/// The update restart passes this: the old copy is still shutting down.
pub const RESTARTED: &str = "--restarted";

static RAISE: Mutex<Option<UnboundedSender<()>>> = Mutex::new(None);
static LISTENER: OnceLock<()> = OnceLock::new();

pub enum Claim {
    /// This copy is the one; keep the listener alive for the life of the process.
    First(TcpListener),
    /// Another copy was asked to come forward; exit.
    Forwarded,
    /// The port is taken by something else, or can't be used: run without the check.
    Alone,
}

/// A port in 49152..65535 chosen by the data folder (FNV-1a, so it is the same in every build).
fn port(seed: &str) -> u16 {
    let hash = seed.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    49152 + (hash % 16000) as u16
}

pub fn claim(seed: &str, restarted: bool) -> Claim {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port(seed)));
    let deadline = Instant::now() + Duration::from_secs(if restarted { 15 } else { 0 });
    loop {
        match TcpListener::bind(addr) {
            Ok(listener) => return Claim::First(listener),
            Err(_) if restarted && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(_) => {
                return if ask(addr) {
                    Claim::Forwarded
                } else {
                    Claim::Alone
                };
            }
        }
    }
}

/// True when a copy of MVMCC at `addr` answered.
fn ask(addr: SocketAddr) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if writeln!(stream, "{HELLO}").is_err() {
        return false;
    }
    let mut reply = String::new();
    take_line(&mut BufReader::new(stream), &mut reply) && reply.trim() == REPLY
}

/// One line of at most 64 bytes: a peer that never ends its line can't make this read more.
fn take_line(reader: &mut impl BufRead, into: &mut String) -> bool {
    std::io::Read::take(reader, 64).read_line(into).is_ok()
}

/// Answers other launches for the life of the process.
pub fn serve(listener: TcpListener) {
    if LISTENER.set(()).is_err() {
        return;
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut line = String::new();
            let mut reader = BufReader::new(stream);
            if take_line(&mut reader, &mut line) && line.trim() == HELLO {
                let _ = writeln!(reader.get_mut(), "{REPLY}");
                if let Ok(raise) = RAISE.lock()
                    && let Some(raise) = raise.as_ref()
                {
                    let _ = raise.send(());
                }
            }
        }
    });
}

/// A message each time another launch asks for the window.
pub fn requests() -> impl Stream<Item = Message> {
    iced::stream::channel(4, async |mut output| {
        let (sender, mut receiver) = unbounded_channel();
        if let Ok(mut raise) = RAISE.lock() {
            *raise = Some(sender);
        }
        while receiver.recv().await.is_some() {
            if output.send(Message::RaiseWindow).await.is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_claim_reaches_the_first_and_a_stranger_does_not() {
        let seed = format!("test-{}", std::process::id());
        let Claim::First(listener) = claim(&seed, false) else {
            panic!("the port was free");
        };
        serve(listener);
        assert!(matches!(claim(&seed, false), Claim::Forwarded));

        // Something else on a port answers wrongly: carry on alone.
        let other = format!("{seed}-other");
        let squatter = TcpListener::bind(("127.0.0.1", port(&other))).unwrap();
        std::thread::spawn(move || {
            for stream in squatter.incoming().flatten() {
                let mut stream = stream;
                let _ = writeln!(stream, "hello");
            }
        });
        assert!(matches!(claim(&other, false), Claim::Alone));
    }

    #[test]
    fn the_port_is_in_range_and_depends_on_the_folder() {
        assert!((49152..65152).contains(&port("a")));
        assert_ne!(port("a"), port("b"));
        assert_eq!(port("a"), port("a"));
    }
}
