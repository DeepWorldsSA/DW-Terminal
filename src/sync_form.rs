//! Sign-in form of the conversation sync: a small WebView with embedded HTML, no remote page.
use serde_json::Value;
use winit::event_loop::EventLoopProxy;
use winit::window::Window;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};
use zeroize::{Zeroize, Zeroizing};

use crate::session::UserEvent;
use crate::ui::Rect;

/// Form size in logical px.
const WIDTH: f32 = 420.0;
const HEIGHT: f32 = 500.0;

pub enum Msg {
    Submit(Submit),
    Cancel,
}

pub struct Submit {
    pub url: String,
    pub user: String,
    pub password: Zeroizing<String>,
    pub invite: String,
    pub device: String,
}

pub struct Form {
    view: WebView,
    _context: WebContext,
    shown: std::cell::Cell<bool>,
}

/// Centered in a window of `w` x `h` physical px.
pub fn rect(w: f32, h: f32, s: f32) -> Rect {
    let fw = (WIDTH * s).min(w - 24.0 * s).max(1.0).round();
    let fh = (HEIGHT * s).min(h - 24.0 * s).max(1.0).round();
    [((w - fw) * 0.5).round(), ((h - fh) * 0.5).round(), fw, fh]
}

fn bounds(r: Rect) -> wry::Rect {
    wry::Rect {
        position: PhysicalPosition::new(r[0] as i32, r[1] as i32).into(),
        size: PhysicalSize::new(r[2] as u32, r[3] as u32).into(),
    }
}

fn parse(body: &mut String) -> Option<Msg> {
    let parsed = serde_json::from_str::<Value>(body);
    body.zeroize();
    let mut v = parsed.ok()?;
    if v["kind"] != "submit" {
        return Some(Msg::Cancel);
    }
    let password = match v.get_mut("password").map(Value::take) {
        Some(Value::String(s)) => Zeroizing::new(s),
        _ => Zeroizing::new(String::new()),
    };
    let field = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Some(Msg::Submit(Submit {
        url: field("url"),
        user: field("user"),
        password,
        invite: field("invite"),
        device: field("device"),
    }))
}

/// JSON string literal, safe inside a <script> element.
fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default().replace("</", "<\\/")
}

#[cfg(windows)]
fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// The name set in System Settings > General > Sharing.
#[cfg(not(windows))]
fn computer_name() -> String {
    std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

impl Form {
    pub fn open(window: &Window, proxy: &EventLoopProxy<UserEvent>, r: Rect, theme: &Colors) -> Option<Self> {
        let mut context = WebContext::new(crate::config::data_dir().map(|d| d.join("WebViewSync")));
        let device = computer_name();
        let html = HTML
            .replace("__BG__", &theme.bg)
            .replace("__FG__", &theme.fg)
            .replace("__ACCENT__", &theme.accent)
            .replace("__DEVICE__", &js(&device));
        let ipc_proxy = proxy.clone();
        let built = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(html)
            .with_bounds(bounds(r))
            .with_background_color(theme.bg_rgba)
            .with_visible(false)
            .with_focused(true)
            .with_on_page_load_handler({
                let proxy = proxy.clone();
                move |event, _| {
                    if matches!(event, PageLoadEvent::Finished) {
                        let _ = proxy.send_event(UserEvent::FormLoaded);
                    }
                }
            })
            .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                let mut body = req.into_body();
                if let Some(msg) = parse(&mut body) {
                    let _ = ipc_proxy.send_event(UserEvent::SyncForm(msg));
                }
            })
            .build_as_child(window);
        match built {
            Ok(view) => {
                // Shown even if the load event never comes.
                let late = proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    let _ = late.send_event(UserEvent::FormLoaded);
                });
                Some(Self { view, _context: context, shown: std::cell::Cell::new(false) })
            }
            Err(e) => {
                crate::log_line(&format!("sync form: {e}"));
                None
            }
        }
    }

    pub fn set_bounds(&self, r: Rect) {
        let _ = self.view.set_bounds(bounds(r));
    }

    /// Shows the form once its page is loaded, with the caret in the first field.
    pub fn show(&self) {
        if self.shown.replace(true) {
            return;
        }
        let _ = self.view.set_visible(true);
        let _ = self.view.focus();
        let _ = self.view.evaluate_script("document.querySelector('input')?.focus()");
    }

    pub fn error(&self, msg: &str) {
        let _ = self.view.evaluate_script(&format!("showError({})", js(msg)));
    }
}

/// CSS colors of the current theme.
pub struct Colors {
    /// The background as RGBA, painted by WebView2 before the page loads.
    pub bg_rgba: (u8, u8, u8, u8),
    pub bg: String,
    pub fg: String,
    pub accent: String,
}

const HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
<style>
* { box-sizing: border-box; }
html, body { margin: 0; height: 100%; background: __BG__; color: __FG__; font: 13px "Segoe UI", sans-serif; }
form { padding: 20px 22px; display: flex; flex-direction: column; gap: 9px; height: 100%; }
h1 { font-size: 16px; margin: 0 0 6px; font-weight: 600; }
label { font-size: 11px; opacity: .6; margin-top: 4px; }
input { background: rgba(127,127,127,.12); color: inherit; border: 1px solid rgba(127,127,127,.25); border-radius: 6px; padding: 7px 9px; font: inherit; outline: none; }
input:focus { border-color: __ACCENT__; }
.hint { font-size: 11px; opacity: .5; }
.row { display: flex; gap: 8px; justify-content: flex-end; margin-top: auto; }
button { border: 0; border-radius: 6px; padding: 7px 14px; font: inherit; cursor: pointer; background: rgba(127,127,127,.18); color: inherit; }
button.go { background: __ACCENT__; color: #fff; font-weight: 600; }
button:disabled { opacity: .5; cursor: default; }
#err { color: #e8826f; min-height: 16px; font-size: 12px; }
</style></head><body>
<form id="f" autocomplete="off">
<h1>Sync conversations</h1>
<label for="url">Server</label><input id="url" placeholder="https://sync.example.com" spellcheck="false">
<label for="user">Username</label><input id="user" spellcheck="false">
<label for="pw">Password</label><input id="pw" type="password" autocomplete="off">
<label for="invite">Invite code</label><input id="invite" spellcheck="false">
<div class="hint">First sign-in: paste the invite code and choose a new password. Later: leave it empty.</div>
<label for="device">Device name</label><input id="device" spellcheck="false">
<div id="err"></div>
<div class="row"><button type="button" id="cancel">Cancel</button><button class="go" id="go">Sign in</button></div>
</form>
<script>
const $ = id => document.getElementById(id);
$("device").value = __DEVICE__;
$("url").focus();
function showError(m) { $("err").textContent = m; $("go").disabled = false; $("go").textContent = "Sign in"; $("pw").focus(); }
$("cancel").onclick = () => window.ipc.postMessage(JSON.stringify({ kind: "cancel" }));
document.addEventListener("keydown", e => { if (e.key === "Escape") $("cancel").click(); });
$("f").onsubmit = e => {
  e.preventDefault();
  $("err").textContent = "";
  $("go").disabled = true;
  $("go").textContent = "Signing in…";
  window.ipc.postMessage(JSON.stringify({ kind: "submit", url: $("url").value.trim(), user: $("user").value.trim(),
    password: $("pw").value, invite: $("invite").value.trim(), device: $("device").value.trim() }));
  $("pw").value = "";
};
</script></body></html>"#;
