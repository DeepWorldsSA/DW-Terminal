// Updates from the GitHub releases. An installed copy downloads the setup and runs it silently;
// a portable copy only reports the new version.
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use winit::event_loop::EventLoopProxy;

use crate::session::UserEvent;

const REPO: &str = "DeepWorldsSA/DW-Terminal";
const ASSET: &str = "DW-Terminal-Setup.exe";
pub const RELEASES: &str = "https://github.com/DeepWorldsSA/DW-Terminal/releases/latest";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct Found {
    /// Release tag, such as "v0.2.0".
    pub version: String,
    /// True when the new version is installed and a restart applies it.
    pub installed: bool,
}

/// The exe the setup installs: %LOCALAPPDATA%\Programs\DW Terminal\dw-terminal.exe.
pub fn installed_exe() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").join("DW Terminal").join("dw-terminal.exe"))
}

fn is_installed() -> bool {
    let dir = |p: PathBuf| p.parent().and_then(|d| d.canonicalize().ok());
    match (std::env::current_exe().ok().and_then(dir), installed_exe().and_then(dir)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Checks 20 s after start, then every 6 hours, until it finds a new version.
pub fn spawn(proxy: EventLoopProxy<UserEvent>) {
    let _ = std::thread::Builder::new().name("update".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        loop {
            if let Some(found) = check() {
                let _ = proxy.send_event(UserEvent::Update(found));
                return;
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        }
    });
}

fn check() -> Option<Found> {
    let tag = latest_tag()?;
    if version(&tag)? <= version(env!("CARGO_PKG_VERSION"))? {
        return None;
    }
    if !is_installed() {
        return Some(Found { version: tag, installed: false });
    }
    let setup = std::env::temp_dir().join(format!("DW-Terminal-Setup-{tag}.exe"));
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{ASSET}");
    let ok = curl(&["-sfL", "--max-time", "600", "-o"]).arg(&setup).arg(&url).status().is_ok_and(|s| s.success());
    let bytes = std::fs::read(&setup).unwrap_or_default();
    // A real setup is a PE file of several MB; anything else is an error page.
    let valid = ok && bytes.len() > 1_000_000 && bytes.starts_with(b"MZ");
    let installed = valid
        && Command::new(&setup)
            .arg("/S")
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&setup);
    installed.then_some(Found { version: tag, installed: true })
}

/// Tag of the latest release, read from the redirect of /releases/latest (no API rate limit).
fn latest_tag() -> Option<String> {
    let out = curl(&["-s", "--max-time", "20", "-o", "NUL", "-w", "%{redirect_url}", RELEASES]).output().ok()?;
    let url = String::from_utf8(out.stdout).ok()?;
    let tag = url.trim().rsplit_once("/tag/")?.1.to_string();
    tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-').then_some(tag)
}

fn curl(args: &[&str]) -> Command {
    let exe = std::env::var_os("SystemRoot").map_or(PathBuf::from("curl.exe"), |r| PathBuf::from(r).join("System32").join("curl.exe"));
    let mut c = Command::new(exe);
    c.args(args).stdin(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW);
    c
}

/// "v1.2.3" -> [1, 2, 3].
fn version(s: &str) -> Option<Vec<u32>> {
    s.trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect()
}

/// Saves nothing itself: the caller saves the sessions, then this starts the new version.
pub fn restart() {
    let Some(exe) = installed_exe() else { return };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut c = Command::new(exe);
    c.args(args);
    if let Ok(dir) = std::env::current_dir() {
        c.current_dir(dir);
    }
    let _ = c.spawn();
}
