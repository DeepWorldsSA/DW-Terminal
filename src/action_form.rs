//! Editor of one action: a small WebView with embedded HTML, like the sync sign-in form.
use std::path::PathBuf;

use serde_json::{Value, json};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{NewWindowResponse, PageLoadEvent, WebContext, WebView, WebViewBuilder};

use crate::actions::{Action, Program, Target};
use crate::session::UserEvent;
use crate::sync_form::Colors;
use crate::ui::Rect;

const WIDTH: f32 = 460.0;
const HEIGHT: f32 = 560.0;

pub enum Msg {
    /// The edited action; `index` None adds it.
    Save { index: Option<usize>, action: Action },
    Delete(usize),
    Cancel,
}

pub struct Form {
    view: WebView,
    _context: WebContext,
    shown: std::cell::Cell<bool>,
}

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

fn parse(body: &str, index: Option<usize>) -> Msg {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return Msg::Cancel };
    let field = |k: &str| v[k].as_str().unwrap_or("").to_string();
    match v["kind"].as_str() {
        Some("delete") => index.map_or(Msg::Cancel, Msg::Delete),
        Some("save") => {
            let cwd = field("cwd").trim().to_string();
            Msg::Save {
                index,
                action: Action {
                    name: field("name").trim().to_string(),
                    color: v["color"].as_u64().unwrap_or(0) as usize % crate::theme::TAB_COLORS.len(),
                    target: if field("target") == "current" { Target::Current } else { Target::NewTab },
                    program: if field("program") == "powershell" { Program::PowerShell } else { Program::Claude },
                    cwd: (!cwd.is_empty()).then(|| PathBuf::from(cwd)),
                    command: field("command"),
                },
            }
        }
        _ => Msg::Cancel,
    }
}

/// JSON value, safe inside a <script> element.
fn js(v: &Value) -> String {
    v.to_string().replace("</", "<\\/")
}

impl Form {
    /// `index`: the action edited, None for a new one.
    pub fn open(window: &Window, proxy: &EventLoopProxy<UserEvent>, r: Rect, theme: &Colors, index: Option<usize>, action: &Action) -> Option<Self> {
        let mut context = WebContext::new(crate::config::data_dir().map(|d| d.join("WebViewSync")));
        let swatches: Vec<String> = crate::theme::TAB_COLORS.iter().map(|c| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)).collect();
        let data = json!({
            "editing": index.is_some(),
            "name": action.name,
            "color": action.color,
            "target": if action.target == Target::Current { "current" } else { "new" },
            "program": if action.program == Program::PowerShell { "powershell" } else { "claude" },
            "cwd": action.cwd.as_ref().map_or(String::new(), |p| p.to_string_lossy().to_string()),
            "command": action.command,
            "swatches": swatches,
        });
        let html = HTML
            .replace("__BG__", &theme.bg)
            .replace("__FG__", &theme.fg)
            .replace("__ACCENT__", &theme.accent)
            .replace("__SHELL__", crate::actions::SHELL_NAME)
            .replace("__SHELL_LOWER__", if cfg!(windows) { "PowerShell" } else { "the shell" })
            .replace("__DATA__", &js(&data));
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
                let _ = ipc_proxy.send_event(UserEvent::ActionForm(parse(req.body(), index)));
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
                crate::log_line(&format!("action form: {e}"));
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
}

const HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'">
<style>
* { box-sizing: border-box; }
html, body { margin: 0; height: 100%; background: __BG__; color: __FG__; font: 13px "Segoe UI", sans-serif; }
form { padding: 20px 22px; display: flex; flex-direction: column; gap: 8px; height: 100%; }
h1 { font-size: 16px; margin: 0 0 6px; font-weight: 600; }
label, .label { font-size: 11px; opacity: .6; margin-top: 4px; }
input, textarea { background: rgba(127,127,127,.12); color: inherit; border: 1px solid rgba(127,127,127,.25); border-radius: 6px; padding: 7px 9px; font: inherit; outline: none; }
textarea { font-family: "Cascadia Mono", Consolas, monospace; font-size: 12px; min-height: 76px; resize: vertical; }
input:focus, textarea:focus { border-color: __ACCENT__; }
.hint { font-size: 11px; opacity: .5; }
.seg { display: flex; gap: 6px; }
.seg button { flex: 1; }
.seg button.on { background: __ACCENT__; color: #fff; font-weight: 600; }
.swatches { display: flex; gap: 8px; }
.sw { width: 24px; height: 24px; border-radius: 50%; padding: 0; border: 2px solid transparent; }
.sw.on { border-color: __FG__; }
.row { display: flex; gap: 8px; justify-content: flex-end; margin-top: auto; }
.row .left { margin-right: auto; }
button { border: 0; border-radius: 6px; padding: 7px 14px; font: inherit; cursor: pointer; background: rgba(127,127,127,.18); color: inherit; }
button.go { background: __ACCENT__; color: #fff; font-weight: 600; }
button.danger { color: #e8826f; }
#err { color: #e8826f; min-height: 16px; font-size: 12px; }
</style></head><body>
<form id="f" autocomplete="off">
<h1 id="title">New action</h1>
<label for="name">Name</label><input id="name" spellcheck="false" placeholder="Commit and report">
<span class="label">Color</span><div class="swatches" id="swatches"></div>
<span class="label">Run in</span>
<div class="seg" id="target"><button type="button" data-v="new">New tab</button><button type="button" data-v="current">Current tab</button></div>
<div id="programBox">
<span class="label">Program of the new tab</span>
<div class="seg" id="program"><button type="button" data-v="claude">Claude</button><button type="button" data-v="powershell">__SHELL__</button></div>
</div>
<label for="command">Command</label><textarea id="command" spellcheck="false"></textarea>
<div class="hint" id="cmdHint"></div>
<div id="cwdBox"><label for="cwd">Folder</label><input id="cwd" spellcheck="false" placeholder="Empty: the Claude folder of the settings" style="width:100%"></div>
<div id="err"></div>
<div class="row"><button type="button" id="del" class="danger left">Delete</button><button type="button" id="cancel">Cancel</button><button class="go" id="go">Save</button></div>
</form>
<script>
const $ = id => document.getElementById(id);
const d = __DATA__;
let color = d.color, target = d.target, program = d.program;
$("title").textContent = d.editing ? "Edit action" : "New action";
$("del").style.visibility = d.editing ? "visible" : "hidden";
$("name").value = d.name; $("command").value = d.command; $("cwd").value = d.cwd;
d.swatches.forEach((c, i) => {
  const b = document.createElement("button");
  b.type = "button"; b.className = "sw"; b.style.background = c; b.setAttribute("aria-label", "Color " + (i + 1));
  b.onclick = () => { color = i; paint(); };
  $("swatches").appendChild(b);
});
function seg(id, get, set) {
  for (const b of $(id).children) b.onclick = () => { set(b.dataset.v); paint(); };
}
seg("target", () => target, v => target = v);
seg("program", () => program, v => program = v);
function paint() {
  [...$("swatches").children].forEach((b, i) => b.classList.toggle("on", i === color));
  for (const b of $("target").children) b.classList.toggle("on", b.dataset.v === target);
  for (const b of $("program").children) b.classList.toggle("on", b.dataset.v === program);
  const fresh = target === "new";
  $("programBox").style.display = fresh ? "" : "none";
  $("cwdBox").style.display = fresh ? "" : "none";
  $("cmdHint").textContent = !fresh ? "Typed into the current tab, then Enter."
    : program === "claude" ? "The first prompt of the new Claude session, e.g. /commit-and-report."
    : "Run once by __SHELL_LOWER__; the shell stays open.";
}
paint();
$("name").focus();
$("cancel").onclick = () => window.ipc.postMessage(JSON.stringify({ kind: "cancel" }));
$("del").onclick = () => window.ipc.postMessage(JSON.stringify({ kind: "delete" }));
document.addEventListener("keydown", e => { if (e.key === "Escape") $("cancel").click(); });
$("f").onsubmit = e => {
  e.preventDefault();
  if (!$("name").value.trim()) { $("err").textContent = "Enter a name."; $("name").focus(); return; }
  if (!$("command").value.trim()) { $("err").textContent = "Enter a command."; $("command").focus(); return; }
  window.ipc.postMessage(JSON.stringify({ kind: "save", name: $("name").value, color, target, program,
    cwd: $("cwd").value, command: $("command").value }));
};
</script></body></html>"#;
