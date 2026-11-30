use crate::util::{hex_decode, now, sha256};
use crate::{ApiError, AppState};
use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::request::Parts;
use rusqlite::OptionalExtension;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FREE_FAILURES: u32 = 5;
const BASE_BACKOFF: Duration = Duration::from_secs(15);
const MAX_BACKOFF: Duration = Duration::from_secs(15 * 60);
const FORGET_AFTER: Duration = Duration::from_secs(3600);

struct Entry {
    failures: u32,
    last: Instant,
    blocked_until: Instant,
}

/// In-memory failure counter per key ("ip:..." or "user:...").
#[derive(Default)]
pub struct RateLimiter {
    map: Mutex<HashMap<String, Entry>>,
}

impl RateLimiter {
    /// Returns Err(retry_after_secs) when any key is blocked.
    pub fn check(&self, keys: &[String]) -> Result<(), u64> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let t = Instant::now();
        let wait = keys
            .iter()
            .filter_map(|k| map.get(k))
            .map(|e| e.blocked_until.saturating_duration_since(t))
            .max();
        match wait {
            Some(w) if !w.is_zero() => Err(w.as_secs_f64().ceil().max(1.0) as u64),
            _ => Ok(()),
        }
    }

    pub fn fail(&self, keys: &[String]) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let t = Instant::now();
        if map.len() > 100_000 {
            map.retain(|_, e| t.duration_since(e.last) < FORGET_AFTER);
        }
        for k in keys {
            let e = map.entry(k.clone()).or_insert(Entry {
                failures: 0,
                last: t,
                blocked_until: t,
            });
            if t.duration_since(e.last) >= FORGET_AFTER {
                e.failures = 0;
            }
            e.failures += 1;
            e.last = t;
            if e.failures >= FREE_FAILURES {
                let shift = (e.failures - FREE_FAILURES).min(16);
                e.blocked_until = t + (BASE_BACKOFF * (1u32 << shift)).min(MAX_BACKOFF);
            }
        }
    }

    pub fn clear(&self, key: &str) {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }
}

/// Peer IP, or the right-most X-Forwarded-For entry (the one added by our proxy) with --trust-proxy.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust_proxy: bool) -> IpAddr {
    if trust_proxy {
        let fwd = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .last();
        if let Some(ip) = fwd.and_then(|s| s.trim().parse().ok()) {
            return ip;
        }
    }
    peer.ip()
}

/// Authenticated device, from `Authorization: Bearer <hex token>`.
pub struct Caller {
    pub device: String,
    pub user: String,
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .and_then(|v| hex_decode(v.trim()))
            .filter(|t| t.len() == 32)
            .ok_or(ApiError::Unauthorized)?;
        let hash = sha256(&token).to_vec();
        crate::with_db(state, move |c| {
            let row: Option<(String, String, i64)> = c
                .query_row("SELECT id, user, last_seen FROM devices WHERE token_hash = ?1", [&hash], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()?;
            let (device, user, last_seen) = row.ok_or(ApiError::Unauthorized)?;
            let t = now();
            if t - last_seen >= 60 {
                c.execute("UPDATE devices SET last_seen = ?1 WHERE id = ?2", rusqlite::params![t, device])?;
            }
            Ok(Caller { device, user })
        })
        .await
    }
}
