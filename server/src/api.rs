use crate::auth::{Caller, client_ip};
use crate::db::create_device;
use crate::util::{base32_decode, hex_decode, hex_encode, normalize_username, normalize_uuid, now, sha256};
use crate::{ApiError, AppState, with_db};
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::SocketAddr;
use subtle::ConstantTimeEq;

pub const LEASE_SECS: i64 = 120;
pub const MAX_CHUNK_PLAIN: i64 = 4 * 1024 * 1024;
const MAX_WRAPPED_DK: usize = 512;
const MAX_BATCH: usize = 4096;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/info", get(info))
        .route("/v1/register", post(register))
        .route("/v1/login", post(login))
        .route("/v1/logout", post(logout))
        .route("/v1/password", post(password))
        .route("/v1/state", get(state))
        .route("/v1/tabs", get(get_tabs).put(put_tabs))
        .route("/v1/settings", get(get_settings).put(put_settings))
        .route("/v1/conv/{id}/open", post(open_conv))
        .route("/v1/conv/{id}/chunk", put(put_chunk))
        .route("/v1/conv/{id}/chunks", get(get_chunks))
        .route("/v1/conv/{id}/reset", post(reset_conv))
        .route("/v1/conv/{id}", delete(delete_conv))
        .route("/v1/renew", post(renew))
        .route("/v1/release", post(release))
}

fn bad_request() -> ApiError {
    ApiError::Status(StatusCode::BAD_REQUEST)
}

fn key32(hex: &str) -> Result<[u8; 32], ApiError> {
    hex_decode(hex).and_then(|v| v.try_into().ok()).ok_or_else(bad_request)
}

fn wrapped_dk(hex: &str) -> Result<Vec<u8>, ApiError> {
    hex_decode(hex)
        .filter(|v| !v.is_empty() && v.len() <= MAX_WRAPPED_DK)
        .ok_or_else(bad_request)
}

fn device_name(s: &str) -> Result<String, ApiError> {
    let n = s.trim();
    let ok = !n.is_empty() && n.chars().count() <= 64 && !n.chars().any(char::is_control);
    ok.then(|| n.to_owned()).ok_or_else(bad_request)
}

fn conv_id(s: &str) -> Result<String, ApiError> {
    normalize_uuid(s).ok_or_else(bad_request)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

fn rate_keys(state: &AppState, headers: &HeaderMap, peer: SocketAddr, user: &str) -> Vec<String> {
    vec![
        format!("ip:{}", client_ip(headers, peer, state.trust_proxy)),
        format!("user:{user}"),
    ]
}

/// Bytes stored for a user: chunk data plus the tabs blob unless `skip_tabs`.
fn usage(c: &Connection, user: &str, skip_tabs: bool) -> rusqlite::Result<i64> {
    let chunks: i64 = c.query_row("SELECT COALESCE(SUM(LENGTH(data)), 0) FROM chunks WHERE user = ?1", [user], |r| {
        r.get(0)
    })?;
    if skip_tabs {
        return Ok(chunks);
    }
    let tabs: i64 = c.query_row("SELECT COALESCE(LENGTH(tabs_blob), 0) FROM users WHERE name = ?1", [user], |r| {
        r.get(0)
    })?;
    Ok(chunks + tabs)
}

/// Public, no auth: the stable server identity used in the client KDF salt.
async fn info(State(st): State<AppState>) -> Result<Json<Value>, ApiError> {
    let id = with_db(&st, |c| Ok(crate::db::server_id(c)?)).await?;
    Ok(Json(json!({"server_id": hex_encode(&id), "version": 1})))
}

// ---------- account ----------

#[derive(Deserialize)]
struct RegisterReq {
    username: String,
    invite: String,
    auth_key: String,
    wrapped_dk: String,
    device_name: String,
}

async fn register(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<RegisterReq>,
) -> Result<Response, ApiError> {
    let user = req.username.trim().to_ascii_lowercase();
    let keys = rate_keys(&st, &headers, peer, &user);
    st.limiter.check(&keys).map_err(ApiError::TooMany)?;
    let auth_key = key32(&req.auth_key)?;
    let wdk = wrapped_dk(&req.wrapped_dk)?;
    let name = device_name(&req.device_name)?;
    let code = base32_decode(&req.invite).filter(|c| c.len() == 16);
    let (Some(user), Some(code)) = (normalize_username(&user), code) else {
        st.limiter.fail(&keys);
        return Err(ApiError::Status(StatusCode::FORBIDDEN));
    };
    let res = with_db(&st, move |c| {
        let tx = c.transaction()?;
        let row: Option<(Option<Vec<u8>>, Option<i64>)> = tx
            .query_row(
                "SELECT invite_hash, invite_exp FROM users WHERE name = ?1 AND auth_hash IS NULL",
                [&user],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (stored, exp) = row.unwrap_or((None, None));
        let stored = stored.unwrap_or_else(|| vec![0u8; 32]);
        let valid = ct_eq(&sha256(&code), &stored) && exp.is_some_and(|e| e > now());
        if !valid {
            return Ok(None);
        }
        tx.execute(
            "UPDATE users SET auth_hash = ?1, wrapped_dk = ?2, invite_hash = NULL, invite_exp = NULL WHERE name = ?3",
            params![sha256(&auth_key).to_vec(), wdk, user],
        )?;
        let dev = create_device(&tx, &user, &name)?;
        tx.commit()?;
        Ok(Some(dev))
    })
    .await?;
    match res {
        Some((device_id, token)) => Ok((StatusCode::CREATED, Json(json!({"device_id": device_id, "token": token}))).into_response()),
        None => {
            st.limiter.fail(&keys);
            Err(ApiError::Status(StatusCode::FORBIDDEN))
        }
    }
}

#[derive(Deserialize)]
struct LoginReq {
    username: String,
    auth_key: String,
    device_name: String,
}

async fn login(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginReq>,
) -> Result<Response, ApiError> {
    let user = req.username.trim().to_ascii_lowercase();
    let keys = rate_keys(&st, &headers, peer, &user);
    st.limiter.check(&keys).map_err(ApiError::TooMany)?;
    let auth_key = key32(&req.auth_key)?;
    let name = device_name(&req.device_name)?;
    let Some(user) = normalize_username(&user) else {
        st.limiter.fail(&keys);
        return Err(ApiError::Unauthorized);
    };
    let user2 = user.clone();
    let res = with_db(&st, move |c| {
        let row: Option<(Vec<u8>, Vec<u8>)> = c
            .query_row(
                "SELECT auth_hash, wrapped_dk FROM users WHERE name = ?1 AND auth_hash IS NOT NULL",
                [&user2],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (stored, wdk) = row.unwrap_or_else(|| (vec![0u8; 32], Vec::new()));
        if !ct_eq(&sha256(&auth_key), &stored) || wdk.is_empty() {
            return Ok(None);
        }
        let (id, token) = create_device(c, &user2, &name)?;
        Ok(Some((id, token, wdk)))
    })
    .await?;
    match res {
        Some((device_id, token, wdk)) => {
            st.limiter.clear(&format!("user:{user}"));
            Ok(Json(json!({"device_id": device_id, "token": token, "wrapped_dk": hex_encode(&wdk)})).into_response())
        }
        None => {
            st.limiter.fail(&keys);
            Err(ApiError::Unauthorized)
        }
    }
}

async fn logout(State(st): State<AppState>, caller: Caller) -> Result<StatusCode, ApiError> {
    with_db(&st, move |c| {
        c.execute("DELETE FROM devices WHERE id = ?1", [&caller.device])?;
        c.execute("DELETE FROM grants WHERE device = ?1", [&caller.device])?;
        c.execute("DELETE FROM approvals WHERE device = ?1", [&caller.device])?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct PasswordReq {
    auth_key_old: String,
    auth_key_new: String,
    wrapped_dk_new: String,
}

async fn password(
    State(st): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    caller: Caller,
    Json(req): Json<PasswordReq>,
) -> Result<StatusCode, ApiError> {
    let keys = rate_keys(&st, &headers, peer, &caller.user);
    st.limiter.check(&keys).map_err(ApiError::TooMany)?;
    let old = key32(&req.auth_key_old)?;
    let new = key32(&req.auth_key_new)?;
    let wdk = wrapped_dk(&req.wrapped_dk_new)?;
    let ok = with_db(&st, move |c| {
        let tx = c.transaction()?;
        let stored: Vec<u8> = tx.query_row("SELECT auth_hash FROM users WHERE name = ?1", [&caller.user], |r| r.get(0))?;
        if !ct_eq(&sha256(&old), &stored) {
            return Ok(false);
        }
        tx.execute(
            "UPDATE users SET auth_hash = ?1, wrapped_dk = ?2 WHERE name = ?3",
            params![sha256(&new).to_vec(), wdk, caller.user],
        )?;
        tx.execute(
            "DELETE FROM devices WHERE user = ?1 AND id <> ?2",
            params![caller.user, caller.device],
        )?;
        // A new password may follow a leak: every control grant ends, the caller's too.
        tx.execute("DELETE FROM grants WHERE user = ?1", [&caller.user])?;
        tx.execute("DELETE FROM approvals WHERE user = ?1", [&caller.user])?;
        tx.commit()?;
        Ok(true)
    })
    .await?;
    if !ok {
        st.limiter.fail(&keys);
        return Err(ApiError::Unauthorized);
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------- state and tabs ----------

async fn state(State(st): State<AppState>, caller: Caller) -> Result<Json<Value>, ApiError> {
    with_db(&st, move |c| {
        let (tabs_version, settings_version): (i64, i64) = c.query_row(
            "SELECT tabs_version, settings_version FROM users WHERE name = ?1",
            [&caller.user],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let t = now();
        let mut q = c.prepare(
            "SELECT c.id, c.gen, c.len, c.epoch, c.owner, c.live_until, d.name
             FROM convs c LEFT JOIN devices d ON d.id = c.owner WHERE c.user = ?1 ORDER BY c.id",
        )?;
        let convs = q
            .query_map([&caller.user], |r| {
                let owner: String = r.get(4)?;
                let live_until: i64 = r.get(5)?;
                let holder: Option<String> = r.get(6)?;
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "gen": r.get::<_, i64>(1)?,
                    "len": r.get::<_, i64>(2)?,
                    "epoch": r.get::<_, i64>(3)?,
                    "mine": owner == caller.device,
                    "live": live_until > t && holder.is_some(),
                    "holder": holder,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Json(json!({"tabs_version": tabs_version, "settings_version": settings_version, "convs": convs})))
    })
    .await
}

async fn get_tabs(State(st): State<AppState>, caller: Caller) -> Result<Response, ApiError> {
    let row = with_db(&st, move |c| {
        Ok(
            c.query_row("SELECT tabs_version, tabs_blob FROM users WHERE name = ?1", [&caller.user], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
            })?,
        )
    })
    .await?;
    let (version, Some(blob)) = row else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let mut resp = blob.into_response();
    resp.headers_mut().insert("x-version", HeaderValue::from(version));
    Ok(resp)
}

#[derive(Deserialize)]
struct TabsQuery {
    base: i64,
}

async fn put_tabs(State(st): State<AppState>, caller: Caller, Query(q): Query<TabsQuery>, body: Bytes) -> Result<Response, ApiError> {
    let quota = st.quota_bytes;
    with_db(&st, move |c| {
        let tx = c.transaction()?;
        let version: i64 = tx.query_row("SELECT tabs_version FROM users WHERE name = ?1", [&caller.user], |r| r.get(0))?;
        if q.base != version {
            return Err(ApiError::Json(StatusCode::CONFLICT, json!({"version": version})));
        }
        if usage(&tx, &caller.user, true)? + body.len() as i64 > quota {
            return Err(ApiError::Status(StatusCode::INSUFFICIENT_STORAGE));
        }
        tx.execute(
            "UPDATE users SET tabs_version = ?1, tabs_blob = ?2 WHERE name = ?3",
            params![version + 1, body.to_vec(), caller.user],
        )?;
        tx.commit()?;
        Ok(Json(json!({"version": version + 1})).into_response())
    })
    .await
}

/// Largest settings blob: a few hundred bytes of key = value lines, sealed.
const SETTINGS_MAX: usize = 16 * 1024;

async fn get_settings(State(st): State<AppState>, caller: Caller) -> Result<Response, ApiError> {
    let row = with_db(&st, move |c| {
        Ok(c.query_row("SELECT settings_version, settings_blob FROM users WHERE name = ?1", [&caller.user], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<Vec<u8>>>(1)?))
        })?)
    })
    .await?;
    let (version, Some(blob)) = row else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    let mut resp = blob.into_response();
    resp.headers_mut().insert("x-version", HeaderValue::from(version));
    Ok(resp)
}

async fn put_settings(State(st): State<AppState>, caller: Caller, Query(q): Query<TabsQuery>, body: Bytes) -> Result<Response, ApiError> {
    if body.len() > SETTINGS_MAX {
        return Err(ApiError::Status(StatusCode::PAYLOAD_TOO_LARGE));
    }
    with_db(&st, move |c| {
        let tx = c.transaction()?;
        let version: i64 = tx.query_row("SELECT settings_version FROM users WHERE name = ?1", [&caller.user], |r| r.get(0))?;
        if q.base != version {
            return Err(ApiError::Json(StatusCode::CONFLICT, json!({"version": version})));
        }
        tx.execute(
            "UPDATE users SET settings_version = ?1, settings_blob = ?2 WHERE name = ?3",
            params![version + 1, body.to_vec(), caller.user],
        )?;
        tx.commit()?;
        Ok(Json(json!({"version": version + 1})).into_response())
    })
    .await
}

// ---------- conversations ----------

struct ConvRow {
    r#gen: i64,
    len: i64,
    epoch: i64,
    owner: String,
    live_until: i64,
}

fn load_conv(c: &Connection, user: &str, id: &str) -> rusqlite::Result<Option<ConvRow>> {
    c.query_row(
        "SELECT gen, len, epoch, owner, live_until FROM convs WHERE user = ?1 AND id = ?2",
        params![user, id],
        |r| {
            Ok(ConvRow {
                r#gen: r.get(0)?,
                len: r.get(1)?,
                epoch: r.get(2)?,
                owner: r.get(3)?,
                live_until: r.get(4)?,
            })
        },
    )
    .optional()
}

fn holder_name(c: &Connection, device: &str) -> rusqlite::Result<Option<String>> {
    c.query_row("SELECT name FROM devices WHERE id = ?1", [device], |r| r.get(0))
        .optional()
}

/// 409 {reason, epoch, gen, len, holder}. An unknown conversation reports zeros and no holder.
fn conflict(c: &Connection, reason: &str, row: Option<&ConvRow>) -> ApiError {
    let body = match row {
        Some(r) => {
            let holder = holder_name(c, &r.owner).ok().flatten();
            json!({"reason": reason, "epoch": r.epoch, "gen": r.r#gen, "len": r.len, "holder": holder})
        }
        None => json!({"reason": reason, "epoch": 0, "gen": 0, "len": 0, "holder": null}),
    };
    ApiError::Json(StatusCode::CONFLICT, body)
}

/// Loads the conversation and checks that the caller owns it at `epoch`.
fn owned_conv(c: &Connection, caller: &Caller, id: &str, epoch: i64) -> Result<ConvRow, ApiError> {
    let row = load_conv(c, &caller.user, id)?;
    match row {
        Some(r) if r.owner == caller.device && r.epoch == epoch => Ok(r),
        other => Err(conflict(c, "lease", other.as_ref())),
    }
}

#[derive(Deserialize)]
struct OpenReq {
    #[serde(default)]
    live: bool,
    #[serde(default)]
    takeover: bool,
}

async fn open_conv(
    State(st): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(req): Json<OpenReq>,
) -> Result<Json<Value>, ApiError> {
    let id = conv_id(&id)?;
    with_db(&st, move |c| {
        let tx = c.transaction()?;
        let t = now();
        let live_until = if req.live { t + LEASE_SECS } else { t };
        let row = load_conv(&tx, &caller.user, &id)?;
        let (epoch, generation, len) = match row {
            None => {
                tx.execute(
                    "INSERT INTO convs(user, id, gen, len, epoch, owner, live_until) VALUES(?1, ?2, 0, 0, 1, ?3, ?4)",
                    params![caller.user, id, caller.device, live_until],
                )?;
                (1, 0, 0)
            }
            Some(r) if r.owner == caller.device => {
                if req.live {
                    tx.execute(
                        "UPDATE convs SET live_until = ?1 WHERE user = ?2 AND id = ?3",
                        params![live_until, caller.user, id],
                    )?;
                }
                (r.epoch, r.r#gen, r.len)
            }
            Some(r) => {
                let holder = holder_name(&tx, &r.owner)?;
                if r.live_until > t && holder.is_some() && !req.takeover {
                    return Err(ApiError::Json(
                        StatusCode::LOCKED,
                        json!({"holder": holder, "gen": r.r#gen, "len": r.len}),
                    ));
                }
                tx.execute(
                    "UPDATE convs SET epoch = ?1, owner = ?2, live_until = ?3 WHERE user = ?4 AND id = ?5",
                    params![r.epoch + 1, caller.device, live_until, caller.user, id],
                )?;
                (r.epoch + 1, r.r#gen, r.len)
            }
        };
        tx.commit()?;
        Ok(Json(json!({"epoch": epoch, "gen": generation, "len": len})))
    })
    .await
}

#[derive(Deserialize)]
struct ChunkQuery {
    r#gen: i64,
    off: i64,
    len: i64,
    epoch: i64,
}

async fn put_chunk(
    State(st): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(q): Query<ChunkQuery>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let id = conv_id(&id)?;
    if q.len > MAX_CHUNK_PLAIN {
        return Err(ApiError::Status(StatusCode::PAYLOAD_TOO_LARGE));
    }
    if q.len <= 0 || q.off < 0 || body.is_empty() {
        return Err(bad_request());
    }
    let quota = st.quota_bytes;
    with_db(&st, move |c| {
        let tx = c.transaction()?;
        let r = owned_conv(&tx, &caller, &id, q.epoch)?;
        if r.r#gen != q.r#gen {
            return Err(conflict(&tx, "gen", Some(&r)));
        }
        if r.len != q.off {
            return Err(conflict(&tx, "offset", Some(&r)));
        }
        if usage(&tx, &caller.user, false)? + body.len() as i64 > quota {
            return Err(ApiError::Status(StatusCode::INSUFFICIENT_STORAGE));
        }
        tx.execute(
            "INSERT INTO chunks(user, conv, gen, off, plain_len, data) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![caller.user, id, q.r#gen, q.off, q.len, body.to_vec()],
        )?;
        tx.execute(
            "UPDATE convs SET len = len + ?1, live_until = ?2 WHERE user = ?3 AND id = ?4",
            params![q.len, now() + LEASE_SECS, caller.user, id],
        )?;
        tx.commit()?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct ChunksQuery {
    r#gen: i64,
    from: i64,
}

/// Streams frames `off u64 LE | plain_len u32 LE | ct_len u32 LE | body`. The lock is taken once per chunk.
async fn get_chunks(
    State(st): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(q): Query<ChunksQuery>,
) -> Result<Response, ApiError> {
    let id = conv_id(&id)?;
    let (user, id2) = (caller.user.clone(), id.clone());
    let offs = with_db(&st, move |c| {
        let r = load_conv(c, &user, &id2)?.ok_or(ApiError::Status(StatusCode::NOT_FOUND))?;
        if r.r#gen != q.r#gen {
            return Err(conflict(c, "gen", Some(&r)));
        }
        let boundary = q.from == 0
            || q.from == r.len
            || c.query_row(
                "SELECT 1 FROM chunks WHERE user = ?1 AND conv = ?2 AND gen = ?3 AND off = ?4",
                params![user, id2, q.r#gen, q.from],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !boundary {
            return Err(conflict(c, "offset", Some(&r)));
        }
        let mut s = c.prepare("SELECT off FROM chunks WHERE user = ?1 AND conv = ?2 AND gen = ?3 AND off >= ?4 ORDER BY off")?;
        let offs = s
            .query_map(params![user, id2, q.r#gen, q.from], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(offs)
    })
    .await?;

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let generation = q.r#gen;
    tokio::task::spawn_blocking(move || {
        for off in offs {
            let row = {
                let c = st.db.lock().unwrap_or_else(|e| e.into_inner());
                c.query_row(
                    "SELECT plain_len, data FROM chunks WHERE user = ?1 AND conv = ?2 AND gen = ?3 AND off = ?4",
                    params![caller.user, id, generation, off],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
                )
                .optional()
            };
            // A missing chunk means a concurrent reset: abort the body so the client sees a truncated response.
            let item = match row {
                Ok(Some((plain_len, data))) => {
                    let mut frame = Vec::with_capacity(16 + data.len());
                    frame.extend_from_slice(&(off as u64).to_le_bytes());
                    frame.extend_from_slice(&(plain_len as u32).to_le_bytes());
                    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    frame.extend_from_slice(&data);
                    Ok(Bytes::from(frame))
                }
                _ => Err(std::io::Error::other("chunk vanished")),
            };
            let stop = item.is_err();
            if tx.blocking_send(item).is_err() || stop {
                break;
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|item| (item, rx)) });
    let mut resp = Body::from_stream(stream).into_response();
    resp.headers_mut()
        .insert("content-type", HeaderValue::from_static("application/octet-stream"));
    Ok(resp)
}

#[derive(Deserialize)]
struct ResetReq {
    epoch: i64,
    r#gen: i64,
}

async fn reset_conv(
    State(st): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Json(req): Json<ResetReq>,
) -> Result<StatusCode, ApiError> {
    let id = conv_id(&id)?;
    with_db(&st, move |c| {
        let tx = c.transaction()?;
        let r = owned_conv(&tx, &caller, &id, req.epoch)?;
        if req.r#gen != r.r#gen + 1 {
            return Err(conflict(&tx, "gen", Some(&r)));
        }
        tx.execute("DELETE FROM chunks WHERE user = ?1 AND conv = ?2", params![caller.user, id])?;
        tx.execute(
            "UPDATE convs SET gen = ?1, len = 0 WHERE user = ?2 AND id = ?3",
            params![req.r#gen, caller.user, id],
        )?;
        tx.commit()?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct EpochQuery {
    epoch: i64,
}

async fn delete_conv(
    State(st): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
    Query(q): Query<EpochQuery>,
) -> Result<StatusCode, ApiError> {
    let id = conv_id(&id)?;
    with_db(&st, move |c| {
        let tx = c.transaction()?;
        if load_conv(&tx, &caller.user, &id)?.is_none() {
            return Ok(StatusCode::NO_CONTENT);
        }
        owned_conv(&tx, &caller, &id, q.epoch)?;
        tx.execute("DELETE FROM chunks WHERE user = ?1 AND conv = ?2", params![caller.user, id])?;
        tx.execute("DELETE FROM convs WHERE user = ?1 AND id = ?2", params![caller.user, id])?;
        tx.commit()?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
struct LeaseItem {
    id: String,
    epoch: i64,
}

#[derive(Deserialize)]
struct LeaseBatch {
    convs: Vec<LeaseItem>,
}

/// Sets live_until for each conversation the caller still owns at the given epoch. Returns the others.
fn set_leases(c: &mut Connection, caller: &Caller, items: &[LeaseItem], live_until: i64) -> Result<Vec<Value>, ApiError> {
    let tx = c.transaction()?;
    let mut lost = Vec::new();
    for it in items {
        let Some(id) = normalize_uuid(&it.id) else {
            lost.push(json!({"id": it.id, "holder": null}));
            continue;
        };
        match load_conv(&tx, &caller.user, &id)? {
            Some(r) if r.owner == caller.device && r.epoch == it.epoch => {
                tx.execute(
                    "UPDATE convs SET live_until = ?1 WHERE user = ?2 AND id = ?3",
                    params![live_until, caller.user, id],
                )?;
            }
            Some(r) => lost.push(json!({"id": id, "holder": holder_name(&tx, &r.owner)?})),
            None => lost.push(json!({"id": id, "holder": null})),
        }
    }
    tx.commit()?;
    Ok(lost)
}

async fn renew(State(st): State<AppState>, caller: Caller, Json(req): Json<LeaseBatch>) -> Result<Json<Value>, ApiError> {
    if req.convs.len() > MAX_BATCH {
        return Err(bad_request());
    }
    with_db(&st, move |c| {
        let lost = set_leases(c, &caller, &req.convs, now() + LEASE_SECS)?;
        Ok(Json(json!({"lost": lost})))
    })
    .await
}

async fn release(State(st): State<AppState>, caller: Caller, Json(req): Json<LeaseBatch>) -> Result<StatusCode, ApiError> {
    if req.convs.len() > MAX_BATCH {
        return Err(bad_request());
    }
    with_db(&st, move |c| {
        set_leases(c, &caller, &req.convs, now())?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
