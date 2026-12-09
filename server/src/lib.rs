//! DW Terminal sync server. Stores opaque encrypted blobs; never sees the password nor the data key.

pub mod api;
pub mod auth;
pub mod db;
pub mod live;
pub mod mail;
pub mod util;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Request};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rusqlite::Connection;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BODY_LIMIT: usize = 8 * 1024 * 1024;

pub struct Inner {
    pub db: Mutex<Connection>,
    pub limiter: auth::RateLimiter,
    pub quota_bytes: i64,
    pub trust_proxy: bool,
    pub live: live::Hub,
    /// None: no SMTP configured, the control codes cannot be sent.
    pub mailer: Option<Arc<dyn mail::Mailer>>,
}

pub type AppState = Arc<Inner>;

pub fn new_state(conn: Connection, quota_bytes: i64, trust_proxy: bool) -> AppState {
    new_state_with_mailer(conn, quota_bytes, trust_proxy, None)
}

pub fn new_state_with_mailer(conn: Connection, quota_bytes: i64, trust_proxy: bool, mailer: Option<Arc<dyn mail::Mailer>>) -> AppState {
    Arc::new(Inner {
        db: Mutex::new(conn),
        limiter: auth::RateLimiter::default(),
        quota_bytes,
        trust_proxy,
        live: live::Hub::default(),
        mailer,
    })
}

#[derive(Debug)]
pub enum ApiError {
    Status(StatusCode),
    Json(StatusCode, serde_json::Value),
    Unauthorized,
    TooMany(u64),
    Internal,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            ApiError::Status(s) => s.into_response(),
            ApiError::Json(s, v) => (s, axum::Json(v)).into_response(),
            ApiError::Unauthorized => StatusCode::UNAUTHORIZED.into_response(),
            ApiError::TooMany(secs) => {
                let mut r = StatusCode::TOO_MANY_REQUESTS.into_response();
                r.headers_mut().insert("retry-after", HeaderValue::from(secs));
                r
            }
            ApiError::Internal => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        eprintln!("db error: {e}");
        ApiError::Internal
    }
}

/// Runs `f` on the blocking pool with the locked connection.
pub async fn with_db<T, F>(state: &AppState, f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&mut Connection) -> Result<T, ApiError> + Send + 'static,
{
    let state = state.clone();
    tokio::task::spawn_blocking(move || {
        let mut c = state.db.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut c)
    })
    .await
    .map_err(|_| ApiError::Internal)?
}

/// One line per request: method, path (no query), status, duration. Never headers nor bodies.
async fn log_request(req: Request, next: Next) -> Response {
    let (method, path, start) = (req.method().clone(), req.uri().path().to_owned(), Instant::now());
    let resp = next.run(req).await;
    println!("{method} {path} {} {}ms", resp.status().as_u16(), start.elapsed().as_millis());
    resp
}

pub fn router(state: AppState) -> Router {
    api::routes()
        .merge(live::routes())
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(axum::middleware::from_fn(log_request))
        .with_state(state)
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router(state).into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(shutdown)
        .await
}
