// Plan usage for the mode bar chip. Source: the endpoint behind Claude Code's /usage, polled every
// 5 minutes with the user's Claude OAuth token, plus the usage notices Claude prints.
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use winit::event_loop::EventLoopProxy;

use crate::session::UserEvent;

const URL: &str = "https://api.anthropic.com/api/oauth/usage";
const POLL: Duration = Duration::from_secs(5 * 60);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The setting: when false, the poll thread stays idle and sends nothing.
pub static ENABLED: AtomicBool = AtomicBool::new(true);

/// Utilization in percent of the 5-hour session window and of the weekly window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub session: Option<u32>,
    pub weekly: Option<u32>,
}

impl Usage {
    /// "5h 23% · week 93%".
    pub fn label(&self) -> Option<String> {
        let parts: Vec<String> = [("5h", self.session), ("week", self.weekly)]
            .iter()
            .filter_map(|(name, p)| p.map(|p| format!("{name} {p}%")))
            .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    pub fn peak(&self) -> u32 {
        self.session.unwrap_or(0).max(self.weekly.unwrap_or(0))
    }

    /// Takes the numbers of a notice such as "You've used 90% of your weekly limit · resets Nov 30, 5pm".
    /// Returns false when the text is not a usage notice.
    pub fn merge_notice(&mut self, text: &str) -> bool {
        let Some((window, percent)) = parse_notice(text) else { return false };
        if window.contains("week") {
            self.weekly = Some(percent);
        } else {
            self.session = Some(percent);
        }
        true
    }
}

fn parse_notice(text: &str) -> Option<(String, u32)> {
    let rest = &text[text.find("used ")? + 5..];
    let pct_end = rest.find('%')?;
    let percent = rest[..pct_end].trim().parse().ok()?;
    let rest = rest[pct_end + 1..].trim_start().strip_prefix("of your ")?;
    Some((rest[..rest.find(" limit")?].trim().to_string(), percent))
}

/// Number after `"key":{..."utilization":` in the API answer; None when the window is null.
fn utilization(json: &str, key: &str) -> Option<u32> {
    let at = json.find(&format!("\"{key}\":{{"))?;
    let obj = &json[at..];
    let obj = &obj[..obj.find('}')?];
    let v = &obj[obj.find("\"utilization\":")? + 14..];
    let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
    v[..end].parse::<f32>().ok().map(|p| p.round() as u32)
}

fn parse_api(json: &str) -> Option<Usage> {
    let u = Usage { session: utilization(json, "five_hour"), weekly: utilization(json, "seven_day") };
    (u.session.is_some() || u.weekly.is_some()).then_some(u)
}

/// String value of `"key":"..."`.
fn string_field(json: &str, key: &str) -> Option<String> {
    let v = &json[json.find(&format!("\"{key}\":\""))? + key.len() + 4..];
    Some(v[..v.find('"')?].to_string())
}

fn number_field(json: &str, key: &str) -> Option<u64> {
    let v = &json[json.find(&format!("\"{key}\":"))? + key.len() + 3..];
    let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    v[..end].parse().ok()
}

fn credentials_file() -> Option<PathBuf> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".claude")))?;
    Some(dir.join(".credentials.json"))
}

/// The OAuth access token while it is valid. Claude Code refreshes it; this never does.
fn token() -> Option<String> {
    let json = std::fs::read_to_string(credentials_file()?).ok()?;
    let json = &json[json.find("\"claudeAiOauth\"")?..];
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    if number_field(json, "expiresAt").is_some_and(|exp| exp <= now_ms) {
        return None;
    }
    string_field(json, "accessToken").filter(|t| !t.is_empty())
}

fn fetch() -> Option<Usage> {
    let token = token()?;
    let curl = std::env::var_os("SystemRoot").map_or(PathBuf::from("curl.exe"), |r| PathBuf::from(r).join("System32").join("curl.exe"));
    // The token goes through stdin ("-H @-"): it never shows on a command line.
    let mut child = Command::new(curl)
        .args(["-s", "--max-time", "15", "-H", "@-", "-H", "anthropic-beta: oauth-2025-04-20", URL])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(format!("Authorization: Bearer {token}\n").as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    parse_api(&String::from_utf8_lossy(&out.stdout))
}

/// Polls 3 s after start, then every 5 minutes.
pub fn spawn(proxy: EventLoopProxy<UserEvent>) {
    let _ = std::thread::Builder::new().name("usage".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        loop {
            if ENABLED.load(Ordering::Relaxed)
                && let Some(u) = fetch()
                && proxy.send_event(UserEvent::Usage(u)).is_err()
            {
                return;
            }
            std::thread::sleep(POLL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_answer() {
        let json = r#"{"five_hour":{"utilization":23.0,"resets_at":"x"},"seven_day":{"utilization":92.6,"resets_at":"y"},"seven_day_opus":null}"#;
        let u = parse_api(json).expect("usage");
        assert_eq!(u, Usage { session: Some(23), weekly: Some(93) });
        assert_eq!(u.label().as_deref(), Some("5h 23% · week 93%"));
        assert_eq!(u.peak(), 93);
        assert_eq!(parse_api(r#"{"five_hour":null,"seven_day":null}"#), None);
    }

    #[test]
    fn credentials_fields() {
        let json = r#"{"claudeAiOauth":{"accessToken":"abc","refreshToken":"r","expiresAt":1764000000000}}"#;
        assert_eq!(string_field(json, "accessToken").as_deref(), Some("abc"));
        assert_eq!(number_field(json, "expiresAt"), Some(1764000000000));
    }

    #[test]
    fn notices() {
        let mut u = Usage::default();
        assert!(u.merge_notice("You've used 90% of your weekly limit · resets Nov 30, 5pm (Europe/Paris)"));
        assert!(!u.merge_notice("● high · /effort"));
        assert_eq!(u, Usage { session: None, weekly: Some(90) });
    }
}
