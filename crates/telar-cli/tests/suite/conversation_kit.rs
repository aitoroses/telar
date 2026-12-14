#![cfg(test)]
#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
use crate::attach::tests::files_at;
use core::fmt::Write as _;
use core::time::Duration;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use telar_cli::cli::{Authority, ConversationDriver};
use telar_powers::files::{Lines, PeerRead, UnixEndpoint, UnixPeer};
use telar_powers::process::{Monotonic, Stopwatch};
use telar_scratch::{Scratch, scratch};

pub(crate) const INSTANCE: &str = "acme";
pub(crate) const CHAT: &str = "acme/surface/chat/1";
pub(crate) const SEAT: &str = "s-000001";
pub(crate) const OPERATOR_KEY: [u8; 32] = [7; 32];
pub(crate) const UI_KEY: [u8; 32] = [9; 32];

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    })
}

#[derive(Debug, Default)]
pub(crate) struct StepTime(AtomicU64);

impl StepTime {
    pub(crate) fn jump(&self, by: Duration) {
        self.0
            .fetch_add(u64::try_from(by.as_millis()).unwrap(), Ordering::SeqCst);
    }
}

impl Monotonic for StepTime {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}

pub(crate) fn within(wait: Duration) -> (Arc<dyn Monotonic>, Duration) {
    (Arc::new(Stopwatch::start()), wait)
}

pub(crate) fn private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

pub(crate) fn key_path(dir: &Path, purpose: &str, surface: &str) -> PathBuf {
    let scope = if purpose == "operator" { "" } else { surface };
    dir.join(hex(&Sha256::digest(format!(
        "{INSTANCE}\0{purpose}\0{scope}"
    ))))
}

pub(crate) fn write_key(dir: &Path, purpose: &str, surface: &str, key: [u8; 32]) {
    let path = key_path(dir, purpose, surface);
    fs::write(&path, format!("{}\n", hex(&key))).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

pub(crate) struct Keys {
    _root: Scratch,
    pub(crate) host: PathBuf,
    pub(crate) operator: PathBuf,
}

impl Keys {
    pub(crate) fn new(tag: &str) -> Self {
        let root = scratch(tag).unwrap();
        let (host, operator) = (root.join("host"), root.join("op"));
        for dir in [&host, &operator] {
            private_dir(dir);
        }
        write_key(&host, "operator", "", OPERATOR_KEY);
        write_key(&host, "surface", CHAT, UI_KEY);
        write_key(&operator, "operator", "", OPERATOR_KEY);
        Self {
            _root: root,
            host,
            operator,
        }
    }
}

pub(crate) fn mac(key: [u8; 32], side: &str, offer: &Value, nonce: &str) -> String {
    let b = &offer["binding"];
    let mut m = Hmac::<Sha256>::new_from_slice(&key).unwrap();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let fields = [
        "telar.conversation-auth/1".to_owned(),
        side.to_owned(),
        "operator".to_owned(),
        text(&b["instance"]),
        text(&b["surface"]),
        text(&b["seat"]),
        text(&b["generation"]),
        text(&offer["epoch"]),
        nonce.to_owned(),
        text(&offer["challenge"]),
    ];
    for f in fields {
        m.update(&u64::try_from(f.len()).unwrap().to_be_bytes());
        m.update(f.as_bytes());
    }
    hex(&m.finalize().into_bytes())
}

pub(crate) fn authority(generation: &str) -> Authority {
    Authority {
        instance: INSTANCE.into(),
        surfaces: [CHAT.to_owned()].into(),
        seats: [(SEAT.to_owned(), generation.to_owned())].into(),
    }
}

pub(crate) type Seen = Arc<Mutex<Vec<Authority>>>;
pub(crate) type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);

pub(crate) struct Echo {
    io: UnixEndpoint,
    peers: Vec<(UnixPeer, Lines)>,
    pub(crate) seen: Seen,
    pub(crate) gate: Option<Gate>,
    pub(crate) busy: bool,
}

impl Echo {
    pub(crate) fn bind(state: &Path) -> Self {
        Self {
            io: UnixEndpoint::bind(&files_at(state), "conversation", "host.sock").unwrap(),
            peers: Vec::new(),
            seen: Seen::default(),
            gate: None,
            busy: false,
        }
    }

    fn serve_peer(peer: &mut UnixPeer, lines: &mut Lines, now: i64) -> (usize, bool) {
        let mut chunk = [0_u8; 4096];
        let (mut work, mut open) = (0, true);
        match peer.read_some(&mut chunk) {
            Ok(PeerRead::Data(n)) => {
                lines.feed(&chunk[..n], now);
                work = n;
            }
            Ok(PeerRead::Pending) => {}
            Ok(PeerRead::Closed) | Err(_) => open = false,
        }
        while let Some(Ok(line)) = lines.next_line(4096, now) {
            open &= peer.write_some(format!("ok {line}\n").as_bytes()).is_ok();
            work = work.saturating_add(1);
        }
        (work, open)
    }
}

impl ConversationDriver for Echo {
    fn turn(&mut self, now_ms: i64) -> usize {
        if let Some((entered, release)) = self.gate.take() {
            entered.send(()).unwrap();
            release.recv().unwrap();
        }
        let mut work = usize::from(self.busy);
        while let Ok(Some(peer)) = self.io.accept() {
            self.peers.push((peer, Lines::default()));
            work = work.saturating_add(1);
        }
        self.peers.retain_mut(|(peer, lines)| {
            let (done, open) = Self::serve_peer(peer, lines, now_ms);
            work = work.saturating_add(done);
            open
        });
        work
    }

    fn wait(&self, timeout: Duration) {
        let peers: Vec<(&UnixPeer, bool)> = self.peers.iter().map(|(p, _)| (p, false)).collect();
        self.io.wait(&peers, timeout).unwrap();
    }

    fn set_authority(&mut self, authority: Authority) {
        self.seen.lock().unwrap().push(authority);
    }
}

pub(crate) fn socket(state: &Path) -> PathBuf {
    state.join("conversation/host.sock")
}

pub(crate) fn ping(path: &Path, word: &str) -> String {
    let stream = UnixStream::connect(path).unwrap();
    (&stream).write_all(format!("{word}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    line
}

pub(crate) fn stalled(path: &Path) -> UnixStream {
    let stream = UnixStream::connect(path).unwrap();
    (&stream).write_all(b"{\"auth\":\"telar.conv").unwrap();
    stream
}

pub(crate) type Script =
    Box<dyn FnOnce(&mut BufReader<UnixStream>, &Value) -> Option<String> + Send>;

pub(crate) struct Responder {
    pub(crate) state: Scratch,
    pub(crate) heard: Arc<Mutex<Vec<String>>>,
    worker: Option<JoinHandle<()>>,
}

impl Responder {
    pub(crate) fn serve(tag: &str, script: Script) -> Self {
        let state = telar_scratch::socket_dir(tag).unwrap();
        private_dir(&state.join("conversation"));
        let listener = UnixListener::bind(socket(&state)).unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&heard);
        let worker = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut io = BufReader::new(stream);
            let mut line = String::new();
            io.read_line(&mut line).unwrap();
            log.lock().unwrap().push(line.clone());
            let hello: Value = serde_json::from_str(&line).unwrap();
            if let Some(proof) = script(&mut io, &hello) {
                log.lock().unwrap().push(proof);
            }
        });
        Self {
            state,
            heard,
            worker: Some(worker),
        }
    }

    pub(crate) fn join(mut self) -> Vec<String> {
        self.worker.take().unwrap().join().unwrap();
        self.heard.lock().unwrap().clone()
    }
}

pub(crate) fn offer_for(hello: &Value, seat: &str) -> Value {
    json!({
        "binding": { "instance": INSTANCE, "surface": hello["surface"], "seat": seat, "generation": "gen-1" },
        "epoch": hex(&[1; 32]),
        "challenge": hex(&[2; 32]),
        "proof": "",
    })
}

pub(crate) fn send(io: &mut BufReader<UnixStream>, value: &Value) {
    io.get_mut()
        .write_all(format!("{value}\n").as_bytes())
        .unwrap();
}

pub(crate) fn recv(io: &mut BufReader<UnixStream>) -> String {
    let mut line = String::new();
    io.read_line(&mut line).unwrap();
    line
}
