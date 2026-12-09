//! Live view of a running conversation. The PC that runs it pushes sealed screen frames, the other PCs
//! of the account pull them. A PC with a control grant sends sealed input to the host. Frames and input
//! stay in memory: the database only keeps the grants and the pending codes.
use crate::auth::Caller;
use crate::util::{base32_decode, base32_encode, hex_encode, normalize_uuid, now, random, sha256};
use crate::{ApiError, AppState, with_db};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::Notify;

/// Longer than WAIT_MAX: a viewer stays counted during its own long poll.
const WATCH_TTL: Duration = Duration::from_secs(45);
const WAIT_MAX: u64 = 25;
const FRAME_MAX: usize = 1 << 20;
/// Frames kept since the last key frame before the host is asked for a new one.
const KEY_AFTER: usize = 2 << 20;
const FRAMES_MAX: usize = 8 << 20;
const INPUT_MAX: usize = 64 << 10;
const INPUTS_MAX: usize = 256;
pub const GRANT_SECS: i64 = 24 * 3600;
const CODE_TTL: i64 = 15 * 60;
const CODE_TRIES: i64 = 5;
/// Shortest gap between two codes sent to one device.
const MAIL_GAP: i64 = 60;

#[derive(Clone)]
struct Frame {
    seq: u64,
    key: bool,
    data: Bytes,
}

struct Input {
    host: String,
    conv: String,
    from: String,
    seq: u64,
    data: Bytes,
}

/// Frames of one conversation. Invariant: the first frame is a key frame.
struct Stream {
    host: String,
    frames: VecDeque<Frame>,
    bytes: usize,
    watchers: HashMap<String, Instant>,
    /// Screen rows of the last viewer that watched: the host sends frames of that height. 0: its own.
    rows: u16,
    /// The host was asked for a key frame because the frames grew past KEY_AFTER.
    asked: bool,
}

impl Stream {
    fn new(host: String) -> Self {
        Self {
            host,
            frames: VecDeque::new(),
            bytes: 0,
            watchers: HashMap::new(),
            rows: 0,
            asked: false,
        }
    }

    fn wants_key(&self) -> bool {
        self.frames.is_empty() || self.asked
    }
}

#[derive(Default)]
struct UserLive {
    streams: HashMap<String, Stream>,
    inputs: VecDeque<Input>,
    /// Bumped when what the host must know changes: watchers, key frame requests.
    version: u64,
    notify: Arc<Notify>,
}

impl UserLive {
    fn expire(&mut self) {
        let t = Instant::now();
        let mut changed = false;
        self.streams.retain(|_, s| {
            let n = s.watchers.len();
            s.watchers.retain(|_, at| t.duration_since(*at) < WATCH_TTL);
            changed |= s.watchers.len() != n;
            !s.watchers.is_empty()
        });
        if changed {
            self.version += 1;
            let streams = &self.streams;
            self.inputs.retain(|i| streams.contains_key(&i.conv));
        }
    }

    fn wake(&mut self, bump: bool) {
        if bump {
            self.version += 1;
        }
        self.notify.notify_waiters();
    }
}

#[derive(Default)]
pub struct Hub {
    users: Mutex<HashMap<String, UserLive>>,
}

impl Hub {
    // Entries are never removed: a waiter keeps the Notify of its user.
    fn with<T>(&self, user: &str, f: impl FnOnce(&mut UserLive) -> T) -> T {
        let mut map = self.users.lock().unwrap_or_else(|e| e.into_inner());
        let u = map.entry(user.to_string()).or_default();
        u.expire();
        f(u)
    }
}

/// Runs `f` now, then at each change of the user's live state, until it returns Some or `wait` runs out.
async fn poll<T>(hub: &Hub, user: &str, wait: u64, mut f: impl FnMut(&mut UserLive) -> Option<T>) -> Option<T> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait.min(WAIT_MAX));
    let notify = hub.with(user, |u| u.notify.clone());
    loop {
        let n = notify.notified();
        tokio::pin!(n);
        n.as_mut().enable();
        if let Some(x) = hub.with(user, &mut f) {
            return Some(x);
        }
        if tokio::time::timeout_at(deadline, n).await.is_err() {
            return None;
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/live/host", get(host))
        .route("/v1/live/{id}/watch", post(watch))
        .route("/v1/live/{id}/frames", get(frames))
        .route("/v1/live/{id}/frame", post(push_frame))
        .route("/v1/live/{id}/input", post(input))
        .route("/v1/control", get(control))
        .route("/v1/control/request", post(control_request))
        .route("/v1/control/confirm", post(control_confirm))
        .route("/v1/control/release", post(control_release))
}

fn conv_id(s: &str) -> Result<String, ApiError> {
    normalize_uuid(s).ok_or(ApiError::Status(StatusCode::BAD_REQUEST))
}

/// End of the control grant of a device, if it runs now.
pub fn control_until(c: &Connection, device: &str) -> rusqlite::Result<Option<i64>> {
    c.query_row(
        "SELECT until FROM grants WHERE device = ?1 AND until > ?2",
        params![device, now()],
        |r| r.get(0),
    )
    .optional()
}

// ---------- viewer ----------

#[derive(Deserialize, Default)]
struct WatchReq {
    #[serde(default)]
    rows: u16,
}

async fn watch(State(st): State<AppState>, caller: Caller, Path(id): Path<String>, Json(req): Json<WatchReq>) -> Result<Json<Value>, ApiError> {
    let id = conv_id(&id)?;
    let (user, device, conv) = (caller.user.clone(), caller.device.clone(), id.clone());
    let (row, until) = with_db(&st, move |c| {
        let row: Option<(String, i64, Option<String>)> = c
            .query_row(
                "SELECT c.owner, c.live_until, d.name FROM convs c LEFT JOIN devices d ON d.id = c.owner
                 WHERE c.user = ?1 AND c.id = ?2",
                params![user, conv],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok((row, control_until(c, &device)?))
    })
    .await?;
    // Nobody runs it: there is nothing to watch.
    let Some((host, _, Some(holder))) = row.filter(|r| r.1 > now()) else {
        return Err(ApiError::Status(StatusCode::NOT_FOUND));
    };
    if host == caller.device {
        return Err(ApiError::Status(StatusCode::CONFLICT));
    }
    st.live.with(&caller.user, |u| {
        let s = u.streams.entry(id).or_insert_with(|| Stream::new(host.clone()));
        if s.host != host {
            *s = Stream::new(host.clone());
        }
        let added = s.watchers.insert(caller.device.clone(), Instant::now()).is_none();
        // Another height: the frames held no longer fit, the host sends a key frame.
        let resized = req.rows != s.rows;
        if resized {
            s.rows = req.rows;
            s.frames.clear();
            s.bytes = 0;
        }
        u.wake(added || resized);
    });
    Ok(Json(json!({"host": host, "holder": holder, "control_until": until})))
}

#[derive(Deserialize)]
struct FramesQuery {
    after: Option<u64>,
    wait: Option<u64>,
}

/// Body: frames, each `seq u64 LE | key u8 | len u32 LE | sealed bytes`. The frames follow `after`
/// when the server still holds it, else they start at the last key frame.
async fn frames(State(st): State<AppState>, caller: Caller, Path(id): Path<String>, Query(q): Query<FramesQuery>) -> Result<Response, ApiError> {
    let id = conv_id(&id)?;
    let after = q.after.unwrap_or(0);
    let viewer = caller.device.clone();
    let got = poll(&st.live, &caller.user, q.wait.unwrap_or(0), |u| {
        let Some(s) = u.streams.get_mut(&id) else {
            return Some(None);
        };
        let Some(at) = s.watchers.get_mut(&viewer) else {
            return Some(None);
        };
        *at = Instant::now();
        let start = s.frames.iter().position(|f| f.seq == after).map_or(0, |i| i + 1);
        (start < s.frames.len()).then(|| Some(s.frames.range(start..).cloned().collect::<Vec<_>>()))
    })
    .await;
    // The watch expired or the host changed: the viewer watches again.
    let list = match got {
        Some(None) => return Err(ApiError::Status(StatusCode::GONE)),
        Some(Some(list)) => list,
        None => Vec::new(),
    };
    let device = caller.device.clone();
    let until = with_db(&st, move |c| Ok(control_until(c, &device)?)).await?;
    let mut body = Vec::with_capacity(list.iter().map(|f| f.data.len() + 13).sum());
    for f in &list {
        body.extend_from_slice(&f.seq.to_le_bytes());
        body.push(u8::from(f.key));
        body.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
        body.extend_from_slice(&f.data);
    }
    let mut r = body.into_response();
    r.headers_mut().insert("content-type", HeaderValue::from_static("application/octet-stream"));
    r.headers_mut().insert("x-control-until", HeaderValue::from(until.unwrap_or(0)));
    Ok(r)
}

#[derive(Deserialize)]
struct InputQuery {
    seq: u64,
}

async fn input(State(st): State<AppState>, caller: Caller, Path(id): Path<String>, Query(q): Query<InputQuery>, body: Bytes) -> Result<StatusCode, ApiError> {
    let id = conv_id(&id)?;
    if body.is_empty() || body.len() > INPUT_MAX {
        return Err(ApiError::Status(StatusCode::BAD_REQUEST));
    }
    let device = caller.device.clone();
    if with_db(&st, move |c| Ok(control_until(c, &device)?)).await?.is_none() {
        return Err(ApiError::Json(StatusCode::FORBIDDEN, json!({"control": false})));
    }
    Ok(st.live.with(&caller.user, |u| {
        let Some(s) = u.streams.get(&id).filter(|s| s.watchers.contains_key(&caller.device)) else {
            return StatusCode::GONE;
        };
        if u.inputs.len() >= INPUTS_MAX {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
        let host = s.host.clone();
        u.inputs.push_back(Input {
            host,
            conv: id,
            from: caller.device.clone(),
            seq: q.seq,
            data: body,
        });
        u.wake(false);
        StatusCode::NO_CONTENT
    }))
}

// ---------- host ----------

#[derive(Deserialize)]
struct FrameQuery {
    seq: u64,
    key: u8,
}

/// 410: nobody watches, stop sending. 409: a key frame is needed, or `seq` did not grow.
async fn push_frame(State(st): State<AppState>, caller: Caller, Path(id): Path<String>, Query(q): Query<FrameQuery>, body: Bytes) -> Result<StatusCode, ApiError> {
    let id = conv_id(&id)?;
    if body.is_empty() || body.len() > FRAME_MAX {
        return Err(ApiError::Status(StatusCode::BAD_REQUEST));
    }
    Ok(st.live.with(&caller.user, |u| {
        let Some(s) = u.streams.get_mut(&id) else {
            return StatusCode::GONE;
        };
        if s.host != caller.device {
            return StatusCode::FORBIDDEN;
        }
        let key = q.key != 0;
        if s.frames.back().is_some_and(|f| f.seq >= q.seq) || (!key && s.frames.is_empty()) {
            return StatusCode::CONFLICT;
        }
        if key {
            s.frames.clear();
            s.bytes = 0;
            s.asked = false;
        }
        s.bytes += body.len();
        s.frames.push_back(Frame { seq: q.seq, key, data: body });
        let mut bump = false;
        if s.bytes > FRAMES_MAX {
            s.frames.clear();
            s.bytes = 0;
            bump = true;
        } else if s.bytes > KEY_AFTER && !s.asked {
            s.asked = true;
            bump = true;
        }
        u.wake(bump);
        StatusCode::NO_CONTENT
    }))
}

#[derive(Deserialize)]
struct HostQuery {
    v: Option<u64>,
    wait: Option<u64>,
}

struct HostView {
    version: u64,
    watched: Vec<(String, bool, u16, Vec<String>)>,
    inputs: Vec<Input>,
}

fn host_view(u: &mut UserLive, me: &str) -> HostView {
    let watched = u
        .streams
        .iter()
        .filter(|(_, s)| s.host == me)
        .map(|(id, s)| (id.clone(), s.wants_key(), s.rows, s.watchers.keys().cloned().collect()))
        .collect();
    let (mine, rest): (VecDeque<Input>, VecDeque<Input>) = std::mem::take(&mut u.inputs).into_iter().partition(|i| i.host == me);
    u.inputs = rest;
    HostView {
        version: u.version,
        watched,
        inputs: mine.into(),
    }
}

/// Long poll of the host: the conversations watched on this device, and the input sent to them. Input is
/// handed out once.
async fn host(State(st): State<AppState>, caller: Caller, Query(q): Query<HostQuery>) -> Result<Json<Value>, ApiError> {
    let me = caller.device.clone();
    let got = poll(&st.live, &caller.user, q.wait.unwrap_or(0), |u| {
        let ready = Some(u.version) != q.v || u.inputs.iter().any(|i| i.host == me);
        ready.then(|| host_view(u, &me))
    })
    .await;
    let view = match got {
        Some(v) => v,
        None => st.live.with(&caller.user, |u| host_view(u, &me)),
    };
    let user = caller.user.clone();
    let devices: HashMap<String, (String, bool)> = with_db(&st, move |c| {
        let mut q = c.prepare("SELECT d.id, d.name, g.until FROM devices d LEFT JOIN grants g ON g.device = d.id WHERE d.user = ?1")?;
        let t = now();
        let rows = q.query_map([&user], |r| {
            let until: Option<i64> = r.get(2)?;
            Ok((r.get::<_, String>(0)?, (r.get::<_, String>(1)?, until.is_some_and(|u| u > t))))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
    })
    .await?;
    let name = |d: &str| devices.get(d).map_or("another PC", |x| x.0.as_str()).to_string();
    let watched: Vec<Value> = view
        .watched
        .iter()
        .map(|(id, key, rows, viewers)| {
            let viewers: Vec<Value> = viewers
                .iter()
                .map(|d| json!({"device": d, "name": name(d), "control": devices.get(d).is_some_and(|x| x.1)}))
                .collect();
            json!({"id": id, "key": key, "rows": rows, "viewers": viewers})
        })
        .collect();
    let inputs: Vec<Value> = view
        .inputs
        .iter()
        // A grant that ended after the input was queued still blocks it.
        .filter(|i| devices.get(&i.from).is_some_and(|x| x.1))
        .map(|i| json!({"id": i.conv, "from": i.from, "name": name(&i.from), "seq": i.seq, "data": hex_encode(&i.data)}))
        .collect();
    Ok(Json(json!({"v": view.version, "watched": watched, "inputs": inputs})))
}

// ---------- control grant ----------

async fn control(State(st): State<AppState>, caller: Caller) -> Result<Json<Value>, ApiError> {
    let mail = st.mailer.is_some();
    let until = with_db(&st, move |c| Ok(control_until(c, &caller.device)?)).await?;
    Ok(Json(json!({"until": until, "mail": mail})))
}

/// "alice@example.com" as "a…@example.com".
fn mask(email: &str) -> String {
    match email.split_once('@') {
        Some((local, domain)) => format!("{}…@{domain}", local.chars().next().unwrap_or('?')),
        None => "…".into(),
    }
}

/// Mails a single-use code to the account's address. The device that types it gets the grant.
async fn control_request(State(st): State<AppState>, caller: Caller) -> Result<Json<Value>, ApiError> {
    let Some(mailer) = st.mailer.clone() else {
        return Err(ApiError::Json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "no_mail"})));
    };
    let code: [u8; 5] = random();
    let hash = sha256(&code).to_vec();
    let device = caller.device.clone();
    let user = caller.user.clone();
    let found = with_db(&st, move |c| {
        let email: Option<String> = c.query_row("SELECT email FROM users WHERE name = ?1", [&user], |r| r.get(0))?;
        let Some(email) = email.filter(|e| !e.is_empty()) else {
            return Err(ApiError::Json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "no_email"})));
        };
        let t = now();
        let sent: Option<i64> = c
            .query_row("SELECT sent FROM approvals WHERE device = ?1", [&device], |r| r.get(0))
            .optional()?;
        if let Some(s) = sent.filter(|s| t - s < MAIL_GAP) {
            return Err(ApiError::TooMany((MAIL_GAP - (t - s)) as u64));
        }
        c.execute(
            "INSERT OR REPLACE INTO approvals(device, user, code_hash, expires, tries, sent) VALUES(?1, ?2, ?3, ?4, 0, ?5)",
            params![device, user, hash, t + CODE_TTL, t],
        )?;
        let name: String = c.query_row("SELECT name FROM devices WHERE id = ?1", [&device], |r| r.get(0))?;
        Ok((email, name))
    })
    .await?;
    let (email, name) = found;
    let text = base32_encode(&code);
    let shown = format!("{}-{}", &text[..4], &text[4..]);
    let subject = format!("DW Terminal: control code for {name}");
    let body = format!(
        "The PC \"{name}\" asks to control your DW Terminal sessions that run on your other PCs, for 24 hours.\n\n\
         Code: {shown}\n\n\
         Type this code in DW Terminal on \"{name}\". It is valid 15 minutes and works once.\n\n\
         If you did not ask for it, do not give this code to anybody, and change your sync password:\n\
         somebody else knows it.\n"
    );
    let to = email.clone();
    let sent = tokio::task::spawn_blocking(move || mailer.send(&to, &subject, &body)).await;
    match sent {
        Ok(Ok(())) => Ok(Json(json!({"to": mask(&email), "expires": now() + CODE_TTL}))),
        other => {
            if let Ok(Err(e)) = other {
                eprintln!("mail: {e}");
            }
            let device = caller.device.clone();
            with_db(&st, move |c| Ok(c.execute("DELETE FROM approvals WHERE device = ?1", [&device])?)).await?;
            Err(ApiError::Json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "mail_failed"})))
        }
    }
}

#[derive(Deserialize)]
struct ConfirmReq {
    code: String,
}

async fn control_confirm(State(st): State<AppState>, caller: Caller, Json(req): Json<ConfirmReq>) -> Result<Json<Value>, ApiError> {
    let keys = vec![format!("control:{}", caller.device)];
    st.limiter.check(&keys).map_err(ApiError::TooMany)?;
    let code = base32_decode(&req.code).filter(|c| c.len() == 5);
    let device = caller.device.clone();
    let user = caller.user.clone();
    let until = with_db(&st, move |c| {
        let tx = c.transaction()?;
        let row: Option<(Vec<u8>, i64, i64)> = tx
            .query_row(
                "SELECT code_hash, expires, tries FROM approvals WHERE device = ?1",
                [&device],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((hash, expires, tries)) = row else {
            return Ok(None);
        };
        let t = now();
        if expires <= t || tries >= CODE_TRIES {
            tx.execute("DELETE FROM approvals WHERE device = ?1", [&device])?;
            tx.commit()?;
            return Ok(None);
        }
        let ok = code.is_some_and(|c| bool::from(sha256(&c).as_slice().ct_eq(&hash)));
        if !ok {
            tx.execute("UPDATE approvals SET tries = tries + 1 WHERE device = ?1", [&device])?;
            tx.commit()?;
            return Ok(None);
        }
        tx.execute("DELETE FROM approvals WHERE device = ?1", [&device])?;
        let until = t + GRANT_SECS;
        tx.execute(
            "INSERT OR REPLACE INTO grants(device, user, until) VALUES(?1, ?2, ?3)",
            params![device, user, until],
        )?;
        tx.commit()?;
        Ok(Some(until))
    })
    .await?;
    match until {
        Some(until) => {
            st.limiter.clear(&keys[0]);
            Ok(Json(json!({"until": until})))
        }
        None => {
            st.limiter.fail(&keys);
            Err(ApiError::Status(StatusCode::FORBIDDEN))
        }
    }
}

async fn control_release(State(st): State<AppState>, caller: Caller) -> Result<StatusCode, ApiError> {
    with_db(&st, move |c| {
        c.execute("DELETE FROM grants WHERE device = ?1", [&caller.device])?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
