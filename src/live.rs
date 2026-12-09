//! Live view through the sync server. A viewer shows the screen of a conversation that runs on another
//! PC, and types in it while this PC holds a control grant (24 h, from a code mailed to the account).
//! This PC also serves the screens of the conversations it runs, and takes the keys of the viewers.
//! Frames and keys are sealed with the account data key: the server relays them without reading them.
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alacritty_terminal::Term;
use alacritty_terminal::sync::FairMutex;
use serde_json::{Value, json};
use winit::event_loop::EventLoopProxy;

use crate::mirror;
use crate::session::{Proxy, UserEvent};
use crate::sync::{self, Creds};
use crate::sync_crypto as sc;

/// Long poll wait asked from the server, in seconds.
const WAIT: u64 = 25;
const FRAME_TICK: Duration = Duration::from_millis(100);
const IDLE_TICK: Duration = Duration::from_millis(300);
const RETRY: Duration = Duration::from_secs(5);
/// An older server has no live view: ask again after this.
const NO_SERVER: Duration = Duration::from_secs(300);
/// Keys sealed further than this from the host clock are refused: a replay or a wrong clock.
const INPUT_SKEW_US: u64 = 120_000_000;
const BINARY: &str = "application/octet-stream";

/// A tab whose conversation this PC runs: other PCs may watch it.
pub struct Hosted {
    pub id: String,
    pub tab: u64,
    pub term: Arc<FairMutex<Term<Proxy>>>,
    pub title: String,
}

pub enum Cmd {
    /// All the tabs this PC runs now.
    Hosts(Vec<Hosted>),
    /// Shows the conversation of `tab`, run by another PC, `rows` high. Again with other rows: resize.
    Watch { tab: u64, id: String, rows: usize },
    Unwatch(String),
    /// The screen of this conversation is new: start again from the last key frame.
    Resync(String),
    Input { id: String, bytes: Vec<u8> },
    RequestControl,
    Confirm(String),
    Release,
}

pub enum LiveEvent {
    Frame { tab: u64, frame: Vec<u8>, key: bool },
    /// The live view of a tab stopped: the other PC no longer runs it, or the server has no live view.
    Ended { tab: u64 },
    /// End of the control grant of this PC, in Unix seconds.
    Control(Option<i64>),
    /// The code went out to this address, or why not.
    CodeSent(Result<String, String>),
    Confirmed(Result<i64, String>),
    /// Keys of another PC for a tab this PC runs. `from`: name of that PC.
    Input { tab: u64, bytes: Vec<u8>, from: String },
    /// Viewers of the tabs this PC runs: name, and whether it may type.
    Watchers(Vec<(u64, Vec<(String, bool)>)>),
}

#[derive(Clone)]
pub struct Handle {
    tx: Sender<Cmd>,
    allow: Arc<AtomicBool>,
}

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// Local setting, never shared: other PCs may type in the sessions of this PC.
    pub fn set_allow(&self, on: bool) {
        self.allow.store(on, Ordering::Relaxed);
    }

    pub fn allowed(&self) -> bool {
        self.allow.load(Ordering::Relaxed)
    }
}

struct Watched {
    rows: usize,
    key: bool,
}

struct Shared {
    proxy: EventLoopProxy<UserEvent>,
    creds: Arc<Mutex<Option<Creds>>>,
    allow: Arc<AtomicBool>,
    hosts: Mutex<HashMap<String, Hosted>>,
    /// Conversations of this PC that a viewer watches.
    watched: Mutex<HashMap<String, Watched>>,
    agent: ureq::Agent,
    long: ureq::Agent,
}

impl Shared {
    fn emit(&self, e: LiveEvent) {
        let _ = self.proxy.send_event(UserEvent::Live(e));
    }

    fn creds(&self) -> Option<Creds> {
        self.creds.lock().ok().and_then(|c| c.clone())
    }
}

pub fn spawn(proxy: EventLoopProxy<UserEvent>, creds: Arc<Mutex<Option<Creds>>>, allow: bool) -> Handle {
    let (tx, rx) = mpsc::channel();
    let allow = Arc::new(AtomicBool::new(allow));
    let shared = Arc::new(Shared {
        proxy,
        creds,
        allow: allow.clone(),
        hosts: Mutex::new(HashMap::new()),
        watched: Mutex::new(HashMap::new()),
        agent: sync::new_agent(Duration::from_secs(30)),
        long: sync::new_agent(Duration::from_secs(WAIT + 15)),
    });
    let run = |name: &str, f: Box<dyn FnOnce() + Send>| {
        let _ = std::thread::Builder::new().name(name.into()).spawn(f);
    };
    let s = shared.clone();
    run("live", Box::new(move || commands(s, rx)));
    let s = shared.clone();
    run("live-host", Box::new(move || host_loop(s)));
    run("live-frames", Box::new(move || frame_loop(shared)));
    Handle { tx, allow }
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    control: Option<i64>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

fn call(agent: &ureq::Agent, c: &Creds, method: &str, path: &str, body: Option<(&[u8], &str)>) -> Result<Reply, String> {
    let url = format!("{}{path}", c.url);
    let auth = format!("Bearer {}", c.token.as_str());
    let res = match (method, body) {
        ("GET", _) => agent.get(&url).header("Authorization", &auth).call(),
        (_, Some((data, ct))) => agent.post(&url).header("Authorization", &auth).content_type(ct).send(data),
        (_, None) => agent.post(&url).header("Authorization", &auth).send_empty(),
    };
    let mut res = res.map_err(|e| e.to_string())?;
    let status = res.status().as_u16();
    let control = res
        .headers()
        .get("x-control-until")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<i64>().ok());
    let body = res.body_mut().with_config().limit(64 << 20).read_to_vec().map_err(|e| e.to_string())?;
    Ok(Reply { status, body, control })
}

fn post_json(agent: &ureq::Agent, c: &Creds, path: &str, v: Value) -> Result<Reply, String> {
    call(agent, c, "POST", path, Some((v.to_string().as_bytes(), "application/json")))
}

/// Microseconds since 1970, strictly growing in this process: the seq of frames and keys.
fn next_seq() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
    let mut prev = LAST.load(Ordering::Relaxed);
    loop {
        let seq = now.max(prev + 1);
        match LAST.compare_exchange(prev, seq, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return seq,
            Err(p) => prev = p,
        }
    }
}

fn now_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64)
}

// ---------- viewer ----------

struct View {
    rows: Arc<AtomicUsize>,
    tab: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    resync: Arc<AtomicBool>,
}

fn commands(s: Arc<Shared>, rx: Receiver<Cmd>) {
    let mut views: HashMap<String, View> = HashMap::new();
    let mut next: Option<Cmd> = None;
    while let Some(cmd) = next.take().or_else(|| rx.recv().ok()) {
        match cmd {
            Cmd::Hosts(list) => {
                let mut hosts = s.hosts.lock().unwrap_or_else(|e| e.into_inner());
                *hosts = list.into_iter().map(|h| (h.id.clone(), h)).collect();
            }
            Cmd::Watch { tab, id, rows } => {
                if let Some(v) = views.get(&id).filter(|v| !v.stop.load(Ordering::Relaxed)) {
                    v.rows.store(rows, Ordering::Relaxed);
                    v.tab.store(tab, Ordering::Relaxed);
                    continue;
                }
                let v = View {
                    rows: Arc::new(AtomicUsize::new(rows)),
                    tab: Arc::new(AtomicU64::new(tab)),
                    stop: Arc::new(AtomicBool::new(false)),
                    resync: Arc::new(AtomicBool::new(false)),
                };
                let (s2, id2, rows, tab, stop, resync) = (s.clone(), id.clone(), v.rows.clone(), v.tab.clone(), v.stop.clone(), v.resync.clone());
                let _ = std::thread::Builder::new()
                    .name("live-view".into())
                    .spawn(move || view_loop(s2, id2, rows, tab, stop, resync));
                views.insert(id, v);
            }
            Cmd::Unwatch(id) => {
                if let Some(v) = views.remove(&id) {
                    v.stop.store(true, Ordering::Relaxed);
                }
            }
            Cmd::Resync(id) => {
                if let Some(v) = views.get(&id) {
                    v.resync.store(true, Ordering::Relaxed);
                }
            }
            Cmd::Input { id, mut bytes } => {
                // Keys typed during the last request go together.
                while let Ok(more) = rx.try_recv() {
                    match more {
                        Cmd::Input { id: other, bytes: b } if other == id => bytes.extend_from_slice(&b),
                        other => {
                            next = Some(other);
                            break;
                        }
                    }
                }
                let (Some(c), Some(uuid)) = (s.creds(), sc::uuid_bytes(&id)) else { continue };
                for part in bytes.chunks(sc::INPUT_MAX) {
                    let seq = next_seq();
                    let body = sc::seal_input(&c.dk, part, &c.user, &uuid, seq);
                    match call(&s.agent, &c, "POST", &format!("/v1/live/{id}/input?seq={seq}"), Some((&body, BINARY))) {
                        Ok(r) if r.status == 403 => {
                            s.emit(LiveEvent::Control(None));
                            break;
                        }
                        Ok(r) if r.status != 204 => crate::log_line(&format!("live: input refused ({})", r.status)),
                        Ok(_) => {}
                        Err(e) => crate::log_line(&format!("live: input not sent: {e}")),
                    }
                }
            }
            Cmd::RequestControl => {
                let Some(c) = s.creds() else { continue };
                let r = post_json(&s.agent, &c, "/v1/control/request", json!({}));
                let res = match r {
                    Ok(r) if r.status == 200 => Ok(r.json()["to"].as_str().unwrap_or("your address").to_string()),
                    Ok(r) if r.status == 429 => Err("A code was sent less than a minute ago".to_string()),
                    Ok(r) if r.status == 404 => Err("The sync server has no remote control: update it".to_string()),
                    Ok(r) => Err(match r.json()["error"].as_str() {
                        Some("no_mail") => "The sync server cannot send mail".to_string(),
                        Some("no_email") => "No address for the codes: ask the admin to run dw-sync email".to_string(),
                        _ => format!("The code was not sent ({})", r.status),
                    }),
                    Err(e) => Err(format!("Cannot reach the server: {e}")),
                };
                s.emit(LiveEvent::CodeSent(res));
            }
            Cmd::Confirm(code) => {
                let Some(c) = s.creds() else { continue };
                let res = match post_json(&s.agent, &c, "/v1/control/confirm", json!({ "code": code })) {
                    Ok(r) if r.status == 200 => r.json()["until"].as_i64().ok_or_else(|| "Bad server reply".to_string()),
                    Ok(r) if r.status == 429 => Err("Too many tries: wait, then ask for a new code".to_string()),
                    Ok(_) => Err("Wrong or expired code".to_string()),
                    Err(e) => Err(format!("Cannot reach the server: {e}")),
                };
                s.emit(LiveEvent::Confirmed(res));
            }
            Cmd::Release => {
                let Some(c) = s.creds() else { continue };
                let _ = call(&s.agent, &c, "POST", "/v1/control/release", None);
                s.emit(LiveEvent::Control(None));
            }
        }
    }
}

/// Watches one conversation until `stop`, or until nobody runs it any more.
fn view_loop(s: Arc<Shared>, id: String, rows: Arc<AtomicUsize>, tab: Arc<AtomicU64>, stop: Arc<AtomicBool>, resync: Arc<AtomicBool>) {
    let Some(uuid) = sc::uuid_bytes(&id) else { return };
    let ended = |s: &Shared| {
        stop.store(true, Ordering::Relaxed);
        s.emit(LiveEvent::Ended { tab: tab.load(Ordering::Relaxed) });
    };
    let mut last = 0u64;
    // Lowest key frame seq still accepted: the server cannot show an older screen again. Resync keeps it.
    let mut key_floor = 0u64;
    let mut host: Option<String> = None;
    let mut watched_rows: Option<usize> = None;
    let mut control: Option<Option<i64>> = None;
    while !stop.load(Ordering::Relaxed) {
        let Some(c) = s.creds() else {
            std::thread::sleep(RETRY);
            continue;
        };
        let want = rows.load(Ordering::Relaxed);
        if watched_rows != Some(want) {
            match post_json(&s.agent, &c, &format!("/v1/live/{id}/watch"), json!({ "rows": want.min(u16::MAX as usize) })) {
                Ok(r) if r.status == 200 => {
                    watched_rows = Some(want);
                    let reply = r.json();
                    // Another PC runs it now: its clock gives other seqs.
                    let now_host = reply["host"].as_str().map(str::to_string);
                    if now_host != host {
                        host = now_host;
                        key_floor = 0;
                    }
                    let until = reply["control_until"].as_i64();
                    if control != Some(until) {
                        control = Some(until);
                        s.emit(LiveEvent::Control(until));
                    }
                }
                // 404: nobody runs it, or an older server. 409: this PC runs it.
                Ok(r) if matches!(r.status, 404 | 409) => return ended(&s),
                Ok(r) => {
                    crate::log_line(&format!("live: watch refused ({})", r.status));
                    std::thread::sleep(RETRY);
                    continue;
                }
                Err(e) => {
                    crate::log_line(&format!("live: watch failed: {e}"));
                    std::thread::sleep(RETRY);
                    continue;
                }
            }
        }
        if resync.swap(false, Ordering::Relaxed) {
            last = 0;
        }
        let r = match call(&s.long, &c, "GET", &format!("/v1/live/{id}/frames?after={last}&wait={WAIT}"), None) {
            Ok(r) => r,
            Err(e) => {
                crate::log_line(&format!("live: frames failed: {e}"));
                std::thread::sleep(RETRY);
                continue;
            }
        };
        if stop.load(Ordering::Relaxed) {
            return;
        }
        match r.status {
            200 => {}
            // The watch expired or another PC took the conversation: watch again.
            410 => {
                watched_rows = None;
                continue;
            }
            404 => return ended(&s),
            st => {
                crate::log_line(&format!("live: frames refused ({st})"));
                std::thread::sleep(RETRY);
                continue;
            }
        }
        let until = r.control.filter(|u| *u > 0);
        if control != Some(until) {
            control = Some(until);
            s.emit(LiveEvent::Control(until));
        }
        let mut b = r.body.as_slice();
        while b.len() >= 13 {
            let seq = u64::from_le_bytes(b[0..8].try_into().expect("8 bytes"));
            let key = b[8] != 0;
            let len = u32::from_le_bytes(b[9..13].try_into().expect("4 bytes")) as usize;
            let Some(data) = b.get(13..13 + len) else { break };
            b = &b[13 + len..];
            // A diff applies on the frame before it only: a gap waits for the next key frame.
            if (!key && seq <= last) || (key && seq < key_floor) {
                continue;
            }
            match sc::open_frame(&c.dk, data, &c.user, &uuid, seq, key) {
                Ok(frame) => {
                    last = seq;
                    if key {
                        key_floor = seq;
                    }
                    s.emit(LiveEvent::Frame { tab: tab.load(Ordering::Relaxed), frame, key });
                }
                Err(e) => {
                    crate::log_line(&format!("live: frame refused: {e}"));
                    break;
                }
            }
        }
    }
}

// ---------- host ----------

fn host_loop(s: Arc<Shared>) {
    let mut version: Option<u64> = None;
    let mut last_in: HashMap<(String, String), u64> = HashMap::new();
    // `from` comes from the server, outside the AAD: only (conversation, seq) stops a replay.
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    // Keys sealed before this PC started may have been seen by a former run.
    let started = now_us();
    let mut shown: Vec<(u64, Vec<(String, bool)>)> = Vec::new();
    loop {
        let Some(c) = s.creds() else {
            version = None;
            std::thread::sleep(RETRY);
            continue;
        };
        let path = match version {
            Some(v) => format!("/v1/live/host?v={v}&wait={WAIT}"),
            None => format!("/v1/live/host?wait={WAIT}"),
        };
        let r = match call(&s.long, &c, "GET", &path, None) {
            Ok(r) if r.status == 200 => r,
            Ok(r) => {
                if r.status != 404 {
                    crate::log_line(&format!("live: host poll refused ({})", r.status));
                }
                std::thread::sleep(if r.status == 404 { NO_SERVER } else { RETRY });
                continue;
            }
            Err(e) => {
                crate::log_line(&format!("live: host poll failed: {e}"));
                std::thread::sleep(RETRY);
                continue;
            }
        };
        let v = r.json();
        version = v["v"].as_u64();
        let list = v["watched"].as_array().cloned().unwrap_or_default();
        {
            let mut watched = s.watched.lock().unwrap_or_else(|e| e.into_inner());
            watched.retain(|id, _| list.iter().any(|w| w["id"].as_str() == Some(id)));
            for w in &list {
                let Some(id) = w["id"].as_str() else { continue };
                let e = watched.entry(id.to_string()).or_insert(Watched { rows: 0, key: true });
                e.rows = w["rows"].as_u64().unwrap_or(0) as usize;
                e.key |= w["key"].as_bool().unwrap_or(false);
            }
        }
        let tab_of = |id: &str| s.hosts.lock().ok().and_then(|h| h.get(id).map(|h| h.tab));
        let mut now: Vec<(u64, Vec<(String, bool)>)> = list
            .iter()
            .filter_map(|w| {
                let tab = tab_of(w["id"].as_str()?)?;
                let viewers = w["viewers"]
                    .as_array()?
                    .iter()
                    .map(|x| (x["name"].as_str().unwrap_or("another PC").to_string(), x["control"].as_bool().unwrap_or(false)))
                    .collect();
                Some((tab, viewers))
            })
            .collect();
        now.sort_by_key(|w| w.0);
        if now != shown {
            shown = now.clone();
            s.emit(LiveEvent::Watchers(now));
        }
        let allow = s.allow.load(Ordering::Relaxed);
        for i in v["inputs"].as_array().into_iter().flatten() {
            let (Some(id), Some(from), Some(seq), Some(data)) = (i["id"].as_str(), i["from"].as_str(), i["seq"].as_u64(), i["data"].as_str()) else {
                continue;
            };
            if !allow {
                continue;
            }
            let (Some(tab), Some(uuid), Some(data)) = (tab_of(id), sc::uuid_bytes(id), sc::unhex(data)) else { continue };
            let key = (from.to_string(), id.to_string());
            let t = now_us();
            seen.retain(|(_, s)| t.abs_diff(*s) <= INPUT_SKEW_US);
            if seq < started
                || t.abs_diff(seq) > INPUT_SKEW_US
                || last_in.get(&key).is_some_and(|l| seq <= *l)
                || seen.contains(&(id.to_string(), seq))
            {
                crate::log_line("live: stale or replayed input dropped");
                continue;
            }
            match sc::open_input(&c.dk, &data, &c.user, &uuid, seq) {
                Ok(bytes) => {
                    last_in.insert(key, seq);
                    seen.insert((id.to_string(), seq));
                    let name = i["name"].as_str().unwrap_or("another PC").to_string();
                    s.emit(LiveEvent::Input { tab, bytes, from: name });
                }
                Err(e) => crate::log_line(&format!("live: input refused: {e}")),
            }
        }
    }
}

/// Sends the screens that viewers watch, at most every FRAME_TICK.
fn frame_loop(s: Arc<Shared>) {
    let mut encoders: HashMap<String, mirror::Encoder> = HashMap::new();
    loop {
        let jobs: Vec<(String, usize, bool)> = {
            let mut watched = s.watched.lock().unwrap_or_else(|e| e.into_inner());
            watched
                .iter_mut()
                .map(|(id, w)| (id.clone(), w.rows, std::mem::take(&mut w.key)))
                .collect()
        };
        encoders.retain(|id, _| jobs.iter().any(|j| &j.0 == id));
        let creds = s.creds();
        let (Some(c), false) = (creds, jobs.is_empty()) else {
            std::thread::sleep(IDLE_TICK);
            continue;
        };
        for (id, rows, key) in jobs {
            let Some(uuid) = sc::uuid_bytes(&id) else { continue };
            let (term, title) = {
                let hosts = s.hosts.lock().unwrap_or_else(|e| e.into_inner());
                let Some(h) = hosts.get(&id) else { continue };
                (h.term.clone(), h.title.clone())
            };
            let enc = encoders.entry(id.clone()).or_default();
            let frame = {
                let t = term.lock();
                enc.frame(&t, &title, rows, key)
            };
            let Some((plain, key)) = frame else { continue };
            let seq = next_seq();
            let body = sc::seal_frame(&c.dk, &plain, &c.user, &uuid, seq, key);
            let path = format!("/v1/live/{id}/frame?seq={seq}&key={}", u8::from(key));
            match call(&s.agent, &c, "POST", &path, Some((&body, BINARY))) {
                Ok(r) if r.status == 204 => {}
                // Nobody watches any more.
                Ok(r) if r.status == 410 => {
                    s.watched.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                }
                // The server lost the frames or a frame failed: start again from a key frame.
                Ok(_) | Err(_) => {
                    encoders.remove(&id);
                    if let Some(w) = s.watched.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&id) {
                        w.key = true;
                    }
                }
            }
        }
        std::thread::sleep(FRAME_TICK);
    }
}
