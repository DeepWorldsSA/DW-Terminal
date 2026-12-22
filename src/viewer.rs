//! Built-in viewer for artifacts and local HTML pages: a WebView2 panel on the right of the terminal,
//! under a header that DW draws itself. The WebView starts on first use and lives on, hidden, after close.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use winit::event_loop::EventLoopProxy;
use winit::window::Window;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

use crate::font::{GlyphCache, STYLE_BOLD};
use crate::renderer::Instance;
use crate::session::UserEvent;
use crate::theme::{FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, glyph_centered, inside, rect, rounded, text};

/// Panel width bounds in logical px; the terminal keeps at least TERMINAL_MIN.
pub const MIN_WIDTH: f32 = 320.0;
pub const TERMINAL_MIN: f32 = 420.0;
/// Width of the drag handle on the left edge of the panel, in logical px.
const HANDLE: f32 = 6.0;

/// What the WebView reports, through the event loop.
#[derive(Debug, Clone)]
pub enum ViewerEvent {
    Title(String),
    Loading(bool, String),
    /// Ctrl+click in the page: full screen on or off.
    ToggleFull,
    /// Escape in the page.
    LeaveFull,
}

/// Reports Ctrl+click and Escape. An artifact runs in a cross-origin iframe without the IPC of DW:
/// each frame posts to the top one, which forwards. Links and controls keep their own Ctrl+click.
/// wry drops the IPC of file:/// pages: they start a navigation that DW cancels.
const FULL_SCRIPT: &str = r#"(() => {
  const send = (m) => window.top.postMessage({ dwViewer: m }, "*");
  if (window === window.top) {
    window.addEventListener("message", (e) => {
      const m = e.data && e.data.dwViewer;
      if (m !== "toggle-full" && m !== "leave-full") return;
      if (location.protocol === "file:") location.href = "dw-viewer:" + m;
      else window.ipc.postMessage(m);
    });
  }
  window.addEventListener("click", (e) => {
    if (!e.isTrusted || e.button !== 0 || !(e.ctrlKey || e.metaKey)) return;
    const control = "a[href], button, input, textarea, select, label, summary, [contenteditable]";
    if (e.composedPath().some((n) => n instanceof Element && n.matches(control))) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    send("toggle-full");
  }, true);
  window.addEventListener("keydown", (e) => {
    if (e.isTrusted && e.key === "Escape" && !e.defaultPrevented) send("leave-full");
  });
})();"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewerHit {
    Back,
    Reload,
    Lock,
    Browser,
    Close,
    Resize,
    Header,
}

pub struct Viewer {
    context: WebContext,
    view: Option<WebView>,
    pub open: bool,
    /// Locked: the panel stays on screen for every tab, and follows the session that opened it.
    pub locked: bool,
    /// The page covers the whole window, which is full screen.
    pub full: bool,
    /// Address of the page on screen; `requested` is the one DW asked for.
    pub url: String,
    pub requested: String,
    pub title: String,
    pub loading: bool,
    /// Panel width in logical px.
    pub width: f32,
    /// Paint color before the page, from the theme of the last open.
    pub bg: (u8, u8, u8),
    /// Local page on screen and its last write time.
    stamp: Option<(PathBuf, SystemTime)>,
    reloaded_at: Option<Instant>,
}

/// Two reloads of the same page keep at least this gap.
const RELOAD_GAP: Duration = Duration::from_millis(1500);
/// Page of a WebView started before its first open.
const BLANK: &str = "about:blank";

/// Message of FULL_SCRIPT.
fn full_event(message: &str) -> Option<ViewerEvent> {
    match message {
        "toggle-full" => Some(ViewerEvent::ToggleFull),
        "leave-full" => Some(ViewerEvent::LeaveFull),
        _ => None,
    }
}

/// Cheap test before `viewable`: artifacts and links that end in .html.
pub fn candidate(link: &str) -> bool {
    let lower = link.to_ascii_lowercase();
    (lower.contains("claude.ai/") && lower.contains("/artifact")) || lower.ends_with(".html") || lower.ends_with(".htm")
}

/// Local path of a file:/// address, with the %XX escapes decoded.
fn file_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file:///")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Artifact links one session has shown, to tell a new one from an old one.
/// A link is known by its address and the text before it: the nearest text row above and
/// the start of its own row. The same address printed again in a new place counts as new.
#[derive(Default)]
pub struct Tracker {
    keys: HashSet<(String, String)>,
    cols: usize,
    seeded: bool,
    /// After a width change, until the app has printed its screen again at the new width.
    reflow_until: Option<Instant>,
}

/// Claude Code prints its whole screen again after a resize: links in new places are not new.
const REFLOW: Duration = Duration::from_millis(2500);

impl Tracker {
    /// Takes the links on the live screen, top to bottom, and returns the new ones.
    /// The first call only learns, and so do the calls for REFLOW after the width changes.
    pub fn update(&mut self, found: Vec<(String, String)>, cols: usize, now: Instant) -> Vec<String> {
        if self.keys.len() > 4000 {
            self.keys.clear();
            self.seeded = false;
        }
        if self.seeded && cols != self.cols {
            self.reflow_until = Some(now + REFLOW);
        }
        let learn = !self.seeded || self.reflow_until.is_some_and(|t| now < t);
        self.seeded = true;
        self.cols = cols;
        let mut fresh = Vec::new();
        for (url, context) in found {
            if self.keys.insert((url.clone(), context)) && !learn {
                fresh.push(url);
            }
        }
        fresh
    }
}

/// URL the viewer shows for a link: claude.ai artifacts and local HTML files. None = the browser keeps it.
pub fn viewable(link: &str) -> Option<String> {
    if link.starts_with("https://") && link.contains("claude.ai/") && link.contains("/artifact") {
        return Some(link.to_string());
    }
    let lower = link.to_ascii_lowercase();
    // WKWebView does not load file:// addresses by a plain request: on macOS the browser opens them.
    if cfg!(windows) && (lower.ends_with(".html") || lower.ends_with(".htm")) && std::path::Path::new(link).is_file() {
        return Some(format!("file:///{}", link.replace('\\', "/")));
    }
    None
}

impl Viewer {
    pub fn new(width: f32) -> Self {
        Self {
            context: WebContext::new(crate::config::data_dir().map(|d| d.join("WebView"))),
            view: None,
            open: false,
            locked: false,
            full: false,
            url: String::new(),
            requested: String::new(),
            title: String::new(),
            loading: false,
            width,
            bg: (0, 0, 0),
            stamp: None,
            reloaded_at: None,
        }
    }

    /// Reloads the page when its local file changed on disk. Returns true on a reload.
    pub fn poll_file(&mut self) -> bool {
        if !self.open {
            return false;
        }
        let Some(path) = file_path(&self.url) else {
            self.stamp = None;
            return false;
        };
        let Some(now) = modified(&path) else {
            return false;
        };
        let changed = matches!(&self.stamp, Some((p, t)) if *p == path && *t != now);
        self.stamp = Some((path, now));
        if changed {
            crate::log_line("viewer: page changed on disk");
            self.reload();
        }
        changed
    }

    /// Reloads the page after the session printed its address again, at most once per RELOAD_GAP.
    /// A page that still loads is not reloaded: the reload would cancel its first navigation.
    pub fn refresh(&mut self) {
        if self.loading || self.reloaded_at.is_some_and(|t| t.elapsed() < RELOAD_GAP) {
            return;
        }
        self.reloaded_at = Some(Instant::now());
        self.reload();
    }

    /// Starts the WebView, hidden, before the first open: WebView2 takes most of a second to start.
    pub fn warm(&mut self, window: &Window, proxy: &EventLoopProxy<UserEvent>) {
        if self.view.is_some() {
            return;
        }
        crate::log_line("viewer: warm");
        if let Err(e) = self.build(window, proxy, BLANK, [0.0, 0.0, 1.0, 1.0], false) {
            crate::log_line(&format!("viewer: {e}"));
        }
    }

    /// Opens the panel on `url`. `body` is the WebView rect in physical px; `bg` paints it before the page.
    pub fn show(&mut self, window: &Window, proxy: &EventLoopProxy<UserEvent>, url: &str, body: Rect, bg: (u8, u8, u8)) {
        self.open = true;
        self.loading = true;
        self.bg = bg;
        self.requested = url.to_string();
        // The page asked for now is fresh: the same address printed again just after does not reload it.
        self.reloaded_at = Some(Instant::now());
        if self.url != url {
            self.url = url.to_string();
            self.title.clear();
        }
        self.stamp = file_path(url).and_then(|p| modified(&p).map(|t| (p, t)));
        if let Some(view) = &self.view {
            let _ = view.set_background_color((bg.0, bg.1, bg.2, 255));
            let _ = view.load_url(url);
            let _ = view.set_visible(true);
            self.set_bounds(body);
            return;
        }
        if let Err(e) = self.build(window, proxy, url, body, true) {
            crate::log_line(&format!("viewer: {e}"));
            self.open = false;
            crate::annotate::open_url(url);
        }
    }

    fn build(&mut self, window: &Window, proxy: &EventLoopProxy<UserEvent>, url: &str, body: Rect, visible: bool) -> wry::Result<()> {
        let bg = self.bg;
        let (title_proxy, load_proxy, full_proxy, nav_proxy) = (proxy.clone(), proxy.clone(), proxy.clone(), proxy.clone());
        let view = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(url)
            .with_bounds(bounds(body))
            .with_visible(visible)
            .with_background_color((bg.0, bg.1, bg.2, 255))
            .with_focused(false)
            .with_document_title_changed_handler(move |t| {
                let _ = title_proxy.send_event(UserEvent::Viewer(ViewerEvent::Title(t)));
            })
            .with_on_page_load_handler(move |event, url| {
                let started = matches!(event, PageLoadEvent::Started);
                let _ = load_proxy.send_event(UserEvent::Viewer(ViewerEvent::Loading(started, url)));
            })
            .with_initialization_script_for_main_only(FULL_SCRIPT, false)
            .with_ipc_handler(move |req| {
                if let Some(event) = full_event(req.body()) {
                    let _ = full_proxy.send_event(UserEvent::Viewer(event));
                }
            })
            .with_navigation_handler(move |url| {
                let Some(message) = url.strip_prefix("dw-viewer:") else {
                    return true;
                };
                if let Some(event) = full_event(message) {
                    let _ = nav_proxy.send_event(UserEvent::Viewer(event));
                }
                false
            })
            // Pop-ups and target=_blank links go to the system browser.
            .with_new_window_req_handler(|url, _| {
                crate::annotate::open_url(&url);
                NewWindowResponse::Deny
            })
            .build_as_child(window)?;
        self.view = Some(view);
        Ok(())
    }

    /// Hides the panel; the page and the sign-in stay for the next open.
    pub fn hide(&mut self) {
        self.open = false;
        self.locked = false;
        self.loading = false;
        if let Some(view) = &self.view {
            let _ = view.set_visible(false);
            let _ = view.focus_parent();
        }
    }

    /// Hides the WebView without closing the panel, while an overlay (settings) covers it.
    pub fn cover(&self, covered: bool) {
        if let Some(view) = self.view.as_ref().filter(|_| self.open) {
            let _ = view.set_visible(!covered);
        }
    }

    pub fn set_bounds(&self, body: Rect) {
        if let Some(view) = &self.view {
            let _ = view.set_bounds(bounds(body));
        }
    }

    pub fn back(&self) {
        if let Some(view) = &self.view {
            let _ = view.evaluate_script("history.back()");
        }
    }

    pub fn reload(&mut self) {
        if let Some(view) = &self.view {
            self.loading = true;
            let _ = view.reload();
        }
    }

    /// Gives the keyboard to the page.
    pub fn focus(&self) {
        if let Some(view) = self.view.as_ref().filter(|_| self.open) {
            let _ = view.focus();
        }
    }

    /// Gives the keyboard back to the terminal.
    pub fn focus_parent(&self) {
        if let Some(view) = self.view.as_ref().filter(|_| self.open) {
            let _ = view.focus_parent();
        }
    }

    /// The blank page of `warm` reports nothing: it is not the page on screen.
    pub fn on_event(&mut self, e: ViewerEvent) {
        match e {
            ViewerEvent::Title(t) if t == BLANK || !self.open => {}
            ViewerEvent::Loading(_, url) if url == BLANK || !self.open => {}
            ViewerEvent::Title(t) => self.title = t,
            ViewerEvent::Loading(started, url) => {
                self.loading = started;
                if !url.is_empty() {
                    self.url = url;
                }
            }
            // The window changes too: main handles them.
            ViewerEvent::ToggleFull | ViewerEvent::LeaveFull => {}
        }
    }

    /// Text for the header: the page title, else the address without its scheme.
    pub fn label(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.trim().to_string();
        }
        let u = self.url.split_once("://").map_or(self.url.as_str(), |(_, rest)| rest);
        u.trim_end_matches('/').to_string()
    }
}

fn bounds(r: Rect) -> wry::Rect {
    wry::Rect {
        position: PhysicalPosition::new(r[0].round() as i32, r[1].round() as i32).into(),
        size: PhysicalSize::new(r[2].max(1.0).round() as u32, r[3].max(1.0).round() as u32).into(),
    }
}

/// Panel geometry in physical px.
pub struct Layout {
    s: f32,
    pub panel: Rect,
    pub header: Rect,
    pub body: Rect,
    handle: Rect,
    buttons: [Rect; 5],
}

const NAMES: [ViewerHit; 5] = [ViewerHit::Back, ViewerHit::Reload, ViewerHit::Lock, ViewerHit::Browser, ViewerHit::Close];

impl Layout {
    /// `x` is the left edge of the panel, `top` the bottom of the title strip.
    pub fn new(x: f32, top: f32, w: f32, h: f32, s: f32, cell_h: f32) -> Self {
        let header_h = (cell_h + 2.0 * (9.0 * s).round()).round();
        let panel = [x, top, w - x, h - top];
        let header = [x, top, w - x, header_h];
        let body = [x, top + header_h, w - x, h - top - header_h];
        let b = (header_h - 2.0 * (5.0 * s).round()).round();
        let pad = (6.0 * s).round();
        let by = top + ((header_h - b) * 0.5).round();
        let right = w - pad;
        let gap = (2.0 * s).round();
        let buttons = [
            [x + pad, by, b, b],
            [x + pad + b + gap, by, b, b],
            [right - 3.0 * b - 2.0 * gap, by, b, b],
            [right - 2.0 * b - gap, by, b, b],
            [right - b, by, b, b],
        ];
        let hw = (HANDLE * s).round();
        Self { s, panel, header, body, handle: [x - hw * 0.5, top, hw, h - top], buttons }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<ViewerHit> {
        if inside(self.handle, x, y) {
            return Some(ViewerHit::Resize);
        }
        if let Some(i) = self.buttons.iter().position(|b| inside(*b, x, y)) {
            return Some(NAMES[i]);
        }
        inside(self.header, x, y).then_some(ViewerHit::Header)
    }
}

/// Header: back and reload on the left, the page title, browser and close on the right,
/// a moving accent line while the page loads. `time` drives that line.
#[allow(clippy::too_many_arguments)]
pub fn draw(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, theme: &Theme, l: &Layout, v: &Viewer, hover: Option<ViewerHit>, accent: [f32; 4], time: f32) {
    let s = l.s;
    let fg = to_linear4(theme.colors[FOREGROUND], 1.0);
    let h = l.header;
    out.push(rect(l.panel, to_linear4(theme.panel, 1.0)));
    let line = s.max(1.0).round();
    // Divider with the terminal, brighter while the handle is under the mouse.
    let hot_edge = hover == Some(ViewerHit::Resize);
    out.push(rect([l.panel[0], l.panel[1], line, l.panel[3]], alpha(if hot_edge { accent } else { fg }, if hot_edge { 0.8 } else { 0.10 })));
    out.push(rect([h[0], h[1] + h[3] - line, h[2], line], alpha(fg, 0.08)));

    let icons = ['←', '↻', ' ', '↗', '✕'];
    for (i, b) in l.buttons.iter().enumerate() {
        let hot = hover == Some(NAMES[i]);
        let locked = NAMES[i] == ViewerHit::Lock && v.locked;
        if locked {
            out.push(rounded(*b, (6.0 * s).round(), alpha(accent, if hot { 0.26 } else { 0.16 })));
        } else if hot {
            out.push(rounded(*b, (6.0 * s).round(), alpha(fg, 0.10)));
        }
        let color = if locked { accent } else { alpha(fg, if hot { 0.95 } else { 0.6 }) };
        if NAMES[i] == ViewerHit::Lock {
            lock_icon(out, *b, s, v.locked, color);
        } else {
            glyph_centered(out, glyphs, *b, icons[i], color, 0);
        }
    }
    let ch = glyphs.cell_h;
    let tx = l.buttons[1][0] + l.buttons[1][2] + (10.0 * s).round();
    let room = l.buttons[2][0] - (10.0 * s).round() - tx;
    let ty = h[1] + ((h[3] - ch) * 0.5).round();
    // A button under the mouse says what it does in place of the title: the WebView would cover a tooltip below.
    if let Some(hint) = hover.and_then(|h| hint(h, v.locked)) {
        text(out, glyphs, tx, ty, hint, alpha(fg, 0.6), room, 0);
    } else {
        let label = v.label();
        let shown = if label.is_empty() { "Viewer".to_string() } else { label };
        text(out, glyphs, tx, ty, &shown, alpha(fg, 0.85), room, STYLE_BOLD);
    }

    if v.loading {
        // A short accent segment sweeping the bottom of the header.
        let seg = (h[2] * 0.25).round();
        let k = (time * 0.9).fract();
        let x = h[0] - seg + (h[2] + seg) * k;
        let x0 = x.max(h[0]);
        let x1 = (x + seg).min(h[0] + h[2]);
        if x1 > x0 {
            out.push(rect([x0, h[1] + h[3] - 2.0 * line, x1 - x0, 2.0 * line], alpha(accent, 0.9)));
        }
    }
}

fn hint(hit: ViewerHit, locked: bool) -> Option<&'static str> {
    Some(match hit {
        ViewerHit::Back => "Back",
        ViewerHit::Reload => "Reload",
        ViewerHit::Lock if locked => "Unlock: each tab shows its own page",
        ViewerHit::Lock => "Lock: keep this page on every tab",
        ViewerHit::Browser => "Open in the browser",
        ViewerHit::Close if cfg!(target_os = "macos") => "Close  (⌘⇧A)",
        ViewerHit::Close => "Close  (Ctrl+Shift+A)",
        ViewerHit::Resize | ViewerHit::Header => return None,
    })
}

/// Padlock drawn from rects: a body and a shackle, the shackle raised and open when unlocked.
fn lock_icon(out: &mut Vec<Instance>, b: Rect, s: f32, closed: bool, color: [f32; 4]) {
    let t = (1.5 * s).round().max(1.0);
    let bw = (b[2] * 0.42).round();
    let bh = (b[3] * 0.30).round();
    let x = (b[0] + (b[2] - bw) * 0.5).round();
    let y = (b[1] + b[3] * 0.50).round();
    out.push(rounded([x, y, bw, bh], (2.0 * s).round(), color));
    let sw = (bw * 0.64).round();
    let sh = (b[3] * 0.20).round();
    let sx = (x + (bw - sw) * 0.5).round();
    let lift = if closed { 0.0 } else { (2.5 * s).round() };
    let top = y - sh - lift;
    out.push(rect([sx, top, sw, t], color));
    out.push(rect([sx, top, t, sh + lift], color));
    // Open: the right leg stops short of the body.
    let right_h = if closed { sh } else { sh - lift.min(sh * 0.5) };
    out.push(rect([sx + sw - t, top, t, right_h], color));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewable_links() {
        let a = "https://claude.ai/code/artifact/0b8f2c";
        assert_eq!(viewable(a).as_deref(), Some(a));
        assert_eq!(viewable("https://example.com/page"), None);
        assert_eq!(viewable(r"C:\nowhere\missing.html"), None);
        if !cfg!(windows) {
            return;
        }
        let file = std::env::temp_dir().join("dwt_viewer_test.html");
        std::fs::write(&file, "<p>ok</p>").unwrap();
        let shown = viewable(&file.to_string_lossy()).expect("local page");
        assert!(shown.starts_with("file:///") && !shown.contains('\\'));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn header_buttons_and_handle() {
        let l = Layout::new(1000.0, 34.0, 1600.0, 900.0, 1.0, 20.0);
        assert_eq!(l.body[1], l.header[1] + l.header[3]);
        assert_eq!(l.hit(1000.0, 400.0), Some(ViewerHit::Resize));
        let close = l.buttons[4];
        assert_eq!(l.hit(close[0] + 2.0, close[1] + 2.0), Some(ViewerHit::Close));
        let lock = l.buttons[2];
        assert_eq!(l.hit(lock[0] + 2.0, lock[1] + 2.0), Some(ViewerHit::Lock));
        assert_eq!(l.hit(1300.0, l.header[1] + 3.0), Some(ViewerHit::Header));
        assert_eq!(l.hit(1300.0, 500.0), None);
    }

    #[test]
    fn tracker_reports_new_links_only() {
        let k = |u: &str, c: &str| (u.to_string(), c.to_string());
        let now = Instant::now();
        let mut t = Tracker::default();
        assert!(t.update(vec![k("a", "x")], 80, now).is_empty(), "first pass learns");
        assert!(t.update(vec![k("a", "x")], 80, now).is_empty());
        assert_eq!(t.update(vec![k("a", "x"), k("b", "y")], 80, now), vec!["b".to_string()]);
        // Same address, new place: printed again.
        assert_eq!(t.update(vec![k("a", "z")], 80, now), vec!["a".to_string()]);
        // Reflow: learn only, also when the app prints its screen again a moment later.
        assert!(t.update(vec![k("c", "w")], 100, now).is_empty());
        assert!(t.update(vec![k("c", "w2")], 100, now + Duration::from_millis(600)).is_empty());
        assert_eq!(t.update(vec![k("d", "v")], 100, now + REFLOW), vec!["d".to_string()]);
    }

    #[test]
    fn file_urls_decode() {
        assert_eq!(file_path("file:///C:/My%20Docs/r.html#top"), Some(PathBuf::from("C:/My Docs/r.html")));
        assert_eq!(file_path("https://claude.ai/x"), None);
        assert!(candidate("https://claude.ai/code/artifact/12") && candidate(r"C:\a\B.HTML") && !candidate("https://x.com"));
    }
}
