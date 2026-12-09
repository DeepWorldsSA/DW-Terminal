use crate::util::{base32_encode, hex_encode, normalize_username, now, random, sha256};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

pub const INVITE_TTL_SECS: i64 = 7 * 24 * 3600;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS users(
    name TEXT PRIMARY KEY, auth_hash BLOB, wrapped_dk BLOB, invite_hash BLOB, invite_exp INT,
    tabs_version INT NOT NULL DEFAULT 0, tabs_blob BLOB, created INT NOT NULL);
CREATE TABLE IF NOT EXISTS devices(
    id TEXT PRIMARY KEY, user TEXT NOT NULL, name TEXT NOT NULL, token_hash BLOB NOT NULL UNIQUE,
    created INT NOT NULL, last_seen INT NOT NULL);
CREATE INDEX IF NOT EXISTS devices_user ON devices(user);
CREATE TABLE IF NOT EXISTS convs(
    user TEXT NOT NULL, id TEXT NOT NULL, gen INT NOT NULL, len INT NOT NULL, epoch INT NOT NULL,
    owner TEXT NOT NULL, live_until INT NOT NULL, PRIMARY KEY(user, id));
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS chunks(
    user TEXT NOT NULL, conv TEXT NOT NULL, gen INT NOT NULL, off INT NOT NULL, plain_len INT NOT NULL,
    data BLOB NOT NULL, PRIMARY KEY(user, conv, gen, off));
CREATE TABLE IF NOT EXISTS grants(device TEXT PRIMARY KEY, user TEXT NOT NULL, until INT NOT NULL);
CREATE TABLE IF NOT EXISTS approvals(
    device TEXT PRIMARY KEY, user TEXT NOT NULL, code_hash BLOB NOT NULL, expires INT NOT NULL,
    tries INT NOT NULL, sent INT NOT NULL);
";

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    conn.execute_batch(SCHEMA)?;
    migrate(&conn)?;
    // Created once; every user's KDF salt depends on it, so it must never change.
    conn.execute(
        "INSERT OR IGNORE INTO meta(key, value) VALUES('server_id', ?1)",
        [random::<16>().to_vec()],
    )?;
    Ok(conn)
}

/// Columns added after the first release: a database made by an older server gets them here.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'settings_version'")?
        .exists([])?;
    if !has {
        conn.execute_batch(
            "ALTER TABLE users ADD COLUMN settings_version INT NOT NULL DEFAULT 0;
             ALTER TABLE users ADD COLUMN settings_blob BLOB;",
        )?;
    }
    let has = conn.prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'email'")?.exists([])?;
    if !has {
        conn.execute_batch("ALTER TABLE users ADD COLUMN email TEXT;")?;
    }
    Ok(())
}

/// Address that receives the control codes. Only the admin sets it: a device that could change it
/// would approve itself.
pub fn set_email(conn: &Connection, user: &str, email: Option<&str>) -> Result<(), String> {
    let user = normalize_username(user).ok_or("invalid username")?;
    if let Some(e) = email
        && !crate::mail::valid_address(e)
    {
        return Err(format!("invalid address '{e}'"));
    }
    let n = conn
        .execute("UPDATE users SET email = ?1 WHERE name = ?2", params![email.map(str::trim), user])
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err(format!("no user '{user}'"));
    }
    Ok(())
}

pub fn get_email(conn: &Connection, user: &str) -> rusqlite::Result<Option<String>> {
    let user = normalize_username(user).unwrap_or_default();
    Ok(conn
        .query_row("SELECT email FROM users WHERE name = ?1", [user], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

/// Grants control to a device without a mailed code. Returns the end of the grant.
pub fn grant_device(conn: &Connection, device: &str) -> Result<i64, String> {
    let user: Option<String> = conn
        .query_row("SELECT user FROM devices WHERE id = ?1", [device], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let user = user.ok_or("no such device")?;
    let until = now() + crate::live::GRANT_SECS;
    conn.execute(
        "INSERT OR REPLACE INTO grants(device, user, until) VALUES(?1, ?2, ?3)",
        params![device, user, until],
    )
    .map_err(|e| e.to_string())?;
    Ok(until)
}

/// Ends the control grant of a device. Returns false when it had none.
pub fn ungrant_device(conn: &Connection, device: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM grants WHERE device = ?1", [device])? > 0)
}

pub fn server_id(conn: &Connection) -> rusqlite::Result<Vec<u8>> {
    conn.query_row("SELECT value FROM meta WHERE key = 'server_id'", [], |r| r.get(0))
}

/// Creates or re-issues an invite. Returns the base32 code shown once to the admin.
pub fn create_invite(conn: &Connection, user: &str) -> Result<String, String> {
    let user = normalize_username(user).ok_or("invalid username (1-64 chars of a-z 0-9 . _ -)")?;
    let registered: Option<bool> = conn
        .query_row("SELECT auth_hash IS NOT NULL FROM users WHERE name = ?1", [&user], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if registered == Some(true) {
        return Err(format!("user '{user}' is already registered"));
    }
    let code: [u8; 16] = random();
    let t = now();
    conn.execute(
        "INSERT INTO users(name, invite_hash, invite_exp, tabs_version, created) VALUES(?1, ?2, ?3, 0, ?4)
         ON CONFLICT(name) DO UPDATE SET invite_hash = excluded.invite_hash, invite_exp = excluded.invite_exp",
        params![user, sha256(&code).to_vec(), t + INVITE_TTL_SECS, t],
    )
    .map_err(|e| e.to_string())?;
    Ok(base32_encode(&code))
}

pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub created: i64,
    pub last_seen: i64,
}

pub fn list_devices(conn: &Connection, user: &str) -> rusqlite::Result<Vec<DeviceRow>> {
    let user = normalize_username(user).unwrap_or_default();
    let mut st = conn.prepare("SELECT id, name, created, last_seen FROM devices WHERE user = ?1 ORDER BY created")?;
    let rows = st.query_map([user], |r| {
        Ok(DeviceRow {
            id: r.get(0)?,
            name: r.get(1)?,
            created: r.get(2)?,
            last_seen: r.get(3)?,
        })
    })?;
    rows.collect()
}

pub fn revoke_device(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    conn.execute("DELETE FROM grants WHERE device = ?1", [id])?;
    conn.execute("DELETE FROM approvals WHERE device = ?1", [id])?;
    Ok(conn.execute("DELETE FROM devices WHERE id = ?1", [id])? > 0)
}

pub fn delete_user(conn: &mut Connection, user: &str) -> rusqlite::Result<bool> {
    let user = normalize_username(user).unwrap_or_default();
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM chunks WHERE user = ?1", [&user])?;
    tx.execute("DELETE FROM convs WHERE user = ?1", [&user])?;
    tx.execute("DELETE FROM devices WHERE user = ?1", [&user])?;
    tx.execute("DELETE FROM grants WHERE user = ?1", [&user])?;
    tx.execute("DELETE FROM approvals WHERE user = ?1", [&user])?;
    let n = tx.execute("DELETE FROM users WHERE name = ?1", [&user])?;
    tx.commit()?;
    Ok(n > 0)
}

/// Creates a device and returns (device_id, token_hex). Only SHA-256(token) is stored.
pub fn create_device(conn: &Connection, user: &str, name: &str) -> rusqlite::Result<(String, String)> {
    let id = hex_encode(&random::<16>());
    let token: [u8; 32] = random();
    let t = now();
    conn.execute(
        "INSERT INTO devices(id, user, name, token_hash, created, last_seen) VALUES(?1, ?2, ?3, ?4, ?5, ?5)",
        params![id, user, name, sha256(&token).to_vec(), t],
    )?;
    Ok((id, hex_encode(&token)))
}
