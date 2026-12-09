//! Sync crypto: key derivation, blob sealing and DPAPI. Pure functions; the format is frozen by tests.
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

pub const MAGIC: &[u8; 4] = b"DWS1";
const NONCE: usize = 24;
/// Largest plain text in one chunk.
pub const CHUNK_MAX: usize = 4 << 20;
/// Largest plain text of a tabs blob.
const TABS_MAX: usize = 16 << 20;

pub struct Keys {
    pub auth: [u8; 32],
    pub kek: [u8; 32],
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.auth.zeroize();
        self.kek.zeroize();
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// The server id, not the host name: an account stays readable when the server address changes.
fn salt(server_id: &[u8; 16], user: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"dw-sync/v1/salt");
    h.update(server_id);
    h.update([0u8]);
    h.update(user.to_lowercase().as_bytes());
    h.finalize().into()
}

/// Argon2id then HKDF. Slow on purpose (64 MiB, 3 passes): never call it on the UI thread.
pub fn derive(password: &[u8], server_id: &[u8; 16], user: &str) -> Result<Keys, String> {
    let params = Params::new(65536, 3, 1, Some(32)).map_err(|e| e.to_string())?;
    let mut master = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password, &salt(server_id, user), &mut master)
        .map_err(|e| e.to_string())?;
    let hk = Hkdf::<Sha256>::new(None, &master);
    master.zeroize();
    let mut keys = Keys { auth: [0; 32], kek: [0; 32] };
    hk.expand(b"dw-sync/v1/auth", &mut keys.auth).map_err(|e| e.to_string())?;
    hk.expand(b"dw-sync/v1/kek", &mut keys.kek).map_err(|e| e.to_string())?;
    Ok(keys)
}

fn user_aad(kind: u8, user: &str) -> Vec<u8> {
    let mut a = Vec::with_capacity(64);
    a.extend_from_slice(MAGIC);
    a.push(kind);
    a.push(user.len().min(255) as u8);
    a.extend_from_slice(&user.as_bytes()[..user.len().min(255)]);
    a
}

pub fn chunk_aad(user: &str, conv: &[u8; 16], generation: u32, off: u64, len: u32) -> Vec<u8> {
    let mut a = user_aad(0x01, user);
    a.extend_from_slice(conv);
    a.extend_from_slice(&generation.to_le_bytes());
    a.extend_from_slice(&off.to_le_bytes());
    a.extend_from_slice(&len.to_le_bytes());
    a
}

pub fn tabs_aad(user: &str, version: u64) -> Vec<u8> {
    let mut a = user_aad(0x02, user);
    a.extend_from_slice(&version.to_le_bytes());
    a
}

pub fn settings_aad(user: &str, version: u64) -> Vec<u8> {
    let mut a = user_aad(0x04, user);
    a.extend_from_slice(&version.to_le_bytes());
    a
}

/// Screen frame of a live view, sealed by the PC that runs the conversation.
pub fn frame_aad(user: &str, conv: &[u8; 16], seq: u64, key: bool) -> Vec<u8> {
    let mut a = user_aad(0x05, user);
    a.extend_from_slice(conv);
    a.extend_from_slice(&seq.to_le_bytes());
    a.push(u8::from(key));
    a
}

/// Keys typed on a viewer for the PC that runs the conversation.
pub fn input_aad(user: &str, conv: &[u8; 16], seq: u64) -> Vec<u8> {
    let mut a = user_aad(0x06, user);
    a.extend_from_slice(conv);
    a.extend_from_slice(&seq.to_le_bytes());
    a
}

fn dk_aad(user: &str) -> Vec<u8> {
    let mut a = MAGIC.to_vec();
    a.push(0x03);
    a.extend_from_slice(user.as_bytes());
    a
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("OS random source");
    b
}

fn encrypt(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("32-byte key");
    let nonce: [u8; NONCE] = random();
    let ct = cipher
        .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad })
        .expect("in-memory encryption");
    let mut out = Vec::with_capacity(NONCE + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

fn decrypt(key: &[u8; 32], data: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < NONCE + 16 {
        return Err("blob too short".into());
    }
    let cipher = XChaCha20Poly1305::new_from_slice(key).map_err(|_| "bad key")?;
    let nonce: [u8; NONCE] = data[..NONCE].try_into().expect("24 bytes");
    cipher
        .decrypt(&XNonce::from(nonce), Payload { msg: &data[NONCE..], aad })
        .map_err(|_| "authentication failed".to_string())
}

pub fn wrap_dk(kek: &[u8; 32], dk: &[u8; 32], user: &str) -> Vec<u8> {
    encrypt(kek, dk, &dk_aad(user))
}

pub fn unwrap_dk(kek: &[u8; 32], wrapped: &[u8], user: &str) -> Result<[u8; 32], String> {
    let mut plain = decrypt(kek, wrapped, &dk_aad(user)).map_err(|_| "wrong password".to_string())?;
    let dk: Result<[u8; 32], _> = plain.as_slice().try_into();
    plain.zeroize();
    dk.map_err(|_| "bad key length".to_string())
}

/// Body: "DWS1" | nonce | XChaCha20-Poly1305(zstd level 3 of the plain text).
pub fn seal(dk: &[u8; 32], plain: &[u8], aad: &[u8]) -> Vec<u8> {
    let packed = zstd::bulk::compress(plain, 3).expect("in-memory compression");
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&encrypt(dk, &packed, aad));
    out
}

pub fn open(dk: &[u8; 32], body: &[u8], aad: &[u8], max: usize) -> Result<Vec<u8>, String> {
    let rest = body.strip_prefix(MAGIC.as_slice()).ok_or("bad magic")?;
    let packed = decrypt(dk, rest, aad)?;
    zstd::bulk::decompress(&packed, max).map_err(|e| e.to_string())
}

pub fn open_chunk(dk: &[u8; 32], body: &[u8], user: &str, conv: &[u8; 16], generation: u32, off: u64, len: u32) -> Result<Vec<u8>, String> {
    let plain = open(dk, body, &chunk_aad(user, conv, generation, off, len), CHUNK_MAX)?;
    if plain.len() != len as usize {
        return Err("chunk length mismatch".into());
    }
    Ok(plain)
}

pub fn seal_tabs(dk: &[u8; 32], text: &str, user: &str, version: u64) -> Vec<u8> {
    seal(dk, text.as_bytes(), &tabs_aad(user, version))
}

pub fn open_tabs(dk: &[u8; 32], body: &[u8], user: &str, version: u64) -> Result<String, String> {
    let plain = open(dk, body, &tabs_aad(user, version), TABS_MAX)?;
    String::from_utf8(plain).map_err(|_| "tabs blob is not UTF-8".to_string())
}

pub fn seal_settings(dk: &[u8; 32], text: &str, user: &str, version: u64) -> Vec<u8> {
    seal(dk, text.as_bytes(), &settings_aad(user, version))
}

pub fn open_settings(dk: &[u8; 32], body: &[u8], user: &str, version: u64) -> Result<String, String> {
    let plain = open(dk, body, &settings_aad(user, version), 64 << 10)?;
    String::from_utf8(plain).map_err(|_| "settings blob is not UTF-8".to_string())
}

/// Largest plain text of a live frame: a key frame with its scrollback.
pub const FRAME_MAX: usize = 8 << 20;
/// Largest plain text of a live input: a paste.
pub const INPUT_MAX: usize = 48 << 10;

pub fn seal_frame(dk: &[u8; 32], plain: &[u8], user: &str, conv: &[u8; 16], seq: u64, key: bool) -> Vec<u8> {
    seal(dk, plain, &frame_aad(user, conv, seq, key))
}

pub fn open_frame(dk: &[u8; 32], body: &[u8], user: &str, conv: &[u8; 16], seq: u64, key: bool) -> Result<Vec<u8>, String> {
    open(dk, body, &frame_aad(user, conv, seq, key), FRAME_MAX)
}

pub fn seal_input(dk: &[u8; 32], plain: &[u8], user: &str, conv: &[u8; 16], seq: u64) -> Vec<u8> {
    seal(dk, plain, &input_aad(user, conv, seq))
}

pub fn open_input(dk: &[u8; 32], body: &[u8], user: &str, conv: &[u8; 16], seq: u64) -> Result<Vec<u8>, String> {
    open(dk, body, &input_aad(user, conv, seq), INPUT_MAX)
}

/// "8-4-4-4-12" UUID text to its 16 bytes.
pub fn uuid_bytes(id: &str) -> Option<[u8; 16]> {
    uuid::Uuid::parse_str(id).ok().map(|u| *u.as_bytes())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Encrypts for the current Windows user (DPAPI).
#[cfg(windows)]
pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
    dpapi(plain, true)
}

#[cfg(windows)]
pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    dpapi(data, false)
}

/// Same-user protection, as DPAPI gives: the file is 0600 under ~/Library (0700). The Keychain
/// would ask again after every update of an ad-hoc signed app.
#[cfg(not(windows))]
pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
    Some(plain.to_vec())
}

#[cfg(not(windows))]
pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

#[cfg(windows)]
fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).ok()?,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: input points to live memory; DPAPI allocates output with LocalAlloc, freed below.
    unsafe {
        let ok = if protect {
            CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        };
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        LocalFree(output.pbData as _);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DK: [u8; 32] = [7; 32];
    const CONV: [u8; 16] = [9; 16];

    #[test]
    fn seal_open_round_trip() {
        let plain = b"{\"type\":\"user\"}\n".repeat(100);
        let body = seal(&DK, &plain, &chunk_aad("alice", &CONV, 2, 640, plain.len() as u32));
        let back = open_chunk(&DK, &body, "alice", &CONV, 2, 640, plain.len() as u32).unwrap();
        assert_eq!(back, plain);
        let tabs = seal_tabs(&DK, "active\t0\n", "alice", 5);
        assert_eq!(open_tabs(&DK, &tabs, "alice", 5).unwrap(), "active\t0\n");
        assert!(open_tabs(&DK, &tabs, "alice", 4).is_err());
    }

    #[test]
    fn open_fails_when_any_aad_field_changes() {
        let plain = b"line\n".to_vec();
        let n = plain.len() as u32;
        let body = seal(&DK, &plain, &chunk_aad("alice", &CONV, 1, 0, n));
        assert!(open_chunk(&DK, &body, "alice", &CONV, 1, 0, n).is_ok());
        assert!(open_chunk(&DK, &body, "bob", &CONV, 1, 0, n).is_err());
        assert!(open_chunk(&DK, &body, "alice", &[8; 16], 1, 0, n).is_err());
        assert!(open_chunk(&DK, &body, "alice", &CONV, 2, 0, n).is_err());
        assert!(open_chunk(&DK, &body, "alice", &CONV, 1, 5, n).is_err());
        assert!(open_chunk(&DK, &body, "alice", &CONV, 1, 0, n + 1).is_err());
        assert!(open_chunk(&[1; 32], &body, "alice", &CONV, 1, 0, n).is_err());
    }

    #[test]
    fn live_blobs_bind_seq_and_direction() {
        let dk = [3u8; 32];
        let conv = [9u8; 16];
        let f = seal_frame(&dk, b"screen", "alice", &conv, 7, true);
        assert_eq!(open_frame(&dk, &f, "alice", &conv, 7, true).unwrap(), b"screen");
        assert!(open_frame(&dk, &f, "alice", &conv, 8, true).is_err());
        assert!(open_frame(&dk, &f, "alice", &conv, 7, false).is_err());
        assert!(open_input(&dk, &f, "alice", &conv, 7).is_err());
        let i = seal_input(&dk, b"y", "alice", &conv, 7);
        assert_eq!(open_input(&dk, &i, "alice", &conv, 7).unwrap(), b"y");
        assert!(open_input(&dk, &i, "alice", &[8u8; 16], 7).is_err());
        assert!(open_frame(&dk, &i, "alice", &conv, 7, false).is_err());
    }

    #[test]
    fn settings_and_tabs_blobs_do_not_swap() {
        let dk = [9u8; 32];
        let s = seal_settings(&dk, "theme = Abyss
", "u", 1);
        assert_eq!(open_settings(&dk, &s, "u", 1).unwrap(), "theme = Abyss
");
        assert!(open_tabs(&dk, &s, "u", 1).is_err());
        assert!(open_settings(&dk, &s, "u", 2).is_err());
        assert!(open_settings(&dk, &seal_tabs(&dk, "x", "u", 1), "u", 1).is_err());
    }

    #[test]
    fn kdf_vector_is_frozen() {
        let server: [u8; 16] = std::array::from_fn(|i| i as u8);
        let keys = derive(b"correct horse", &server, "Alice").unwrap();
        assert_eq!(hex(&keys.auth), "3a9507103bd68bc7f8bb3f682eebf17758df2cea05fc4ebe24a2c44e85336103");
        let again = derive(b"correct horse", &server, "alice").unwrap();
        assert_eq!(keys.auth, again.auth);
        assert_ne!(keys.auth, keys.kek);
        let other = derive(b"correct horse", &[0xff; 16], "alice").unwrap();
        assert_ne!(keys.auth, other.auth);
    }

    #[test]
    fn wrap_unwrap_dk() {
        let keys = derive(b"pw", &[1; 16], "u").unwrap();
        let wrapped = wrap_dk(&keys.kek, &DK, "u");
        assert_eq!(wrapped.len(), 24 + 32 + 16);
        assert_eq!(unwrap_dk(&keys.kek, &wrapped, "u").unwrap(), DK);
        let wrong = derive(b"px", &[1; 16], "u").unwrap();
        assert!(unwrap_dk(&wrong.kek, &wrapped, "u").is_err());
        assert!(unwrap_dk(&keys.kek, &wrapped, "v").is_err());
    }

    #[test]
    fn hex_round_trip_and_dpapi() {
        assert_eq!(unhex(&hex(&[0, 255, 16])).unwrap(), vec![0, 255, 16]);
        assert!(unhex("0g").is_none());
        let p = protect(b"secret").unwrap();
        assert_eq!(unprotect(&p).unwrap(), b"secret");
    }
}
