//! Conversation sync with a dw-sync server, end-to-end encrypted. One thread owns all network and
//! sync file work; the UI sends `Cmd` and gets `SyncEvent` back through the event loop.
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use winit::event_loop::EventLoopProxy;
use zeroize::{Zeroize, Zeroizing};

use crate::hook;
use crate::persist;
use crate::session::UserEvent;
use crate::sync_crypto as sc;

const TICK: Duration = Duration::from_secs(3);
/// Scan period of the session hook answers.
const HOOK_TICK: Duration = Duration::from_secs(1);
const RENEW: Duration = Duration::from_secs(30);
const BACKOFF_MIN: Duration = Duration::from_secs(3);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Bytes before synced_len covered by the append-only fingerprint.
const FP_WINDOW: u64 = 64 * 1024;
/// Bytes read per upload pass of one conversation.
const BATCH: u64 = 8 * sc::CHUNK_MAX as u64;
const FRAME_MAX: usize = sc::CHUNK_MAX + sc::CHUNK_MAX / 64 + 4096;
const JSON: &str = "application/json";
const BINARY: &str = "application/octet-stream";

#[derive(Clone)]
pub struct Handle {
    tx: Sender<Cmd>,
    on: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    creds: Arc<Mutex<Option<Creds>>>,
}

/// What the live view needs from the signed-in account.
#[derive(Clone)]
pub struct Creds {
    pub url: String,
    pub user: String,
    pub token: Zeroizing<String>,
    pub dk: Zeroizing<[u8; 32]>,
}

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// True while an account is signed in.
    pub fn enabled(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// Last status, also when its event came before the window existed.
    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or(Status::SignedOut)
    }

    /// The account the live view uses, shared with the sync thread: None while signed out.
    pub fn creds(&self) -> Arc<Mutex<Option<Creds>>> {
        self.creds.clone()
    }

    /// Uploads what is left and releases the leases. Waits at most `cap`.
    pub fn flush(&self, cap: Duration) {
        let (tx, rx) = mpsc::channel();
        self.send(Cmd::Flush(tx));
        let _ = rx.recv_timeout(cap);
    }
}

pub enum Cmd {
    /// A Claude tab opened its conversation (started) or waits for it (not started).
    Open { tab: u64, id: String, cwd: PathBuf, started: bool, takeover: bool },
    /// The tab closed. `delete` removes the conversation from the server when this PC owns it.
    /// `hide`: another PC runs it; the shared list keeps it, this PC no longer shows it.
    Close { id: String, delete: bool, hide: bool },
    /// The sessions list, persist encoding, local folders.
    Tabs(String),
    Login { url: String, user: String, password: Zeroizing<String>, invite: String, device: String },
    Logout,
    /// Local folder chosen for a folder of another PC.
    Folder { remote: String, local: PathBuf },
    /// The UI renamed (or failed to rename) the downloaded transcript over the local one.
    Installed { id: String, ok: bool },
    /// A shared setting changed on this PC: key, value.
    Setting(String, String),
    Flush(Sender<()>),
}

pub enum SyncEvent {
    State(Vec<Remote>),
    Verdict { tab: u64, v: Verdict },
    Progress { tab: u64, pct: u8 },
    Lost { id: String, holder: String },
    /// Remote sessions list (local folders), and the ids it no longer holds.
    Tabs { list: Vec<persist::Saved>, removed: Vec<String> },
    Fork { from: String, id: String },
    Status(Status),
    LoginDone(Result<(), String>),
    /// A Claude session hook answered: the UI reads the new session ids.
    Hooks,
    /// Shared settings changed on another PC: key, value. Keys changed here and not sent yet are left out.
    Settings(Vec<(String, String)>),
}

/// What the server knows of one conversation, seen from this PC.
pub struct Remote {
    pub id: String,
    /// The server holds more than the local transcript.
    pub behind: bool,
    /// Name of the PC that runs it now, when not this one.
    pub holder: Option<String>,
}

pub enum Verdict {
    /// This PC owns the conversation. `restart`: a newer transcript waits for the tab restart.
    Ready { restart: bool },
    /// The running session is behind: freeze it, a download follows.
    Stale,
    /// Another PC runs it: read-only here.
    Held { holder: String, restart: bool },
    Offline,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Status {
    SignedOut,
    Online(String),
    Offline(String),
}

impl Status {
    /// "user@host" while signed in.
    pub fn account(&self) -> Option<&str> {
        match self {
            Status::SignedOut => None,
            Status::Online(a) | Status::Offline(a) => Some(a),
        }
    }
}

pub fn spawn(proxy: EventLoopProxy<UserEvent>) -> Handle {
    let (tx, rx) = mpsc::channel();
    let on = Arc::new(AtomicBool::new(false));
    let status = Arc::new(Mutex::new(Status::SignedOut));
    let creds = Arc::new(Mutex::new(None));
    let (flag, shared, cell) = (on.clone(), status.clone(), creds.clone());
    let _ = std::thread::Builder::new()
        .name("sync".into())
        .spawn(move || {
            let sink = move |e| {
                let _ = proxy.send_event(UserEvent::Sync(e));
            };
            let mut w = Worker::new(Box::new(sink), crate::config::data_dir(), rx, flag, shared);
            w.creds = cell;
            w.run()
        });
    Handle { tx, on, status, creds }
}

pub fn dwsync_path(transcript: &Path) -> PathBuf {
    transcript.with_extension("jsonl.dwsync")
}

/// Moves a finished download over the transcript. Call only while no Claude runs on it.
/// None when no download waits.
pub fn install(cwd: &Path, id: &str) -> Option<bool> {
    let path = persist::transcript_path(cwd, id)?;
    let tmp = dwsync_path(&path);
    if !tmp.is_file() {
        return None;
    }
    // The killed process can keep the file open for a moment.
    for attempt in 0..10 {
        if fs::rename(&tmp, &path).is_ok() {
            return Some(true);
        }
        if attempt < 9 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Some(false)
}

/// Accepts https, and http only to this machine. Returns the lowercase host.
pub fn check_url(url: &str) -> Result<String, String> {
    let bad = || "Use an https:// address".to_string();
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    if rest.contains(['?', '#', '@', ' ']) {
        return Err("Invalid server address".into());
    }
    let authority = rest.split('/').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority.find(']').map(|i| &authority[..=i]).ok_or_else(bad)?
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, _)| h)
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() {
        return Err("Invalid server address".into());
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => Ok(host),
        "http" if matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]") => Ok(host),
        _ => Err(bad()),
    }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Rec {
    generation: u32,
    synced: u64,
    epoch: u64,
    fp: [u8; 32],
}

#[derive(Clone, PartialEq)]
enum Mode {
    /// To check with the server at the next tick.
    Unchecked,
    Owned,
    Held(String),
    /// A download waits for the UI to install it; then the inner mode applies.
    Pending(Rec, Box<Mode>),
    /// Refused or failed: no sync until the tab opens again.
    Broken,
}

struct Conv {
    tab: u64,
    path: PathBuf,
    uuid: [u8; 16],
    started: bool,
    mode: Mode,
}

#[derive(Clone, Default)]
struct RConv {
    generation: u32,
    len: u64,
    epoch: u64,
    mine: bool,
    live: bool,
    holder: String,
}

struct Account {
    url: String,
    host: String,
    /// Random id of the server database (GET /v1/info): part of the key salt.
    server_id: [u8; 16],
    user: String,
    device: String,
    token: Zeroizing<String>,
    dk: Zeroizing<[u8; 32]>,
}

impl Account {
    fn label(&self) -> String {
        format!("{}@{}", self.user, self.host)
    }

    /// Key of the local sync state: the same after a change of the server address.
    fn key(&self) -> String {
        format!("{}@{}", self.user, sc::hex(&self.server_id))
    }
}

#[derive(Debug)]
enum Fail {
    Net(String),
    Auth,
    Http(u16),
    /// Bad data or a local file error: the conversation stops syncing.
    Bad(String),
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    version: Option<u64>,
    /// Retry-After of a 429, in seconds.
    retry: Option<u64>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}


/// HTTPS agent of the sync server. `recv`: longest wait for an answer, longer for a long poll.
pub fn new_agent(recv: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(recv))
        .timeout_per_read(Some(recv))
        .timeout_per_write(Some(Duration::from_secs(30)))
        .user_agent("dw-terminal")
        .build();
    ureq::Agent::new_with_config(config)
}

fn write_atomic(path: &Path, data: &[u8]) {
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, data).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

fn bad(e: impl std::fmt::Display) -> Fail {
    Fail::Bad(e.to_string())
}

fn send(agent: &ureq::Agent, url: &str, token: Option<&str>, method: &str, body: Option<(&[u8], &str)>) -> Result<ureq::http::Response<ureq::Body>, Fail> {
    fn auth<B>(r: ureq::RequestBuilder<B>, token: Option<&str>) -> ureq::RequestBuilder<B> {
        match token {
            Some(t) => r.header("Authorization", format!("Bearer {t}")),
            None => r,
        }
    }
    let res = match method {
        "GET" => auth(agent.get(url), token).call(),
        "DELETE" => auth(agent.delete(url), token).call(),
        m => {
            let r = auth(if m == "PUT" { agent.put(url) } else { agent.post(url) }, token);
            match body {
                Some((data, ct)) => r.content_type(ct).send(data),
                None => r.send_empty(),
            }
        }
    };
    res.map_err(|e| Fail::Net(e.to_string()))
}

/// GET /v1/info, no token.
fn server_id(agent: &ureq::Agent, url: &str) -> Result<[u8; 16], Fail> {
    let reply = read_reply(send(agent, &format!("{url}/v1/info"), None, "GET", None)?)?;
    if reply.status != 200 {
        return Err(Fail::Http(reply.status));
    }
    reply.json()["server_id"]
        .as_str()
        .and_then(sc::unhex)
        .and_then(|b| <[u8; 16]>::try_from(b).ok())
        .ok_or_else(|| Fail::Bad("bad server id".into()))
}

fn read_reply(mut res: ureq::http::Response<ureq::Body>) -> Result<Reply, Fail> {
    let status = res.status().as_u16();
    let number = |name: &str| res.headers().get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
    let (version, retry) = (number("x-version"), number("retry-after"));
    let body = res
        .body_mut()
        .with_config()
        .limit(32 << 20)
        .read_to_vec()
        .map_err(|e| Fail::Net(e.to_string()))?;
    Ok(Reply { status, body, version, retry })
}

/// One download frame: off u64 LE | plain_len u32 LE | ct_len u32 LE | body. None at the end.
fn read_frame(r: &mut impl Read) -> io::Result<Option<(u64, u32, Vec<u8>)>> {
    let mut head = [0u8; 16];
    let mut got = 0;
    while got < head.len() {
        let n = r.read(&mut head[got..])?;
        if n == 0 {
            return if got == 0 { Ok(None) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
        }
        got += n;
    }
    let off = u64::from_le_bytes(head[..8].try_into().expect("8 bytes"));
    let len = u32::from_le_bytes(head[8..12].try_into().expect("4 bytes"));
    let ct = u32::from_le_bytes(head[12..].try_into().expect("4 bytes")) as usize;
    if len as usize > sc::CHUNK_MAX || ct > FRAME_MAX {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut body = vec![0u8; ct];
    r.read_exact(&mut body)?;
    Ok(Some((off, len, body)))
}

#[cfg(test)]
fn write_frame(out: &mut Vec<u8>, off: u64, len: u32, body: &[u8]) {
    out.extend_from_slice(&off.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
}

/// Chunk ranges of `data`, each at most `max` bytes, up to its last '\n'. A cut falls on a '\n'
/// unless one line is longer than `max`.
fn plan(data: &[u8], max: usize) -> Vec<(usize, usize)> {
    let end = data.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
    let mut out = Vec::new();
    let mut a = 0;
    while a < end {
        let limit = (a + max).min(end);
        let b = if limit == end {
            end
        } else {
            data[a..limit].iter().rposition(|&c| c == b'\n').map_or(limit, |p| a + p + 1)
        };
        out.push((a, b));
        a = b;
    }
    out
}

fn read_range(path: &Path, from: u64, max: u64) -> io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut data = Vec::new();
    f.take(max).read_to_end(&mut data)?;
    Ok(data)
}

/// SHA-256 of the FP_WINDOW bytes before `at`.
fn fingerprint(path: &Path, at: u64) -> Option<[u8; 32]> {
    let start = at.saturating_sub(FP_WINDOW);
    let data = read_range(path, start, at - start).ok()?;
    (data.len() as u64 == at - start).then(|| sc::sha256(&data))
}

/// C5: the file got shorter, or the bytes before synced_len changed.
fn needs_reset(path: &Path, rec: &Rec) -> bool {
    let len = fs::metadata(path).map_or(0, |m| m.len());
    if len < rec.synced {
        return true;
    }
    rec.synced > 0 && fingerprint(path, rec.synced) != Some(rec.fp)
}

/// C7: a user or assistant message, not only the metadata lines a resume adds.
fn has_turn(tail: &[u8]) -> bool {
    let has = |needle: &[u8]| tail.windows(needle.len()).any(|w| w == needle);
    has(br#""type":"user""#) || has(br#""type":"assistant""#)
}

fn tail_has_turn(path: &Path, from: u64) -> bool {
    read_range(path, from, u64::MAX).is_ok_and(|t| has_turn(&t))
}

/// True when `path` starts with the `len` bytes of `head`.
/// The shared settings of this PC and its actions: the first push to an empty server.
fn local_settings() -> Vec<(String, String)> {
    let mut pairs = crate::config::shared_pairs();
    let actions = crate::actions::load();
    if !actions.is_empty() {
        pairs.push((crate::actions::SYNC_KEY.to_string(), crate::actions::sync_value(&actions)));
    }
    pairs
}

/// "key = value" lines to pairs, in their order. Lines without "=" are skipped.
fn parse_settings(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

fn starts_with(path: &Path, head: &Path, len: u64) -> bool {
    let (Ok(a), Ok(b)) = (File::open(path), File::open(head)) else {
        return false;
    };
    if a.metadata().map_or(0, |m| m.len()) < len {
        return false;
    }
    let (mut a, mut b) = (a.take(len), b.take(len));
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = match a.read(&mut x) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if n == 0 {
            return true;
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return false;
        }
    }
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

/// Sessions list without the active index and the titles, sorted: equal when the same tabs exist.
fn normalize(text: &str) -> String {
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| !l.starts_with("active\t") && !l.is_empty())
        .map(|l| l.split('\t').take(7).collect::<Vec<_>>().join("\t"))
        .collect();
    lines.sort();
    lines.join("\n")
}

fn ids_of(list: &[persist::Saved]) -> Vec<String> {
    list.iter().filter_map(|s| s.claude_id.clone()).collect()
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    norm(a) == norm(b)
}

struct Worker {
    sink: Box<dyn Fn(SyncEvent) + Send>,
    /// Folder of sync.bin, sync_state.txt and sync_folders.txt.
    dir: Option<PathBuf>,
    rx: Receiver<Cmd>,
    on: Arc<AtomicBool>,
    shared: Arc<Mutex<Status>>,
    agent: Option<ureq::Agent>,
    account: Option<Account>,
    recs: HashMap<String, Rec>,
    convs: HashMap<String, Conv>,
    state_key: String,
    tabs_version: u64,
    remote_tabs_version: u64,
    known: Vec<String>,
    /// Ids closed here while another PC runs them: pushed in the shared list, never shown here.
    hidden: Vec<String>,
    tabs_last: String,
    /// Settings version this PC holds, and the server's. None: the server has no settings yet (older server).
    settings_version: u64,
    remote_settings_version: Option<u64>,
    /// Last settings text exchanged with the server, all keys, also those this version does not know.
    settings_last: String,
    /// Settings changed here and not on the server yet.
    settings_out: Vec<(String, String)>,
    /// The local shared settings, all of them: the base of the first push to an empty server.
    settings_seed: fn() -> Vec<(String, String)>,
    tabs_out: Option<String>,
    folders: Vec<(String, PathBuf)>,
    status: Status,
    creds: Arc<Mutex<Option<Creds>>>,
    retry_at: Option<Instant>,
    backoff: Duration,
    refreshed: Option<Instant>,
    server_checked: bool,
}

impl Worker {
    fn new(sink: Box<dyn Fn(SyncEvent) + Send>, dir: Option<PathBuf>, rx: Receiver<Cmd>, on: Arc<AtomicBool>, shared: Arc<Mutex<Status>>) -> Self {
        Self {
            sink,
            dir,
            rx,
            on,
            shared,
            agent: None,
            account: None,
            recs: HashMap::new(),
            convs: HashMap::new(),
            state_key: String::new(),
            tabs_version: 0,
            remote_tabs_version: 0,
            known: Vec::new(),
            hidden: Vec::new(),
            tabs_last: String::new(),
            settings_version: 0,
            remote_settings_version: None,
            settings_last: String::new(),
            settings_out: Vec::new(),
            settings_seed: local_settings,
            tabs_out: None,
            folders: Vec::new(),
            status: Status::SignedOut,
            creds: Arc::new(Mutex::new(None)),
            retry_at: None,
            backoff: BACKOFF_MIN,
            refreshed: None,
            server_checked: false,
        }
    }

    fn run(mut self) {
        self.account = self.file("sync.bin").and_then(|p| load_account(&p));
        self.publish_creds();
        self.load_state();
        self.load_folders();
        if let Some((key, label)) = self.account.as_ref().map(|a| (a.key(), a.label())) {
            if key != self.state_key {
                self.clear_state(key);
            }
            self.on.store(true, Ordering::Relaxed);
            self.set_status(Status::Online(label));
            self.tick();
        }
        // Answers of an earlier run name tab keys that no longer exist.
        let hooks = self.file("session-hooks");
        if let Some(dir) = &hooks {
            hook::clear(dir);
        }
        let mut last_tick = Instant::now();
        let mut last_hook = Instant::now();
        loop {
            // Without an account the thread only watches the session hooks: no network.
            let next = if self.account.is_some() { TICK.saturating_sub(last_tick.elapsed()) } else { HOOK_TICK };
            match self.rx.recv_timeout(next.min(HOOK_TICK.saturating_sub(last_hook.elapsed()))) {
                Ok(cmd) => self.handle(cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if last_hook.elapsed() >= HOOK_TICK {
                last_hook = Instant::now();
                if hooks.as_deref().is_some_and(hook::pending) {
                    self.emit(SyncEvent::Hooks);
                }
            }
            if self.account.is_some() && last_tick.elapsed() >= TICK {
                last_tick = Instant::now();
                self.tick();
            }
        }
    }

    fn emit(&self, e: SyncEvent) {
        (self.sink)(e);
    }

    fn file(&self, name: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(name))
    }

    fn verdict(&self, tab: u64, v: Verdict) {
        self.emit(SyncEvent::Verdict { tab, v });
    }

    fn set_status(&mut self, s: Status) {
        if s != self.status {
            self.status = s.clone();
            if let Ok(mut shared) = self.shared.lock() {
                *shared = s.clone();
            }
            self.emit(SyncEvent::Status(s));
        }
    }

    fn set_mode(&mut self, id: &str, mode: Mode) {
        if let Some(c) = self.convs.get_mut(id) {
            c.mode = mode;
        }
    }

    fn agent(&mut self) -> ureq::Agent {
        self.agent.get_or_insert_with(|| new_agent(Duration::from_secs(30))).clone()
    }

    fn publish_creds(&self) {
        let creds = self.account.as_ref().map(|a| Creds {
            url: a.url.clone(),
            user: a.user.clone(),
            token: a.token.clone(),
            dk: a.dk.clone(),
        });
        if let Ok(mut c) = self.creds.lock() {
            *c = creds;
        }
    }

    /// Bearer request to the account server. 401 = token revoked.
    fn call(&mut self, method: &str, path: &str, body: Option<(&[u8], &str)>) -> Result<Reply, Fail> {
        let res = self.call_raw(method, path, body)?;
        let reply = read_reply(res)?;
        self.online();
        Ok(reply)
    }

    fn call_raw(&mut self, method: &str, path: &str, body: Option<(&[u8], &str)>) -> Result<ureq::http::Response<ureq::Body>, Fail> {
        let acc = self.account.as_ref().ok_or(Fail::Auth)?;
        let url = format!("{}{}", acc.url, path);
        let token = acc.token.clone();
        let agent = self.agent();
        let res = send(&agent, &url, Some(&token), method, body)?;
        if res.status().as_u16() == 401 {
            return Err(Fail::Auth);
        }
        Ok(res)
    }

    fn post_json(&mut self, path: &str, v: Value) -> Result<Reply, Fail> {
        let body = v.to_string();
        self.call("POST", path, Some((body.as_bytes(), JSON)))
    }

    fn online(&mut self) {
        self.retry_at = None;
        self.backoff = BACKOFF_MIN;
        if let Some(acc) = &self.account {
            let s = Status::Online(acc.label());
            self.set_status(s);
        }
    }

    fn waiting(&self) -> bool {
        self.retry_at.is_some_and(|t| Instant::now() < t)
    }

    fn fail(&mut self, f: Fail) {
        match f {
            Fail::Net(e) => {
                crate::log_line(&format!("sync offline: {e}"));
                self.retry_at = Some(Instant::now() + self.backoff);
                self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
                if let Some(acc) = &self.account {
                    let s = Status::Offline(acc.label());
                    self.set_status(s);
                }
            }
            Fail::Auth => self.signed_out(),
            Fail::Http(s) => crate::log_line(&format!("sync: unexpected status {s}")),
            Fail::Bad(e) => crate::log_line(&format!("sync: {e}")),
        }
    }

    fn signed_out(&mut self) {
        self.account = None;
        self.publish_creds();
        self.on.store(false, Ordering::Relaxed);
        if let Some(p) = self.file("sync.bin") {
            let _ = fs::remove_file(p);
        }
        for c in self.convs.values_mut() {
            c.mode = Mode::Unchecked;
        }
        self.tabs_out = None;
        self.refreshed = None;
        self.set_status(Status::SignedOut);
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Open { tab, id, cwd, started, takeover } => {
                let (Some(uuid), Some(path)) = (sc::uuid_bytes(&id), persist::transcript_path(&cwd, &id)) else {
                    return;
                };
                // Reopened here: shown again.
                if let Some(i) = self.hidden.iter().position(|h| h == &id) {
                    self.hidden.remove(i);
                    self.save_state();
                }
                let c = self.convs.entry(id.clone()).or_insert(Conv {
                    tab,
                    path: path.clone(),
                    uuid,
                    started,
                    mode: Mode::Unchecked,
                });
                c.tab = tab;
                c.path = path;
                c.started = started;
                if !matches!(c.mode, Mode::Pending(..)) {
                    c.mode = Mode::Unchecked;
                }
                if self.account.is_some() {
                    self.check(&id, takeover);
                }
            }
            Cmd::Close { id, delete, hide } => {
                if hide && !self.hidden.contains(&id) && self.known.contains(&id) {
                    self.hidden.push(id.clone());
                    self.save_state();
                }
                self.close(&id, delete);
            }
            Cmd::Tabs(text) => {
                self.tabs_out = Some(text);
                if self.account.is_some()
                    && !self.waiting()
                    && let Err(f) = self.push_tabs()
                {
                    self.fail(f);
                }
            }
            Cmd::Login { url, user, password, invite, device } => {
                let r = self.login(url.trim().trim_end_matches('/'), user.trim(), &password, invite.trim(), device.trim());
                drop(password);
                let ok = r.is_ok();
                self.emit(SyncEvent::LoginDone(r));
                if ok {
                    self.tick();
                }
            }
            Cmd::Logout => {
                if self.account.is_some() {
                    let _ = self.release(None);
                    let _ = self.call("POST", "/v1/logout", None);
                }
                self.signed_out();
            }
            Cmd::Folder { remote, local } => {
                self.folders.retain(|(r, _)| r != &remote);
                self.folders.push((remote, local));
                self.save_folders();
            }
            Cmd::Installed { id, ok } => {
                let Some(c) = self.convs.get_mut(&id) else { return };
                let Mode::Pending(rec, next) = std::mem::replace(&mut c.mode, Mode::Unchecked) else {
                    return;
                };
                if ok {
                    c.mode = *next;
                    self.recs.insert(id, rec);
                    self.save_state();
                } else {
                    let _ = fs::remove_file(dwsync_path(&c.path));
                    c.mode = Mode::Broken;
                }
            }
            // Signed out, nothing is queued: a later sign-in must not publish old local changes.
            Cmd::Setting(_, _) if self.account.is_none() => {}
            Cmd::Setting(key, value) => {
                self.settings_out.retain(|(k, _)| *k != key);
                self.settings_out.push((key, value));
                self.save_state();
                if self.account.is_some() && !self.waiting() {
                    self.sync_settings();
                }
            }
            Cmd::Flush(done) => {
                if self.account.is_some() && !self.waiting() {
                    self.flush();
                }
                let _ = done.send(());
            }
        }
    }

    fn tick(&mut self) {
        if self.account.is_none() || self.waiting() {
            return;
        }
        if self.refreshed.is_none_or(|t| t.elapsed() >= RENEW) {
            self.refreshed = Some(Instant::now());
            if let Err(f) = self.refresh() {
                return self.fail(f);
            }
        }
        let unchecked: Vec<String> = self
            .convs
            .iter()
            .filter(|(_, c)| c.mode == Mode::Unchecked)
            .map(|(id, _)| id.clone())
            .collect();
        for id in unchecked {
            if self.account.is_none() || self.waiting() {
                return;
            }
            self.check(&id, false);
        }
        if let Err(f) = self.push_tabs() {
            return self.fail(f);
        }
        let owned: Vec<String> = self.convs.iter().filter(|(_, c)| c.mode == Mode::Owned).map(|(id, _)| id.clone()).collect();
        for id in owned {
            if let Err(f) = self.upload(&id) {
                if !matches!(f, Fail::Bad(_)) {
                    return self.fail(f);
                }
                self.fail(f);
                self.set_mode(&id, Mode::Broken);
            }
        }
    }

    fn flush(&mut self) {
        let deadline = Instant::now() + Duration::from_millis(1500);
        let _ = self.push_tabs();
        self.sync_settings();
        let owned: Vec<String> = self.convs.iter().filter(|(_, c)| c.mode == Mode::Owned).map(|(id, _)| id.clone()).collect();
        for id in owned {
            if Instant::now() >= deadline {
                break;
            }
            let _ = self.upload(&id);
        }
        let _ = self.release(None);
    }

    /// GET /v1/state; pulls the tabs list when it moved; renews the leases.
    fn refresh(&mut self) -> Result<(), Fail> {
        // Once per run: another server at the same address must not get the keys of this one.
        if !self.server_checked {
            let (url, expected) = match &self.account {
                Some(a) => (a.url.clone(), a.server_id),
                None => return Ok(()),
            };
            let agent = self.agent();
            if server_id(&agent, &url)? != expected {
                crate::log_line("sync: another server answers at this address, signed out");
                return Err(Fail::Auth);
            }
            self.server_checked = true;
        }
        let state = self.fetch_state()?;
        if self.remote_tabs_version > self.tabs_version {
            self.pull_tabs()?;
        }
        self.renew()?;
        // After the leases: a server without settings must not stop the conversations.
        self.sync_settings();
        // A PC that stopped running a conversation frees it: take it over silently.
        for (id, c) in self.convs.iter_mut() {
            if matches!(c.mode, Mode::Held(_)) && state.get(id).is_none_or(|r| !r.live) {
                c.mode = Mode::Unchecked;
            }
        }
        Ok(())
    }

    fn fetch_state(&mut self) -> Result<HashMap<String, RConv>, Fail> {
        let reply = self.call("GET", "/v1/state", None)?;
        if reply.status != 200 {
            return Err(Fail::Http(reply.status));
        }
        let v = reply.json();
        self.remote_tabs_version = v["tabs_version"].as_u64().unwrap_or(0);
        self.remote_settings_version = v["settings_version"].as_u64();
        // A server without settings: changes made now are not kept for a later server.
        if self.remote_settings_version.is_none() && !self.settings_out.is_empty() {
            self.settings_out.clear();
            self.save_state();
        }
        let mut map = HashMap::new();
        for c in v["convs"].as_array().into_iter().flatten() {
            let Some(id) = c["id"].as_str() else { continue };
            map.insert(
                id.to_string(),
                RConv {
                    generation: c["gen"].as_u64().unwrap_or(0) as u32,
                    len: c["len"].as_u64().unwrap_or(0),
                    epoch: c["epoch"].as_u64().unwrap_or(0),
                    mine: c["mine"].as_bool().unwrap_or(false),
                    live: c["live"].as_bool().unwrap_or(false),
                    holder: c["holder"].as_str().unwrap_or("another PC").to_string(),
                },
            );
        }
        let remotes = map
            .iter()
            .map(|(id, r)| {
                let rec = match self.convs.get(id).map(|c| &c.mode) {
                    Some(Mode::Pending(p, _)) => *p,
                    _ => self.recs.get(id).copied().unwrap_or_default(),
                };
                Remote {
                    id: id.clone(),
                    behind: r.len > 0 && (r.generation != rec.generation || r.len > rec.synced),
                    holder: (!r.mine && r.live).then(|| r.holder.clone()),
                }
            })
            .collect();
        self.emit(SyncEvent::State(remotes));
        Ok(map)
    }

    fn check(&mut self, id: &str, takeover: bool) {
        let Some(c) = self.convs.get(id) else { return };
        let (tab, started, path, uuid) = (c.tab, c.started, c.path.clone(), c.uuid);
        if self.waiting() {
            return self.verdict(tab, Verdict::Offline);
        }
        if let Err(f) = self.check_inner(id, tab, started, &path, uuid, takeover) {
            let _ = fs::remove_file(dwsync_path(&path));
            // A conflict means the server moved meanwhile: check again at the next tick.
            let mode = if matches!(f, Fail::Net(_) | Fail::Http(404 | 409)) { Mode::Unchecked } else { Mode::Broken };
            let auth = matches!(f, Fail::Auth);
            self.set_mode(id, mode);
            self.fail(f);
            if !auth {
                self.verdict(tab, Verdict::Offline);
            }
        }
    }

    fn check_inner(&mut self, id: &str, tab: u64, started: bool, path: &Path, uuid: [u8; 16], takeover: bool) -> Result<(), Fail> {
        let state = self.fetch_state()?;
        let mut rec = self.recs.get(id).copied().unwrap_or_default();
        let r = state.get(id).cloned();
        if let Some(r) = &r
            && (r.generation < rec.generation || (r.generation == rec.generation && r.len < rec.synced))
        {
            return Err(Fail::Bad(format!("remote state of {id} is older than the local one, refused")));
        }
        let reply = self.post_json(&format!("/v1/conv/{id}/open"), json!({ "live": started, "takeover": takeover }))?;
        let v = reply.json();
        let owned = match reply.status {
            200 => true,
            423 => false,
            s => return Err(Fail::Http(s)),
        };
        let holder = v["holder"].as_str().unwrap_or("another PC").to_string();
        let epoch = v["epoch"].as_u64().unwrap_or(0);
        if owned && r.is_none() {
            // The server created the conversation now: upload everything.
            let generation = v["gen"].as_u64().unwrap_or(0) as u32;
            if generation != rec.generation || v["len"].as_u64().unwrap_or(0) < rec.synced {
                rec = Rec { generation, ..Rec::default() };
            }
        }
        if let Some(r) = r.as_ref().filter(|r| r.len == 0 && r.generation != rec.generation) {
            rec = Rec { generation: r.generation, ..Rec::default() };
        }
        let behind = r.as_ref().filter(|r| r.len > 0 && (r.generation != rec.generation || r.len > rec.synced));
        let mut after = if owned { Mode::Owned } else { Mode::Held(holder.clone()) };
        let mut restart = false;
        if let Some(r) = behind.cloned() {
            let local_len = file_len(path);
            let mut stale = false;
            if started && local_len < r.len {
                self.verdict(tab, Verdict::Stale);
                stale = true;
            }
            let got = self.download(id, tab, uuid, path, &r, &rec)?;
            let tmp = dwsync_path(path);
            if starts_with(path, &tmp, got.synced) {
                // The local transcript already holds the remote one.
                let _ = fs::remove_file(&tmp);
                rec = Rec { epoch: rec.epoch, ..got };
            } else {
                if started && !stale {
                    self.verdict(tab, Verdict::Stale);
                }
                if r.epoch != rec.epoch && local_len > rec.synced && tail_has_turn(path, rec.synced) {
                    self.fork(id, path)?;
                }
                let content = Rec {
                    epoch: if owned { epoch } else { r.epoch },
                    ..got
                };
                after = Mode::Pending(content, Box::new(after));
                restart = started;
            }
        }
        if owned {
            rec.epoch = epoch;
        }
        self.recs.insert(id.to_string(), rec);
        self.save_state();
        self.set_mode(id, after);
        let v = if owned { Verdict::Ready { restart } } else { Verdict::Held { holder, restart } };
        self.verdict(tab, v);
        Ok(())
    }

    fn download(&mut self, id: &str, tab: u64, uuid: [u8; 16], path: &Path, r: &RConv, rec: &Rec) -> Result<Rec, Fail> {
        let resume = rec.generation == r.generation && rec.synced > 0 && rec.synced <= r.len && !needs_reset(path, rec);
        let from = if resume { rec.synced } else { 0 };
        match self.fetch_chunks(id, tab, uuid, path, r, from) {
            Err(Fail::Http(409)) if from > 0 => self.fetch_chunks(id, tab, uuid, path, r, 0),
            other => other,
        }
    }

    /// Writes the remote transcript to `<id>.jsonl.dwsync`: the local prefix up to `from`, then the chunks.
    fn fetch_chunks(&mut self, id: &str, tab: u64, uuid: [u8; 16], path: &Path, r: &RConv, from: u64) -> Result<Rec, Fail> {
        let tmp = dwsync_path(path);
        if let Some(dir) = tmp.parent() {
            fs::create_dir_all(dir).map_err(bad)?;
        }
        let res = self.call_raw("GET", &format!("/v1/conv/{id}/chunks?gen={}&from={from}", r.generation), None)?;
        let status = res.status().as_u16();
        if status != 200 {
            return Err(Fail::Http(status));
        }
        self.online();
        let (user, dk) = match &self.account {
            Some(a) => (a.user.clone(), a.dk.clone()),
            None => return Err(Fail::Auth),
        };
        let mut out = File::create(&tmp).map_err(bad)?;
        if from > 0 {
            let mut src = File::open(path).map_err(bad)?.take(from);
            io::copy(&mut src, &mut out).map_err(bad)?;
        }
        let mut reader = res.into_body().into_reader();
        let mut cursor = from;
        let mut shown = u8::MAX;
        loop {
            let frame = read_frame(&mut reader).map_err(|e| Fail::Net(e.to_string()))?;
            let Some((off, len, body)) = frame else { break };
            if off != cursor {
                return Err(Fail::Bad("chunk out of order".into()));
            }
            let plain = sc::open_chunk(&dk, &body, &user, &uuid, r.generation, off, len).map_err(Fail::Bad)?;
            out.write_all(&plain).map_err(bad)?;
            cursor += len as u64;
            let pct = (cursor.min(r.len) * 100 / r.len.max(1)) as u8;
            if pct != shown {
                shown = pct;
                self.emit(SyncEvent::Progress { tab, pct });
            }
        }
        if cursor < r.len {
            return Err(Fail::Net("download cut short".into()));
        }
        out.sync_all().map_err(bad)?;
        drop(out);
        let fp = fingerprint(&tmp, cursor).ok_or_else(|| Fail::Bad("cannot read the download".into()))?;
        Ok(Rec {
            generation: r.generation,
            synced: cursor,
            epoch: r.epoch,
            fp,
        })
    }

    /// Keeps the local version of a diverged conversation as a new conversation.
    fn fork(&mut self, id: &str, path: &Path) -> Result<(), Fail> {
        let new = uuid::Uuid::new_v4().to_string();
        let data = fs::read(path).map_err(bad)?;
        let data = match String::from_utf8(data) {
            Ok(text) => text
                .replace(&format!("\"sessionId\":\"{id}\""), &format!("\"sessionId\":\"{new}\""))
                .into_bytes(),
            Err(e) => e.into_bytes(),
        };
        fs::write(path.with_file_name(format!("{new}.jsonl")), data).map_err(bad)?;
        self.emit(SyncEvent::Fork { from: id.to_string(), id: new });
        Ok(())
    }

    fn upload(&mut self, id: &str) -> Result<(), Fail> {
        let Some(c) = self.convs.get(id).filter(|c| c.mode == Mode::Owned) else {
            return Ok(());
        };
        let (path, uuid) = (c.path.clone(), c.uuid);
        if !path.is_file() {
            return Ok(());
        }
        let mut rec = self.recs.get(id).copied().unwrap_or_default();
        if needs_reset(&path, &rec) {
            match self.reset(id, &rec)? {
                Some(r) => rec = r,
                None => return Ok(()),
            }
        }
        if file_len(&path) <= rec.synced {
            return Ok(());
        }
        let data = read_range(&path, rec.synced, BATCH).map_err(bad)?;
        let (user, dk) = match &self.account {
            Some(a) => (a.user.clone(), a.dk.clone()),
            None => return Err(Fail::Auth),
        };
        for (a, b) in plan(&data, sc::CHUNK_MAX) {
            let off = rec.synced;
            let n = (b - a) as u32;
            let body = sc::seal(&dk, &data[a..b], &sc::chunk_aad(&user, &uuid, rec.generation, off, n));
            let q = format!("/v1/conv/{id}/chunk?gen={}&off={off}&len={n}&epoch={}", rec.generation, rec.epoch);
            let reply = self.call("PUT", &q, Some((&body, BINARY)))?;
            match reply.status {
                200 | 204 => {}
                409 => {
                    let v = reply.json();
                    let landed = v["reason"] == "offset"
                        && v["gen"].as_u64() == Some(rec.generation as u64)
                        && v["epoch"].as_u64() == Some(rec.epoch)
                        && v["len"].as_u64() == Some(off + n as u64);
                    if v["reason"] == "lease" {
                        // No holder: the conversation left the server; open creates it again.
                        match v["holder"].as_str() {
                            Some(holder) if v["epoch"].as_u64().unwrap_or(0) != 0 => self.lost(id, holder.to_string()),
                            _ => self.set_mode(id, Mode::Unchecked),
                        }
                        return Ok(());
                    }
                    if !landed {
                        self.set_mode(id, Mode::Unchecked);
                        return Ok(());
                    }
                }
                413 | 507 => {
                    crate::log_line(&format!("sync: upload refused ({}), quota or size", reply.status));
                    self.set_mode(id, Mode::Broken);
                    return Ok(());
                }
                s => return Err(Fail::Http(s)),
            }
            rec.synced = off + n as u64;
            rec.fp = fingerprint(&path, rec.synced).unwrap_or_default();
            self.recs.insert(id.to_string(), rec);
            self.save_state();
        }
        Ok(())
    }

    /// New generation on the server, then the whole file uploads again.
    fn reset(&mut self, id: &str, rec: &Rec) -> Result<Option<Rec>, Fail> {
        let generation = rec.generation + 1;
        let reply = self.post_json(&format!("/v1/conv/{id}/reset"), json!({ "epoch": rec.epoch, "gen": generation }))?;
        if !matches!(reply.status, 200 | 204) {
            self.set_mode(id, Mode::Unchecked);
            return Ok(None);
        }
        let r = Rec {
            generation,
            synced: 0,
            epoch: rec.epoch,
            fp: [0; 32],
        };
        self.recs.insert(id.to_string(), r);
        self.save_state();
        Ok(Some(r))
    }

    fn owned_leases(&self, only: Option<&str>) -> Vec<Value> {
        self.convs
            .iter()
            .filter(|(id, c)| c.mode == Mode::Owned && only.is_none_or(|o| o == id.as_str()))
            .map(|(id, _)| json!({ "id": id, "epoch": self.recs.get(id).map_or(0, |r| r.epoch) }))
            .collect()
    }

    fn renew(&mut self) -> Result<(), Fail> {
        let convs = self.owned_leases(None);
        if convs.is_empty() {
            return Ok(());
        }
        let reply = self.post_json("/v1/renew", json!({ "convs": convs }))?;
        for l in reply.json()["lost"].as_array().into_iter().flatten() {
            let Some(id) = l["id"].as_str() else { continue };
            match l["holder"].as_str() {
                Some(holder) => self.lost(id, holder.to_string()),
                None => self.set_mode(id, Mode::Unchecked),
            }
        }
        Ok(())
    }

    fn lost(&mut self, id: &str, holder: String) {
        self.set_mode(id, Mode::Held(holder.clone()));
        self.emit(SyncEvent::Lost { id: id.to_string(), holder });
    }

    fn release(&mut self, only: Option<&str>) -> Result<(), Fail> {
        let convs = self.owned_leases(only);
        if convs.is_empty() {
            return Ok(());
        }
        self.post_json("/v1/release", json!({ "convs": convs })).map(|_| ())
    }

    fn close(&mut self, id: &str, delete: bool) {
        if self.account.is_some() && !self.waiting() && self.convs.get(id).is_some_and(|c| c.mode == Mode::Owned) {
            let epoch = self.recs.get(id).map_or(0, |r| r.epoch);
            let done = if delete {
                self.call("DELETE", &format!("/v1/conv/{id}?epoch={epoch}"), None)
                    .map(|r| matches!(r.status, 200 | 204))
            } else {
                self.release(Some(id)).map(|_| false)
            };
            match done {
                Ok(true) => {
                    self.recs.remove(id);
                    self.save_state();
                }
                Ok(false) => {}
                Err(f) => self.fail(f),
            }
        }
        if let Some(c) = self.convs.remove(id) {
            let _ = fs::remove_file(dwsync_path(&c.path));
        }
    }

    fn push_tabs(&mut self) -> Result<(), Fail> {
        let Some(text) = self.tabs_out.take() else { return Ok(()) };
        let remote = self.to_remote(&text);
        let norm = normalize(&remote);
        if norm == self.tabs_last {
            return Ok(());
        }
        let (user, dk) = match &self.account {
            Some(a) => (a.user.clone(), a.dk.clone()),
            None => return Ok(()),
        };
        let next = self.tabs_version + 1;
        let body = sc::seal_tabs(&dk, &remote, &user, next);
        let reply = match self.call("PUT", &format!("/v1/tabs?base={}", self.tabs_version), Some((&body, BINARY))) {
            Ok(r) => r,
            Err(f) => {
                self.tabs_out.get_or_insert(text);
                return Err(f);
            }
        };
        match reply.status {
            200 | 204 => {
                let version = reply.json()["version"].as_u64().unwrap_or(next);
                if version != next {
                    crate::log_line(&format!("sync: tabs version {version}, expected {next}"));
                }
                self.tabs_version = version;
                self.remote_tabs_version = self.remote_tabs_version.max(version);
                self.tabs_last = norm;
                self.known = ids_of(&persist::decode(&remote).0);
                self.save_state();
                Ok(())
            }
            // Another PC pushed first: merge its list; the UI then sends the merged one.
            409 => self.pull_tabs(),
            s => Err(Fail::Http(s)),
        }
    }

    /// Pulls newer settings, then pushes the ones changed here. Errors are logged only.
    fn sync_settings(&mut self) {
        let Some(remote) = self.remote_settings_version else { return };
        if remote > self.settings_version
            && let Err(f) = self.pull_settings()
        {
            crate::log_line(&format!("sync: settings pull: {f:?}"));
            return;
        }
        if !self.settings_out.is_empty()
            && let Err(f) = self.push_settings(true)
        {
            crate::log_line(&format!("sync: settings push: {f:?}"));
        }
    }

    fn pull_settings(&mut self) -> Result<(), Fail> {
        let reply = self.call("GET", "/v1/settings", None)?;
        match reply.status {
            200 => {}
            204 => return Ok(()),
            404 => {
                self.remote_settings_version = None;
                return Ok(());
            }
            s => return Err(Fail::Http(s)),
        }
        let version = reply.version.ok_or_else(|| Fail::Bad("settings without X-Version".into()))?;
        if version <= self.settings_version {
            return Ok(());
        }
        let (user, dk) = match &self.account {
            Some(a) => (a.user.clone(), a.dk.clone()),
            None => return Ok(()),
        };
        let text = sc::open_settings(&dk, &reply.body, &user, version).map_err(Fail::Bad)?;
        self.settings_version = version;
        self.settings_last = text;
        self.save_state();
        let pending: Vec<&str> = self.settings_out.iter().map(|(k, _)| k.as_str()).collect();
        let changed: Vec<(String, String)> = parse_settings(&self.settings_last)
            .into_iter()
            .filter(|(k, _)| !pending.contains(&k.as_str()))
            .collect();
        if !changed.is_empty() {
            self.emit(SyncEvent::Settings(changed));
        }
        Ok(())
    }

    /// The last server text with the changes of this PC over it. `retry`: after a conflict, pull and push once more.
    fn push_settings(&mut self, retry: bool) -> Result<(), Fail> {
        if self.remote_settings_version.is_none() {
            return Ok(());
        }
        // Nothing on the server yet: this PC publishes all its shared settings, not only the one changed.
        let mut map = if self.settings_version == 0 && self.settings_last.is_empty() {
            (self.settings_seed)()
        } else {
            parse_settings(&self.settings_last)
        };
        for (k, v) in &self.settings_out {
            match map.iter_mut().find(|(mk, _)| mk == k) {
                Some(e) => e.1 = v.clone(),
                None => map.push((k.clone(), v.clone())),
            }
        }
        map.sort();
        let text: String = map.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
        if text == self.settings_last {
            self.settings_out.clear();
            self.save_state();
            return Ok(());
        }
        let (user, dk) = match &self.account {
            Some(a) => (a.user.clone(), a.dk.clone()),
            None => return Ok(()),
        };
        let next = self.settings_version + 1;
        let body = sc::seal_settings(&dk, &text, &user, next);
        let reply = self.call("PUT", &format!("/v1/settings?base={}", self.settings_version), Some((&body, BINARY)))?;
        match reply.status {
            200 | 204 => {
                self.settings_version = reply.json()["version"].as_u64().unwrap_or(next);
                self.remote_settings_version = Some(self.settings_version);
                self.settings_last = text;
                self.settings_out.clear();
                self.save_state();
                Ok(())
            }
            409 if retry => {
                self.pull_settings()?;
                self.push_settings(false)
            }
            404 => {
                self.remote_settings_version = None;
                Ok(())
            }
            s => Err(Fail::Http(s)),
        }
    }

    fn pull_tabs(&mut self) -> Result<(), Fail> {
        let reply = self.call("GET", "/v1/tabs", None)?;
        if reply.status == 204 {
            return Ok(());
        }
        if reply.status != 200 {
            return Err(Fail::Http(reply.status));
        }
        let version = reply.version.ok_or_else(|| Fail::Bad("tabs without X-Version".into()))?;
        if version <= self.tabs_version {
            if version < self.tabs_version {
                crate::log_line("sync: remote tabs older than the local ones, refused");
            }
            return Ok(());
        }
        let (user, dk) = match &self.account {
            Some(a) => (a.user.clone(), a.dk.clone()),
            None => return Ok(()),
        };
        let text = sc::open_tabs(&dk, &reply.body, &user, version).map_err(Fail::Bad)?;
        let (mut list, _) = persist::decode(&text);
        let ids = ids_of(&list);
        let removed = self.known.iter().filter(|k| !ids.contains(k)).cloned().collect();
        self.hidden.retain(|h| ids.contains(h));
        list.retain(|s| s.claude_id.as_ref().is_none_or(|id| !self.hidden.contains(id)));
        self.known = ids;
        self.tabs_version = version;
        self.tabs_last = normalize(&text);
        self.save_state();
        for s in &mut list {
            if let Some(cwd) = &s.cwd {
                let cwd_text = cwd.to_string_lossy().to_string();
                if let Some((_, local)) = self.folders.iter().find(|(r, _)| same_path(Path::new(r), Path::new(&cwd_text))) {
                    s.cwd = Some(local.clone());
                }
            }
        }
        self.emit(SyncEvent::Tabs { list, removed });
        Ok(())
    }

    /// C9: the shared list carries the folder of the PC that created each tab. Only Claude tabs are shared.
    fn to_remote(&self, text: &str) -> String {
        let (mut list, active) = persist::decode(text);
        list.retain(|s| s.claude_id.is_some());
        for s in &mut list {
            if let Some(cwd) = &s.cwd
                && let Some((remote, _)) = self.folders.iter().find(|(_, l)| same_path(l, cwd))
            {
                s.cwd = Some(PathBuf::from(remote));
            }
        }
        // The last shared list holds the hidden entries, already with the remote folders.
        let ids = ids_of(&list);
        let (last, _) = persist::decode(&self.tabs_last);
        let hidden = last.into_iter().filter(|s| s.claude_id.as_ref().is_some_and(|id| self.hidden.contains(id) && !ids.contains(id)));
        list.extend(hidden);
        persist::encode(&list, active)
    }

    fn login(&mut self, url: &str, user: &str, password: &str, invite: &str, device: &str) -> Result<(), String> {
        let host = check_url(url)?;
        // The server lowercases names: every device must use the same form in the salt and the AADs.
        let user = &username(user)?;
        if password.is_empty() {
            return Err("Enter the password".into());
        }
        let agent = self.agent();
        let device = &device_name(device);
        let net = |f: Fail| match f {
            Fail::Net(e) => format!("Cannot reach the server: {e}"),
            _ => "Server error".to_string(),
        };
        let server = server_id(&agent, url).map_err(net)?;
        let keys = sc::derive(password.as_bytes(), &server, user)?;
        let mut dk = Zeroizing::new([0u8; 32]);
        let (path, body) = if invite.is_empty() {
            ("/v1/login", json!({ "username": user, "auth_key": sc::hex(&keys.auth), "device_name": device }))
        } else {
            *dk = sc::random();
            let wrapped = sc::wrap_dk(&keys.kek, &dk, user);
            let body = json!({
                "username": user,
                "invite": invite,
                "auth_key": sc::hex(&keys.auth),
                "wrapped_dk": sc::hex(&wrapped),
                "device_name": device,
            });
            ("/v1/register", body)
        };
        let mut body = body.to_string();
        let res = send(&agent, &format!("{url}{path}"), None, "POST", Some((body.as_bytes(), JSON)));
        body.zeroize();
        let reply = read_reply(res.map_err(net)?).map_err(net)?;
        let v = reply.json();
        match reply.status {
            200 | 201 => {}
            401 => return Err("Wrong username or password. First sign-in? Paste your invite code".into()),
            403 => return Err("Invalid invite code or username".into()),
            429 => {
                let wait = reply.retry.map_or(String::new(), |s| format!(" in {} min", s.div_ceil(60).max(1)));
                return Err(format!("Too many attempts: try again{wait}"));
            }
            s => return Err(format!("Server error ({s})")),
        }
        if invite.is_empty() {
            let wrapped = v["wrapped_dk"].as_str().and_then(sc::unhex).ok_or("Bad server reply")?;
            *dk = sc::unwrap_dk(&keys.kek, &wrapped, user)?;
        }
        let token = Zeroizing::new(v["token"].as_str().ok_or("Bad server reply")?.to_string());
        let acc = Account {
            url: url.to_string(),
            host,
            server_id: server,
            user: user.to_string(),
            device: device.to_string(),
            token,
            dk,
        };
        if let Some(p) = self.file("sync.bin") {
            save_account(&p, &acc);
        }
        if acc.key() != self.state_key {
            self.clear_state(acc.key());
        }
        self.set_status(Status::Online(acc.label()));
        self.account = Some(acc);
        self.publish_creds();
        self.on.store(true, Ordering::Relaxed);
        self.retry_at = None;
        self.refreshed = None;
        self.server_checked = true;
        for c in self.convs.values_mut() {
            c.mode = Mode::Unchecked;
        }
        Ok(())
    }

    fn clear_state(&mut self, key: String) {
        self.state_key = key;
        self.recs.clear();
        self.tabs_version = 0;
        self.known.clear();
        self.hidden.clear();
        self.tabs_last.clear();
        self.settings_version = 0;
        self.settings_last.clear();
        self.settings_out.clear();
        self.save_state();
    }

    /// sync_state.txt: account key, tabs version, known and hidden ids, then one line per conversation.
    fn load_state(&mut self) {
        let Some(text) = self.file("sync_state.txt").and_then(|p| fs::read_to_string(p).ok()) else {
            return;
        };
        for line in text.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f.as_slice() {
                ["account", key] => self.state_key = key.to_string(),
                ["tabs", v] => self.tabs_version = v.parse().unwrap_or(0),
                ["last", rest @ ..] => self.tabs_last = rest.join("\t").replace("\\n", "\n"),
                ["known", id] => self.known.push(id.to_string()),
                ["settings", v] => self.settings_version = v.parse().unwrap_or(0),
                ["slast", rest @ ..] => self.settings_last = rest.join("\t").replace("\\n", "\n"),
                ["sout", k, v @ ..] => self.settings_out.push((k.to_string(), v.join("\t"))),
                ["hidden", id] => self.hidden.push(id.to_string()),
                ["conv", id, g, s, e, fp] => {
                    let fp = sc::unhex(fp).and_then(|b| <[u8; 32]>::try_from(b).ok()).unwrap_or_default();
                    let rec = Rec {
                        generation: g.parse().unwrap_or(0),
                        synced: s.parse().unwrap_or(0),
                        epoch: e.parse().unwrap_or(0),
                        fp,
                    };
                    self.recs.insert(id.to_string(), rec);
                }
                _ => {}
            }
        }
    }

    fn save_state(&self) {
        let Some(path) = self.file("sync_state.txt") else { return };
        let mut out = format!("account\t{}\ntabs\t{}\n", self.state_key, self.tabs_version);
        out.push_str(&format!("last\t{}\n", self.tabs_last.replace('\n', "\\n")));
        for id in &self.known {
            out.push_str(&format!("known\t{id}\n"));
        }
        out.push_str(&format!("settings\t{}\nslast\t{}\n", self.settings_version, self.settings_last.replace('\n', "\\n")));
        for (k, v) in &self.settings_out {
            out.push_str(&format!("sout\t{k}\t{v}\n"));
        }
        for id in &self.hidden {
            out.push_str(&format!("hidden\t{id}\n"));
        }
        for (id, r) in &self.recs {
            out.push_str(&format!("conv\t{id}\t{}\t{}\t{}\t{}\n", r.generation, r.synced, r.epoch, sc::hex(&r.fp)));
        }
        write_atomic(&path, out.as_bytes());
    }

    /// sync_folders.txt: remote folder, tab, local folder.
    fn load_folders(&mut self) {
        let Some(text) = self.file("sync_folders.txt").and_then(|p| fs::read_to_string(p).ok()) else {
            return;
        };
        self.folders = text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(r, l)| (r.to_string(), PathBuf::from(l)))
            .collect();
    }

    fn save_folders(&self) {
        let Some(path) = self.file("sync_folders.txt") else { return };
        let out: String = self
            .folders
            .iter()
            .map(|(r, l)| format!("{r}\t{}\n", l.to_string_lossy()))
            .collect();
        write_atomic(&path, out.as_bytes());
    }
}

/// Server form of a username: lowercase, 1 to 64 of a-z 0-9 . _ -.
fn username(typed: &str) -> Result<String, String> {
    let user = typed.trim().to_lowercase();
    let valid = (1..=64).contains(&user.len()) && user.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
    valid.then_some(user).ok_or_else(|| "Username: 1 to 64 characters among a-z 0-9 . _ -".to_string())
}

/// 1 to 64 characters, no control character.
fn device_name(typed: &str) -> String {
    let name: String = typed.chars().filter(|c| !c.is_control()).take(64).collect();
    let name = name.trim();
    if name.is_empty() { "PC".to_string() } else { name.to_string() }
}

/// sync.bin: DPAPI-protected lines url, user, device, token, dk.
fn load_account(path: &Path) -> Option<Account> {
    let data = fs::read(path).ok()?;
    let plain = Zeroizing::new(sc::unprotect(&data)?);
    let text = std::str::from_utf8(&plain).ok()?;
    let mut m: HashMap<&str, &str> = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('\t') {
            m.insert(k, v);
        }
    }
    let url = m.get("url")?.to_string();
    let host = check_url(&url).ok()?;
    let server_id = <[u8; 16]>::try_from(sc::unhex(m.get("server")?)?).ok()?;
    let mut dk_bytes = sc::unhex(m.get("dk")?)?;
    let dk = Zeroizing::new(<[u8; 32]>::try_from(dk_bytes.as_slice()).ok()?);
    dk_bytes.zeroize();
    Some(Account {
        url,
        host,
        server_id,
        user: m.get("user")?.to_string(),
        device: m.get("device").unwrap_or(&"").to_string(),
        token: Zeroizing::new(m.get("token")?.to_string()),
        dk,
    })
}

fn save_account(path: &Path, acc: &Account) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let text = Zeroizing::new(format!(
        "url\t{}\nserver\t{}\nuser\t{}\ndevice\t{}\ntoken\t{}\ndk\t{}\n",
        acc.url,
        sc::hex(&acc.server_id),
        acc.user,
        acc.device,
        acc.token.as_str(),
        sc::hex(acc.dk.as_slice())
    ));
    if let Some(data) = sc::protect(text.as_bytes()) {
        write_atomic(path, &data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn settings_text_parses() {
        let pairs = super::parse_settings("font = 
theme = Abyss
# note
future_key = a=b
");
        assert_eq!(pairs, vec![("font".into(), "".into()), ("theme".into(), "Abyss".into()), ("future_key".into(), "a=b".into())]);
    }

    use super::*;

    fn temp(name: &str, data: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dwsync-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn plan_cuts_on_newlines_and_drops_a_partial_line() {
        let data = b"aaa\nbbbb\ncc\npartial";
        assert_eq!(plan(data, 100), vec![(0, 12)]);
        assert_eq!(plan(data, 6), vec![(0, 4), (4, 9), (9, 12)]);
        assert!(plan(b"no newline", 4).is_empty());
        // A line longer than the limit is cut at the limit.
        assert_eq!(plan(b"abcdefgh\n", 4), vec![(0, 4), (4, 8), (8, 9)]);
    }

    #[test]
    fn chunk_resume_gives_identical_bytes() {
        let dk = [3u8; 32];
        let conv = [5u8; 16];
        let file: Vec<u8> = (0..30).flat_map(|i| format!("{{\"n\":{i}}}\n").into_bytes()).collect();
        let max = file.len() / 3 + 8;
        // Server side: sealed chunks by offset.
        let mut server: Vec<(u64, u32, Vec<u8>)> = Vec::new();
        let mut synced = 0u64;
        let pieces = plan(&file, max);
        assert_eq!(pieces.len(), 3);
        for (a, b) in pieces.into_iter().take(2) {
            let n = (b - a) as u32;
            server.push((synced, n, sc::seal(&dk, &file[a..b], &sc::chunk_aad("u", &conv, 1, synced, n))));
            synced += n as u64;
        }
        // Resume from synced_len.
        let rest = &file[synced as usize..];
        for (a, b) in plan(rest, max) {
            let n = (b - a) as u32;
            server.push((synced, n, sc::seal(&dk, &rest[a..b], &sc::chunk_aad("u", &conv, 1, synced, n))));
            synced += n as u64;
        }
        assert_eq!(synced as usize, file.len());
        let mut frames = Vec::new();
        for (off, n, body) in &server {
            write_frame(&mut frames, *off, *n, body);
        }
        let mut reader = frames.as_slice();
        let mut back = Vec::new();
        while let Some((off, n, body)) = read_frame(&mut reader).unwrap() {
            assert_eq!(off as usize, back.len());
            back.extend(sc::open_chunk(&dk, &body, "u", &conv, 1, off, n).unwrap());
        }
        assert_eq!(back, file);
    }

    #[test]
    fn tail_fingerprint_detects_rewrites() {
        let body = b"line one\nline two\n".repeat(5000);
        let p = temp("fp.jsonl", &body);
        let synced = body.len() as u64 - 9;
        let rec = Rec {
            generation: 0,
            synced,
            epoch: 1,
            fp: fingerprint(&p, synced).unwrap(),
        };
        assert!(!needs_reset(&p, &rec));
        // Appending keeps it.
        let mut longer = body.clone();
        longer.extend_from_slice(b"more\n");
        fs::write(&p, &longer).unwrap();
        assert!(!needs_reset(&p, &rec));
        // A shorter file resets.
        fs::write(&p, &body[..100]).unwrap();
        assert!(needs_reset(&p, &rec));
        // A changed byte inside the window resets.
        let mut changed = body.clone();
        changed[synced as usize - 10] = b'X';
        fs::write(&p, &changed).unwrap();
        assert!(needs_reset(&p, &rec));
    }

    #[test]
    fn divergence_needs_a_real_turn() {
        let meta = b"{\"type\":\"summary\",\"summary\":\"x\"}\n{\"type\":\"file-history-snapshot\"}\n";
        assert!(!has_turn(meta));
        let turn = b"{\"parentUuid\":null,\"type\":\"user\",\"message\":{\"role\":\"user\"}}\n";
        assert!(has_turn(turn));
        assert!(has_turn(b"{\"type\":\"assistant\"}\n"));
        let p = temp("div.jsonl", &[meta.as_slice(), turn.as_slice()].concat());
        assert!(tail_has_turn(&p, 0));
        assert!(!tail_has_turn(&p, meta.len() as u64 + turn.len() as u64));
    }

    #[test]
    fn url_policy() {
        assert!(check_url("http://example.com").is_err());
        assert_eq!(check_url("http://127.0.0.1:8787").unwrap(), "127.0.0.1");
        assert_eq!(check_url("http://localhost:8787/").unwrap(), "localhost");
        assert_eq!(check_url("http://[::1]:8787").unwrap(), "[::1]");
        assert_eq!(check_url("https://Sync.Example.com/dw").unwrap(), "sync.example.com");
        assert!(check_url("https://user@evil.com").is_err());
        assert!(check_url("ftp://example.com").is_err());
        assert!(check_url("example.com").is_err());
    }

    #[test]
    fn normalize_ignores_active_and_order_not_titles() {
        let a = "active\t0\nid1\tclaude\tC:\\a\t\tnone\t0\tTitle A\nid2\tclaude\tC:\\b\t\tnone\t1\tB\n";
        let b = "active\t1\nid2\tclaude\tC:\\b\t\tnone\t1\tB\nid1\tclaude\tC:\\a\t\tnone\t0\tTitle A\n";
        assert_eq!(normalize(a), normalize(b));
        // A new title goes to the other PCs: tabs they have not opened show it too.
        assert_ne!(normalize(a), normalize(&b.replace("Title A", "Title B")));
        assert_ne!(normalize(a), normalize("active\t0\nid1\tclaude\tC:\\a\t\tnone\t0\t\n"));
    }

    fn worker(dir: PathBuf) -> (Worker, Receiver<SyncEvent>) {
        let (tx, events) = mpsc::channel();
        let (_cmd, rx) = mpsc::channel();
        let sink = move |e| {
            let _ = tx.send(e);
        };
        let w = Worker::new(Box::new(sink), Some(dir), rx, Arc::default(), Arc::new(Mutex::new(Status::SignedOut)));
        (w, events)
    }

    /// Verdicts and lost leases since the last call, as text.
    fn verdicts(events: &Receiver<SyncEvent>, tab: u64) -> Vec<String> {
        events
            .try_iter()
            .filter_map(|e| match e {
                SyncEvent::Verdict { tab: t, v } if t == tab => Some(match v {
                    Verdict::Ready { restart } => format!("ready {restart}"),
                    Verdict::Stale => "stale".into(),
                    Verdict::Held { holder, restart } => format!("held {holder} {restart}"),
                    Verdict::Offline => "offline".into(),
                }),
                SyncEvent::Lost { holder, .. } => Some(format!("lost {holder}")),
                _ => None,
            })
            .collect()
    }

    fn install_into(w: &mut Worker, id: &str, path: &Path) {
        fs::rename(dwsync_path(path), path).unwrap();
        w.handle(Cmd::Installed { id: id.to_string(), ok: true });
    }

    /// Runs against a live server: DWSYNC_URL, DWSYNC_USER, DWSYNC_INVITE (fresh invite of that user).
    #[test]
    #[ignore = "needs a running dw-sync server"]
    fn end_to_end_with_a_server() {
        let (Ok(url), Ok(user), Ok(invite)) = (std::env::var("DWSYNC_URL"), std::env::var("DWSYNC_USER"), std::env::var("DWSYNC_INVITE")) else {
            panic!("set DWSYNC_URL, DWSYNC_USER and DWSYNC_INVITE");
        };
        let root = std::env::temp_dir().join(format!("dwsync-e2e-{}", uuid::Uuid::new_v4()));
        let (mut a, ev_a) = worker(root.join("a"));
        let (mut b, ev_b) = worker(root.join("b"));
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        let pw = "correct horse battery";
        // Register with another case: the account is the same.
        a.login(&url, &user.to_uppercase(), pw, &invite, "PC-A").unwrap();
        assert!(worker(root.join("c")).0.login(&url, &user, "wrong", "", "PC-C").is_err());
        b.login(&url, &user, pw, "", "PC-B").unwrap();

        let id = uuid::Uuid::new_v4().to_string();
        let uuid = sc::uuid_bytes(&id).unwrap();
        let (pa, pb) = (root.join("a").join(format!("{id}.jsonl")), root.join("b").join(format!("{id}.jsonl")));
        fs::write(&pa, b"{\"type\":\"user\",\"n\":1}\n{\"type\":\"assistant\",\"n\":2}\npartial").unwrap();
        let conv = |tab, path: &Path, started| Conv {
            tab,
            path: path.to_path_buf(),
            uuid,
            started,
            mode: Mode::Unchecked,
        };

        // A runs the conversation and uploads up to the last newline.
        a.convs.insert(id.clone(), conv(1, &pa, true));
        a.check(&id, false);
        assert_eq!(verdicts(&ev_a, 1), ["ready false"]);
        assert!(a.upload(&id).is_ok());
        let complete = fs::read(&pa).unwrap().iter().rposition(|&c| c == b'\n').unwrap() + 1;
        assert_eq!(a.recs[&id].synced, complete as u64);

        // B opens it while A is live: read-only, with the transcript downloaded.
        b.convs.insert(id.clone(), conv(2, &pb, false));
        b.check(&id, false);
        assert_eq!(verdicts(&ev_b, 2), ["held PC-A false"]);
        assert_eq!(fs::read(dwsync_path(&pb)).unwrap(), fs::read(&pa).unwrap()[..complete]);
        install_into(&mut b, &id, &pb);

        // A writes more; B takes over and gets it.
        let mut more = fs::read(&pa).unwrap();
        more.extend_from_slice(b"line\n{\"type\":\"user\",\"n\":3}\n");
        fs::write(&pa, &more).unwrap();
        assert!(a.upload(&id).is_ok());
        b.check(&id, true);
        assert_eq!(verdicts(&ev_b, 2), ["ready false"]);
        assert_eq!(fs::read(dwsync_path(&pb)).unwrap(), more);
        install_into(&mut b, &id, &pb);

        // A lost the lease: its next upload reports it.
        more.extend_from_slice(b"{\"type\":\"user\",\"n\":4}\n");
        fs::write(&pa, &more).unwrap();
        assert!(a.upload(&id).is_ok());
        assert_eq!(verdicts(&ev_a, 1), ["lost PC-B"]);

        // B appends and uploads as the new owner.
        let mut on_b = fs::read(&pb).unwrap();
        on_b.extend_from_slice(b"{\"type\":\"assistant\",\"n\":5}\n");
        fs::write(&pb, &on_b).unwrap();
        assert!(b.upload(&id).is_ok());
        assert_eq!(b.recs[&id].synced, on_b.len() as u64);

        // Tabs list: A pushes, B pulls it with the same id.
        a.tabs_out = Some(format!("active\t0\n{id}\tclaude\tD:/work\tname\tnone\t2\ttitle\n"));
        assert!(a.push_tabs().is_ok());
        assert!(b.pull_tabs().is_ok());
        let pulled = ev_b.try_iter().find_map(|e| match e {
            SyncEvent::Tabs { list, .. } => Some(ids_of(&list)),
            _ => None,
        });
        assert_eq!(pulled, Some(vec![id.clone()]));

        // A change made while signed out is never queued.
        let mut out = worker(root.join("d")).0;
        out.handle(Cmd::Setting("theme".into(), "Paper".into()));
        assert!(out.settings_out.is_empty());

        // Settings: the first push carries all of A's shared settings; B gets them.
        a.settings_seed = || vec![("theme".into(), "Abyss".into()), ("sound".into(), "true".into())];
        let settings = |ev: &Receiver<SyncEvent>| {
            ev.try_iter().filter_map(|e| if let SyncEvent::Settings(s) = e { Some(s) } else { None }).last().unwrap_or_default()
        };
        a.fetch_state().unwrap();
        a.settings_out = vec![("font_size".into(), "12".into()), ("future_key".into(), "x".into())];
        a.sync_settings();
        assert!(a.settings_out.is_empty());
        b.fetch_state().unwrap();
        b.sync_settings();
        let mut got = settings(&ev_b);
        got.sort();
        assert_eq!(got, [("font_size", "12"), ("future_key", "x"), ("sound", "true"), ("theme", "Abyss")].map(|(k, v)| (k.to_string(), v.to_string())));
        // Both change a different key; B pushes first. A merges and keeps both changes and the unknown key.
        b.settings_out = vec![("theme".into(), "Grove".into())];
        b.sync_settings();
        a.settings_out = vec![("sound".into(), "false".into())];
        a.fetch_state().unwrap();
        a.remote_settings_version = Some(a.settings_version);
        assert!(a.push_settings(true).is_ok());
        assert!(a.settings_out.is_empty());
        b.fetch_state().unwrap();
        b.sync_settings();
        let mut got = settings(&ev_b);
        got.sort();
        assert_eq!(got, [("font_size", "12"), ("future_key", "x"), ("sound", "false"), ("theme", "Grove")].map(|(k, v)| (k.to_string(), v.to_string())));

        b.close(&id, true);

        // The state key ignores the address; another server id at the same address signs out.
        let acc = b.account.as_mut().unwrap();
        let key = acc.key();
        acc.url = url.replace("127.0.0.1", "localhost");
        assert_eq!(acc.key(), key);
        acc.server_id = [0xee; 16];
        b.server_checked = false;
        assert!(matches!(b.refresh(), Err(Fail::Auth)));
        let _ = fs::remove_dir_all(&root);
    }
}
