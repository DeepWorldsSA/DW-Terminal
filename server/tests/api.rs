use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use ureq::Agent;
use ureq::http::Request;

const CONV: &str = "123e4567-e89b-12d3-a456-426614174000";
const KEY_A: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const KEY_B: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const WDK: &str = "abcdef0123456789";

struct Srv {
    base: String,
    db: PathBuf,
    agent: Agent,
    state: dw_sync::AppState,
}

struct Resp {
    status: u16,
    body: Vec<u8>,
    headers: ureq::http::HeaderMap,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

impl Drop for Srv {
    fn drop(&mut self) {
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", self.db.display()));
        }
    }
}

fn start(quota_bytes: i64) -> Srv {
    start_with(quota_bytes, None)
}

fn start_with(quota_bytes: i64, mailer: Option<std::sync::Arc<dyn dw_sync::mail::Mailer>>) -> Srv {
    static N: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db = std::env::temp_dir().join(format!(
        "dw-sync-test-{}-{}-{nanos}.db",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let state = dw_sync::new_state_with_mailer(dw_sync::db::open(&db).unwrap(), quota_bytes, false, mailer);
    let shared = state.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap()).unwrap();
            dw_sync::serve(l, state, std::future::pending()).await.unwrap();
        });
    });
    let addr = rx.recv().unwrap();
    let agent: Agent = Agent::config_builder().http_status_as_error(false).build().into();
    Srv {
        base: format!("http://{addr}"),
        db,
        agent,
        state: shared,
    }
}

impl Srv {
    fn finish(&self, resp: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Resp {
        let mut resp = resp.unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let body = resp.body_mut().with_config().limit(64 << 20).read_to_vec().unwrap();
        Resp { status, body, headers }
    }

    fn call(&self, method: &str, path: &str, token: Option<&str>) -> Resp {
        let mut b = Request::builder().method(method).uri(format!("{}{path}", self.base));
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        self.finish(self.agent.run(b.body(()).unwrap()))
    }

    fn send(&self, method: &str, path: &str, token: Option<&str>, body: Vec<u8>, ctype: &str) -> Resp {
        let mut b = Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("content-type", ctype);
        if let Some(t) = token {
            b = b.header("authorization", format!("Bearer {t}"));
        }
        self.finish(self.agent.run(b.body(body).unwrap()))
    }

    fn post(&self, path: &str, token: Option<&str>, v: Value) -> Resp {
        self.send("POST", path, token, serde_json::to_vec(&v).unwrap(), "application/json")
    }

    fn invite(&self, user: &str) -> String {
        dw_sync::db::create_invite(&dw_sync::db::open(&self.db).unwrap(), user).unwrap()
    }

    /// Registers `user` and returns the first device token.
    fn register(&self, user: &str, device: &str) -> String {
        let code = self.invite(user);
        let r = self.post(
            "/v1/register",
            None,
            json!({"username": user, "invite": code, "auth_key": KEY_A, "wrapped_dk": WDK, "device_name": device}),
        );
        assert_eq!(r.status, 201);
        r.json()["token"].as_str().unwrap().to_owned()
    }

    fn login(&self, user: &str, device: &str) -> String {
        let r = self.post(
            "/v1/login",
            None,
            json!({"username": user, "auth_key": KEY_A, "device_name": device}),
        );
        assert_eq!(r.status, 200);
        assert_eq!(r.json()["wrapped_dk"], WDK);
        r.json()["token"].as_str().unwrap().to_owned()
    }

    fn open(&self, token: &str, live: bool, takeover: bool) -> Resp {
        self.post(
            &format!("/v1/conv/{CONV}/open"),
            Some(token),
            json!({"live": live, "takeover": takeover}),
        )
    }

    fn chunk(&self, token: &str, generation: i64, off: i64, len: i64, epoch: i64, body: &[u8]) -> Resp {
        let path = format!("/v1/conv/{CONV}/chunk?gen={generation}&off={off}&len={len}&epoch={epoch}");
        self.send("PUT", &path, Some(token), body.to_vec(), "application/octet-stream")
    }

    fn chunks(&self, token: &str, generation: i64, from: i64) -> Resp {
        self.call("GET", &format!("/v1/conv/{CONV}/chunks?gen={generation}&from={from}"), Some(token))
    }
}

fn frames(mut b: &[u8]) -> Vec<(u64, u32, Vec<u8>)> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let off = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let plain = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let ct = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
        out.push((off, plain, b[16..16 + ct].to_vec()));
        b = &b[16 + ct..];
    }
    out
}

const QUOTA: i64 = 1 << 30;

#[test]
fn invite_is_single_use_and_expires() {
    let s = start(QUOTA);
    let code = s.invite("Alice");
    let req = json!({"username": "alice", "invite": code.to_lowercase(), "auth_key": KEY_A, "wrapped_dk": WDK, "device_name": "pc1"});
    assert_eq!(s.post("/v1/register", None, req.clone()).status, 201);
    assert_eq!(s.post("/v1/register", None, req).status, 403);
    // A registered user cannot get a new invite.
    assert!(dw_sync::db::create_invite(&dw_sync::db::open(&s.db).unwrap(), "alice").is_err());

    let code = s.invite("bob");
    dw_sync::db::open(&s.db)
        .unwrap()
        .execute("UPDATE users SET invite_exp = 0 WHERE name = 'bob'", [])
        .unwrap();
    let r = s.post(
        "/v1/register",
        None,
        json!({"username": "bob", "invite": code, "auth_key": KEY_A, "wrapped_dk": WDK, "device_name": "pc1"}),
    );
    assert_eq!(r.status, 403);

    // Unknown user: same generic 403.
    let r = s.post(
        "/v1/register",
        None,
        json!({"username": "carol", "invite": code, "auth_key": KEY_A, "wrapped_dk": WDK, "device_name": "pc1"}),
    );
    assert_eq!(r.status, 403);
}

#[test]
fn bad_login_is_rate_limited() {
    let s = start(QUOTA);
    s.register("alice", "pc1");
    for _ in 0..5 {
        let r = s.post(
            "/v1/login",
            None,
            json!({"username": "alice", "auth_key": KEY_B, "device_name": "pc2"}),
        );
        assert_eq!(r.status, 401);
    }
    let r = s.post(
        "/v1/login",
        None,
        json!({"username": "alice", "auth_key": KEY_A, "device_name": "pc2"}),
    );
    assert_eq!(r.status, 429);
    let retry: u64 = r.headers.get("retry-after").unwrap().to_str().unwrap().parse().unwrap();
    assert!((1..=900).contains(&retry));
}

#[test]
fn revoked_token_gets_401() {
    let s = start(QUOTA);
    let t1 = s.register("alice", "pc1");
    let t2 = s.login("alice", "pc2");
    let t3 = s.login("alice", "pc3");
    assert_eq!(s.call("GET", "/v1/state", Some(&t1)).status, 200);

    let conn = dw_sync::db::open(&s.db).unwrap();
    let devs = dw_sync::db::list_devices(&conn, "alice").unwrap();
    let pc1 = devs.iter().find(|d| d.name == "pc1").unwrap();
    assert!(dw_sync::db::revoke_device(&conn, &pc1.id).unwrap());
    assert_eq!(s.call("GET", "/v1/state", Some(&t1)).status, 401);
    assert_eq!(s.call("GET", "/v1/state", None).status, 401);
    assert_eq!(s.call("GET", "/v1/state", Some("zz")).status, 401);

    assert_eq!(s.call("POST", "/v1/logout", Some(&t2)).status, 204);
    assert_eq!(s.call("GET", "/v1/state", Some(&t2)).status, 401);

    // Password change revokes the other devices and keeps the caller.
    let t4 = s.login("alice", "pc4");
    let r = s.post(
        "/v1/password",
        Some(&t3),
        json!({"auth_key_old": KEY_B, "auth_key_new": KEY_B, "wrapped_dk_new": "00"}),
    );
    assert_eq!(r.status, 401);
    let r = s.post(
        "/v1/password",
        Some(&t3),
        json!({"auth_key_old": KEY_A, "auth_key_new": KEY_B, "wrapped_dk_new": "00"}),
    );
    assert_eq!(r.status, 204);
    assert_eq!(s.call("GET", "/v1/state", Some(&t4)).status, 401);
    assert_eq!(s.call("GET", "/v1/state", Some(&t3)).status, 200);
    let r = s.post(
        "/v1/login",
        None,
        json!({"username": "alice", "auth_key": KEY_B, "device_name": "pc5"}),
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["wrapped_dk"], "00");
}

#[test]
fn upload_download_and_offsets() {
    let s = start(QUOTA);
    let t = s.register("alice", "pc1");
    let r = s.open(&t, true, false);
    assert_eq!(r.status, 200);
    assert_eq!(r.json(), json!({"epoch": 1, "gen": 0, "len": 0}));

    assert_eq!(s.chunk(&t, 0, 0, 10, 1, b"AAAA").status, 204);
    // Wrong offset.
    let r = s.chunk(&t, 0, 5, 10, 1, b"BBBB");
    assert_eq!(r.status, 409);
    assert_eq!(r.json()["reason"], "offset");
    assert_eq!(r.json()["len"], 10);
    assert_eq!(r.json()["holder"], "pc1");
    // Wrong gen.
    assert_eq!(s.chunk(&t, 1, 10, 10, 1, b"BBBB").json()["reason"], "gen");
    assert_eq!(s.chunk(&t, 0, 10, 5, 1, b"BBBBBB").status, 204);

    let all = frames(&s.chunks(&t, 0, 0).body);
    assert_eq!(all, vec![(0, 10, b"AAAA".to_vec()), (10, 5, b"BBBBBB".to_vec())]);
    let tail = s.chunks(&t, 0, 10);
    assert_eq!(tail.status, 200);
    assert_eq!(frames(&tail.body), vec![(10, 5, b"BBBBBB".to_vec())]);
    let end = s.chunks(&t, 0, 15);
    assert_eq!((end.status, end.body.len()), (200, 0));
    // Not a chunk boundary, wrong gen.
    assert_eq!(s.chunks(&t, 0, 3).status, 409);
    assert_eq!(s.chunks(&t, 1, 0).status, 409);

    let st = s.call("GET", "/v1/state", Some(&t)).json();
    assert_eq!(
        st["convs"][0],
        json!({"id": CONV, "gen": 0, "len": 15, "epoch": 1, "mine": true, "live": true, "holder": "pc1"})
    );

    // Reset to gen + 1 only.
    assert_eq!(
        s.post(&format!("/v1/conv/{CONV}/reset"), Some(&t), json!({"epoch": 1, "gen": 2}))
            .status,
        409
    );
    assert_eq!(
        s.post(&format!("/v1/conv/{CONV}/reset"), Some(&t), json!({"epoch": 1, "gen": 1}))
            .status,
        204
    );
    assert_eq!(s.chunks(&t, 1, 0).body.len(), 0);
    assert_eq!(s.chunk(&t, 1, 0, 3, 1, b"CC").status, 204);

    // Delete needs the current epoch.
    assert_eq!(s.call("DELETE", &format!("/v1/conv/{CONV}?epoch=2"), Some(&t)).status, 409);
    assert_eq!(s.call("DELETE", &format!("/v1/conv/{CONV}?epoch=1"), Some(&t)).status, 204);
    assert_eq!(s.call("GET", "/v1/state", Some(&t)).json()["convs"], json!([]));
}

#[test]
fn lease_and_takeover() {
    let s = start(QUOTA);
    let a = s.register("alice", "pc-a");
    let b = s.login("alice", "pc-b");
    assert_eq!(s.open(&a, true, false).json()["epoch"], 1);
    assert_eq!(s.chunk(&a, 0, 0, 4, 1, b"xx").status, 204);

    // Live owner, no takeover: 423.
    let r = s.open(&b, true, false);
    assert_eq!(r.status, 423);
    assert_eq!(r.json(), json!({"holder": "pc-a", "gen": 0, "len": 4}));

    // Explicit takeover: epoch + 1, the old owner is fenced.
    let r = s.open(&b, true, true);
    assert_eq!(r.json(), json!({"epoch": 2, "gen": 0, "len": 4}));
    let r = s.chunk(&a, 0, 4, 4, 1, b"yy");
    assert_eq!(r.status, 409);
    assert_eq!(r.json()["reason"], "lease");
    assert_eq!(r.json()["holder"], "pc-b");
    let r = s.post("/v1/renew", Some(&a), json!({"convs": [{"id": CONV, "epoch": 1}]}));
    assert_eq!(r.json(), json!({"lost": [{"id": CONV, "holder": "pc-b"}]}));
    let r = s.post("/v1/renew", Some(&b), json!({"convs": [{"id": CONV, "epoch": 2}]}));
    assert_eq!(r.json(), json!({"lost": []}));

    // Release makes the owner non-live: silent take-over.
    assert_eq!(
        s.post("/v1/release", Some(&b), json!({"convs": [{"id": CONV, "epoch": 2}]})).status,
        204
    );
    let st = s.call("GET", "/v1/state", Some(&a)).json();
    assert_eq!(
        (st["convs"][0]["live"].clone(), st["convs"][0]["mine"].clone()),
        (json!(false), json!(false))
    );
    let r = s.open(&a, true, false);
    assert_eq!(r.json(), json!({"epoch": 3, "gen": 0, "len": 4}));
    assert_eq!(s.chunk(&a, 0, 4, 4, 3, b"yy").status, 204);

    // Re-open by the owner keeps the epoch.
    assert_eq!(s.open(&a, true, false).json()["epoch"], 3);
}

#[test]
fn non_live_open_allows_silent_takeover() {
    let s = start(QUOTA);
    let a = s.register("alice", "pc-a");
    let b = s.login("alice", "pc-b");
    assert_eq!(s.open(&a, false, false).json()["epoch"], 1);
    let r = s.open(&b, false, false);
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["epoch"], 2);
}

#[test]
fn tabs_cas() {
    let s = start(QUOTA);
    let t = s.register("alice", "pc1");
    assert_eq!(s.call("GET", "/v1/tabs", Some(&t)).status, 204);
    let r = s.send("PUT", "/v1/tabs?base=0", Some(&t), b"blob1".to_vec(), "application/octet-stream");
    assert_eq!((r.status, r.json()), (200, json!({"version": 1})));
    let r = s.send("PUT", "/v1/tabs?base=0", Some(&t), b"blob2".to_vec(), "application/octet-stream");
    assert_eq!((r.status, r.json()), (409, json!({"version": 1})));
    let r = s.call("GET", "/v1/tabs", Some(&t));
    assert_eq!((r.status, r.body.as_slice()), (200, &b"blob1"[..]));
    assert_eq!(r.headers.get("x-version").unwrap(), "1");
    assert_eq!(s.call("GET", "/v1/state", Some(&t)).json()["tabs_version"], 1);
}

#[test]
fn settings_cas() {
    let s = start(QUOTA);
    let t = s.register("alice", "pc1");
    assert_eq!(s.call("GET", "/v1/settings", Some(&t)).status, 204);
    assert_eq!(s.call("GET", "/v1/state", Some(&t)).json()["settings_version"], 0);
    let r = s.send("PUT", "/v1/settings?base=0", Some(&t), b"set1".to_vec(), "application/octet-stream");
    assert_eq!((r.status, r.json()), (200, json!({"version": 1})));
    let r = s.send("PUT", "/v1/settings?base=0", Some(&t), b"set2".to_vec(), "application/octet-stream");
    assert_eq!((r.status, r.json()), (409, json!({"version": 1})));
    let r = s.call("GET", "/v1/settings", Some(&t));
    assert_eq!((r.status, r.body.as_slice()), (200, &b"set1"[..]));
    assert_eq!(r.headers.get("x-version").unwrap(), "1");
    assert_eq!(s.call("GET", "/v1/state", Some(&t)).json()["settings_version"], 1);
    // The tabs keep their own version.
    assert_eq!(s.call("GET", "/v1/state", Some(&t)).json()["tabs_version"], 0);
    let r = s.send("PUT", "/v1/settings?base=1", Some(&t), vec![0u8; 16 * 1024 + 1], "application/octet-stream");
    assert_eq!(r.status, 413);
}

#[test]
fn old_database_gets_the_settings_columns() {
    let db = std::env::temp_dir().join(format!("dw-sync-old-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&db);
    {
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch(
            "CREATE TABLE users(name TEXT PRIMARY KEY, auth_hash BLOB, wrapped_dk BLOB, invite_hash BLOB, invite_exp INT,
                 tabs_version INT NOT NULL DEFAULT 0, tabs_blob BLOB, created INT NOT NULL);
             INSERT INTO users(name, tabs_version, tabs_blob, created) VALUES('alice', 3, x'01', 0);",
        )
        .unwrap();
    }
    let c = dw_sync::db::open(&db).unwrap();
    let row: (i64, i64, Option<Vec<u8>>) = c
        .query_row("SELECT tabs_version, settings_version, settings_blob FROM users WHERE name = 'alice'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(row, (3, 0, None));
    drop(c);
    // A second open finds the columns and changes nothing.
    drop(dw_sync::db::open(&db).unwrap());
    let _ = std::fs::remove_file(&db);
}

#[test]
fn quota_and_body_limit() {
    let s = start(1000);
    let t = s.register("alice", "pc1");
    s.open(&t, true, false);
    assert_eq!(s.chunk(&t, 0, 0, 10, 1, &[7u8; 600]).status, 204);
    assert_eq!(s.chunk(&t, 0, 10, 10, 1, &[7u8; 600]).status, 507);
    let r = s.send("PUT", "/v1/tabs?base=0", Some(&t), vec![1u8; 500], "application/octet-stream");
    assert_eq!(r.status, 507);
    assert_eq!(s.chunk(&t, 0, 10, 4 * 1024 * 1024 + 1, 1, b"x").status, 413);

    // Over TCP the server may reset the socket before the client reads the 413, so call the router in-process.
    use tower::ServiceExt;
    let req = axum::http::Request::builder()
        .method("PUT")
        .uri(format!("/v1/conv/{CONV}/chunk?gen=0&off=0&len=10&epoch=1"))
        .header("authorization", format!("Bearer {t}"))
        .body(axum::body::Body::from(vec![0u8; 9 * 1024 * 1024]))
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let resp = rt.block_on(dw_sync::router(s.state.clone()).oneshot(req)).unwrap();
    assert_eq!(resp.status().as_u16(), 413);
}

#[test]
fn users_are_isolated() {
    let s = start(QUOTA);
    let a = s.register("alice", "pc1");
    let b = s.register("bob", "pc1");
    assert_eq!(s.open(&a, true, false).json()["epoch"], 1);
    assert_eq!(s.open(&b, true, false).json()["epoch"], 1);
    assert_eq!(s.chunk(&a, 0, 0, 10, 1, b"alice").status, 204);
    assert_eq!(s.chunk(&b, 0, 0, 3, 1, b"bob").status, 204);
    assert_eq!(frames(&s.chunks(&a, 0, 0).body), vec![(0, 10, b"alice".to_vec())]);
    assert_eq!(frames(&s.chunks(&b, 0, 0).body), vec![(0, 3, b"bob".to_vec())]);
    let r = s.send("PUT", "/v1/tabs?base=0", Some(&a), b"tabs-a".to_vec(), "application/octet-stream");
    assert_eq!(r.status, 200);
    assert_eq!(s.call("GET", "/v1/tabs", Some(&b)).status, 204);
    assert_eq!(s.call("GET", "/v1/state", Some(&b)).json()["convs"][0]["len"], 3);
}

#[test]
fn bad_input() {
    let s = start(QUOTA);
    let t = s.register("alice", "pc1");
    assert_eq!(s.post("/v1/conv/not-a-uuid/open", Some(&t), json!({"live": true})).status, 400);
    // Writes on an unknown conversation: lease conflict, the client must open first.
    let r = s.chunk(&t, 0, 0, 1, 1, b"x");
    assert_eq!((r.status, r.json()["reason"].clone()), (409, json!("lease")));
    assert_eq!(s.chunks(&t, 0, 0).status, 404);
}

#[test]
fn server_id_is_stable_per_db() {
    let s1 = start(QUOTA);
    let r = s1.call("GET", "/v1/info", None);
    assert_eq!(r.status, 200);
    let id1 = r.json()["server_id"].as_str().unwrap().to_owned();
    assert_eq!(r.json()["version"], 1);
    assert!(id1.len() == 32 && id1.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)));

    // A second open of the same file keeps the id.
    let conn = dw_sync::db::open(&s1.db).unwrap();
    let state = dw_sync::new_state(conn, QUOTA, false);
    use tower::ServiceExt;
    let req = axum::http::Request::builder()
        .uri("/v1/info")
        .body(axum::body::Body::empty())
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let body = rt.block_on(async {
        let resp = dw_sync::router(state).oneshot(req).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        axum::body::to_bytes(resp.into_body(), 1 << 16).await.unwrap()
    });
    let again: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(again["server_id"], id1);
    assert_eq!(s1.call("GET", "/v1/info", None).json()["server_id"], id1);

    let s2 = start(QUOTA);
    assert_ne!(s2.call("GET", "/v1/info", None).json()["server_id"], id1);
}

// ---------- live view and control ----------

#[derive(Default)]
struct Outbox(std::sync::Mutex<Vec<(String, String, String)>>);

impl dw_sync::mail::Mailer for Outbox {
    fn send(&self, to: &str, subject: &str, body: &str) -> Result<(), String> {
        self.0.lock().unwrap().push((to.into(), subject.into(), body.into()));
        Ok(())
    }
}

impl Outbox {
    /// The "XXXX-XXXX" code of the last mail.
    fn code(&self) -> String {
        let mails = self.0.lock().unwrap();
        let body = &mails.last().unwrap().2;
        let at = body.find("Code: ").unwrap() + 6;
        body[at..at + 9].to_string()
    }
}

fn device_id(s: &Srv, user: &str, name: &str) -> String {
    let conn = dw_sync::db::open(&s.db).unwrap();
    dw_sync::db::list_devices(&conn, user).unwrap().into_iter().find(|d| d.name == name).unwrap().id
}

/// Frames body of GET /v1/live/{id}/frames: (seq, key, data).
fn live_frames(mut b: &[u8]) -> Vec<(u64, bool, Vec<u8>)> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let seq = u64::from_le_bytes(b[0..8].try_into().unwrap());
        let key = b[8] != 0;
        let len = u32::from_le_bytes(b[9..13].try_into().unwrap()) as usize;
        out.push((seq, key, b[13..13 + len].to_vec()));
        b = &b[13 + len..];
    }
    out
}

fn push_frame(s: &Srv, token: &str, seq: u64, key: bool, data: &[u8]) -> u16 {
    let path = format!("/v1/live/{CONV}/frame?seq={seq}&key={}", u8::from(key));
    s.send("POST", &path, Some(token), data.to_vec(), "application/octet-stream").status
}

fn pull(s: &Srv, token: &str, after: u64, wait: u64) -> Resp {
    s.call("GET", &format!("/v1/live/{CONV}/frames?after={after}&wait={wait}"), Some(token))
}

#[test]
fn live_frames_follow_the_key_frame() {
    let s = start(QUOTA);
    let host = s.register("alice", "pc1");
    let viewer = s.login("alice", "pc2");
    // Nobody runs the conversation: nothing to watch.
    assert_eq!(s.post(&format!("/v1/live/{CONV}/watch"), Some(&viewer), json!({})).status, 404);
    assert_eq!(s.open(&host, true, false).status, 200);
    assert_eq!(s.post(&format!("/v1/live/{CONV}/watch"), Some(&host), json!({})).status, 409);
    // No viewer yet: the host stops sending.
    assert_eq!(push_frame(&s, &host, 1, true, b"k1"), 410);

    let r = s.post(&format!("/v1/live/{CONV}/watch"), Some(&viewer), json!({}));
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["holder"], "pc1");
    assert_eq!(r.json()["control_until"], Value::Null);

    let h = s.call("GET", "/v1/live/host", Some(&host)).json();
    let w = &h["watched"][0];
    assert_eq!(w["id"], CONV);
    assert_eq!(w["key"], true);
    assert_eq!(w["viewers"][0]["name"], "pc2");
    // Another device of the account does not host it.
    let other = s.login("alice", "pc3");
    assert_eq!(s.call("GET", "/v1/live/host", Some(&other)).json()["watched"], json!([]));
    assert_eq!(push_frame(&s, &other, 5, true, b"x"), 403);

    assert_eq!(push_frame(&s, &host, 10, false, b"d"), 409);
    assert_eq!(push_frame(&s, &host, 10, true, b"key"), 204);
    assert_eq!(push_frame(&s, &host, 10, false, b"d"), 409);
    assert_eq!(push_frame(&s, &host, 11, false, b"d11"), 204);
    let v = s.call("GET", "/v1/live/host", Some(&host)).json();
    assert_eq!(v["watched"][0]["key"], false);

    let r = pull(&s, &viewer, 0, 0);
    assert_eq!(r.headers.get("x-control-until").unwrap(), "0");
    assert_eq!(live_frames(&r.body), vec![(10, true, b"key".to_vec()), (11, false, b"d11".to_vec())]);
    assert_eq!(live_frames(&pull(&s, &viewer, 10, 0).body), vec![(11, false, b"d11".to_vec())]);
    assert!(pull(&s, &viewer, 11, 0).body.is_empty());
    // A seq the server no longer holds: start again at the key frame.
    assert_eq!(live_frames(&pull(&s, &viewer, 7, 0).body).len(), 2);
    assert_eq!(push_frame(&s, &host, 12, true, b"key2"), 204);
    assert_eq!(live_frames(&pull(&s, &viewer, 11, 0).body), vec![(12, true, b"key2".to_vec())]);
    // Another height: the held frames go, the host sends a key frame of that height.
    assert_eq!(s.post(&format!("/v1/live/{CONV}/watch"), Some(&viewer), json!({"rows": 30})).status, 200);
    let w = s.call("GET", "/v1/live/host", Some(&host)).json();
    assert_eq!((w["watched"][0]["key"].clone(), w["watched"][0]["rows"].clone()), (json!(true), json!(30)));
    assert!(pull(&s, &viewer, 12, 0).body.is_empty());
    // A device that did not watch gets 410 and must watch first.
    assert_eq!(pull(&s, &other, 0, 0).status, 410);
}

#[test]
fn live_long_polls_wake_up() {
    let s = start(QUOTA);
    let host = s.register("alice", "pc1");
    let viewer = s.login("alice", "pc2");
    assert_eq!(s.open(&host, true, false).status, 200);
    let v0 = s.call("GET", "/v1/live/host", Some(&host)).json()["v"].as_u64().unwrap();
    assert_eq!(s.post(&format!("/v1/live/{CONV}/watch"), Some(&viewer), json!({})).status, 200);
    // The watch moved the version: the host poll answers at once.
    let t = std::time::Instant::now();
    let h = s.call("GET", &format!("/v1/live/host?v={v0}&wait=10"), Some(&host)).json();
    assert!(t.elapsed() < std::time::Duration::from_secs(3));
    let v1 = h["v"].as_u64().unwrap();
    assert_ne!(v1, v0);

    std::thread::scope(|sc| {
        let waiter = sc.spawn(|| {
            let t = std::time::Instant::now();
            let r = pull(&s, &viewer, 0, 10);
            (t.elapsed(), live_frames(&r.body))
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(push_frame(&s, &host, 1, true, b"k"), 204);
        let (took, got) = waiter.join().unwrap();
        assert!(took < std::time::Duration::from_secs(3));
        assert_eq!(got, vec![(1, true, b"k".to_vec())]);
    });

    // Nothing new: the poll returns empty after its wait.
    let t = std::time::Instant::now();
    let h = s.call("GET", &format!("/v1/live/host?v={v1}&wait=1"), Some(&host)).json();
    assert!(t.elapsed() >= std::time::Duration::from_millis(900));
    assert_eq!(h["inputs"], json!([]));
}

#[test]
fn control_code_by_mail_gates_input() {
    let outbox = std::sync::Arc::new(Outbox::default());
    let s = start_with(QUOTA, Some(outbox.clone()));
    let host = s.register("alice", "pc1");
    let viewer = s.login("alice", "pc2");
    assert_eq!(s.open(&host, true, false).status, 200);
    assert_eq!(s.post(&format!("/v1/live/{CONV}/watch"), Some(&viewer), json!({})).status, 200);
    let input = |seq: u64, data: &[u8]| {
        s.send("POST", &format!("/v1/live/{CONV}/input?seq={seq}"), Some(&viewer), data.to_vec(), "application/octet-stream")
    };
    let r = input(1, b"ls\r");
    assert_eq!(r.status, 403);
    assert_eq!(r.json()["control"], false);

    // No address: no code.
    let r = s.post("/v1/control/request", Some(&viewer), json!({}));
    assert_eq!(r.status, 503);
    assert_eq!(r.json()["error"], "no_email");
    // Only the admin sets the address.
    let conn = dw_sync::db::open(&s.db).unwrap();
    assert!(dw_sync::db::set_email(&conn, "alice", Some("not an address")).is_err());
    dw_sync::db::set_email(&conn, "alice", Some("alice@example.com")).unwrap();

    let r = s.post("/v1/control/request", Some(&viewer), json!({}));
    assert_eq!(r.status, 200);
    assert_eq!(r.json()["to"], "a…@example.com");
    {
        let mails = outbox.0.lock().unwrap();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].0, "alice@example.com");
        assert!(mails[0].1.contains("pc2"));
    }
    let code = outbox.code();
    // One mail a minute per device.
    assert_eq!(s.post("/v1/control/request", Some(&viewer), json!({})).status, 429);

    // The code works for the device that asked, once.
    assert_eq!(s.post("/v1/control/confirm", Some(&host), json!({"code": code})).status, 403);
    assert_eq!(s.post("/v1/control/confirm", Some(&viewer), json!({"code": "AAAA-AAAA"})).status, 403);
    let r = s.post("/v1/control/confirm", Some(&viewer), json!({"code": code.to_lowercase()}));
    assert_eq!(r.status, 200);
    let until = r.json()["until"].as_i64().unwrap();
    assert!(until > dw_sync::util::now() + 23 * 3600);
    assert_eq!(s.post("/v1/control/confirm", Some(&viewer), json!({"code": code})).status, 403);
    assert_eq!(s.call("GET", "/v1/control", Some(&viewer)).json()["until"], until);

    assert_eq!(input(1, b"ls\r").status, 204);
    assert_eq!(input(2, b"y").status, 204);
    let h = s.call("GET", "/v1/live/host", Some(&host)).json();
    assert_eq!(h["watched"][0]["viewers"][0]["control"], true);
    let inputs = h["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["data"], "6c730d");
    assert_eq!(inputs[0]["seq"], 1);
    assert_eq!(inputs[0]["name"], "pc2");
    assert_eq!(inputs[0]["from"], device_id(&s, "alice", "pc2"));
    // Handed out once.
    let v = h["v"].as_u64().unwrap();
    assert_eq!(s.call("GET", &format!("/v1/live/host?v={v}"), Some(&host)).json()["inputs"], json!([]));

    // Release, then the admin grant, then a revoke: each one ends or starts control.
    assert_eq!(s.call("POST", "/v1/control/release", Some(&viewer)).status, 204);
    assert_eq!(input(3, b"x").status, 403);
    dw_sync::db::grant_device(&conn, &device_id(&s, "alice", "pc2")).unwrap();
    assert_eq!(input(4, b"x").status, 204);
    assert!(dw_sync::db::revoke_device(&conn, &device_id(&s, "alice", "pc2")).unwrap());
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM grants", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[test]
fn control_code_tries_are_limited() {
    let outbox = std::sync::Arc::new(Outbox::default());
    let s = start_with(QUOTA, Some(outbox.clone()));
    s.register("alice", "pc1");
    let viewer = s.login("alice", "pc2");
    let conn = dw_sync::db::open(&s.db).unwrap();
    dw_sync::db::set_email(&conn, "alice", Some("alice@example.com")).unwrap();
    assert_eq!(s.post("/v1/control/request", Some(&viewer), json!({})).status, 200);
    let code = outbox.code();
    for _ in 0..5 {
        assert_eq!(s.post("/v1/control/confirm", Some(&viewer), json!({"code": "AAAA-AAAA"})).status, 403);
    }
    // Blocked by the rate limit, then by the spent code.
    assert_eq!(s.post("/v1/control/confirm", Some(&viewer), json!({"code": code})).status, 429);
    s.state.limiter.clear(&format!("control:{}", device_id(&s, "alice", "pc2")));
    assert_eq!(s.post("/v1/control/confirm", Some(&viewer), json!({"code": code})).status, 403);
}

#[test]
fn control_without_mail_server() {
    let s = start(QUOTA);
    let viewer = s.register("alice", "pc1");
    let r = s.post("/v1/control/request", Some(&viewer), json!({}));
    assert_eq!(r.status, 503);
    assert_eq!(r.json()["error"], "no_mail");
    assert_eq!(s.call("GET", "/v1/control", Some(&viewer)).json(), json!({"until": null, "mail": false}));
}
