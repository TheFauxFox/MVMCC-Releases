//! One connection's bytes: framing, compression, encryption, capture and the counters
//! the debug log reads. What a packet means is the protocol crate's business.
//!
//! The socket is read and written by two threads of its own, in blocking mode. A server
//! that kicks has usually left our latest packets unread, so closing resets the
//! connection right behind the disconnect packet, and Windows throws away whatever we
//! haven't taken yet. Only a read that is already waiting is sure to get the reason.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream as Socket};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use mvmcc_data::State;
use mvmcc_proto::{
    encode_frame, frame_wire_len, AesCfb8Decrypt, AesCfb8Encrypt, Compression, Frame,
};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use crate::capture::Capture;
use crate::SessionError;

/// Chunks read ahead of the session before the reader waits: 2 MB at most.
const READ_AHEAD: usize = 256;
const CHUNK: usize = 8192;
/// A server that takes nothing for this long is gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Both threads only copy bytes.
const STACK: usize = 128 * 1024;

type Outgoing = (Vec<u8>, oneshot::Sender<std::io::Result<()>>);

pub struct Link {
    /// What the reader thread got; an empty chunk is the server closing.
    incoming: mpsc::Receiver<std::io::Result<Vec<u8>>>,
    /// Dropping this ends the writer thread, which closes the socket.
    outgoing: std_mpsc::Sender<Outgoing>,
    buf: Vec<u8>,
    pub compression: Compression,
    pub encrypt: Option<AesCfb8Encrypt>,
    pub decrypt: Option<AesCfb8Decrypt>,
    pub capture: Option<Capture>,
    /// Packets received.
    pub frame: u64,
    /// Packets sent.
    pub sent: u64,
    pub last_read: Instant,
    /// Received packets by id, since the protocol crate last drained it.
    pub recent: HashMap<i32, u32>,
}

impl Link {
    pub fn new(stream: TcpStream, capture: Option<Capture>) -> Result<Self, SessionError> {
        let socket = stream.into_std()?;
        socket.set_nonblocking(false)?;
        socket.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let (read_tx, incoming) = mpsc::channel(READ_AHEAD);
        let (outgoing, write_rx) = std_mpsc::channel();
        let reader = socket.try_clone()?;
        thread("mvmcc-read", move || read_loop(reader, &read_tx))?;
        thread("mvmcc-write", move || write_loop(socket, &write_rx))?;
        Ok(Self {
            incoming,
            outgoing,
            buf: Vec::new(),
            compression: Compression::Off,
            encrypt: None,
            decrypt: None,
            capture,
            frame: 0,
            sent: 0,
            last_read: Instant::now(),
            recent: HashMap::new(),
        })
    }

    /// Writes a frame to the capture file, if any; a failed write ends the capture.
    fn record(&mut self, inbound: bool, state: State, id: i32, body: &[u8]) {
        if let Some(capture) = &mut self.capture {
            if !capture.frame(inbound, state, id, body) {
                self.capture = None;
            }
        }
    }

    /// Sends one packet and returns its size on the wire. `tamper` sees the framed
    /// bytes before encryption (fault injection); pass `|_| {}`.
    pub async fn send(
        &mut self,
        state: State,
        id: i32,
        body: &[u8],
        tamper: impl FnOnce(&mut Vec<u8>) + Send,
    ) -> Result<usize, SessionError> {
        self.record(false, state, id, body);
        let mut bytes = encode_frame(id, body, self.compression)?;
        tamper(&mut bytes);
        if let Some(cipher) = &mut self.encrypt {
            cipher.apply(&mut bytes);
        }
        let len = bytes.len();
        let (done, written) = oneshot::channel();
        // Either end being gone means the writer stopped after an earlier failure.
        let gone = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        self.outgoing.send((bytes, done)).map_err(|_| gone())?;
        written.await.map_err(|_| gone())??;
        self.sent += 1;
        Ok(len)
    }

    /// The next packet. Cancel-safe: bytes already read stay buffered.
    pub async fn read_frame(&mut self, state: State) -> Result<Frame, SessionError> {
        loop {
            if let Some(total) = frame_wire_len(&self.buf)? {
                let (frame, n) = mvmcc_proto::decode_frame(&self.buf, self.compression)?;
                self.buf.drain(..n);
                debug_assert_eq!(n, total);
                self.frame += 1;
                self.last_read = Instant::now();
                *self.recent.entry(frame.id).or_insert(0) += 1;
                self.record(true, state, frame.id, &frame.body);
                log::trace!("<- {state:?} packet {}", frame.id);
                return Ok(frame);
            }
            let mut chunk = match self.incoming.recv().await {
                Some(read) => read?,
                None => Vec::new(),
            };
            if chunk.is_empty() {
                return Err(SessionError::Closed("server closed the connection".into()));
            }
            if let Some(cipher) = &mut self.decrypt {
                cipher.apply(&mut chunk);
            }
            self.buf.extend_from_slice(&chunk);
        }
    }
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .stack_size(STACK)
        .spawn(run)
        .map(drop)
}

/// Keeps a read waiting on the socket until it ends or the session stops listening.
fn read_loop(mut socket: Socket, into: &mpsc::Sender<std::io::Result<Vec<u8>>>) {
    let mut buf = [0u8; CHUNK];
    loop {
        let read = match socket.read(&mut buf) {
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            read => read.map(|n| buf[..n].to_vec()),
        };
        let last = !matches!(&read, Ok(chunk) if !chunk.is_empty());
        if into.blocking_send(read).is_err() || last {
            return;
        }
    }
}

fn write_loop(mut socket: Socket, from: &std_mpsc::Receiver<Outgoing>) {
    for (bytes, done) in from {
        let written = socket.write_all(&bytes);
        let failed = written.is_err();
        let _ = done.send(written);
        if failed {
            break;
        }
    }
    // Wakes the reader.
    let _ = socket.shutdown(Shutdown::Both);
}
