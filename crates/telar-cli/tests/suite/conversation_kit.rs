#![cfg(test)]
#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
use crate::attach::tests::files_at;
use core::fmt::Write as _;
use core::mem;
use core::time::Duration;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use telar_cli::cli::{
    Authority, Binding, ConversationDriver, ConversationEndpoint, FocusEnv, FocusTarget, Page,
    Paged, SnapshotSource, StreamOwner, TurnBudget, request_focus,
};
use telar_powers::files::{Lines, PeerRead, UnixEndpoint, UnixPeer};
use telar_powers::process::{Monotonic, Stopwatch};
use telar_scratch::{Scratch, scratch, socket_dir};

pub(crate) const BULK_DRAIN_TURNS: usize = 32 + 24 * 65_536_usize.div_ceil(4096);

pub(crate) const INSTANCE: &str = "acme";
pub(crate) const CHAT: &str = "acme/surface/chat/1";
pub(crate) const SEAT: &str = "s-000001";
pub(crate) const OPERATOR_KEY: [u8; 32] = [7; 32];
pub(crate) const UI_KEY: [u8; 32] = [9; 32];
pub(crate) const WRONG_KEY: [u8; 32] = [5; 32];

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

pub(crate) fn mac(key: [u8; 32], side: &str, purpose: &str, offer: &Value, nonce: &str) -> String {
    let b = &offer["binding"];
    let mut m = Hmac::<Sha256>::new_from_slice(&key).unwrap();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let fields = [
        "telar.conversation-auth/1".to_owned(),
        side.to_owned(),
        purpose.to_owned(),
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
        ..Authority::default()
    }
}

pub(crate) type Seen = Arc<Mutex<Vec<Authority>>>;
pub(crate) type Gate = (mpsc::Sender<()>, mpsc::Receiver<()>);

pub(crate) struct Echo {
    io: UnixEndpoint,
    peers: Vec<(UnixPeer, Lines)>,
    pub(crate) seen: Seen,
    pub(crate) gaps: Arc<Mutex<usize>>,
    pub(crate) gate: Option<Gate>,
    pub(crate) busy: bool,
}

impl Echo {
    pub(crate) fn bind(state: &Path) -> Self {
        Self {
            io: UnixEndpoint::bind(&files_at(state), "conversation", "host.sock").unwrap(),
            peers: Vec::new(),
            seen: Seen::default(),
            gaps: Arc::default(),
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

    fn authority_gap(&mut self) {
        let mut n = self.gaps.lock().unwrap();
        *n = n.saturating_add(1);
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
        let state = socket_dir(tag).unwrap();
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

pub(crate) type Asked = Arc<Mutex<Vec<Option<Value>>>>;
pub(crate) type Released = Arc<Mutex<Vec<Binding>>>;

pub(crate) struct Pages(
    pub(crate) Asked,
    pub(crate) Released,
    pub(crate) Option<Vec<Page>>,
);

impl SnapshotSource for Pages {
    fn page(
        &mut self,
        _: &Binding,
        _: StreamOwner,
        (_, from): (&str, Option<&Value>),
        _: &mut TurnBudget,
    ) -> Paged {
        self.0.lock().unwrap().push(from.cloned());
        let Some(pages) = self.2.as_ref() else {
            return Paged::Unavailable;
        };
        let after = pages
            .iter()
            .position(|p| !p.complete && Some(&p.cursor) == from);
        pages
            .get(after.map_or(0, |at| at.saturating_add(1)))
            .cloned()
            .map_or(Paged::Unavailable, Paged::Ready)
    }

    fn release(&mut self, binding: &Binding, _: StreamOwner) {
        self.1.lock().unwrap().push(binding.clone());
    }
}

pub(crate) fn history(offset: u64) -> Vec<Page> {
    let item = |i: u64, role: &str| json!({ "id": format!("m{i}"), "order": i, "revision": 0, "role": role, "text": format!("text {i}") });
    vec![Page {
        cursor: json!({ "epoch": "e1", "offset": offset }),
        items: vec![item(0, "user"), item(1, "assistant")],
        complete: true,
        encoded_line: None,
    }]
}

pub(crate) struct Rig {
    pub(crate) ep: ConversationEndpoint,
    pub(crate) keys: Keys,
    _dir: Scratch,
    pub(crate) state: PathBuf,
    pub(crate) now: i64,
    pub(crate) asked: Asked,
    pub(crate) released: Released,
}

impl Rig {
    pub(crate) fn new(tag: &str, pages: Option<Vec<Page>>) -> Self {
        let dir = socket_dir(tag).unwrap();
        let keys = Keys::new(tag);
        let asked = Asked::default();
        let released = Released::default();
        let source = Box::new(Pages(Arc::clone(&asked), Arc::clone(&released), pages));
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), source).unwrap();
        Self {
            state: dir.to_path_buf(),
            _dir: dir,
            keys,
            ep,
            now: 1_000,
            asked,
            released,
        }
    }

    pub(crate) fn from_parts(dir: Scratch, keys: Keys, ep: ConversationEndpoint) -> Self {
        Self {
            state: dir.to_path_buf(),
            _dir: dir,
            keys,
            ep,
            now: 1_000,
            asked: Asked::default(),
            released: Released::default(),
        }
    }

    pub(crate) fn settle(&mut self) -> usize {
        let mut total = 0_usize;
        for _ in 0..256 {
            let work = self.ep.turn(self.now);
            if work == 0 {
                break;
            }
            total = total.saturating_add(work);
        }
        total
    }

    pub(crate) fn cursors(&self) -> usize {
        let debug = format!("{:?}", self.ep);
        let (_, rest) = debug.split_once("cursors: ").unwrap();
        rest.split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }

    pub(crate) fn ui(&self) -> Ui {
        Ui::connect(self.ep.socket())
    }

    pub(crate) fn registered(&mut self) -> Ui {
        let mut ui = self.ui();
        ui.handshake(self, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let page = ui.recv(self).unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": page["cursor"] }),
        ));
        self.settle();
        ui
    }

    pub(crate) fn focus(&self, wait: Duration) -> JoinHandle<Result<(), String>> {
        let (state, creds) = (self.state.clone(), self.keys.operator.clone());
        thread::spawn(move || {
            let (time, wait) = within(wait);
            let env = FocusEnv {
                state_dir: &state,
                credentials: Some(&creds),
                seat_context: None,
                time,
                wait,
            };
            let target = FocusTarget {
                instance: INSTANCE,
                surface: CHAT,
                seat: SEAT,
            };
            request_focus(&env, &target)
        })
    }

    pub(crate) fn finish(&mut self, focus: JoinHandle<Result<(), String>>) -> Result<(), String> {
        for _ in 0..2_000 {
            if focus.is_finished() {
                break;
            }
            if self.settle() == 0 {
                self.ep.wait(Duration::from_millis(5));
            }
        }
        focus
            .join()
            .unwrap_or_else(|_| Err(String::from("the requester panicked")))
    }
}

pub(crate) struct Ui {
    stream: UnixStream,
    buf: Vec<u8>,
    pub(crate) binding: Value,
    pub(crate) last_proof: String,
    pub(crate) activity: Vec<Value>,
}

impl Ui {
    pub(crate) fn connect(path: &Path) -> Self {
        let stream = UnixStream::connect(path).unwrap();
        stream.set_nonblocking(true).unwrap();
        Self {
            stream,
            buf: Vec::new(),
            binding: Value::Null,
            last_proof: String::new(),
            activity: Vec::new(),
        }
    }

    pub(crate) fn send(&mut self, line: &str) {
        self.raw(format!("{line}\n").as_bytes());
    }

    pub(crate) fn try_send(&mut self, line: &str) -> bool {
        drop(self.stream.set_nonblocking(false));
        let ok = self
            .stream
            .write_all(format!("{line}\n").as_bytes())
            .is_ok();
        drop(self.stream.set_nonblocking(true));
        ok
    }

    pub(crate) fn raw(&mut self, bytes: &[u8]) {
        UnixPeer::reserve_fixture_send(&self.stream, bytes.len()).unwrap();
        self.stream.set_nonblocking(false).unwrap();
        self.stream.write_all(bytes).unwrap();
        self.stream.set_nonblocking(true).unwrap();
    }

    pub(crate) fn push(&mut self, rig: &mut Rig, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match self.stream.write(bytes) {
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => panic!("{e}"),
            }
            rig.settle();
        }
    }

    pub(crate) fn offer(&mut self, bytes: &[u8], mut sent: usize) -> usize {
        let at = |sent: usize| sent.checked_rem(bytes.len()).unwrap();
        while let Ok(n) = self.stream.write(&bytes[at(sent)..]) {
            if n == 0 {
                break;
            }
            sent = sent.checked_add(n).unwrap();
        }
        sent
    }

    fn pull(&mut self) -> bool {
        let mut chunk = vec![0_u8; 65_536];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                Err(_) => return false,
            }
        }
    }

    pub(crate) fn recv(&mut self, rig: &mut Rig) -> Option<Value> {
        for _ in 0..4_000 {
            rig.settle();
            let open = self.pull();
            if let Some(frame) = self.take() {
                return Some(frame);
            }
            if !open {
                return None;
            }
            rig.ep.wait(Duration::from_millis(5));
        }
        None
    }

    fn take(&mut self) -> Option<Value> {
        while let Some(at) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=at).collect();
            let frame: Value = serde_json::from_slice(&line).unwrap();
            if frame["kind"] != "activity" {
                return Some(frame);
            }
            self.activity.push(frame);
        }
        None
    }

    pub(crate) fn frames(&mut self, rig: &mut Rig) -> Vec<Value> {
        rig.settle();
        self.pull();
        let mut frames = mem::take(&mut self.activity);
        while let Some(at) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=at).collect();
            frames.push(serde_json::from_slice(&line).unwrap());
        }
        frames
    }

    pub(crate) fn open(&mut self, rig: &mut Rig) -> bool {
        rig.settle();
        self.pull()
    }

    pub(crate) fn peek(&mut self) -> (bool, usize) {
        let open = self.pull();
        (open, self.buf.len())
    }

    pub(crate) fn take_any_buffered(&mut self) -> Option<Value> {
        let at = self.buf.iter().position(|b| *b == b'\n')?;
        let line: Vec<u8> = self.buf.drain(..=at).collect();
        Some(serde_json::from_slice(&line).unwrap())
    }

    pub(crate) fn take_raw_buffered(&mut self) -> Vec<u8> {
        mem::take(&mut self.buf)
    }

    pub(crate) fn closed(&mut self, rig: &mut Rig) -> bool {
        while self.recv(rig).is_some() {}
        !self.pull()
    }

    pub(crate) fn frame(&self, kind: &str, body: &Value) -> String {
        let mut f = json!({ "format": "telar.conversation/1", "kind": kind });
        for (k, v) in self
            .binding
            .as_object()
            .unwrap()
            .iter()
            .chain(body.as_object().unwrap())
        {
            f[k] = v.clone();
        }
        f.to_string()
    }

    pub(crate) fn handshake(&mut self, rig: &mut Rig, purpose: &str, key: [u8; 32]) {
        let outcome = self.handshake_as(rig, (purpose, SEAT), key, None);
        assert_eq!(outcome, "ACCEPTED");
    }

    pub(crate) fn handshake_as(
        &mut self,
        rig: &mut Rig,
        (purpose, seat): (&str, &str),
        key: [u8; 32],
        replay: Option<&str>,
    ) -> String {
        let nonce = hex(&[3_u8; 32]);
        let hello = json!({ "auth": "telar.conversation-auth/1", "purpose": purpose, "surface": CHAT, "seat": seat, "nonce": nonce });
        self.send(&hello.to_string());
        let Some(offer) = self.recv(rig) else {
            return String::from("CLOSED");
        };
        if let Some(code) = offer["refused"].as_str() {
            return code.to_owned();
        }
        let host_proved =
            offer["proof"].as_str() == Some(&mac(key, "host", purpose, &offer, &nonce));
        let proof = replay.map_or_else(|| mac(key, "peer", purpose, &offer, &nonce), str::to_owned);
        self.send(&json!({ "proof": proof }).to_string());
        self.last_proof = proof;
        let accepted = self.recv(rig).unwrap_or_default();
        if let Some(code) = accepted["refused"].as_str() {
            return code.to_owned();
        }
        self.binding = offer["binding"].clone();
        let ok = accepted == json!({ "accepted": true }) && host_proved;
        if ok {
            "ACCEPTED".into()
        } else {
            accepted.to_string()
        }
    }
}
