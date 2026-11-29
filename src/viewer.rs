//! Built-in viewer for artifacts and local HTML pages: a WebView2 panel on the right of the terminal,
//! under a header that DW draws itself. The WebView starts on first use and lives on, hidden, after close.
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
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewerHit {
    Back,
    Reload,
    Browser,
    Close,
    Resize,
    Header,
}

pub struct Viewer {
    context: WebContext,
    view: Option<WebView>,
    pub open: bool,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// Panel width in logical px.
    pub width: f32,
}

/// URL the viewer shows for a link: claude.ai artifacts and local HTML files. None = the browser keeps it.
pub fn viewable(link: &str) -> Option<String> {
    if link.starts_with("https://") && link.contains("claude.ai/") && link.contains("/artifact") {
        return Some(link.to_string());
    }
    let lower = link.to_ascii_lowercase();
    if (lower.ends_with(".html") || lower.ends_with(".htm")) && std::path::Path::new(link).is_file() {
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
            url: String::new(),
            title: String::new(),
            loading: false,
            width,
        }
    }

    /// Opens the panel on `url`. `body` is the WebView rect in physical px; `bg` paints it before the page.
    pub fn show(&mut self, window: &Window, proxy: &EventLoopProxy<UserEvent>, url: &str, body: Rect, bg: (u8, u8, u8)) {
        self.open = true;
        self.loading = true;
        if self.url != url {
            self.url = url.to_string();
            self.title.clear();
        }
        if let Some(view) = &self.view {
            let _ = view.load_url(url);
            let _ = view.set_visible(true);
            self.set_bounds(body);
            return;
        }
        let (title_proxy, load_proxy) = (proxy.clone(), proxy.clone());
        let built = WebViewBuilder::new_with_web_context(&mut self.context)
            .with_url(url)
            .with_bounds(bounds(body))
            .with_background_color((bg.0, bg.1, bg.2, 255))
            .with_focused(false)
            .with_document_title_changed_handler(move |t| {
                let _ = title_proxy.send_event(UserEvent::Viewer(ViewerEvent::Title(t)));
            })
            .with_on_page_load_handler(move |event, url| {
                let started = matches!(event, PageLoadEvent::Started);
                let _ = load_proxy.send_event(UserEvent::Viewer(ViewerEvent::Loading(started, url)));
            })
            // Pop-ups and target=_blank links go to the system browser.
            .with_new_window_req_handler(|url, _| {
                crate::annotate::open_url(&url);
                NewWindowResponse::Deny
            })
            .build_as_child(window);
        match built {
            Ok(view) => self.view = Some(view),
            Err(e) => {
                crate::log_line(&format!("viewer: {e}"));
                self.open = false;
                crate::annotate::open_url(url);
            }
        }
    }

    /// Hides the panel; the page and the sign-in stay for the next open.
    pub fn hide(&mut self) {
        self.open = false;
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

    /// Gives the keyboard back to the terminal.
    pub fn focus_parent(&self) {
        if let Some(view) = self.view.as_ref().filter(|_| self.open) {
            let _ = view.focus_parent();
        }
    }

    pub fn on_event(&mut self, e: ViewerEvent) {
        match e {
            ViewerEvent::Title(t) => self.title = t,
            ViewerEvent::Loading(started, url) => {
                self.loading = started;
                if !url.is_empty() {
                    self.url = url;
                }
            }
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
    buttons: [Rect; 4],
}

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
        let buttons = [
            [x + pad, by, b, b],
            [x + pad + b + (2.0 * s).round(), by, b, b],
            [right - 2.0 * b - (2.0 * s).round(), by, b, b],
            [right - b, by, b, b],
        ];
        let hw = (HANDLE * s).round();
        Self { s, panel, header, body, handle: [x - hw * 0.5, top, hw, h - top], buttons }
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<ViewerHit> {
        if inside(self.handle, x, y) {
            return Some(ViewerHit::Resize);
        }
        let names = [ViewerHit::Back, ViewerHit::Reload, ViewerHit::Browser, ViewerHit::Close];
        if let Some(i) = self.buttons.iter().position(|b| inside(*b, x, y)) {
            return Some(names[i]);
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

    let icons = ['←', '↻', '↗', '✕'];
    let names = [ViewerHit::Back, ViewerHit::Reload, ViewerHit::Browser, ViewerHit::Close];
    for (i, b) in l.buttons.iter().enumerate() {
        let hot = hover == Some(names[i]);
        if hot {
            out.push(rounded(*b, (6.0 * s).round(), alpha(fg, 0.10)));
        }
        glyph_centered(out, glyphs, *b, icons[i], alpha(fg, if hot { 0.95 } else { 0.6 }), 0);
    }
    let ch = glyphs.cell_h;
    let tx = l.buttons[1][0] + l.buttons[1][2] + (10.0 * s).round();
    let room = l.buttons[2][0] - (10.0 * s).round() - tx;
    let ty = h[1] + ((h[3] - ch) * 0.5).round();
    let label = v.label();
    let shown = if label.is_empty() { "Viewer".to_string() } else { label };
    text(out, glyphs, tx, ty, &shown, alpha(fg, 0.85), room, STYLE_BOLD);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewable_links() {
        let a = "https://claude.ai/code/artifact/0b8f2c";
        assert_eq!(viewable(a).as_deref(), Some(a));
        assert_eq!(viewable("https://example.com/page"), None);
        assert_eq!(viewable(r"C:\nowhere\missing.html"), None);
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
        let close = l.buttons[3];
        assert_eq!(l.hit(close[0] + 2.0, close[1] + 2.0), Some(ViewerHit::Close));
        assert_eq!(l.hit(1300.0, l.header[1] + 3.0), Some(ViewerHit::Header));
        assert_eq!(l.hit(1300.0, 500.0), None);
    }
}
