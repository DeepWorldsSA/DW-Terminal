#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod action_form;
mod actions;
mod annotate;
mod boxdraw;
mod choices;
mod chrome;
mod config;
mod dwrite;
mod font;
mod git;
mod hook;
mod input;
mod keep;
mod launcher;
mod live;
mod menu;
mod mirror;
mod persist;
mod process;
mod queued;
mod quick;
mod renderer;
mod session;
mod settings;
mod sound;
mod sidebar;
mod sync;
mod sync_crypto;
mod sync_form;
mod tables;
mod theme;
mod ui;
mod update;
mod usage;
mod viewer;
#[cfg(windows)]
mod visibility;

use std::sync::Arc;
use std::time::{Duration, Instant};

use alacritty_terminal::event::Event as TermEvent;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
#[cfg(target_os = "macos")]
use winit::platform::macos::WindowAttributesExtMacOS;
#[cfg(windows)]
use winit::platform::windows::WindowAttributesExtWindows;
use winit::window::{CursorIcon, Window, WindowId};

use font::{GlyphCache, STYLE_BOLD, STYLE_ITALIC};
use renderer::{Globals, Instance, KIND_COLOR, KIND_CURSOR, KIND_MASK, KIND_RECT, Renderer};
use session::{Proxy, Session, UserEvent, window_size};
use sidebar::{Hit, Mark, Place, Row, Status, TabView};
use theme::{BACKGROUND, TAB_COLORS, Theme, to_linear4};

const PADDING: f32 = 12.0;
/// Finished-task highlight of a background tab: a fast rise, then a slow fade.
const FLASH_IN: f32 = 0.07;
const FLASH_DECAY: f32 = 0.9;
const FLASH_END: f32 = 5.0;
/// Columns kept free at the right of the grid: shifted rows (code, messages, prompt) overflow into them.
const RESERVE_COLS: f32 = 2.0;
/// Inner space between the accent bar and the chevron of user messages and of the prompt, in cells.
const MESSAGE_INDENT: f32 = 3.0;
/// Space under the last grid row, in logical px.
const BOTTOM_PAD: f32 = 6.0;
/// Backdrop, caret breath and spinner: slow motions, 20 fps is enough.
const FRAME_ANIM: Duration = Duration::from_millis(50);
/// Tab breath, flash, rename caret, and output frames without the focus.
const FRAME_SLOW: Duration = Duration::from_millis(100);
/// Shortest frame when the display rate is unknown. Glides, scrolls and output follow the display.
const FRAME_UI: Duration = Duration::from_millis(16);
/// A hidden window draws nothing: it only checks the sessions and whether it shows again.
const HIDDEN_POLL: Duration = Duration::from_millis(250);
/// Smooth scroll speed: 1/s. Low enough that wheel notches chain into one motion.
const SCROLL_EASE: f32 = 10.0;
/// Typing glow duration, and the caret breath: full for CARET_HOLD s after a key, then one cycle per CARET_PERIOD s.
/// Share of the text color mixed into the accent for links and inline code.
const LINK_LIGHTEN: f32 = 0.4;
const GLOW_LIFE: Duration = Duration::from_millis(600);
const CARET_HOLD: f32 = 0.8;
const CARET_PERIOD: f32 = 2.6;
/// Cursor glide speed, 1/s: long moves, and one-cell moves while typing.
const CURSOR_EASE: f32 = 28.0;
const CURSOR_EASE_TYPING: f32 = 55.0;
/// Space between the top edge of the prompt card and the prompt text, in rows.
const PROMPT_MARGIN: f32 = 0.8;
// Output must last this long to count as work: short refresh pings do not flicker the row.
const BURST_MIN: Duration = Duration::from_millis(700);
// Window accent crossfade when the active session changes color.
/// Inner left padding of code blocks, in cells.
const CODE_INDENT: f32 = 2.0;
const ACCENT_FADE: Duration = Duration::from_millis(450);
// A session counts as working while it produced output during this window.
const ACTIVITY_WINDOW: Duration = Duration::from_millis(1200);
/// A live view that stopped is not asked again before this.
const LIVE_RETRY: Duration = Duration::from_secs(30);
/// Quiet time after the owner session prints before the viewer looks for new artifacts.
const ARTIFACT_SETTLE: Duration = Duration::from_millis(400);
/// Air between the items of a menu or the agent list, in cell heights.
const LIST_GAP: f32 = 0.4;
/// Most rows read above the view to find the start of a block cut by its top edge.
const CONTEXT_ROWS: usize = 400;
// Delay between parking a session and freezing its process: lets an interrupted turn settle.
const PAUSE_DELAY: Duration = Duration::from_millis(1500);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

pub static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
pub static LOG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Startup timings, written to %TEMP%\dwterminal.log when DWTERM_LOG is set.
pub fn log_line(label: &str) {
    if !*LOG.get_or_init(|| std::env::var_os("DWTERM_LOG").is_some()) {
        return;
    }
    let ms = START.get().map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
    let path = std::env::temp_dir().join("dwterminal.log");
    let line = format!("{label}: {ms:.1} ms\n");
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// DeepWorlds logo, pre-rendered to raw RGBA (assets/icon_256.rgba, from assets/icon.png).
fn app_icon() -> Option<winit::window::Icon> {
    winit::window::Icon::from_rgba(include_bytes!("../assets/icon_256.rgba").to_vec(), 256, 256).ok()
}

fn resize_cursor(d: winit::window::ResizeDirection) -> CursorIcon {
    use winit::window::ResizeDirection as R;
    match d {
        R::East | R::West => CursorIcon::EwResize,
        R::North | R::South => CursorIcon::NsResize,
        R::NorthEast | R::SouthWest => CursorIcon::NeswResize,
        R::NorthWest | R::SouthEast => CursorIcon::NwseResize,
    }
}

/// A status glyph Claude puts before its title: the spinner frames and the idle star.
fn is_status_glyph(c: char) -> bool {
    ('\u{2800}'..='\u{28FF}').contains(&c) || matches!(c, '✳' | '✻' | '✽' | '✶' | '✢' | '·' | '◐' | '◓' | '◑' | '◒')
}

/// Shell titles are often a full exe path: keep the file name only. Claude's status glyph goes:
/// the tab shows the state with its own spinner.
fn clean_title(title: &str) -> String {
    let t = title.trim();
    let t = match t.chars().next() {
        Some(c) if is_status_glyph(c) => t[c.len_utf8()..].trim_start(),
        _ => t,
    };
    if t.contains(['\\', '/']) && !t.contains(" - ") {
        if let Some(name) = t.rsplit(['\\', '/']).next().filter(|n| !n.is_empty()) {
            return name.to_string();
        }
    }
    t.to_string()
}

/// "Claude Code" with or without its status glyph (spinner or ✳): the title before a topic exists.
fn is_generic_claude_title(title: &str) -> bool {
    let t = title.trim_start();
    let rest = match t.chars().next() {
        Some(c) if is_status_glyph(c) => &t[c.len_utf8()..],
        _ => t,
    };
    rest.trim() == "Claude Code"
}

/// An instance belongs to the scrolling region when its center is in it.
/// Spaces the items of a list (row ranges, top to bottom) by `gap` px without moving the last one:
/// item k of m moves up (m-1-k) gaps, the rows above the list move up (m-1) gaps. `cap` limits the total.
fn spread_rows(dy: &mut [f32], items: &[(usize, usize)], gap: f32, cap: f32) {
    let m = items.len();
    if m < 2 {
        return;
    }
    let g = gap.min(cap / (m - 1) as f32).round();
    for d in &mut dy[..items[0].0] {
        *d -= (m - 1) as f32 * g;
    }
    for (k, &(first, last)) in items.iter().enumerate() {
        for d in &mut dy[first..=last] {
            *d -= (m - 1 - k) as f32 * g;
        }
    }
}

/// Area a selection starts in. Claude's prompt is a text field: a drag that starts in its text stays in it,
/// and a drag that starts in the conversation stops above the prompt area.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SelZone {
    Free,
    Conversation,
    Prompt,
}

/// The rows above the spread lists move up together: by whole rows, so the title strip never cuts the top row in half.
/// `list_top` is the first row of the first list: its rows keep their spacing.
fn snap_top(dy: &mut [f32], ch: f32, list_top: usize) {
    let Some(&lift) = dy.first().filter(|&&d| d < 0.0) else {
        return;
    };
    let extra = (lift / ch).floor() * ch - lift;
    let block = dy[..list_top.min(dy.len())].iter().take_while(|&&d| d == lift).count();
    for d in &mut dy[..block] {
        *d += extra;
    }
}

/// Cells a column moves left: the hidden URL parts of the chips before it. `pull` is sorted.
fn pulled(pull: &[(usize, usize)], col: usize) -> usize {
    pull.iter().filter(|&&(from, _)| col >= from).map(|&(_, k)| k).sum()
}

/// Grid column of a drawn column, the inverse of `pulled`.
fn unpull(pull: &[(usize, usize)], drawn: usize) -> usize {
    let mut col = drawn;
    for &(from, k) in pull {
        if col + k >= from {
            col += k;
        }
    }
    col
}

fn in_region(i: &Instance, top: f32, bottom: f32) -> bool {
    let cy = i.pos[1] + i.size[1] * 0.5;
    i.size[1] > 0.0 && cy >= top && cy < bottom
}

/// Relative luminance, 0 (black) to 1 (white).
fn luminance(c: Rgb) -> f32 {
    (0.2126 * c.r as f32 + 0.7152 * c.g as f32 + 0.0722 * c.b as f32) / 255.0
}

/// Blend of a toward b: t = 0 gives a, t = 1 gives b.
fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Rgb { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b) }
}

fn font_px(pt: f32, scale: f32) -> f32 {
    (pt * 96.0 / 72.0 * scale).round()
}

fn rect(x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) -> Instance {
    Instance {
        pos: [x, y],
        size: [w, h],
        uv: [0.0; 4],
        color,
        kind: KIND_RECT,
        _pad: [0; 3],
    }
}

fn resolve(theme: &Theme, colors: &Colors, color: Color, flags: Flags) -> Rgb {
    let idx = match color {
        Color::Spec(rgb) => return rgb,
        Color::Indexed(i) => i as usize,
        Color::Named(n) => {
            let i = n as usize;
            if flags.contains(Flags::DIM) && i < 8 {
                i + NamedColor::DimBlack as usize
            } else if flags.contains(Flags::DIM) && i == NamedColor::Foreground as usize {
                NamedColor::DimForeground as usize
            } else {
                i
            }
        }
    };
    colors[idx].unwrap_or(theme.colors[idx])
}

/// How to (re)start a session: program, extra args and working folder.
#[derive(Clone)]
struct Launch {
    program: String,
    args: Vec<String>,
    cwd: Option<std::path::PathBuf>,
}

struct Tab {
    id: u64,
    /// None until the session is first shown: restored sessions start lazily.
    session: Option<Session>,
    launch: Launch,
    /// Claude conversation id, passed as --session-id then --resume.
    claude_id: Option<String>,
    started_at: std::time::SystemTime,
    /// Title set by the child app (OSC). A user name, if any, wins over it.
    title: String,
    name: Option<String>,
    color: usize,
    last_output: Instant,
    /// Start of the current output burst.
    burst_start: Instant,
    /// Claude's state from its title: Some(true) busy (spinner), Some(false) idle (✳), None for other programs.
    title_busy: Option<bool>,
    was_working: bool,
    done: bool,
    bell: bool,
    mark: Mark,
    paused: bool,
    pause_at: Option<Instant>,
    /// When a task finished in this session while it was in the background.
    flash_at: Option<Instant>,
    /// Last page of the viewer for this session, and whether the panel was open on it.
    viewer_url: String,
    viewer_open: bool,
    artifacts: viewer::Tracker,
    /// The user's selection, put back after the app redraws the lines under it.
    kept: Option<keep::Kept>,
    sync: TabSync,
    /// Folder of the PC that created the tab, for a tab from the shared list.
    sync_cwd: Option<String>,
    /// Added from the shared list: its transcript may not be here yet.
    from_remote: bool,
    /// Arguments of the first start only (an action's command): a restart does not run them again.
    once: Vec<String>,
    /// The server answered for this tab: activation no longer waits for it.
    gate_done: bool,
    /// Sidebar text for the sync state.
    note: String,
    /// Key the session hook of this tab answers with (DWTERM_TAB). Lives as long as the tab.
    hook_key: String,
    /// Other PCs that watch this tab live, and whether each may type. This PC runs the tab.
    watchers: Vec<(String, bool)>,
    /// The live view of this tab stopped: no new watch before this time.
    live_retry: Option<Instant>,
    /// Last start or end of a task, for the age on the second sidebar line.
    changed_at: Option<Instant>,
    /// Git branch of the tab folder, read on activation and after each task.
    branch: Option<String>,
}

/// Sync state of a Claude tab.
#[derive(Clone, PartialEq)]
enum TabSync {
    Off,
    Checking,
    Downloading(u8),
    Live,
    /// Another PC runs the conversation: read-only here.
    Held(String),
}

impl Tab {
    fn new(id: u64, launch: Launch, color: usize) -> Self {
        let title = launch
            .cwd
            .as_ref()
            .map(|d| launcher::folder_name(&d.to_string_lossy()).to_string())
            .unwrap_or_else(|| format!("Session {}", id + 1));
        Self {
            id,
            session: None,
            launch,
            claude_id: None,
            started_at: std::time::SystemTime::now(),
            title,
            name: None,
            color,
            last_output: Instant::now(),
            burst_start: Instant::now(),
            title_busy: None,
            was_working: false,
            done: false,
            bell: false,
            mark: Mark::None,
            paused: false,
            pause_at: None,
            flash_at: None,
            viewer_url: String::new(),
            viewer_open: false,
            artifacts: viewer::Tracker::default(),
            kept: None,
            sync: TabSync::Off,
            sync_cwd: None,
            from_remote: false,
            gate_done: false,
            note: String::new(),
            hook_key: uuid::Uuid::new_v4().to_string(),
            once: Vec::new(),
            watchers: Vec::new(),
            live_retry: None,
            changed_at: None,
            branch: None,
        }
    }

    fn set_sync(&mut self, s: TabSync) {
        self.note = match &s {
            TabSync::Downloading(p) => format!("sync {p} %"),
            TabSync::Held(holder) => format!("on {holder}"),
            _ => String::new(),
        };
        self.sync = s;
    }

    /// Thaws the child even when the sync keeps it read-only: before a close or a restart.
    fn thaw(&mut self) {
        if self.paused {
            if let Some(pid) = self.session.as_ref().and_then(|s| s.pid) {
                process::set_suspended(pid, false);
            }
            self.paused = false;
        }
    }

    /// Session color, replaced by the mark color once the session is triaged.
    fn accent(&self) -> Rgb {
        if self.mark == Mark::None {
            return TAB_COLORS[self.color];
        }
        let c = self.mark.color();
        Rgb {
            r: (c[0] * 255.0) as u8,
            g: (c[1] * 255.0) as u8,
            b: (c[2] * 255.0) as u8,
        }
    }

    fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.title)
    }

    fn folder(&self) -> Option<std::path::PathBuf> {
        self.launch.cwd.clone().or_else(|| self.sync_cwd.as_ref().map(std::path::PathBuf::from))
    }

    fn refresh_branch(&mut self) {
        self.branch = self.folder().and_then(|d| git::branch(&d));
    }

    /// Second sidebar line: "BL\ETL · working 4 min", "BL\ETL · waits for you".
    fn detail(&self) -> String {
        let folder = self.folder().map(|d| short_path(&d)).unwrap_or_default();
        let age = self.changed_at.map(|t| age(t.elapsed()));
        let state = match (self.status(), age) {
            (Status::Bell, _) => Some("waits for you".to_string()),
            _ if self.paused => Some("paused".to_string()),
            (Status::Working, Some(a)) => Some(format!("working {a}")),
            (Status::Working, None) => Some("working".to_string()),
            (Status::Finished, Some(a)) => Some(format!("done {a}")),
            (Status::Idle, Some(a)) => Some(a),
            _ => None,
        };
        match state {
            Some(st) if !folder.is_empty() => format!("{folder} · {st}"),
            Some(st) => st,
            None => folder,
        }
    }

    fn flash_level(&self) -> f32 {
        let Some(at) = self.flash_at else {
            return 0.0;
        };
        let t = at.elapsed().as_secs_f32();
        if t < FLASH_IN {
            t / FLASH_IN
        } else if t < FLASH_END {
            (-(t - FLASH_IN) / FLASH_DECAY).exp()
        } else {
            0.0
        }
    }

    fn flashing(&self) -> bool {
        self.flash_at.is_some_and(|a| a.elapsed().as_secs_f32() < FLASH_END)
    }

    fn working(&self) -> bool {
        // Output bursts are a guess: Claude redraws its screen while idle. Its title is exact.
        if let Some(busy) = self.title_busy {
            return busy;
        }
        self.last_output.elapsed() < ACTIVITY_WINDOW && self.last_output.duration_since(self.burst_start) >= BURST_MIN
    }

    fn status(&self) -> Status {
        if self.working() {
            Status::Working
        } else if self.bell {
            Status::Bell
        } else if self.done {
            Status::Finished
        } else {
            Status::Idle
        }
    }

    /// Freezes or thaws the child process. A frozen Claude uses no CPU and sends no request.
    fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        // Read-only or waiting for a download: only the sync thaws it.
        if !paused && matches!(self.sync, TabSync::Held(_) | TabSync::Downloading(_)) {
            return;
        }
        if let Some(pid) = self.session.as_ref().and_then(|s| s.pid) {
            if process::set_suspended(pid, paused) {
                self.paused = paused;
            }
        }
    }
}

/// Path of this exe for the session hook, computed once.
fn hook_exe() -> Option<&'static std::path::Path> {
    static EXE: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    EXE.get_or_init(|| std::env::current_exe().ok()).as_deref()
}

/// Picks the conversation id of a new Claude session and removes the id flags from `args`
/// (start_session adds them back). An explicit --session-id or --resume <id> is kept,
/// --continue becomes the newest conversation of the folder, a bare --resume opens the picker
/// (id found later), anything else gets a fresh id.
fn take_claude_id(args: &mut Vec<String>, cwd: Option<&std::path::Path>, claimed: &[String]) -> Option<String> {
    for flag in ["--session-id", "--resume", "-r"] {
        if let Some(i) = args.iter().position(|a| a == flag) {
            if let Some(id) = args.get(i + 1).filter(|v| !v.starts_with('-')).cloned() {
                args.drain(i..=i + 1);
                return Some(id);
            }
            if flag != "--session-id" {
                return None;
            }
        }
    }
    if let Some(i) = args.iter().position(|a| a == "--continue" || a == "-c") {
        args.remove(i);
        if let Some(id) = cwd.and_then(|c| persist::newest_session(c, None, claimed)) {
            return Some(id);
        }
    }
    Some(uuid::Uuid::new_v4().to_string())
}

/// Starts the process of a tab. Claude gets --resume when its transcript exists, else --session-id.
/// A downloaded transcript replaces the local one first: no Claude runs on it yet.
#[allow(clippy::too_many_arguments)]
fn start_session(proxy: &EventLoopProxy<UserEvent>, sync: &sync::Handle, tab: &mut Tab, cols: usize, rows: usize, cell_w: f32, cell_h: f32) {
    let mut args = tab.launch.args.clone();
    let claude = persist::is_claude(&tab.launch.program);
    if claude {
        if let (Some(id), Some(cwd)) = (&tab.claude_id, tab.launch.cwd.as_deref())
            && let Some(ok) = sync::install(cwd, id)
        {
            sync.send(sync::Cmd::Installed { id: id.clone(), ok });
        }
        if let Some(id) = &tab.claude_id {
            let resume = tab.launch.cwd.as_deref().is_some_and(|c| persist::transcript_exists(c, id));
            args.push(if resume { "--resume" } else { "--session-id" }.to_string());
            args.push(id.clone());
        }
    }
    // The SessionStart hook reports the session id after /clear or /resume inside Claude.
    let mut env = Vec::new();
    if claude {
        if args.iter().any(|a| a == "--settings" || a.starts_with("--settings=")) {
            log_line("own --settings in the tab arguments: no session hook");
        } else if let Some(exe) = hook_exe() {
            // First: a bare --resume at the end would take the next argument as its value.
            args.splice(0..0, ["--settings".to_string(), hook::settings_arg(exe)]);
            env.push((hook::ENV.to_string(), tab.hook_key.clone()));
        }
    }
    let tab_id = tab.id;
    let make_proxy = || Proxy {
        proxy: proxy.clone(),
        id: tab_id,
    };
    args.append(&mut tab.once);
    let (program, mut before) = resolve_program(&tab.launch.program);
    before.extend(args);
    let spawned = Session::spawn(make_proxy(), program, before, cols, rows, cell_w, cell_h, tab.launch.cwd.clone(), env);
    // Claude Code not installed: a shell explains it, and the tab keeps its Claude launch for the next start.
    if let (Err(e), true) = (&spawned, claude) {
        log_line(&format!("spawn failed: {e}"));
        let shell = Session::spawn(make_proxy(), shell_program().to_string(), missing_claude_args(), cols, rows, cell_w, cell_h, tab.launch.cwd.clone(), Vec::new());
        match shell {
            Ok(session) => {
                tab.session = Some(session);
                tab.started_at = std::time::SystemTime::now();
                tab.last_output = Instant::now();
                tab.burst_start = Instant::now();
            }
            Err(e) => log_line(&format!("shell spawn failed: {e}")),
        }
        return;
    }
    match spawned {
        Ok(session) => {
            tab.session = Some(session);
            tab.started_at = std::time::SystemTime::now();
            tab.last_output = Instant::now();
            tab.burst_start = Instant::now();
            if let (true, Some(id), Some(cwd)) = (claude, &tab.claude_id, &tab.launch.cwd) {
                sync.send(sync::Cmd::Open {
                    tab: tab.id,
                    id: id.clone(),
                    cwd: cwd.clone(),
                    started: true,
                    takeover: false,
                });
                if sync.enabled() && !matches!(tab.sync, TabSync::Held(_)) {
                    tab.set_sync(TabSync::Checking);
                }
            }
        }
        Err(e) => log_line(&format!("spawn failed: {e}")),
    }
}

/// CreateProcess runs only .exe files, and npm installs Claude Code as `claude.cmd`.
/// Returns the program to run and the arguments that go before the tab's own.
#[cfg(windows)]
fn resolve_program(program: &str) -> (String, Vec<String>) {
    let plain = (program.to_string(), Vec::new());
    if std::path::Path::new(program).extension().is_some() {
        return plain;
    }
    let Some(path) = std::env::var_os("PATH") else { return plain };
    let dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
    if dirs.iter().any(|d| d.join(format!("{program}.exe")).is_file()) {
        return plain;
    }
    let Some(dir) = dirs.iter().find(|d| d.join(format!("{program}.cmd")).is_file()) else { return plain };
    let text = |p: std::path::PathBuf| p.to_string_lossy().to_string();
    // The target of the npm shim, run directly: cmd.exe would mangle the JSON of --settings.
    if persist::is_claude(program)
        && let Some(target) = shim_target(dir, &dir.join(format!("{program}.cmd")))
    {
        if target.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            return (text(target), Vec::new());
        }
        if let Some(node) = std::iter::once(dir).chain(dirs.iter()).map(|d| d.join("node.exe")).find(|p| p.is_file()) {
            return (text(node), vec![text(target)]);
        }
    }
    ("cmd.exe".to_string(), vec!["/d".to_string(), "/c".to_string(), text(dir.join(format!("{program}.cmd")))])
}

/// execvp finds scripts and links on the PATH itself.
#[cfg(not(windows))]
fn resolve_program(program: &str) -> (String, Vec<String>) {
    (program.to_string(), Vec::new())
}

/// The file an npm `.cmd` shim runs: its last quoted path under `%dp0%`, when that file exists.
#[cfg(windows)]
fn shim_target(dir: &std::path::Path, shim: &std::path::Path) -> Option<std::path::PathBuf> {
    let body = std::fs::read_to_string(shim).ok()?;
    body.split('"')
        .filter_map(|part| part.strip_prefix("%dp0%\\").or_else(|| part.strip_prefix("%~dp0\\")))
        .map(|rel| dir.join(rel))
        .filter(|p| p.is_file())
        .last()
}

/// PowerShell 7 when it is installed, else Windows PowerShell, which every Windows has.
#[cfg(windows)]
fn shell_program() -> &'static str {
    let found = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pwsh.exe").is_file()));
    if found { "pwsh" } else { "powershell" }
}

/// The login shell of the user.
#[cfg(not(windows))]
fn shell_program() -> &'static str {
    static SHELL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SHELL.get_or_init(|| std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/zsh".into()))
}

/// Arguments of a plain interactive shell tab.
#[cfg(windows)]
const SHELL_ARGS: &[&str] = &["-NoLogo"];
#[cfg(not(windows))]
const SHELL_ARGS: &[&str] = &["-l"];

/// A shell that says Claude Code is missing and how to install it.
#[cfg(not(windows))]
fn missing_claude_args() -> Vec<String> {
    let script = concat!(
        "printf '\\n  \\033[33mClaude Code is not installed on this Mac.\\033[0m\\n';",
        "printf '  Install it:  curl -fsSL https://claude.ai/install.sh | bash\\n';",
        "printf '  or with npm: npm install -g @anthropic-ai/claude-code\\n';",
        "printf '  Then restart DW Terminal.\\n\\n';",
        "exec \"${SHELL:-/bin/zsh}\" -l"
    );
    ["-l", "-c", script].map(String::from).to_vec()
}

/// A shell that says Claude Code is missing and how to install it.
#[cfg(windows)]
fn missing_claude_args() -> Vec<String> {
    let script = concat!(
        "Write-Host ''; Write-Host '  Claude Code is not installed on this PC.' -ForegroundColor Yellow; ",
        "Write-Host '  Install it:  irm https://claude.ai/install.ps1 | iex'; ",
        "Write-Host '  or with npm: npm install -g @anthropic-ai/claude-code'; ",
        "Write-Host '  Then restart DW Terminal.'; Write-Host ''"
    );
    ["-NoLogo", "-NoExit", "-Command", script].map(String::from).to_vec()
}

/// Unmarked sessions first, then one group per mark, each in creation order.
fn display_order(tabs: &[Tab]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tabs.len()).filter(|&i| tabs[i].mark == Mark::None).collect();
    for mark in Mark::GROUPS {
        order.extend((0..tabs.len()).filter(|&i| tabs[i].mark == mark));
    }
    order
}

fn build_rows<'a>(tabs: &'a [Tab], active: usize, rename: Option<&'a (usize, String)>, selected: bool) -> Vec<Row<'a>> {
    let mut rows = Vec::with_capacity(tabs.len() + 3);
    let mut group = Mark::None;
    for i in display_order(tabs) {
        let t = &tabs[i];
        if t.mark != group {
            group = t.mark;
            rows.push(Row::Header(group));
        }
        rows.push(Row::Tab(TabView {
            index: i,
            title: t.display_name(),
            status: t.status(),
            mark: t.mark,
            paused: t.paused,
            active: i == active,
            color: to_linear4(t.accent(), 1.0),
            flash: t.flash_level(),
            editing: rename.filter(|r| r.0 == i).map(|r| (r.1.as_str(), selected)),
            note: (!t.note.is_empty()).then_some(t.note.as_str()),
            place: match &t.sync {
                TabSync::Held(_) if t.session.as_ref().is_some_and(Session::is_mirror) => Place::Live,
                TabSync::Held(_) => Place::Elsewhere,
                _ => Place::Here,
            },
            // Parked sessions stay on one line: they are many and rarely read.
            detail: if t.mark.parks() { String::new() } else { t.detail() },
        }));
    }
    rows
}

struct App {
    start: Instant,
    config: config::Config,
    event_proxy: EventLoopProxy<UserEvent>,
    program: String,
    args: Vec<String>,
    themes: Vec<Theme>,
    theme: usize,
    state: Option<State>,
    /// The update thread runs once per process.
    update_started: bool,
    sync: sync::Handle,
    sync_backlog: Vec<sync::SyncEvent>,
    live: live::Handle,
    /// `shutdown` ran: macOS can end the loop twice (window close, then Quit).
    shut_down: bool,
}

impl App {
    /// Last steps before the process ends.
    fn shutdown(&mut self) {
        if std::mem::replace(&mut self.shut_down, true) {
            return;
        }
        if let Some(st) = self.state.as_ref() {
            st.window.set_visible(false);
        }
        // Last upload and lease release, capped: the exit never waits on the network for long.
        self.sync.flush(Duration::from_secs(2));
        // Frozen children would survive the console close as suspended zombies.
        if let Some(st) = self.state.as_mut() {
            for t in &mut st.tabs {
                t.thaw();
            }
        }
    }
}

struct State {
    proxy: EventLoopProxy<UserEvent>,
    window: Arc<Window>,
    renderer: Renderer,
    glyphs: GlyphCache,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    cols: usize,
    rows: usize,
    sidebar_visible: bool,
    sidebar_width: f32,
    resizing: bool,
    /// Built-in viewer panel, its drag handle and the header item under the mouse.
    viewer: viewer::Viewer,
    viewer_drag: bool,
    viewer_hover: Option<viewer::ViewerHit>,
    /// Session the viewer page belongs to; new artifacts it prints update the panel.
    viewer_owner: Option<u64>,
    /// When to look for new artifacts in the owner session, after its output settles.
    artifact_due: Option<Instant>,
    /// Files dropped on the window; winit sends one event per file, so they paste together once the drop ends.
    dropped: Vec<std::path::PathBuf>,
    settings_open: bool,
    settings_hover: Option<settings::Hit>,
    quick_hover: bool,
    /// Scroll offset of the settings card, in px.
    settings_scroll: f32,
    /// New version found by the update thread: a chip on the title strip.
    update: Option<update::Found>,
    update_hover: bool,
    sync: sync::Handle,
    sync_status: sync::Status,
    /// Last server state per conversation id.
    remote: std::collections::HashMap<String, sync::Remote>,
    /// Tab id to show once its download is ready.
    pending_activate: Option<u64>,
    /// A sync check failed: the title strip shows "sync offline".
    sync_alert: bool,
    sync_hover: bool,
    live: live::Handle,
    /// End of the control grant of this PC, in Unix seconds: it may type in the sessions of the others.
    control_until: Option<i64>,
    /// The code from the mail, as typed. Some while a code is awaited.
    control_code: Option<String>,
    /// Message of the control chip, until that time.
    control_note: Option<(String, Instant)>,
    control_hover: bool,
    /// Conversation watched now: id, tab, rows.
    watching: Option<(String, u64, usize)>,
    /// Tabs last sent to the live thread: id, tab, title, terminal address.
    hosted: Vec<(String, u64, String, usize)>,
    sync_form: Option<sync_form::Form>,
    /// Actions of this PC, and the open editor with the index it edits (None: a new action).
    actions: Vec<actions::Action>,
    action_form: Option<(action_form::Form, Option<usize>)>,
    /// Last launched action, for the spinner on its tile.
    action_run: Option<(usize, Instant)>,
    chrome_hover: Option<chrome::Hit>,
    last_strip_click: Instant,
    /// Session list scroll, eased toward the target for smooth wheel steps.
    list_scroll: f32,
    list_scroll_target: f32,
    reveal_active: bool,
    animate_bg: bool,
    smooth_scroll: bool,
    color_fade: bool,
    /// Vertical offset of the terminal content in px, eased back to 0 after a scroll.
    scroll_frac: f32,
    /// Rows built above and below the viewport while a scroll eases in.
    scroll_pad: usize,
    /// Wheel motion below one line, kept for the next event.
    wheel_acc: f32,
    /// Smooth scroll for apps that scroll themselves (Claude in full screen): the wheel goes to the app,
    /// the next screens are compared to find how far the content moved, then the move is eased.
    app_wheel_at: Option<Instant>,
    app_frac: f32,
    /// The screen before the moves, placed on the current screen: it fills the band a move reveals.
    app_old: Vec<Instance>,
    /// Last screen of the scrolling region (rows above the prompt): row texts and instances.
    prev_rows: Vec<String>,
    prev_instances: Vec<Instance>,
    /// Rows at the top and at the bottom of that region that do not move with the content, while a move eases.
    app_fixed: (usize, usize),
    /// The part of the region that moves, in px: (top, bottom).
    region_px: (f32, f32),
    cursor_icon: CursorIcon,
    accent_from: [f32; 4],
    accent_to: [f32; 4],
    accent_since: Instant,
    hover: Option<Hit>,
    menu: Option<menu::Menu>,
    launcher: Option<launcher::Launcher>,
    /// Links found in the visible grid at the last rebuild, and the one under the mouse.
    links: Vec<annotate::Link>,
    /// Horizontal render offset of each visible row (code and user message padding).
    row_shift: Vec<(f32, usize)>,
    /// Per screen row: (first column after a chip's hidden URL, cells the text moves left).
    row_pull: Vec<Vec<(usize, usize)>>,
    /// Per screen row: drawn top in px from the grid origin, None when hidden.
    /// Lists, popups, the prompt card and the agent list move rows: the mouse maps through this.
    row_top: Vec<Option<f32>>,
    /// Claude's input box on screen: (top rule, bottom rule) screen rows.
    prompt_box: Option<(usize, usize)>,
    /// First screen row of the prompt area: a selection made in the conversation stops above it.
    prompt_floor: Option<usize>,
    /// Where the current drag started: it selects only in that area.
    sel_zone: SelZone,
    /// Ctrl+A selected the whole prompt: upper bound of its chars, for a later erase.
    prompt_all: Option<usize>,
    link_hover: Option<usize>,
    rename: Option<(usize, String)>,
    /// The whole name is selected: the next key replaces it.
    rename_selected: bool,
    /// Last plan usage known, shown as a chip of the mode bar.
    usage: Option<usage::Usage>,
    show_usage: bool,
    /// Cells of the last typed characters, with the key time: their letter fades from the accent.
    glows: Vec<(Instant, Point)>,
    type_glow: bool,
    erase_fade: bool,
    /// Strength of the typed letter color, 0 to 1.
    type_color: f32,
    /// Space between the sidebar edge and the grid, and left space inside a session row, in logical px.
    conversation_gap: f32,
    tab_pad: f32,
    /// The settings slider being dragged.
    slider_drag: Option<settings::Hit>,
    /// Typing effects in white (a glow) instead of the session color.
    type_white: bool,
    /// Grid cell of the caret, the real cursor or the one Claude paints.
    caret_cell: Option<Point>,
    /// Last printable key and last erase key: the next caret moves come from them.
    typed_at: Option<Instant>,
    erased_at: Option<Instant>,
    /// Erased letters, drawn where they were while they fade out.
    ghosts: Vec<(Instant, Point, char)>,
    /// Letters on the caret rows at the last rebuild, by (line, column).
    caret_rows: std::collections::HashMap<(i32, usize), char>,
    /// Last key sent to the session: the cursor stays bright while the user types.
    last_key: Instant,
    last_tab_click: (Instant, usize),
    term_instances: Vec<Instance>,
    frame_instances: Vec<Instance>,
    cursor_index: usize,
    dirty: bool,
    focused: bool,
    modifiers: ModifiersState,
    mouse_px: PhysicalPosition<f64>,
    mouse_down: Option<u8>,
    selecting: bool,
    last_click: Instant,
    /// Cell of the last click and the clicks in a row on it: 1, 2 (word) or 3 (line).
    last_click_cell: (usize, usize),
    clicks: u8,
    cursor_target: [f32; 4],
    cursor_smooth: [f32; 4],
    cursor_visible: bool,
    snap_cursor: bool,
    last_frame: Instant,
    /// Shortest frame: one display refresh.
    min_frame: Duration,
    /// A redraw was asked before `min_frame` elapsed: draw it when it does.
    frame_pending: bool,
    /// A glide, a scroll or a fade still runs.
    animating: bool,
    hidden: bool,
    hidden_at: Option<Instant>,
    /// Fully covered or on another Space, as macOS reports it.
    #[cfg(not(windows))]
    occluded: bool,
    /// Animation clock, in seconds. It stops without the focus: every loop freezes.
    clock: f32,
    /// `hidden` as the frame pacing last handled it: redraws can change `hidden` in between.
    hidden_handled: bool,
    font_pt: f32,
    default_pt: f32,
    shown: bool,
}

impl State {
    fn scale(&self) -> f32 {
        self.window.scale_factor() as f32
    }

    fn layout(&self) -> sidebar::Layout {
        let h = self.renderer.size().1;
        let rows = build_rows(&self.tabs, self.active, self.rename.as_ref(), self.rename_selected);
        sidebar::Layout::new(
            self.sidebar_visible,
            self.sidebar_width,
            h,
            self.scale(),
            self.glyphs.cell_w,
            self.glyphs.cell_h,
            &rows,
            self.actions.len(),
            self.list_scroll,
        )
        .with_tab_pad(self.tab_pad)
    }

    fn sidebar_px(&self) -> f32 {
        if self.sidebar_visible {
            (self.sidebar_width.clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH) * self.scale()).round()
        } else {
            0.0
        }
    }

    /// Width of the viewer panel in px, 0 when closed. The terminal keeps a minimum width.
    fn viewer_px(&self) -> f32 {
        if !self.viewer.open {
            return 0.0;
        }
        let (w, _) = self.renderer.size();
        let s = self.scale();
        let max = (w - self.sidebar_px() - viewer::TERMINAL_MIN * s).max(viewer::MIN_WIDTH * s);
        (self.viewer.width * s).clamp(viewer::MIN_WIDTH * s, max).round()
    }

    fn viewer_layout(&self) -> viewer::Layout {
        let (w, h) = self.renderer.size();
        let top = (chrome::TITLE_H * self.scale()).round();
        viewer::Layout::new(w - self.viewer_px(), top, w, h, self.scale(), self.glyphs.cell_h)
    }

    /// Where the page goes: under the panel header, or the whole window in full screen.
    fn viewer_body(&self) -> ui::Rect {
        if self.viewer.full {
            let (w, h) = self.renderer.size();
            return [0.0, 0.0, w, h];
        }
        self.viewer_layout().body
    }

    /// Full screen for the page on screen. The sessions keep their size behind it.
    fn set_viewer_full(&mut self, full: bool) {
        if self.viewer.full == full || (full && (!self.viewer.open || self.settings_open)) {
            return;
        }
        log_line(&format!("viewer full screen {full}"));
        self.viewer.full = full;
        self.window.set_fullscreen(full.then_some(winit::window::Fullscreen::Borderless(None)));
        // The Resized event comes later: the page and the sessions need the new size now.
        let size = self.window.inner_size();
        self.renderer.resize(size.width, size.height);
        self.hidden_at = None;
        self.relayout();
        if full {
            self.viewer.focus();
        }
    }

    /// Opens `url` in the panel for the active session; the terminal narrows to make room.
    /// The artifacts already on screen count as seen: only later ones update the panel.
    fn open_viewer(&mut self, url: &str, bg: Rgb) {
        self.show_viewer(url, (bg.r, bg.g, bg.b));
        if self.active < self.tabs.len() {
            self.scan_artifacts(self.active);
        }
    }

    fn show_viewer(&mut self, url: &str, bg: (u8, u8, u8)) {
        log_line(&format!("viewer open {url}"));
        let was_open = self.viewer.open;
        self.viewer.open = true;
        let body = self.viewer_body();
        self.viewer.show(&self.window, &self.proxy, url, body, bg);
        if self.settings_open {
            self.viewer.cover(true);
        }
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.viewer_url = url.to_string();
            tab.viewer_open = self.viewer.open;
            self.viewer_owner = Some(tab.id);
        }
        if !self.viewer.open {
            self.set_viewer_full(false);
        }
        if !was_open || !self.viewer.open {
            self.relayout();
        }
    }

    /// Shortest frame for output and hover: the display rate, 10 fps without the focus.
    fn frame_floor(&self) -> Duration {
        if self.focused { self.min_frame } else { FRAME_SLOW }
    }

    /// Checks again at most every `HIDDEN_POLL`. A focused window is never covered.
    fn is_hidden(&mut self) -> bool {
        if self.hidden_at.is_some_and(|at| at.elapsed() < HIDDEN_POLL) {
            return self.hidden;
        }
        self.hidden_at = Some(Instant::now());
        let size = self.window.inner_size();
        self.hidden = size.width == 0
            || size.height == 0
            || self.window.is_minimized() == Some(true)
            || (!self.focused && self.covered());
        self.hidden
    }

    #[cfg(windows)]
    fn covered(&self) -> bool {
        self.hwnd().is_some_and(|h| visibility::hidden(h, self.window.is_maximized()))
    }

    /// macOS reports occlusion itself (WindowEvent::Occluded).
    #[cfg(not(windows))]
    fn covered(&self) -> bool {
        self.occluded
    }

    #[cfg(windows)]
    fn hwnd(&self) -> Option<windows_sys::Win32::Foundation::HWND> {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match self.window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(w) => Some(w.hwnd.get() as _),
            _ => None,
        }
    }

    /// macOS: a dropped WebView gives the first responder back to the window, and the viewer hands
    /// it back on hide (focus_parent). Activating the window here would steal it from other apps.
    #[cfg(not(windows))]
    fn take_focus(&self) {}

    /// Gives the keyboard back to the window after a WebView closed or hid. Without it no window
    /// has the focus, and Windows plays its error sound on every key.
    #[cfg(windows)]
    fn take_focus(&self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(h) = self.window.window_handle()
            && let RawWindowHandle::Win32(w) = h.as_raw()
        {
            // SAFETY: the handle belongs to this live window, on its own thread.
            unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(w.hwnd.get() as _) };
        }
    }

    fn close_viewer(&mut self) {
        self.save_viewer();
        if let Some(tab) = self.owner_index().map(|i| &mut self.tabs[i]) {
            tab.viewer_open = false;
        }
        self.viewer_owner = None;
        self.viewer.hide();
        self.set_viewer_full(false);
        self.viewer_hover = None;
        self.take_focus();
        self.relayout();
    }

    fn owner_index(&self) -> Option<usize> {
        self.viewer_owner.and_then(|id| self.tabs.iter().position(|t| t.id == id))
    }

    /// Keeps the page on screen as the owner session's last page.
    fn save_viewer(&mut self) {
        if !self.viewer.open || self.viewer.url.is_empty() {
            return;
        }
        let url = self.viewer.url.clone();
        if let Some(i) = self.owner_index() {
            self.tabs[i].viewer_url = url;
        }
    }

    /// Lock on: the panel stays for every tab. Lock off: the panel becomes the active session's.
    fn toggle_viewer_lock(&mut self) {
        self.viewer.locked = !self.viewer.locked;
        if !self.viewer.locked {
            self.save_viewer();
            if let Some(tab) = self.tabs.get_mut(self.active) {
                tab.viewer_url = self.viewer.url.clone();
                tab.viewer_open = true;
                self.viewer_owner = Some(tab.id);
            }
            self.scan_artifacts(self.active);
        }
        self.mark_dirty();
    }

    /// Unlocked panel on a tab switch: save the page of the session we leave, show the one of the next.
    fn switch_viewer(&mut self) {
        if self.viewer.locked {
            return;
        }
        self.save_viewer();
        let (url, open) = match self.tabs.get(self.active) {
            Some(t) => (t.viewer_url.clone(), t.viewer_open),
            None => return,
        };
        if open && !url.is_empty() {
            if self.viewer.requested != url || !self.viewer.open {
                self.show_viewer(&url, self.viewer.bg);
            } else {
                self.viewer_owner = Some(self.tabs[self.active].id);
            }
            // Artifacts printed while the session was in the background.
            self.artifact_due = Some(Instant::now());
        } else if self.viewer.open {
            self.viewer_owner = None;
            self.viewer.hide();
            self.set_viewer_full(false);
            self.viewer_hover = None;
            self.relayout();
        }
    }

    /// Live screen of a session (scrollback excluded), its width, and the cursor cell.
    fn screen_rows(&self, index: usize) -> Option<(Vec<Vec<annotate::Cell>>, usize, Point)> {
        let session = self.tabs.get(index)?.session.as_ref()?;
        let term = session.term.lock();
        let g = term.grid();
        let rows = (0..g.screen_lines() as i32)
            .map(|l| {
                (0..g.columns())
                    .map(|c| {
                        let cell = &g[Point::new(Line(l), Column(c))];
                        annotate::Cell { c: cell.c, fg: cell.fg, bg: cell.bg }
                    })
                    .collect()
            })
            .collect();
        Some((rows, g.columns(), g.cursor.point))
    }

    /// Ctrl+Home / Ctrl+End while text is in Claude's prompt: the arrow presses that take the caret
    /// to the start or the end of the text. Extra presses stop at the edge, so the count may run high.
    fn prompt_jump(&self, end: bool) -> Option<usize> {
        let (rows, cols, cursor) = self.screen_rows(self.active)?;
        let (top, bottom) = annotate::input_box(&rows)?;
        let row = usize::try_from(cursor.line.0).ok().filter(|r| *r > top && *r < bottom)?;
        // Text cells after the 2-column prompt mark or indent, trailing blanks cut.
        let len = |r: usize| rows[r].iter().skip(2).rposition(|c| !c.c.is_whitespace() && c.c != '\0').map_or(0, |p| p + 1);
        if (top + 1..bottom).all(|r| len(r) == 0) {
            return None;
        }
        // "↑ 3 more" on a rule: lines scrolled out of the box.
        let hidden = |r: usize| {
            let digits: String = rows[r].iter().map(|c| c.c).filter(|c| c.is_ascii_digit()).collect();
            digits.parse::<usize>().unwrap_or(0) * cols
        };
        let col = cursor.column.0.saturating_sub(2);
        let n = if end {
            len(row).saturating_sub(col) + (row + 1..bottom).map(|r| len(r) + 1).sum::<usize>() + hidden(bottom)
        } else {
            (top + 1..row).map(|r| len(r) + 1).sum::<usize>() + col + hidden(top)
        };
        Some(n.min(20_000))
    }

    /// Artifact links on the live screen of a session that it did not show before.
    fn scan_artifacts(&mut self, index: usize) -> Vec<String> {
        let Some((rows, cols, _)) = self.screen_rows(index) else {
            return Vec::new();
        };
        let input_top = annotate::input_box(&rows).map_or(rows.len(), |(top, _)| top);
        let links = annotate::links(&rows);
        let spans = annotate::code_spans(&rows, input_top, &links);
        let text = |r: &[annotate::Cell]| r.iter().map(|c| if c.c == '\0' { ' ' } else { c.c }).collect::<String>().trim().to_string();
        let found = links
            .iter()
            .chain(spans.iter())
            .filter(|l| l.row < input_top && viewer::candidate(&l.url))
            .filter_map(|l| {
                // A link without a text row above it is cut at the top: its key would change.
                let above = (0..l.row).rev().map(|r| text(&rows[r])).find(|t| !t.is_empty())?;
                let lead = text(&rows[l.row][..l.start.min(rows[l.row].len())]);
                Some((l.url.clone(), format!("{above}\n{lead}")))
            })
            .collect();
        self.tabs[index].artifacts.update(found, cols, Instant::now())
    }

    /// New artifacts of the owner session load in the panel; the same page printed again reloads it.
    fn update_viewer(&mut self) {
        self.artifact_due = None;
        if !self.viewer.open {
            return;
        }
        if let Some(i) = self.owner_index() {
            let fresh = self.scan_artifacts(i);
            if let Some(url) = fresh.iter().rev().find_map(|raw| viewer::viewable(raw)) {
                if url == self.viewer.requested {
                    self.viewer.refresh();
                } else {
                    log_line(&format!("viewer follows {url}"));
                    let body = self.viewer_body();
                    self.viewer.show(&self.window, &self.proxy, &url, body, self.viewer.bg);
                    self.tabs[i].viewer_url = url;
                }
                self.mark_dirty();
                return;
            }
        }
        if self.viewer.poll_file() {
            self.mark_dirty();
        }
    }

    fn quick_rect(&self) -> ui::Rect {
        let c = self.chrome();
        quick::rect(
            c.buttons_x() - (8.0 * self.scale()).round(),
            c.height(),
            self.scale(),
            &self.glyphs,
            self.tabs[self.active].mark,
        )
    }

    fn on_quick(&self, x: f32, y: f32) -> bool {
        ui::inside(self.quick_rect(), x, y)
    }

    fn update_rect(&self) -> Option<ui::Rect> {
        let found = self.update.as_ref()?;
        let right = self.quick_rect()[0] - (8.0 * self.scale()).round();
        Some(quick::update_rect(right, self.chrome().height(), self.scale(), &self.glyphs, &quick::update_label(found)))
    }

    fn on_update(&self, x: f32, y: f32) -> bool {
        self.update_rect().is_some_and(|r| ui::inside(r, x, y))
    }

    /// Sync chip text; true when a click takes the conversation over.
    fn sync_label(&self) -> Option<(String, bool)> {
        let t = &self.tabs[self.active];
        if let TabSync::Held(holder) = &t.sync {
            let live = if t.session.as_ref().is_some_and(Session::is_mirror) { "Live from" } else { "Open on" };
            return Some((format!("{live} {holder} · take over here"), true));
        }
        let offline = matches!(self.sync_status, sync::Status::Offline(_)) || (self.sync_alert && self.sync.enabled());
        offline.then(|| ("sync offline".to_string(), false))
    }

    fn sync_rect(&self) -> Option<ui::Rect> {
        let (label, _) = self.sync_label()?;
        let right = self.update_rect().unwrap_or(self.quick_rect())[0] - (8.0 * self.scale()).round();
        Some(quick::update_rect(right, self.chrome().height(), self.scale(), &self.glyphs, &label))
    }

    fn on_sync_chip(&self, x: f32, y: f32) -> bool {
        self.sync_rect().is_some_and(|r| ui::inside(r, x, y))
    }

    /// Time left on the control grant, as "23 h" or "12 min". None without a grant.
    fn control_left(&self) -> Option<String> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let left = self.control_until? - now;
        (left > 0).then(|| if left >= 3600 { format!("{} h", left / 3600) } else { format!("{} min", (left / 60).max(1)) })
    }

    /// Chip of a live tab: what this PC may do in the conversation another PC runs.
    fn control_label(&self) -> Option<String> {
        let t = &self.tabs[self.active];
        if !matches!(t.sync, TabSync::Held(_)) || !t.session.as_ref().is_some_and(Session::is_mirror) {
            return None;
        }
        if let Some((note, until)) = &self.control_note
            && *until > Instant::now()
        {
            return Some(note.clone());
        }
        if let Some(code) = &self.control_code {
            let mut shown: String = code.chars().chain(std::iter::repeat('_')).take(8).collect();
            shown.insert(4, '-');
            return Some(format!("Code from the mail: {shown} · Enter"));
        }
        Some(match self.control_left() {
            Some(left) => format!("You type here · {left} left · release"),
            None => "Read only · ask for control by mail".to_string(),
        })
    }

    fn control_rect(&self) -> Option<ui::Rect> {
        let label = self.control_label()?;
        let right = self.sync_rect()?[0] - (8.0 * self.scale()).round();
        Some(quick::update_rect(right, self.chrome().height(), self.scale(), &self.glyphs, &label))
    }

    fn on_control_chip(&self, x: f32, y: f32) -> bool {
        self.control_rect().is_some_and(|r| ui::inside(r, x, y))
    }

    fn control_click(&mut self) {
        // A click first closes the message, then the code entry; only then does it act.
        let noted = self.control_note.take().is_some_and(|(_, until)| until > Instant::now());
        if !noted && self.control_code.take().is_none() {
            if self.control_left().is_some() {
                self.live.send(live::Cmd::Release);
            } else {
                self.live.send(live::Cmd::RequestControl);
                self.control_note = Some(("Sending the code…".to_string(), Instant::now() + Duration::from_secs(20)));
            }
        }
        self.mark_dirty();
    }

    /// A key on a live tab without control: the mail code, or nothing.
    fn control_key(&mut self, event: &winit::event::KeyEvent) {
        let Some(code) = self.control_code.as_mut() else { return };
        match &event.logical_key {
            Key::Named(NamedKey::Enter) if code.len() == 8 => {
                let code = code.clone();
                self.live.send(live::Cmd::Confirm(code));
                self.control_note = Some(("Checking the code…".to_string(), Instant::now() + Duration::from_secs(20)));
            }
            Key::Named(NamedKey::Backspace) => {
                code.pop();
            }
            Key::Named(NamedKey::Escape) => self.control_code = None,
            _ => {
                for c in event.text.as_deref().unwrap_or("").chars().filter(char::is_ascii_alphanumeric) {
                    if code.len() < 8 {
                        code.push(c.to_ascii_uppercase());
                    }
                }
            }
        }
        self.mark_dirty();
    }

    /// Keeps the live thread in step with the tabs: the ones this PC runs, the one it watches.
    fn update_live(&mut self) {
        let hosted: Vec<(String, u64, String, usize)> = self
            .tabs
            .iter()
            .filter(|t| t.sync == TabSync::Live)
            .filter_map(|t| {
                let s = t.session.as_ref().filter(|s| !s.is_mirror())?;
                // The viewer reads Claude's state from the first character of the title.
                let status = match t.title_busy {
                    Some(true) => "⠂ ",
                    Some(false) => "✳ ",
                    None => "",
                };
                Some((t.claude_id.clone()?, t.id, format!("{status}{}", t.title), Arc::as_ptr(&s.term) as usize))
            })
            .collect();
        if hosted != self.hosted {
            let list = hosted
                .iter()
                .filter_map(|(id, tab, title, _)| {
                    let t = self.tabs.iter().find(|t| t.id == *tab)?;
                    Some(live::Hosted {
                        id: id.clone(),
                        tab: *tab,
                        term: t.session.as_ref()?.term.clone(),
                        title: title.clone(),
                    })
                })
                .collect();
            self.live.send(live::Cmd::Hosts(list));
            self.hosted = hosted;
        }
        let a = self.active;
        let Some(t) = self.tabs.get(a) else { return };
        let want = match (&t.sync, &t.claude_id) {
            (TabSync::Held(_), Some(id)) if self.sync.enabled() && t.live_retry.is_none_or(|r| r <= Instant::now()) => Some((id.clone(), t.id, self.rows)),
            _ => None,
        };
        if want != self.watching {
            if let Some((old, ..)) = &self.watching
                && want.as_ref().is_none_or(|w| &w.0 != old)
            {
                self.live.send(live::Cmd::Unwatch(old.clone()));
            }
            if let Some((id, tab, rows)) = &want {
                self.live.send(live::Cmd::Watch { tab: *tab, id: id.clone(), rows: *rows });
            }
            self.watching = want;
        }
        // Signed out: the live screen gives way to the local conversation. A Ready verdict restarts it
        // already, and a download in progress must end first.
        if self.tabs[a].session.as_ref().is_some_and(Session::is_mirror) && self.tabs[a].sync == TabSync::Off {
            self.restart_session(a);
        }
    }

    fn on_live(&mut self, e: live::LiveEvent) {
        use live::LiveEvent as E;
        let note = |text: String, secs: u64| Some((text, Instant::now() + Duration::from_secs(secs)));
        match e {
            E::Frame { tab, frame, key } => {
                let Some(i) = self.tabs.iter().position(|t| t.id == tab && matches!(t.sync, TabSync::Held(_))) else { return };
                let Some(id) = self.tabs[i].claude_id.clone() else { return };
                let t = &mut self.tabs[i];
                if !t.session.as_ref().is_some_and(Session::is_mirror) {
                    // A new screen starts from a key frame: the other frames only change the last one.
                    if !key {
                        return self.live.send(live::Cmd::Resync(id));
                    }
                    // The read-only copy of the conversation gives way to the live screen.
                    t.thaw();
                    t.pause_at = None;
                    let live = self.live.clone();
                    let input = Box::new(move |bytes| live.send(live::Cmd::Input { id: id.clone(), bytes }));
                    let proxy = Proxy { proxy: self.proxy.clone(), id: tab };
                    t.session = Some(Session::mirror(proxy, self.cols, self.rows, input));
                    if i == self.active {
                        self.snap_cursor = true;
                    }
                }
                if let Some(s) = self.tabs[i].session.as_mut() {
                    s.feed(&frame);
                }
            }
            E::Ended { tab } => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                    t.live_retry = Some(Instant::now() + LIVE_RETRY);
                }
            }
            E::Control(until) => {
                self.control_until = until;
                if until.is_some() {
                    self.control_code = None;
                }
            }
            E::CodeSent(Ok(to)) => {
                self.control_code = Some(String::new());
                self.control_note = note(format!("Code sent to {to}: type it here"), 6);
            }
            E::CodeSent(Err(e)) => self.control_note = note(e, 8),
            E::Confirmed(Ok(until)) => {
                self.control_until = Some(until);
                self.control_code = None;
                self.control_note = note("You can type here for 24 h".to_string(), 4);
            }
            E::Confirmed(Err(e)) => {
                self.control_code = Some(String::new());
                self.control_note = note(e, 6);
            }
            E::Input { tab, bytes, from } => {
                let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab && t.sync == TabSync::Live) else { return };
                if let Some(s) = t.session.as_ref().filter(|s| !s.is_mirror()) {
                    s.write(bytes);
                    t.note = format!("typed from {from}");
                }
            }
            E::Watchers(list) => {
                // A grant does not let a viewer type here while this PC refuses remote keys.
                let allow = self.live.allowed();
                for t in &mut self.tabs {
                    let viewers = list.iter().find(|(tab, _)| *tab == t.id).map(|(_, v)| v.clone()).unwrap_or_default();
                    if viewers == t.watchers {
                        continue;
                    }
                    if t.sync == TabSync::Live {
                        let names: Vec<&str> = viewers.iter().map(|(n, _)| n.as_str()).collect();
                        t.note = match (names.is_empty(), allow && viewers.iter().any(|(_, c)| *c)) {
                            (true, _) => String::new(),
                            (false, true) => format!("{} can type", names.join(", ")),
                            (false, false) => format!("seen on {}", names.join(", ")),
                        };
                    }
                    t.watchers = viewers;
                }
            }
        }
        self.mark_dirty();
    }

    /// "Take over here": this PC becomes the one that runs the conversation.
    fn take_over(&mut self) {
        let t = &mut self.tabs[self.active];
        if let (Some(id), Some(cwd)) = (t.claude_id.clone(), t.launch.cwd.clone()) {
            self.sync.send(sync::Cmd::Open {
                tab: t.id,
                id,
                cwd,
                started: t.session.is_some(),
                takeover: true,
            });
        }
    }

    fn menu_layout(&self, m: &menu::Menu) -> menu::Layout {
        let (w, h) = self.renderer.size();
        menu::Layout::new(m.anchor, (w, h), self.scale(), &self.glyphs)
    }

    fn refresh_title(&self) {
        let title = format!("{} — DW Terminal", self.tabs[self.active].display_name());
        self.window.set_title(&title);
    }

    fn start_rename(&mut self, i: usize) {
        self.rename = Some((i, self.tabs[i].display_name().to_string()));
        self.rename_selected = true;
        self.window.request_redraw();
    }

    /// An empty name gives the title back to the child app.
    fn commit_rename(&mut self) {
        if let Some((i, buffer)) = self.rename.take() {
            let name = buffer.trim();
            self.tabs[i].name = (!name.is_empty()).then(|| name.to_string());
            self.refresh_title();
            self.window.request_redraw();
            self.persist();
        }
    }

    fn schedule_pause(&mut self, i: usize) {
        let t = &mut self.tabs[i];
        if t.mark.parks() && !t.paused {
            t.pause_at = Some(Instant::now() + PAUSE_DELAY);
        }
    }

    fn set_mark(&mut self, i: usize, mark: Mark) {
        let active = self.active;
        // The row moves to another group: keep the active one in view.
        self.reveal_active |= i == active;
        let t = &mut self.tabs[i];
        t.mark = mark;
        if mark.parks() {
            // Esc interrupts the running Claude turn, so a parked session stops spending tokens.
            if t.status() == Status::Working {
                if let Some(session) = &t.session {
                    session.write(b"\x1b".as_slice());
                }
            }
            if i != active {
                t.pause_at = Some(Instant::now() + PAUSE_DELAY);
            }
        } else {
            t.pause_at = None;
            t.set_paused(false);
        }
        self.window.request_redraw();
        self.persist();
    }

    /// Freezes parked sessions whose delay ran out. Returns the next deadline.
    fn run_pauses(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let active = self.active;
        let mut next: Option<Instant> = None;
        let mut changed = false;
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let Some(at) = t.pause_at else { continue };
            // A read-only tab freezes even on screen, once Claude has drawn the conversation.
            if i == active && !matches!(t.sync, TabSync::Held(_)) {
                t.pause_at = None;
                continue;
            }
            if now >= at {
                if t.last_output.elapsed() < ACTIVITY_WINDOW {
                    // Still printing: wait until the session is quiet.
                    t.pause_at = Some(now + PAUSE_DELAY);
                } else {
                    t.set_paused(true);
                    t.pause_at = None;
                    changed = true;
                }
            }
            if let Some(at) = t.pause_at {
                next = Some(next.map_or(at, |n: Instant| n.min(at)));
            }
        }
        if changed {
            self.window.request_redraw();
        }
        next
    }

    fn settings_layout(&self, themes: usize) -> settings::Layout {
        let (w, h) = self.renderer.size();
        settings::Layout::new(w, h, self.scale(), self.glyphs.cell_w, self.glyphs.cell_h, themes, self.actions.len(), self.settings_scroll)
    }

    fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        // The WebView is a native window above the GPU surface: it would cover the settings card.
        self.viewer.cover(self.settings_open);
        self.settings_scroll = 0.0;
        self.settings_hover = None;
        self.hover = None;
        self.window.request_redraw();
    }

    /// Accent of the active session: cursor, halo, selection and backdrop follow it.
    /// Displayed accent: eases from the previous session color to the current one.
    fn accent_now(&self) -> [f32; 4] {
        if !self.color_fade {
            return self.accent_to;
        }
        let k = (self.accent_since.elapsed().as_secs_f32() / ACCENT_FADE.as_secs_f32()).min(1.0);
        let k = k * k * (3.0 - 2.0 * k);
        std::array::from_fn(|i| self.accent_from[i] + (self.accent_to[i] - self.accent_from[i]) * k)
    }

    /// Starts a crossfade when the target accent changes (new session, new mark).
    fn update_accent(&mut self) {
        let target = to_linear4(self.tabs[self.active].accent(), 1.0);
        if target != self.accent_to {
            self.accent_from = self.accent_now();
            self.accent_to = target;
            self.accent_since = Instant::now();
        }
    }

    fn accent_fading(&self) -> bool {
        self.color_fade && self.accent_since.elapsed() < ACCENT_FADE
    }

    /// First palette color that no open session uses.
    fn free_color(&self) -> usize {
        (0..TAB_COLORS.len())
            .find(|c| !self.tabs.iter().any(|t| t.color == *c))
            .unwrap_or(self.next_id as usize % TAB_COLORS.len())
    }

    fn set_cursor_icon(&mut self, icon: CursorIcon) {
        if icon != self.cursor_icon {
            self.cursor_icon = icon;
            self.window.set_cursor(icon);
        }
    }

    /// Top-left of the terminal grid: right of the sidebar, under the title strip.
    /// The grid hangs from the bottom of the window: the part of a row left over goes under the title strip.
    fn origin(&self) -> (f32, f32) {
        let p = ((if self.sidebar_visible { self.conversation_gap } else { PADDING }) * self.scale()).round();
        let (_, h) = self.renderer.size();
        let top = (chrome::TITLE_H * self.scale()).round();
        let bottom = (BOTTOM_PAD * self.scale()).round();
        let left_over = (h - top - bottom - self.rows as f32 * self.glyphs.cell_h).max(0.0).floor();
        (self.sidebar_px() + p, top + left_over)
    }

    fn chrome(&self) -> chrome::Chrome {
        let (w, h) = self.renderer.size();
        chrome::Chrome::new(w, h, self.scale(), self.sidebar_px())
    }

    fn session(&self) -> &Session {
        self.tabs[self.active].session.as_ref().expect("the active session is started")
    }

    fn grid_size(&self) -> (usize, usize) {
        let (w, h) = self.renderer.size();
        let (ox, _) = self.origin();
        let pad = (PADDING * self.scale()).round();
        let top = (chrome::TITLE_H * self.scale()).round();
        let bottom = (BOTTOM_PAD * self.scale()).round();
        let cols = ((w - self.viewer_px() - ox - pad) / self.glyphs.cell_w - RESERVE_COLS).floor().max(2.0) as usize;
        let rows = ((h - top - bottom) / self.glyphs.cell_h).floor().max(1.0) as usize;
        (cols, rows)
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.window.request_redraw();
    }

    fn cell_at(&self, pos: PhysicalPosition<f64>) -> (usize, usize) {
        let (_, oy) = self.origin();
        let y = pos.y as f32 - oy;
        let ch = self.glyphs.cell_h;
        // The visible row whose drawn band holds the pixel, else the nearest one.
        let dist = |t: f32| if y < t { t - y } else { (y - t - ch).max(0.0) };
        let row = self
            .row_top
            .iter()
            .enumerate()
            .filter_map(|(r, t)| t.map(|t| (r, t)))
            .min_by(|a, b| dist(a.1).total_cmp(&dist(b.1)))
            .map_or((y / ch).max(0.0) as usize, |(r, _)| r);
        // A live screen keeps the size of the other PC: clamp to the terminal, not to the window.
        let (rows, cols) = match self.tabs.get(self.active).and_then(|t| t.session.as_ref()) {
            Some(s) => (s.rows.min(self.rows), s.cols.min(self.cols)),
            None => (self.rows, self.cols),
        };
        let row = row.min(rows.max(1) - 1);
        let col = self.col_at(pos.x as f32, row) as usize;
        (col.min(cols.max(1) - 1), row)
    }

    /// Grid column (with its fraction) under x on a screen row.
    /// Undoes what the drawing adds: the row indent (code, messages, the prompt card) and hidden link URLs.
    fn col_at(&self, x: f32, row: usize) -> f32 {
        let cw = self.glyphs.cell_w;
        let raw = ((x - self.origin().0) / cw).max(0.0);
        let (dx, from) = self.row_shift.get(row).copied().unwrap_or((0.0, 0));
        let col = if raw as usize >= from { (raw - dx / cw).max(from as f32) } else { raw };
        let whole = col as usize;
        self.row_pull.get(row).map_or(whole, |p| unpull(p, whole)) as f32 + col.fract()
    }

    /// Grid point (history-aware) and cell side under a pixel position.
    fn grid_point(&self, pos: PhysicalPosition<f64>) -> (Point, Side) {
        let (col, row) = self.cell_at(pos);
        let in_cell = self.col_at(pos.x as f32, row) - col as f32;
        let side = if in_cell < 0.5 { Side::Left } else { Side::Right };
        let offset = self.session().term.lock().grid().display_offset() as i32;
        (Point::new(Line(row as i32 - offset), Column(col)), side)
    }

    /// Link under a pixel position in the terminal area.
    fn link_at(&self, pos: PhysicalPosition<f64>) -> Option<usize> {
        if (pos.x as f32) < self.origin().0 {
            return None;
        }
        let (col, row) = self.cell_at(pos);
        self.links.iter().position(|l| l.row == row && col >= l.start && col < l.end)
    }

    fn mode(&self) -> TermMode {
        *self.session().term.lock().mode()
    }

    fn spawn_tab(&mut self, _proxy: &EventLoopProxy<UserEvent>, program: &str, args: &[String], cwd: Option<&std::path::Path>) {
        let id = self.next_id;
        self.next_id += 1;
        let cwd = cwd.map(std::path::Path::to_path_buf).or_else(|| std::env::current_dir().ok());
        let mut args = args.to_vec();
        let mut claude_id = None;
        if persist::is_claude(program) {
            let claimed: Vec<String> = self.tabs.iter().filter_map(|t| t.claude_id.clone()).collect();
            claude_id = take_claude_id(&mut args, cwd.as_deref(), &claimed);
        }
        let mut tab = Tab::new(
            id,
            Launch {
                program: program.to_string(),
                args,
                cwd,
            },
            self.free_color(),
        );
        tab.claude_id = claude_id;
        start_session(&self.proxy, &self.sync, &mut tab, self.cols, self.rows, self.glyphs.cell_w, self.glyphs.cell_h);
        if tab.session.is_some() {
            self.tabs.push(tab);
            self.activate(self.tabs.len() - 1);
            self.persist();
        }
    }

    /// Saves every session for the next launch. Resolves the conversation id of sessions opened with the picker.
    fn persist(&mut self) {
        self.apply_hooks();
        let claimed: Vec<String> = self.tabs.iter().filter_map(|t| t.claude_id.clone()).collect();
        for t in &mut self.tabs {
            if t.claude_id.is_none() && t.session.is_some() && persist::is_claude(&t.launch.program) {
                if let Some(cwd) = t.launch.cwd.as_deref() {
                    t.claude_id = persist::newest_session(cwd, Some(t.started_at), &claimed);
                    if t.claude_id.is_some() {
                        t.launch.args.retain(|a| a != "--resume");
                    }
                }
            }
        }
        let saved: Vec<persist::Saved> = self
            .tabs
            .iter()
            .map(|t| persist::Saved {
                claude_id: t.claude_id.clone(),
                program: t.launch.program.clone(),
                cwd: t.launch.cwd.clone(),
                name: t.name.clone(),
                title: Some(t.title.clone()),
                mark: t.mark,
                color: t.color,
            })
            .collect();
        persist::save(&saved, self.active);
        // The sync thread maps the local folders back to the original ones.
        if self.sync.enabled() {
            self.sync.send(sync::Cmd::Tabs(persist::encode(&saved, self.active)));
        }
    }

    fn activate(&mut self, index: usize) {
        self.activate_with(index, true);
    }

    /// `gate`: a tab behind the server waits for its download before it starts.
    fn activate_with(&mut self, index: usize, gate: bool) {
        if index >= self.tabs.len() {
            return;
        }
        if gate && self.tabs[index].session.is_none() && self.sync_gate(index) {
            return;
        }
        self.scroll_frac = 0.0;
        self.app_frac = 0.0;
        self.app_fixed = (0, 0);
        self.app_old.clear();
        self.prev_rows.clear();
        if self.tabs[index].session.is_none() {
            let (cols, rows, cw, ch) = (self.cols, self.rows, self.glyphs.cell_w, self.glyphs.cell_h);
            start_session(&self.proxy, &self.sync, &mut self.tabs[index], cols, rows, cw, ch);
            if self.tabs[index].session.is_none() {
                return;
            }
        }
        let previous = self.active;
        if previous != index && previous < self.tabs.len() {
            self.schedule_pause(previous);
        }
        self.active = index;
        self.selecting = false;
        self.reveal_active = true;
        let tab = &mut self.tabs[index];
        tab.done = false;
        tab.bell = false;
        tab.refresh_branch();
        tab.pause_at = None;
        tab.set_paused(false);
        if matches!(tab.sync, TabSync::Held(_)) && !tab.paused {
            tab.pause_at = Some(Instant::now() + PAUSE_DELAY);
        }
        self.switch_viewer();
        self.refresh_title();
        self.snap_cursor = true;
        self.mark_dirty();
    }

    fn close_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return !self.tabs.is_empty();
        }
        // A frozen child cannot handle the console close event: thaw it first.
        self.tabs[index].thaw();
        if let Some(id) = self.tabs[index].claude_id.clone() {
            // Another PC runs it: close it here only, the shared list keeps it for that PC.
            let hide = matches!(self.tabs[index].sync, TabSync::Held(_)) || self.remote.get(&id).is_some_and(|r| r.holder.is_some());
            self.sync.send(sync::Cmd::Close { id, delete: !hide, hide });
        }
        if self.pending_activate == Some(self.tabs[index].id) {
            self.pending_activate = None;
        }
        self.tabs.remove(index);
        self.menu = None;
        self.rename = None;
        if self.tabs.is_empty() {
            self.persist();
            return false;
        }
        if self.active > index || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        let active = self.active;
        // Force the switch: the old active index may now point to another session.
        // No sync gate here: the active tab must start (C1 then checks it).
        self.active = usize::MAX;
        self.activate_with(active, false);
        self.persist();
        true
    }

    /// Follows the session id each Claude tab reports from its SessionStart hook (/clear, /resume).
    /// The sync forgets the old conversation and opens the new one. Returns true when an id changed.
    fn apply_hooks(&mut self) -> bool {
        let Some(dir) = hook::dir() else { return false };
        let answers = hook::take(&dir);
        if answers.is_empty() {
            return false;
        }
        let changes = hook::changes(self.tabs.iter().map(|t| (t.hook_key.as_str(), t.claude_id.as_deref())), &answers);
        for (i, id) in &changes {
            let t = &mut self.tabs[*i];
            log_line(&format!("session hook: tab {} now {id}", t.id));
            let old = t.claude_id.replace(id.clone());
            t.launch.args.retain(|a| a != "--resume");
            if let Some(old) = old {
                self.sync.send(sync::Cmd::Close { id: old, delete: true, hide: false });
            }
            if let (true, Some(cwd)) = (t.session.is_some(), t.launch.cwd.clone()) {
                self.sync.send(sync::Cmd::Open {
                    tab: t.id,
                    id: id.clone(),
                    cwd,
                    started: true,
                    takeover: false,
                });
                if self.sync.enabled() && !matches!(t.sync, TabSync::Held(_)) {
                    t.set_sync(TabSync::Checking);
                }
            }
        }
        !changes.is_empty()
    }

    /// C2: a not-started Claude tab behind the server, held elsewhere, or without its transcript
    /// waits for the download. Returns true when the activation waits.
    fn sync_gate(&mut self, i: usize) -> bool {
        let t = &self.tabs[i];
        if !self.sync.enabled() || t.gate_done || !persist::is_claude(&t.launch.program) {
            return false;
        }
        let Some(id) = t.claude_id.clone() else { return false };
        if matches!(t.sync, TabSync::Downloading(_)) {
            self.pending_activate = Some(t.id);
            return true;
        }
        // A folder of another PC that does not exist here: ask once for the local one.
        if let Some(cwd) = t.launch.cwd.as_deref().filter(|c| !c.is_dir()) {
            let remote = t.sync_cwd.clone().unwrap_or_else(|| cwd.to_string_lossy().to_string());
            let Some(dir) = pick_folder(&self.window, None) else { return true };
            self.sync.send(sync::Cmd::Folder {
                remote: remote.clone(),
                local: dir.clone(),
            });
            for t in &mut self.tabs {
                let missing = t.launch.cwd.as_deref().filter(|c| !c.is_dir());
                let same = |c: &std::path::Path| t.sync_cwd.as_deref() == Some(remote.as_str()) || c.to_string_lossy() == remote;
                if missing.is_some_and(same) {
                    t.launch.cwd = Some(dir.clone());
                }
            }
            self.persist();
        }
        let t = &self.tabs[i];
        let Some(cwd) = t.launch.cwd.clone() else { return false };
        let known = self.remote.get(&id).is_some_and(|r| r.behind || r.holder.is_some());
        if !known && !(t.from_remote && !persist::transcript_exists(&cwd, &id)) {
            return false;
        }
        self.sync.send(sync::Cmd::Open {
            tab: t.id,
            id,
            cwd,
            started: false,
            takeover: false,
        });
        self.pending_activate = Some(t.id);
        self.tabs[i].set_sync(TabSync::Downloading(0));
        self.mark_dirty();
        true
    }

    /// Kills the session, installs the downloaded transcript and starts Claude again, in one call:
    /// the active tab is never left without a session (C3). The new tab id ignores the old exit (C4).
    fn restart_session(&mut self, i: usize) -> bool {
        let old = self.tabs[i].id;
        let new = self.next_id;
        self.next_id += 1;
        let tab = &mut self.tabs[i];
        tab.thaw();
        tab.session = None;
        tab.id = new;
        tab.pause_at = None;
        if self.viewer_owner == Some(old) {
            self.viewer_owner = Some(new);
        }
        if self.pending_activate == Some(old) {
            self.pending_activate = Some(new);
        }
        let (cols, rows, cw, ch) = (self.cols, self.rows, self.glyphs.cell_w, self.glyphs.cell_h);
        start_session(&self.proxy, &self.sync, &mut self.tabs[i], cols, rows, cw, ch);
        if self.tabs[i].session.is_none() {
            return self.close_tab(i);
        }
        self.snap_cursor = true;
        self.mark_dirty();
        true
    }

    /// Read-only tab: freezes once Claude has drawn the conversation.
    fn hold(&mut self, i: usize, holder: String) {
        let t = &mut self.tabs[i];
        t.set_sync(TabSync::Held(holder));
        if t.session.is_some() {
            t.pause_at = Some(Instant::now() + PAUSE_DELAY);
        }
    }

    /// Handles one sync event. Returns false when the last tab closed.
    fn on_sync(&mut self, e: sync::SyncEvent) -> bool {
        use sync::{SyncEvent as E, Verdict as V};
        match e {
            E::Status(s) => {
                let signed_out = s == sync::Status::SignedOut;
                if matches!(s, sync::Status::Online(_)) {
                    self.sync_alert = false;
                }
                self.sync_status = s;
                if signed_out {
                    self.remote.clear();
                    self.pending_activate = None;
                    for t in &mut self.tabs {
                        t.set_sync(TabSync::Off);
                        t.gate_done = false;
                    }
                }
            }
            E::State(list) => self.remote = list.into_iter().map(|r| (r.id.clone(), r)).collect(),
            E::Verdict { tab, v } => {
                let Some(i) = self.tabs.iter().position(|t| t.id == tab) else { return true };
                let pending = self.pending_activate == Some(tab);
                if pending {
                    self.pending_activate = None;
                }
                let t = &mut self.tabs[i];
                t.gate_done = true;
                if let Some(r) = t.claude_id.as_ref().and_then(|id| self.remote.get_mut(id)) {
                    r.behind = false;
                }
                match v {
                    V::Ready { restart } => {
                        // A live screen has no process: the conversation starts here now.
                        let restart = restart || t.session.as_ref().is_some_and(Session::is_mirror);
                        t.set_sync(TabSync::Live);
                        if let Some(r) = t.claude_id.as_ref().and_then(|id| self.remote.get_mut(id)) {
                            r.holder = None;
                        }
                        self.sync_alert = false;
                        if restart {
                            return self.restart_session(i);
                        }
                        let t = &mut self.tabs[i];
                        t.pause_at = None;
                        if !t.mark.parks() {
                            t.set_paused(false);
                        }
                        if pending {
                            self.activate(i);
                        }
                    }
                    V::Stale => {
                        t.set_paused(true);
                        t.set_sync(TabSync::Downloading(0));
                    }
                    V::Held { holder, restart } => {
                        let mut i = i;
                        // A live screen has no process to restart: the download waits for the next start.
                        if restart && !self.tabs[i].session.as_ref().is_some_and(Session::is_mirror) {
                            let new = self.next_id;
                            if !self.restart_session(i) {
                                return false;
                            }
                            match self.tabs.iter().position(|t| t.id == new) {
                                Some(j) => i = j,
                                None => return true,
                            }
                        }
                        self.hold(i, holder);
                        if pending {
                            self.activate(i);
                        }
                    }
                    V::Offline => {
                        self.sync_alert = true;
                        // A read-only tab stays read-only: the other PC may still run it.
                        if !matches!(t.sync, TabSync::Held(_)) {
                            t.set_sync(TabSync::Off);
                            if t.session.is_some() && !t.mark.parks() {
                                t.set_paused(false);
                            }
                        }
                        if pending {
                            let local = t
                                .claude_id
                                .as_deref()
                                .zip(t.launch.cwd.as_deref())
                                .is_some_and(|(id, cwd)| persist::transcript_exists(cwd, id));
                            if local {
                                self.activate(i);
                            } else {
                                self.tabs[i].gate_done = false;
                            }
                        }
                    }
                }
            }
            E::Progress { tab, pct } => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab && matches!(t.sync, TabSync::Downloading(_))) {
                    t.set_sync(TabSync::Downloading(pct));
                }
            }
            E::Lost { id, holder } => {
                if let Some(i) = self.tabs.iter().position(|t| t.claude_id.as_deref() == Some(id.as_str())) {
                    self.tabs[i].set_paused(true);
                    self.tabs[i].set_sync(TabSync::Held(holder));
                }
            }
            E::Tabs { list, removed } => self.merge_tabs(list, removed),
            E::Fork { from, id } => {
                if let Some(src) = self.tabs.iter().find(|t| t.claude_id.as_deref() == Some(from.as_str())) {
                    let name = format!("{} (fork)", src.display_name());
                    let launch = Launch {
                        program: src.launch.program.clone(),
                        args: Vec::new(),
                        cwd: src.launch.cwd.clone(),
                    };
                    let mut t = Tab::new(self.next_id, launch, self.free_color());
                    self.next_id += 1;
                    t.claude_id = Some(id);
                    t.name = Some(name);
                    self.tabs.push(t);
                    self.persist();
                }
            }
            // App handles the settings before this point.
            E::Settings(_) => {}
            E::Hooks => {
                if self.apply_hooks() {
                    self.persist();
                }
            }
            E::LoginDone(r) => match r {
                Ok(()) => {
                    self.sync_form = None;
                    self.take_focus();
                    self.persist();
                }
                Err(msg) => {
                    if let Some(f) = &self.sync_form {
                        f.error(&msg);
                    }
                }
            },
        }
        self.mark_dirty();
        true
    }

    /// Shared list from another PC: adds its unknown tabs (not started), removes the closed ones
    /// that never started here. Started tabs stay.
    fn merge_tabs(&mut self, list: Vec<persist::Saved>, removed: Vec<String>) {
        for s in list {
            let Some(id) = s.claude_id else { continue };
            // Known tab: the last list wins for the name and the mark, so both PCs agree.
            if let Some(t) = self.tabs.iter_mut().find(|t| t.claude_id.as_deref() == Some(id.as_str())) {
                t.name = s.name;
                t.mark = s.mark;
                // The PC that runs the conversation titles it; the others take that title, opened or not.
                let runs_here = !matches!(t.sync, TabSync::Held(_)) && t.session.as_ref().is_some_and(|x| !x.is_mirror());
                if let Some(title) = s.title.filter(|x| !runs_here && !x.is_empty() && !is_generic_claude_title(x)) {
                    t.title = clean_title(&title);
                }
                continue;
            }
            let sync_cwd = s.cwd.as_ref().map(|c| c.to_string_lossy().to_string());
            let launch = Launch {
                program: s.program,
                args: Vec::new(),
                cwd: s.cwd,
            };
            let mut t = Tab::new(self.next_id, launch, s.color % TAB_COLORS.len());
            self.next_id += 1;
            t.claude_id = Some(id);
            t.name = s.name;
            if let Some(title) = s.title {
                t.title = clean_title(&title);
            }
            t.mark = s.mark;
            t.from_remote = true;
            t.sync_cwd = sync_cwd;
            self.tabs.push(t);
        }
        for id in removed {
            let Some(i) = self
                .tabs
                .iter()
                .position(|t| t.claude_id.as_deref() == Some(id.as_str()) && t.session.is_none())
            else {
                continue;
            };
            if i == self.active {
                continue;
            }
            if self.pending_activate == Some(self.tabs[i].id) {
                self.pending_activate = None;
            }
            self.sync.send(sync::Cmd::Close { id, delete: false, hide: false });
            self.tabs.remove(i);
            if self.active > i {
                self.active -= 1;
            }
            self.menu = None;
            self.rename = None;
        }
        self.persist();
    }

    fn open_sync_form(&mut self, theme: &Theme) {
        if self.sync_form.is_some() {
            return;
        }
        let (w, h) = self.renderer.size();
        let r = sync_form::rect(w, h, self.scale());
        let css = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        let accent = self.tabs[self.active].accent();
        let colors = sync_form::Colors {
            bg_rgba: {
                let c = theme.colors[theme::BACKGROUND];
                (c.r, c.g, c.b, 255)
            },
            bg: css(theme.colors[theme::BACKGROUND]),
            fg: css(theme.colors[theme::FOREGROUND]),
            accent: css(accent),
        };
        self.sync_form = sync_form::Form::open(&self.window, &self.proxy, r, &colors);
    }

    /// Applies a settings slider value, 0 to 1. The gap sliders snap to whole px.
    fn set_slider(&mut self, hit: settings::Hit, v: f32) {
        let px = (v * config::MAX_GAP).round();
        match hit {
            settings::Hit::ConversationGap if px != self.conversation_gap => {
                self.conversation_gap = px;
                self.relayout();
            }
            settings::Hit::TabPad => self.tab_pad = px,
            settings::Hit::TypeColor => self.type_color = v,
            _ => {}
        }
    }

    fn relayout(&mut self) {
        // Behind a full screen page the sessions keep their grid: a resize makes Claude print again.
        let (cols, rows) = if self.viewer.full { (self.cols, self.rows) } else { self.grid_size() };
        self.cols = cols;
        self.rows = rows;
        let (cw, ch) = (self.glyphs.cell_w, self.glyphs.cell_h);
        for tab in &mut self.tabs {
            if let Some(session) = &mut tab.session {
                session.resize(cols, rows, cw, ch);
            }
        }
        if self.viewer.open {
            self.viewer.set_bounds(self.viewer_body());
        }
        if let Some(form) = &self.sync_form {
            let (w, h) = self.renderer.size();
            form.set_bounds(sync_form::rect(w, h, self.scale()));
        }
        if let Some((form, _)) = &self.action_form {
            let (w, h) = self.renderer.size();
            form.set_bounds(action_form::rect(w, h, self.scale()));
        }
        self.snap_cursor = true;
        self.mark_dirty();
    }

    fn set_font(&mut self, pt: f32) {
        self.font_pt = pt.clamp(6.0, 40.0);
        self.glyphs.set_size(font_px(self.font_pt, self.scale()));
        self.relayout();
    }

    /// One click starts a selection, two select a word, three a line. A repeat click must hit the same cell.
    fn start_selection(&mut self) {
        let now = Instant::now();
        let cell = self.cell_at(self.mouse_px);
        // Rules, chips, the mode line and the agent list are not text: a press there selects nothing.
        let Some(zone) = self.zone_at(cell.1) else {
            self.clear_selection();
            self.prompt_all = None;
            return self.mark_dirty();
        };
        self.sel_zone = zone;
        let (point, side) = self.clamp_to_zone(self.grid_point(self.mouse_px));
        let repeat = now.duration_since(self.last_click) < Duration::from_millis(400) && cell == self.last_click_cell;
        self.clicks = if repeat { self.clicks % 3 + 1 } else { 1 };
        self.last_click = now;
        self.last_click_cell = cell;
        let ty = match self.clicks {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        self.select(ty, (point, side), (point, side));
        self.selecting = true;
        self.prompt_all = None;
        self.mark_dirty();
    }

    /// Area of a screen row for a new selection. None on the parts of the prompt area that are not text.
    fn zone_at(&self, row: usize) -> Option<SelZone> {
        match (self.prompt_box, self.prompt_floor) {
            (Some((t, b)), _) if row > t && row < b => Some(SelZone::Prompt),
            (_, Some(floor)) if row >= floor => None,
            (_, Some(_)) => Some(SelZone::Conversation),
            _ => Some(SelZone::Free),
        }
    }

    /// Keeps a point of the drag inside the area where the drag started.
    /// In the prompt: its text rows, after the 2 cells of "❯ ". In the conversation: above the prompt area.
    fn clamp_to_zone(&self, (point, side): (Point, Side)) -> (Point, Side) {
        let offset = self.session().term.lock().grid().display_offset() as i32;
        let last = Column(self.session().cols.saturating_sub(1));
        match (self.sel_zone, self.prompt_box, self.prompt_floor) {
            (SelZone::Prompt, Some((t, b)), _) => {
                let (lo, hi) = (Line(t as i32 + 1 - offset), Line(b as i32 - 1 - offset));
                if point.line < lo {
                    (Point::new(lo, Column(2)), Side::Left)
                } else if point.line > hi {
                    (Point::new(hi, last), Side::Right)
                } else if point.column.0 < 2 {
                    (Point::new(point.line, Column(2)), Side::Left)
                } else {
                    (point, side)
                }
            }
            (SelZone::Conversation, _, Some(floor)) => {
                let hi = Line(floor as i32 - 1 - offset);
                if point.line > hi { (Point::new(hi, last), Side::Right) } else { (point, side) }
            }
            _ => (point, side),
        }
    }

    /// Text of Claude's prompt: (first point, last point, upper bound of its chars). None when empty.
    /// Rows start with "❯ " or a 2-cell indent; dim cells are Claude's placeholder.
    fn prompt_span(&self) -> Option<(Point, Point, usize)> {
        let (top, bottom) = self.prompt_box?;
        let term = self.session().term.lock();
        let grid = term.grid();
        if grid.display_offset() != 0 {
            return None;
        }
        let cols = grid.columns();
        let last_text = |r: usize| {
            let row = &grid[Line(r as i32)];
            (2..cols).rev().find(|&c| {
                let cell = &row[Column(c)];
                !cell.c.is_whitespace() && cell.c != '\0' && !cell.flags.contains(Flags::DIM)
            })
        };
        let rows: Vec<(usize, usize)> = (top + 1..bottom).filter_map(|r| last_text(r).map(|l| (r, l))).collect();
        let (&(first_row, _), &(last_row, last)) = (rows.first()?, rows.last()?);
        // A long prompt scrolls inside the box: the top rule reads "↑ N more".
        let rule: String = (0..cols).map(|c| grid[Line(top as i32)][Column(c)].c).collect();
        let hidden: usize = rule.split('↑').nth(1).and_then(|s| s.split_whitespace().next()?.parse().ok()).unwrap_or(0);
        let bound = rows.iter().map(|&(_, l)| l + 1).sum::<usize>() + rows.len() + hidden * (cols + 1) + 64;
        Some((Point::new(Line(first_row as i32), Column(2)), Point::new(Line(last_row as i32), Column(last)), bound))
    }

    /// Erases Claude's prompt after Ctrl+A: caret to the end, then backspaces.
    /// Ctrl+C or Esc would also interrupt a running Claude, so they are not used.
    fn clear_prompt(&mut self) -> bool {
        let Some(n) = self.prompt_all.take() else {
            return false;
        };
        let right: &[u8] = if self.mode().contains(TermMode::APP_CURSOR) { b"\x1bOC" } else { b"\x1b[C" };
        let mut bytes = right.repeat(n);
        bytes.extend(std::iter::repeat_n(0x7f, n));
        self.clear_selection();
        self.session().write(bytes);
        true
    }

    /// Selects from `a` to `b` in the active session. The selection is kept across the app's redraws.
    fn select(&mut self, ty: SelectionType, a: (Point, Side), b: (Point, Side)) {
        let tab = &mut self.tabs[self.active];
        let Some(session) = tab.session.as_ref() else {
            return;
        };
        let mut term = session.term.lock();
        let mut kept = keep::Kept::start(&mut term, ty, a);
        kept.extend(&mut term, b);
        tab.kept = Some(kept);
    }

    fn clear_selection(&mut self) {
        self.tabs[self.active].kept = None;
        self.session().term.lock().selection = None;
    }

    /// Selects the whole link and copies its text.
    fn select_link(&mut self, i: usize) {
        let (row, start, end, text) = {
            let l = &self.links[i];
            (l.row, l.start, l.end, l.url.clone())
        };
        let line = Line(row as i32 - self.session().term.lock().grid().display_offset() as i32);
        self.select(SelectionType::Simple, (Point::new(line, Column(start)), Side::Left), (Point::new(line, Column(end.saturating_sub(1))), Side::Right));
        self.prompt_all = None;
        let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
        self.mark_dirty();
    }

    /// Returns false when nothing is selected. A selection the app has just erased copies its kept text.
    /// Text selected in Claude's prompt is copied without the "❯ " and the indent of its rows.
    fn copy_selection(&mut self) -> bool {
        let shown = {
            let term = self.session().term.lock();
            let offset = term.grid().display_offset() as i32;
            let prompt = self.prompt_box.map(|(t, b)| (Line(t as i32 + 1 - offset), Line(b as i32 - 1 - offset)));
            term.selection.as_ref().and_then(|s| s.to_range(&*term)).map(|r| keep::copy_text(&term, r, prompt)).filter(|t| !t.is_empty())
        };
        let kept = self.tabs[self.active].kept.as_ref().map(|k| k.text.clone());
        let Some(text) = shown.or(kept).filter(|t| !t.is_empty()) else {
            return false;
        };
        let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
        true
    }

    /// Pastes the clipboard: files as their paths, text as a bracketed paste, anything else
    /// (a screenshot) as Alt+V, the Claude Code shortcut that attaches the clipboard image.
    fn paste(&mut self) -> bool {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return false;
        };
        if let Ok(files) = clipboard.get().file_list() {
            if !files.is_empty() {
                self.paste_paths(&files);
                return true;
            }
        }
        match clipboard.get_text() {
            Ok(text) => {
                self.clear_prompt();
                self.paste_text(&text);
            }
            Err(_) => self.session().write(b"\x1bv".as_slice()),
        }
        true
    }

    /// Pastes paths separated by spaces, quoted when they hold a space.
    fn paste_paths(&mut self, files: &[std::path::PathBuf]) {
        let paths: Vec<String> = files
            .iter()
            .map(|f| {
                let p = f.to_string_lossy();
                if p.contains(' ') { format!("\"{p}\"") } else { p.to_string() }
            })
            .collect();
        self.clear_prompt();
        self.paste_text(&paths.join(" "));
    }

    fn paste_text(&self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.mode().contains(TermMode::BRACKETED_PASTE) {
            self.session()
                .write(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes());
        } else {
            self.session().write(text.into_bytes());
        }
    }

    fn scroll(&mut self, lines: i32) {
        if lines == 0 {
            return;
        }
        let mode = self.mode();
        if mode.intersects(TermMode::MOUSE_MODE) || mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            self.app_wheel_at = Some(Instant::now());
        }
        if mode.intersects(TermMode::MOUSE_MODE) {
            let (col, row) = self.cell_at(self.mouse_px);
            let button = if lines > 0 { 64 } else { 65 };
            for _ in 0..lines.abs() {
                if let Some(b) = input::encode_mouse(button, col, row, true, mode) {
                    self.session().write(b);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let seq: &[u8] = if lines > 0 { b"\x1bOA" } else { b"\x1bOB" };
            self.session().write(seq.repeat(lines.unsigned_abs() as usize));
        } else {
            let moved = {
                let mut term = self.session().term.lock();
                let before = term.grid().display_offset() as i32;
                term.scroll_display(Scroll::Delta(lines));
                term.grid().display_offset() as i32 - before
            };
            // The content jumps at once, then is drawn from its old place and eased to the new one.
            if self.smooth_scroll && moved != 0 {
                let limit = self.rows as f32 * self.glyphs.cell_h;
                self.scroll_frac = (self.scroll_frac - moved as f32 * self.glyphs.cell_h).clamp(-limit, limit);
            }
            self.mark_dirty();
        }
    }

    fn rebuild(&mut self, theme: &Theme) {
        self.term_instances.clear();
        let (cw, ch) = (self.glyphs.cell_w, self.glyphs.cell_h);
        // While a scroll eases in, rows outside the viewport slide into view: build them too.
        // Rows below use grid indices: grid row = screen row + pad.
        // Three spare rows: the next wheel step finds its rows already built.
        let pad = if self.scroll_frac == 0.0 { 0 } else { ((self.scroll_frac.abs() / ch).ceil() as usize + 3).min(self.rows) };
        self.scroll_pad = pad;
        let n = self.rows + 2 * pad;
        let (ox, oy) = self.origin();
        let oy = oy - pad as f32 * ch;
        let term = self.session().term.clone();
        let term = term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let default_bg = colors[BACKGROUND].unwrap_or(theme.colors[BACKGROUND]);

        let mut overlay: Vec<Instance> = Vec::with_capacity(4096);
        let cursor = content.cursor;
        let cursor_row = cursor.point.line.0 + offset;
        let crow = cursor_row + pad as i32;
        let cursor_col = cursor.point.column.0;
        let block_cursor = self.focused && cursor.shape == CursorShape::Block;
        let selection = content.selection;
        let accent = self.tabs[self.active].accent();
        let s = self.scale();

        // Pass 1: visible cells, row by row.
        struct Visible {
            row: usize,
            col: usize,
            point: Point,
            c: char,
            fg: Color,
            bg: Color,
            flags: Flags,
        }
        let mut visible: Vec<Visible> = Vec::with_capacity(n * self.cols);
        let mut grid: Vec<Vec<annotate::Cell>> = vec![Vec::with_capacity(self.cols); n];
        let mut push = |row: i32, point: Point, cell: &alacritty_terminal::term::cell::Cell| {
            let g = (row + pad as i32) as usize;
            grid[g].push(annotate::Cell { c: cell.c, fg: cell.fg, bg: cell.bg });
            visible.push(Visible {
                row: g,
                col: point.column.0,
                point,
                c: cell.c,
                fg: cell.fg,
                bg: cell.bg,
                flags: cell.flags,
            });
        };
        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            if row < 0 || row as usize >= self.rows {
                continue;
            }
            push(row, indexed.point, indexed.cell);
        }
        if pad > 0 {
            let g = term.grid();
            let (first, last) = (-(g.history_size() as i32), g.screen_lines() as i32 - 1);
            let (rows, pad) = (self.rows as i32, pad as i32);
            for row in (-pad..0).chain(rows..rows + pad) {
                let line = row - offset;
                if line < first || line > last {
                    continue;
                }
                for col in 0..g.columns() {
                    let point = Point::new(Line(line), Column(col));
                    push(row, point, &g[point]);
                }
            }
        }
        // Rows above the built ones, up to the first row of the block that reaches into view: a table, a user
        // message or a tool output keeps its look when its first row scrolls off. Context row = grid row + lead.
        let mut above: Vec<Vec<annotate::Cell>> = Vec::new();
        if grid.first().is_some_and(|r| annotate::continues_up(r)) {
            let g = term.grid();
            let first = -(g.history_size() as i32);
            let mut line = -(pad as i32) - offset - 1;
            while line >= first && above.len() < CONTEXT_ROWS {
                let row: Vec<annotate::Cell> = (0..g.columns())
                    .map(|col| {
                        let cell = &g[Point::new(Line(line), Column(col))];
                        annotate::Cell { c: cell.c, fg: cell.fg, bg: cell.bg }
                    })
                    .collect();
                let more = annotate::continues_up(&row);
                above.push(row);
                if !more {
                    break;
                }
                line -= 1;
            }
            above.reverse();
        }
        let lead = above.len();
        let ctx_rows: Vec<Vec<annotate::Cell>> = if lead == 0 { Vec::new() } else { above.into_iter().chain(grid.iter().cloned()).collect() };
        let ctx: &[Vec<annotate::Cell>] = if lead == 0 { &grid } else { &ctx_rows };

        // Pass 2: code blocks get a frame and the theme syntax palette; links get a color or a chip.
        // Diffs get the code frame too; code detection does not apply inside them.
        let diffs = annotate::diff_blocks(&grid);
        let mut in_diff = vec![false; n];
        for d in &diffs {
            in_diff[d.first..=d.last].fill(true);
        }
        let mut blocks: Vec<annotate::CodeBlock> =
            annotate::code_blocks(&grid).into_iter().filter(|b| !(b.first..=b.last).any(|r| in_diff[r])).collect();
        blocks.extend(diffs);
        let frame_right = ox + (self.cols as f32 - 1.5) * cw;
        let mut links = annotate::links(&grid);
        let input = annotate::input_box(&grid);
        // Last text cell of each row: a selection lights the text and one cell after it, not the blanks Claude pads rows with.
        // A blank row shows no light.
        let text_end: Vec<Option<usize>> = grid.iter().map(|r| r.iter().rposition(|c| !c.c.is_whitespace() && c.c != '\0')).collect();
        // Popups of the prompt: command suggestions above it, the agent list under it.
        let suggest = input.and_then(|(top, _)| annotate::suggestions(&grid, top));
        let agents = input.map_or(Vec::new(), |(_, bottom)| annotate::agent_rows(&grid, bottom + 1));
        let input_top = suggest.as_ref().map(|sg| sg.first).or(input.map(|(t, _)| t)).unwrap_or(grid.len());
        // Blocks that reach this row, or the first row, go on past the screen.
        let cut_end = input_top.min(n);
        let menus = choices::menus(&grid);
        // Lists at the bottom (menu options, agents) get air between their items: the rows above move up.
        let mut spread = vec![0.0f32; n];
        let gap = (ch * LIST_GAP).round();
        for menu in &menus {
            let items: Vec<(usize, usize)> = menu.items.iter().map(|it| (it.row, it.last)).collect();
            spread_rows(&mut spread, &items, gap, 2.0 * ch);
            // Text right above the menu (its question) gets the same air as between the items.
            if menu.first > 0 && grid[menu.first - 1].iter().any(|c| !c.c.is_whitespace() && c.c != '\0') {
                for d in &mut spread[..menu.first] {
                    *d -= gap;
                }
            }
        }
        let questions: Vec<Option<(usize, usize)>> = menus.iter().map(|m| choices::question(&grid, m)).collect();
        let mut question_row = vec![false; n];
        for &(a, b) in questions.iter().flatten() {
            question_row[a..=b].fill(true);
        }
        let agent_items: Vec<(usize, usize)> = agents.iter().map(|a| (a.row, a.row)).collect();
        spread_rows(&mut spread, &agent_items, gap, 2.0 * ch);
        if let Some(list_top) = menus.iter().map(|m| m.first).chain(agents.first().map(|a| a.row)).min() {
            snap_top(&mut spread, ch, list_top);
        }
        let spans = annotate::code_spans(&grid, input_top, &links);
        links.extend(spans);
        let hover_url = self.link_hover.and_then(|h| self.links.get(h)).map(|l| l.url.clone());
        // An artifact chip is as wide as its label; the rest of the URL is hidden and not clickable.
        let mut hidden: Vec<(usize, usize, usize)> = Vec::new();
        // (first column after the URL, cells) per row: the text after a chip moves left over the hidden part.
        let mut pull: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
        for l in links.iter_mut().filter(|l| l.artifact) {
            let label_cells = annotate::artifact_label(&l.url).chars().count() + 3;
            hidden.push((l.row, l.start, l.end));
            let end = (l.start + label_cells).min(l.end);
            if end < l.end {
                pull[l.row].push((l.end, l.end - end));
            }
            l.end = end;
        }
        for p in &mut pull {
            p.sort_unstable();
        }
        let pull_px = |row: usize, col: usize| pulled(&pull[row], col) as f32 * cw;
        let mut in_code = vec![false; n];
        let fg_default = to_linear4(theme.colors[theme::FOREGROUND], 1.0);
        // Rows drawn shifted right: code gets a tab of inner padding, user messages one cell.
        // (offset, first shifted column) per row: the response bullet left of the code stays in place.
        let mut shift = vec![(0.0f32, 0usize); n];
        // Wide padding next to blank rows, thin when text touches a block.
        let blank = |r: Option<usize>| {
            r.and_then(|r| grid.get(r))
                .is_none_or(|row| row.iter().all(|c| c.c.is_whitespace() || c.c == '\0'))
        };
        // The output of a result elbow: the indented rows under it. Returns (next elbow of the same tool, last row).
        // Context rows: an elbow above the view still draws its trunk.
        let ctx_end = cut_end + lead;
        let elbow_scan = |row: usize, col: usize| -> (Option<usize>, usize) {
            let blank = |c: &annotate::Cell| c.c.is_whitespace() || c.c == '\0';
            for r in row + 1..ctx_end {
                let line = &ctx[r];
                if line.get(col).is_some_and(|c| c.c == '⎿') && line[..col].iter().all(blank) {
                    return (Some(r), r - 1);
                }
                if !line.iter().take(col + 1).all(blank) {
                    return (None, r - 1);
                }
            }
            (None, ctx_end.saturating_sub(1))
        };
        // (elbow row, next elbow row, last output row, elbow column), context rows: a trunk runs down from the elbow
        // along its output.
        let trunks: Vec<(usize, Option<usize>, usize, usize)> = (0..ctx_end)
            .filter_map(|r| {
                let col = ctx[r].iter().position(|c| !(c.c.is_whitespace() || c.c == '\0'))?;
                (ctx[r][col].c == '⎿').then(|| {
                    let (next, last) = elbow_scan(r, col);
                    (r, next, last, col)
                })
            })
            .filter(|&(r, _, last, _)| r >= lead || last >= lead)
            .collect();
        // (elbow row, px): the trunk of an elbow without a next one stops at the bottom of its last block.
        let mut trunk_end: Vec<(usize, f32)> = Vec::new();
        for b in &blocks {
            in_code[b.first..=b.last].fill(true);
            shift[b.first..=b.last].fill((CODE_INDENT * cw, b.col));
            // The bar starts half a cell before the code column, clear of the response bullet;
            // the frame stops short of the right edge.
            let x0 = ox + (b.col as f32 - 0.5).max(0.25) * cw;
            let x1 = frame_right;
            // A block cut by the screen edge goes on past it: a square, flush edge there, which a
            // scroll moves without a corner that jumps.
            let (cut_top, cut_bottom) = (b.first == 0, b.last + 1 >= cut_end);
            let pad = |r: Option<usize>, cut: bool| if cut { 0.0 } else { (ch * if blank(r) { 0.35 } else { 0.1 }).round() };
            let y0 = oy + b.first as f32 * ch + spread[b.first] - pad(b.first.checked_sub(1), cut_top);
            let y1 = oy + (b.last + 1) as f32 * ch + spread[b.last] + pad(Some(b.last + 1), cut_bottom);
            self.term_instances.push(ui::rounded_cut(
                [x0, y0, x1 - x0, y1 - y0],
                (6.0 * s).round(),
                ui::alpha(fg_default, 0.045),
                cut_top,
                cut_bottom,
            ));
            let bar = (2.5 * s).round().max(2.0);
            let inset = |cut: bool| if cut { 0.0 } else { (4.0 * s).round() };
            // The trunk of the tool's elbows runs along the block: it is the block's line.
            let (bf, bl) = (b.first + lead, b.last + lead);
            let under = trunks.iter().find(|&&(a, next, last, _)| a < bf && next.map_or(bl <= last, |z| bl < z));
            if let Some(&(a, next, _, _)) = under {
                if next.is_none() {
                    trunk_end.retain(|t| t.0 != a);
                    trunk_end.push((a, y1 - inset(cut_bottom)));
                }
                continue;
            }
            self.term_instances.push(ui::rounded_cut(
                [x0, y0 + inset(cut_top), bar, y1 - y0 - inset(cut_top) - inset(cut_bottom)],
                bar * 0.5,
                to_linear4(accent, 0.55),
                cut_top,
                cut_bottom,
            ));
        }
        // User messages: a soft card in the session color replaces Claude's flat gray bar.
        // Found on the context rows: a message whose first row is above the view keeps its card.
        let users: Vec<annotate::UserBlock> = annotate::user_blocks(ctx)
            .into_iter()
            .filter(|u| u.last >= lead)
            .map(|u| annotate::UserBlock { first: u.first.saturating_sub(lead), last: u.last - lead, bg: u.bg })
            .collect();
        let mut user_bg: Vec<Option<Color>> = vec![None; n];
        for u in &users {
            user_bg[u.first..=u.last].fill(Some(u.bg));
            shift[u.first..=u.last].fill(((MESSAGE_INDENT * cw).round(), 0));
            // Soft card in the session color, seamless with the backdrop; generous padding around the text.
            let (cut_top, cut_bottom) = (u.first == 0, u.last + 1 >= cut_end);
            let pad = |r: Option<usize>, cut: bool| if cut { 0.0 } else { (ch * if blank(r) { 0.35 } else { 0.1 }).round() };
            let top = pad(u.first.checked_sub(1), cut_top);
            let bottom = pad(Some(u.last + 1), cut_bottom);
            let card = [
                ox - (4.0 * s).round(),
                oy + u.first as f32 * ch + spread[u.first] - top,
                (self.cols as f32 + RESERVE_COLS) * cw + (4.0 * s).round(),
                (u.last - u.first + 1) as f32 * ch + spread[u.last] - spread[u.first] + top + bottom,
            ];
            self.term_instances
                .push(ui::rounded_cut(card, (8.0 * s).round(), to_linear4(accent, 0.09), cut_top, cut_bottom));
            let bar = (2.5 * s).round().max(2.0);
            let (it, ib) = (if cut_top { 0.0 } else { (6.0 * s).round() }, if cut_bottom { 0.0 } else { (6.0 * s).round() });
            self.term_instances.push(ui::rounded_cut(
                [card[0] + (9.0 * s).round(), card[1] + it, bar, card[3] - it - ib],
                bar * 0.5,
                to_linear4(accent, 0.85),
                cut_top,
                cut_bottom,
            ));
        }
        // Claude's prompt: a soft card in the session color replaces the two rules.
        // The mode line under it becomes compact chips on the row above the prompt.
        // Skipped when other text follows the mode line, except the agent list.
        // Per-row vertical offset and visibility: popups pack and move rows.
        let mut row_dy = spread.clone();
        let mut row_hidden = vec![false; n];
        let mut moved: Option<usize> = None;
        let notice = input.and_then(|(top, _)| annotate::notice(&grid, top));
        // Claude's "Jump to bottom" pill goes: Ctrl+End does the same.
        let pill = annotate::jump_pill(&grid, cut_end);
        // Claude's usage notice goes; its numbers feed a chip of the mode bar.
        let notice = notice.filter(|n| {
            let text: String = grid[n.row][n.start..].iter().map(|c| if c.c == '\0' { ' ' } else { c.c }).collect();
            let mut u = self.usage.clone().unwrap_or_default();
            if !u.merge_notice(&text) {
                return true;
            }
            self.usage = Some(u);
            row_hidden[n.row] = true;
            false
        });
        if let Some((top, bottom)) = input {
            let mode = bottom + 1;
            let alone = grid
                .iter()
                .enumerate()
                .skip(mode + 1)
                .all(|(r, row)| annotate::text_span(row).is_none() || agents.iter().any(|a| a.row == r));
            let bar = match grid.get(mode) {
                Some(row) if alone && annotate::text_span(row).is_some() => annotate::mode_parts(row),
                _ => Vec::new(),
            };
            if !bar.is_empty() {
                moved = Some(mode);
            }
            let y0 = oy + (top + 1) as f32 * ch + spread[top];
            let (_, win_h) = self.renderer.size();
            let radius = (10.0 * s).round();
            let card = [ox - (10.0 * s).round(), y0, (self.cols as f32 + RESERVE_COLS) * cw + (20.0 * s).round(), win_h - y0 + radius];
            let tint = if self.focused { to_linear4(accent, 0.07) } else { ui::alpha(fg_default, 0.04) };
            if y0 < win_h {
                self.term_instances.push(ui::rounded(card, radius, tint));
            }
            // Claude's notice above the prompt ("● high · /effort"): the "/effort" hint goes,
            // the rest stays right-aligned.
            if let Some(n) = &notice {
                if let Some((a, b)) = n.hide {
                    shift[n.row] = ((b - a + 1) as f32 * cw, n.start);
                }
            }
            if !bar.is_empty() {
                // The bar sits right above the card, level with the notice.
                let y = oy + top as f32 * ch + spread[top] - (0.3 * ch).round();
                if let Some(n) = &notice {
                    row_dy[n.row] = y - (oy + n.row as f32 * ch);
                }
                let chip_h = (ch + 2.0 * s).round();
                let chip_y = y + ((ch - chip_h) * 0.5).round();
                let pad = (7.0 * s).round();
                // Chips from the left, after the prompt indent: the mode in the session color, plan usage
                // as small gauges, then the agents. Claude's notice ("● high") stays right-aligned.
                let limit = match &notice {
                    Some(n) => ox + n.start as f32 * cw + shift[n.row].0 - (14.0 * s).round(),
                    None => ox + self.cols as f32 * cw,
                };
                let corner = (5.0 * s).round();
                let chip_gap = (5.0 * s).round();
                let mut x = ox + (MESSAGE_INDENT * cw).round();
                for p in bar.iter().filter(|p| p.kind != annotate::PartKind::Hint) {
                    let mode = p.kind == annotate::PartKind::Mode;
                    let (tone, bg, style) = if mode {
                        let tone = mix(accent, theme.colors[theme::FOREGROUND], 0.3);
                        (to_linear4(tone, 1.0), to_linear4(accent, 0.13), STYLE_BOLD)
                    } else {
                        (ui::alpha(fg_default, 0.7), ui::alpha(fg_default, 0.05), 0)
                    };
                    let w = ui::styled_width(&self.glyphs, &p.text, style);
                    if x + w + 2.0 * pad > limit {
                        break;
                    }
                    self.term_instances.push(ui::rounded([x, chip_y, w + 2.0 * pad, chip_h], corner, bg));
                    ui::text(&mut overlay, &mut self.glyphs, x + pad, y, &p.text, tone, w + cw, style);
                    x += w + 2.0 * pad + chip_gap;
                    let usage = self.usage.as_ref().filter(|_| mode && self.show_usage);
                    let gauges: Vec<(&str, u32, String)> = usage
                        .map(|u| [("5h", u.session), ("week", u.weekly)].into_iter().filter_map(|(n, p)| p.map(|p| (n, p, format!("{p}%")))).collect())
                        .unwrap_or_default();
                    if gauges.is_empty() {
                        continue;
                    }
                    // One gauge per window: name, bar, percent. Yellow from 75 %, red from 90 %.
                    let (bar_w, bar_h) = ((36.0 * s).round(), (4.0 * s).round().max(2.0));
                    let (inner, between) = ((5.0 * s).round(), (12.0 * s).round());
                    let item_w = |g: &GlyphCache, n: &str, pct: &str| ui::text_width(g, n) + inner + bar_w + inner + ui::text_width(g, pct);
                    let total = gauges.iter().map(|(n, _, pct)| item_w(&self.glyphs, n, pct)).sum::<f32>() + (gauges.len() - 1) as f32 * between;
                    if x + total + 2.0 * pad > limit {
                        continue;
                    }
                    self.term_instances.push(ui::rounded([x, chip_y, total + 2.0 * pad, chip_h], corner, ui::alpha(fg_default, 0.05)));
                    let mut gx = x + pad;
                    for (n, pct, label) in &gauges {
                        gx = ui::text(&mut overlay, &mut self.glyphs, gx, y, n, ui::alpha(fg_default, 0.62), 8.0 * cw, 0) + inner;
                        let by = chip_y + ((chip_h - bar_h) * 0.5).round();
                        self.term_instances.push(ui::rounded([gx, by, bar_w, bar_h], bar_h * 0.5, ui::alpha(fg_default, 0.14)));
                        let level = match pct {
                            90.. => NamedColor::Red,
                            75.. => NamedColor::Yellow,
                            _ => NamedColor::Green,
                        };
                        let fill = (bar_w * (*pct).min(100) as f32 / 100.0).round().max(bar_h);
                        self.term_instances.push(ui::rounded([gx, by, fill, bar_h], bar_h * 0.5, to_linear4(theme.colors[level as usize], 0.9)));
                        gx += bar_w + inner;
                        gx = ui::text(&mut overlay, &mut self.glyphs, gx, y, label, ui::alpha(fg_default, 0.62), 5.0 * cw, 0) + between;
                    }
                    x += total + 2.0 * pad + chip_gap;
                }
                // Key hints: quiet text after the chips.
                x += (11.0 * s).round();
                for p in bar.iter().filter(|p| p.kind == annotate::PartKind::Hint) {
                    let w = ui::text_width(&self.glyphs, &p.text);
                    if x + w > limit - (16.0 * s).round() {
                        break;
                    }
                    ui::text(&mut overlay, &mut self.glyphs, x, y, &p.text, ui::alpha(fg_default, 0.4), w + cw, 0);
                    x += w + (16.0 * s).round();
                }
            }
            if bottom > top + 1 {
                shift[top + 1..bottom].fill(((MESSAGE_INDENT * cw).round(), 0));
            }
        }
        let card_x = ox - (10.0 * s).round();
        let card_w = (self.cols as f32 + RESERVE_COLS) * cw + (20.0 * s).round();
        let indent = (MESSAGE_INDENT * cw).round();
        // Command suggestions: a floating card above the prompt, one row per command, the selected one on a pill.
        // Wrapped descriptions are cut to one row; the card clears the mode chips.
        let mut ellipsis: Vec<(usize, usize)> = Vec::new();
        if let Some(sg) = &suggest {
            // Command names line up with the typed text of the prompt (column 2, shifted).
            shift[sg.first..=sg.last].fill((((MESSAGE_INDENT + 2.0 - sg.cmd_col as f32) * cw).round(), 0));
            row_hidden[sg.first..=sg.last].fill(true);
            let raise = usize::from(moved.is_some());
            let base = (sg.last + 1).saturating_sub(sg.items.len() + raise);
            for (k, &r) in sg.items.iter().enumerate() {
                row_hidden[r] = false;
                row_dy[r] = spread[r] + (base + k) as f32 * ch - r as f32 * ch;
                let next = sg.items.get(k + 1).copied().unwrap_or(sg.last + 1);
                if next > r + 1 {
                    if let Some((_, end)) = annotate::text_span(&grid[r]) {
                        ellipsis.push((r, end));
                    }
                }
            }
            let pad = (ch * 0.4).round();
            let r = [card_x, oy + base as f32 * ch + spread[sg.first] - pad, card_w, sg.items.len() as f32 * ch + 2.0 * pad];
            let ring = s.max(1.0).round();
            let radius = (10.0 * s).round();
            self.term_instances.push(ui::rounded([r[0] - ring, r[1] - ring, r[2] + 2.0 * ring, r[3] + 2.0 * ring], radius + ring, ui::alpha(fg_default, 0.12)));
            self.term_instances.push(ui::rounded(r, radius, to_linear4(theme.panel, 0.98)));
            if let Some((a, _)) = sg.selected {
                let inset = (6.0 * s).round();
                let pill = [r[0] + inset, oy + a as f32 * ch + row_dy[a], r[2] - 2.0 * inset, ch];
                self.term_instances.push(ui::rounded(pill, (6.0 * s).round(), to_linear4(accent, 0.16)));
            }
        }
        // Agent list: one soft card, the agent on view on a pill. It takes the free mode row.
        let lift = if moved.is_some() { ch } else { 0.0 };
        if let (Some(a0), Some(a1)) = (agents.first(), agents.last()) {
            for a in &agents {
                shift[a.row] = (indent, 0);
            }
            let pad = (ch * 0.3).round();
            let left = agents.iter().map(|a| a.dot).min().unwrap_or(a0.dot);
            let x0 = ox + (left as f32 - 1.0) * cw + indent;
            let r = [
                x0,
                oy + a0.row as f32 * ch + spread[a0.row] - pad - lift,
                card_x + card_w - (12.0 * s).round() - x0,
                (a1.row - a0.row + 1) as f32 * ch + spread[a1.row] - spread[a0.row] + 2.0 * pad,
            ];
            self.term_instances.push(ui::rounded(r, (8.0 * s).round(), ui::alpha(fg_default, 0.04)));
            // In selection mode the "❯" row takes the pill; otherwise the agent on view has it.
            let choosing = agents.iter().any(|a| a.marker.is_some());
            for a in agents.iter().filter(|a| if choosing { a.marker.is_some() } else { a.current }) {
                let inset = (4.0 * s).round();
                let pill = [r[0] + inset, oy + a.row as f32 * ch + spread[a.row] - lift, r[2] - 2.0 * inset, ch];
                self.term_instances.push(ui::rounded(pill, (5.0 * s).round(), to_linear4(accent, if choosing { 0.2 } else { 0.12 })));
            }
        }
        // Selection menus: a soft card, the selected option on a pill, numbers in badges, drawn checkboxes.
        let mut menu_at: Vec<Option<(usize, usize)>> = vec![None; n];
        for (m, menu) in menus.iter().enumerate() {
            for (k, it) in menu.items.iter().enumerate() {
                menu_at[it.row..=it.last].fill(Some((m, k)));
            }
            // The labels move right: room between the badges and the text.
            if let Some(from) = menu.items.iter().filter(|it| it.num.is_some()).map(|it| it.label).min() {
                shift[menu.first..=menu.last].fill(((0.8 * cw).round(), from));
            }
            let cell_x = |r: usize, c: usize| ox + c as f32 * cw + if c >= shift[r].1 { shift[r].0 } else { 0.0 };
            let row_y = |r: usize| oy + r as f32 * ch + row_dy[r];
            let pad = (ch * 0.3).round();
            // The question above the menu goes into the card, as its title.
            let top = questions[m].map_or(menu.first, |q| q.0);
            let text_col = (top..menu.first).filter_map(|r| grid[r].iter().position(|c| !c.c.is_whitespace() && c.c != '\0')).min();
            let left = text_col.map_or(menu.marker, |c| c.min(menu.marker));
            let x0 = (ox + left as f32 * cw - (0.5 * cw).round()).max(card_x);
            // A framed preview right of the options stays outside the card.
            let x1 = menu.right.map_or(frame_right, |c| cell_x(menu.first, c) - cw);
            let card = [x0, row_y(top) - pad, x1 - x0, row_y(menu.last) + ch - row_y(top) + 2.0 * pad];
            self.term_instances.push(ui::rounded(card, (8.0 * s).round(), ui::alpha(fg_default, 0.04)));
            let sel = &menu.items[menu.selected];
            let inset = (4.0 * s).round();
            let pill = [card[0] + inset, row_y(sel.row), card[2] - 2.0 * inset, (sel.last - sel.row + 1) as f32 * ch];
            self.term_instances.push(ui::rounded(pill, (6.0 * s).round(), to_linear4(accent, 0.14)));
            for (k, it) in menu.items.iter().enumerate() {
                let on = k == menu.selected;
                let y = row_y(it.row);
                if let Some((a, b)) = it.num {
                    // "1." shows its digits; a glyph entry ("▸") shows the glyph.
                    let digits: String = (a..b.max(a + 1)).map(|c| grid[it.row][c].c).collect();
                    let d = (ch * 0.9).round();
                    let (xa, xb) = (cell_x(it.row, a), cell_x(it.row, b + 1));
                    let w = (ui::styled_width(&self.glyphs, &digits, STYLE_BOLD) + (0.9 * cw).round()).max(d);
                    let badge = [((xa + xb - w) * 0.5).round(), y + ((ch - d) * 0.5).round(), w, d];
                    let badge_bg = if on { to_linear4(accent, 0.9) } else { ui::alpha(fg_default, 0.14) };
                    self.term_instances.push(ui::rounded(badge, (d * 0.5).round(), badge_bg));
                    let digit_fg = if on { to_linear4(default_bg, 1.0) } else { ui::alpha(fg_default, 0.92) };
                    ui::text_centered(&mut overlay, &mut self.glyphs, badge, y, &digits, digit_fg, STYLE_BOLD);
                }
                if let Some((c, cells, checked)) = it.check {
                    let b = (ch * 0.62).round();
                    let (xa, xb) = (cell_x(it.row, c), cell_x(it.row, c + cells));
                    let bx = [((xa + xb - b) * 0.5).round(), y + ((ch - b) * 0.5).round(), b, b];
                    if checked {
                        self.term_instances.push(ui::rounded(bx, (3.0 * s).round(), to_linear4(accent, 1.0)));
                        ui::glyph_centered(&mut overlay, &mut self.glyphs, bx, '✓', to_linear4(default_bg, 1.0), STYLE_BOLD);
                    } else {
                        self.term_instances.push(ui::rounded(bx, (3.0 * s).round(), ui::alpha(fg_default, if on { 0.24 } else { 0.14 })));
                    }
                }
            }
        }
        // Question tabs above a menu ("☐ Police"): pills with drawn boxes, the question on view in the accent.
        let headers = choices::header_chips(&grid, &menus);
        for h in &headers {
            let cell_x = |c: usize| ox + c as f32 * cw + if c >= shift[h.row].1 { shift[h.row].0 } else { 0.0 };
            let y = oy + h.row as f32 * ch + row_dy[h.row];
            let pill_h = (ch - 2.0 * s).round();
            let (xa, xb) = (cell_x(h.glyph) - (0.6 * cw).round(), cell_x(h.end + 1) + (0.6 * cw).round());
            let pill = [xa, y + ((ch - pill_h) * 0.5).round(), xb - xa, pill_h];
            let fill = if h.active { to_linear4(accent, 0.18) } else { ui::alpha(fg_default, 0.06) };
            self.term_instances.push(ui::rounded(pill, (pill_h * 0.5).round(), fill));
            let b = (ch * 0.56).round();
            let bx = [(cell_x(h.glyph) + (cw - b) * 0.5).round(), y + ((ch - b) * 0.5).round(), b, b];
            if h.checked {
                self.term_instances.push(ui::rounded(bx, (3.0 * s).round(), to_linear4(accent, 1.0)));
                ui::glyph_centered(&mut overlay, &mut self.glyphs, bx, '✓', to_linear4(default_bg, 1.0), STYLE_BOLD);
            } else {
                let a = if h.active { 0.35 } else { 0.2 };
                self.term_instances.push(ui::rounded(bx, (3.0 * s).round(), ui::alpha(fg_default, a)));
            }
        }
        // Tables: a soft card in place of the borders, the header in the accent over a thin line,
        // striped body rows and faint column lines.
        // Found on the context rows, rows of a table are context rows: a table whose top is above the view keeps
        // its card, which runs on past the top edge.
        let mut tables: Vec<tables::Table> = tables::tables(ctx).into_iter().filter(|t| t.bottom >= lead).collect();
        let view = |r: usize| r.saturating_sub(lead);
        // A Markdown table inside a code block stays code.
        tables.retain(|t| !t.markdown || !in_code[view(t.top)..=view(t.bottom)].iter().any(|&c| c));
        let mut table_at: Vec<Option<usize>> = vec![None; n];
        for (k, t) in tables.iter().enumerate() {
            table_at[view(t.top)..=view(t.bottom)].fill(Some(k));
            let cx = |r: usize, c: usize| ox + c as f32 * cw + if c >= shift[view(r)].1 { shift[view(r)].0 } else { 0.0 };
            let ry = |r: usize| oy + (r as f32 - lead as f32) * ch + row_dy[view(r)];
            let half = (0.5 * ch).round();
            let (x0, x1) = (cx(t.top, t.left) + (0.5 * cw).round(), cx(t.top, t.right) + (0.5 * cw).round());
            // Box tables: the card runs between the middles of the borders. Markdown has no borders:
            // the card takes half a row around the text.
            let (y0, y1) = if t.markdown {
                (ry(t.top) - half, ry(t.bottom) + ch + half)
            } else {
                (ry(t.top) + half, ry(t.bottom) + if t.open { ch } else { half })
            };
            let inset = (4.0 * s).round();
            self.term_instances.push(ui::rounded([x0, y0, x1 - x0, y1 - y0], (8.0 * s).round(), ui::alpha(fg_default, 0.035)));
            for (a, b) in t.rows.iter().skip(1).step_by(2).filter(|&&(_, b)| b >= lead) {
                let band = [x0 + inset, ry(*a) - half + inset * 0.5, x1 - x0 - 2.0 * inset, (b - a + 1) as f32 * ch + 2.0 * half - inset];
                self.term_instances.push(ui::rounded(band, (5.0 * s).round(), ui::alpha(fg_default, 0.04)));
            }
            let line_y = ry(t.header.1 + 1) + half;
            let stroke = s.max(1.0).round();
            self.term_instances.push(ui::rect([x0 + inset, line_y - stroke, x1 - x0 - 2.0 * inset, 2.0 * stroke], to_linear4(accent, 0.5)));
            for &c in &t.seps {
                let x = cx(t.top, c) + (0.5 * cw).round();
                self.term_instances.push(ui::rect([x, line_y + inset, stroke, y1 - line_y - 2.0 * inset], ui::alpha(fg_default, 0.08)));
            }
        }
        // Queued messages: a faint card with a dim bar; the status row becomes a "Queued" chip and quiet hints.
        let mut no_queue = in_code.clone();
        if let Some((t, b)) = input {
            no_queue[t..=b].fill(true);
        }
        let queued = queued::queued(&grid, &no_queue);
        let mut queued_dim = vec![false; n];
        for q in &queued {
            row_hidden[q.row] = true;
            // A message Claude draws as a user block keeps that card.
            let own = (q.first..q.row).all(|r| user_bg[r].is_none());
            if own {
                queued_dim[q.first..q.row].fill(true);
                shift[q.first..q.row].fill((indent, 0));
                let pad = |r: Option<usize>| (ch * if blank(r) { 0.35 } else { 0.1 }).round();
                let (top, bottom) = (pad(q.first.checked_sub(1)), pad(Some(q.row + 1)));
                let card = [
                    ox - (4.0 * s).round(),
                    oy + q.first as f32 * ch + spread[q.first] - top,
                    (self.cols as f32 + RESERVE_COLS) * cw + (4.0 * s).round(),
                    (q.row - q.first + 1) as f32 * ch + top + bottom,
                ];
                self.term_instances.push(ui::rounded(card, (8.0 * s).round(), to_linear4(accent, 0.045)));
                let bar = (2.5 * s).round().max(2.0);
                let bar_rect = [card[0] + (9.0 * s).round(), card[1] + (6.0 * s).round(), bar, card[3] - (12.0 * s).round()];
                self.term_instances.push(ui::rounded(bar_rect, bar * 0.5, to_linear4(accent, 0.35)));
            }
            let y = oy + q.row as f32 * ch + row_dy[q.row];
            let x = ox + q.text_col as f32 * cw + indent;
            let pad = (7.0 * s).round();
            let w = ui::styled_width(&self.glyphs, &q.label, STYLE_BOLD);
            let chip_h = (ch - 2.0 * s).round();
            let chip = [x, y + ((ch - chip_h) * 0.5).round(), w + 2.0 * pad, chip_h];
            self.term_instances.push(ui::rounded(chip, (chip_h * 0.5).round(), to_linear4(accent, 0.16)));
            ui::text(&mut overlay, &mut self.glyphs, x + pad, y, &q.label, to_linear4(accent, 1.0), w + cw, STYLE_BOLD);
            let hx = chip[0] + chip[2] + (10.0 * s).round();
            ui::text(&mut overlay, &mut self.glyphs, hx, y, &q.hint, ui::alpha(fg_default, 0.4), frame_right - hx, 0);
        }
        // Ordered list numbers get the accent, like the bullets.
        let mut no_list = in_code.clone();
        for menu in &menus {
            no_list[menu.first..=menu.last].fill(true);
        }
        if let Some((t, b)) = input {
            no_list[t..=b].fill(true);
        }
        let numbers = choices::numbered(&grid, &no_list);
        let prompt_dy = |row: usize| {
            if input.is_some_and(|(t, b)| row >= t && row <= b) {
                (ch * PROMPT_MARGIN).round()
            } else {
                0.0
            }
        };
        let bullets = annotate::bullets(&grid, &in_code);
        let link_fg = mix(accent, theme.colors[theme::FOREGROUND], LINK_LIGHTEN);
        // Typing effects: the session color, or a white glow (the full text color on a light theme).
        let light_theme = luminance(theme.colors[BACKGROUND]) > 0.5;
        let glow_fg = match (self.type_white, light_theme) {
            (false, _) => accent,
            (true, false) => Rgb { r: 255, g: 255, b: 255 },
            (true, true) => theme.colors[theme::FOREGROUND],
        };
        let in_link = |row: usize, col: usize| links.iter().position(|l| l.row == row && col >= l.start && col < l.end);
        // Claude hides the terminal cursor and paints its own: one lone inverse cell in the lower part.
        // That cell is drawn plain, and the breathing caret goes there.
        let hw_cursor = cursor.shape != CursorShape::Hidden && cursor_row >= 0 && content.mode.contains(TermMode::SHOW_CURSOR);
        let inverse_cells: std::collections::HashSet<(usize, usize)> =
            visible.iter().filter(|w| w.flags.contains(Flags::INVERSE)).map(|w| (w.row, w.col)).collect();
        let inverse = |row: usize, col: usize| inverse_cells.contains(&(row, col));
        let fake = if hw_cursor {
            None
        } else {
            visible
                .iter()
                .rev()
                .filter(|v| v.flags.contains(Flags::INVERSE) && v.row >= n / 3)
                .find(|v| !inverse(v.row, v.col + 1) && v.col.checked_sub(1).is_none_or(|c| !inverse(v.row, c)))
                .map(|v| (v.row, v.col, v.point))
        };
        // Typing feedback: the cells the caret crossed since the last rebuild get the letter fade;
        // after an erase key, the letters that left those cells fade out as ghosts.
        let caret_now = fake.map(|f| f.2).or(hw_cursor.then_some(cursor.point));
        let cols = self.cols.max(1) as i64;
        let linear = |p: Point| p.line.0 as i64 * cols + p.column.0 as i64;
        let recent = |t: Option<Instant>| t.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if let (Some(old), Some(new)) = (self.caret_cell, caret_now) {
            let (a, b) = (linear(old), linear(new));
            let point = |i: i64| Point::new(Line(i.div_euclid(cols) as i32), Column(i.rem_euclid(cols) as usize));
            let now = Instant::now();
            if b > a && b - a <= 40 && recent(self.typed_at) {
                self.glows.extend((a..b).map(|i| (now, point(i))));
            } else if b < a && a - b <= 40 && recent(self.erased_at) {
                for i in b..a {
                    let p = point(i);
                    if let Some(&c) = self.caret_rows.get(&(p.line.0, p.column.0)).filter(|c| !c.is_whitespace()) {
                        self.ghosts.push((now, p, c));
                    }
                }
            }
            let excess = self.glows.len().saturating_sub(48);
            self.glows.drain(..excess);
        }
        self.caret_rows = caret_now.map_or_else(Default::default, |c| {
            visible
                .iter()
                .filter(|v| (v.point.line.0 - c.line.0).abs() <= 2)
                .map(|v| ((v.point.line.0, v.point.column.0), v.c))
                .collect()
        });

        // Trunks of elbows above the view: the part that reaches into it, as the elbow cell would draw it.
        for &(a, next, _, col) in trunks.iter().filter(|tr| tr.0 < lead) {
            let end = match next.filter(|&z| z >= lead).map(|z| z - lead) {
                Some(next) => Some(oy + next as f32 * ch + prompt_dy(next) + row_dy[next]),
                None if next.is_none() => trunk_end.iter().find(|te| te.0 == a).map(|te| te.1),
                None => None,
            };
            if let Some(end) = end {
                let t = (1.5 * s).round().max(1.0);
                let cx = ox + col as f32 * cw + cw * 0.5 - t * 0.5;
                let y = oy + (a as f32 - lead as f32) * ch;
                let color = to_linear4(mix(default_bg, accent, 0.6), 1.0);
                overlay.push(ui::rounded([cx.round(), y.round(), t, (end - y).round()], t * 0.5, color));
            }
        }
        for v in &visible {
            let (row, col, flags) = (v.row, v.col, v.flags);
            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let (dx, from) = shift[row];
            // The mode line is drawn as the bar of the prompt card.
            if moved == Some(row) || row_hidden[row] || pill.is_some_and(|(r, a, b)| r == row && col >= a && col < b) || notice.as_ref().is_some_and(|n| n.row == row && n.hide.is_some_and(|(a, b)| col >= a && col <= b)) {
                continue;
            }
            let x = ox + col as f32 * cw + if col >= from { dx } else { 0.0 } - pull_px(row, col);
            let y = oy + row as f32 * ch + prompt_dy(row) + row_dy[row] - if agents.iter().any(|a| a.row == row) { lift } else { 0.0 };
            let mut fg = resolve(theme, colors, v.fg, flags);
            if in_code[row] {
                if let Some(slot) = annotate::syntax_slot(v.fg) {
                    fg = theme.syntax[slot];
                }
            }
            // The chip drawn below replaces the raw URL text; its cell backgrounds stay.
            let hide = hidden.iter().any(|&(r, a, b)| r == row && col >= a && col < b);
            let link = in_link(row, col);
            // Links and inline code take a lighter session color: related to the bullets and numbers, but distinct.
            if link.is_some() {
                fg = link_fg;
            }
            let mut bg = resolve(theme, colors, v.bg, flags);
            let mut bg_default = matches!(v.bg, Color::Named(NamedColor::Background)) || user_bg[row] == Some(v.bg);
            let mut c = v.c;
            if bullets.contains(&(row, col)) {
                c = '•';
                fg = accent;
            } else if c == '❯' && col == 0 && (user_bg[row].is_some() || input.is_some_and(|(t, b)| row > t && row < b)) {
                fg = accent;
            } else if c == '─' && input.is_some_and(|(t, b)| row == t || row == b) {
                // The card replaces the rules of the input box.
                c = ' ';
            }
            // Popups use the theme text color: commands and names full, descriptions and states dim.
            let mut fg_a = 1.0;
            let mut bold = false;
            let text_fg = theme.colors[theme::FOREGROUND];
            if numbers.iter().any(|&(r, a, d)| r == row && col >= a && col <= d) {
                fg = accent;
                bold = true;
            }
            if let Some(sg) = suggest.as_ref().filter(|sg| row >= sg.first && row <= sg.last) {
                let selected = sg.selected.is_some_and(|(a, b)| row >= a && row <= b);
                fg = if selected && col < sg.desc_col { accent } else { text_fg };
                if c == '❯' {
                    c = ' ';
                } else if ellipsis.contains(&(row, col)) {
                    c = '…';
                    fg_a = if selected { 0.85 } else { 0.5 };
                } else if col >= sg.desc_col {
                    fg_a = if selected { 0.85 } else { 0.5 };
                } else {
                    bold = selected;
                }
            } else if let Some(a) = agents.iter().find(|a| a.row == row) {
                let within = |span: Option<(usize, usize)>| span.is_some_and(|(x, y)| col >= x && col <= y);
                let lit = a.busy || a.current;
                fg = text_fg;
                if a.marker == Some(col) {
                    // The pill shows the selection: the cursor glyph is not drawn.
                    c = ' ';
                } else if col == a.dot {
                    fg = if lit { accent } else { text_fg };
                    fg_a = if lit { 1.0 } else { 0.4 };
                } else if col <= a.name_end {
                    bold = true;
                    if a.marker.is_some() {
                        fg = accent;
                    }
                } else if within(a.desc) {
                    fg_a = 0.6;
                } else if within(a.status) {
                    fg = if a.busy { accent } else { text_fg };
                    fg_a = if a.busy { 0.9 } else { 0.4 };
                }
            } else if let Some((m, k)) = menu_at[row].filter(|&(m, _)| menus[m].right.is_none_or(|r| col < r)) {
                // Marker, number and checkbox text give way to the shapes drawn above.
                let (menu, it) = (&menus[m], &menus[m].items[k]);
                let on = k == menu.selected;
                let head = row == it.row;
                let num = head && it.num.is_some_and(|(a, b)| col >= a && col <= b);
                let check = head && it.check.is_some_and(|(a, w, _)| col >= a && col < a + w);
                fg = text_fg;
                if (head && col == menu.marker) || num || check {
                    c = ' ';
                } else if c == '✔' {
                    fg = accent;
                } else if head && it.desc.is_some_and(|d| col >= d) {
                    fg_a = if on { 0.8 } else { 0.5 };
                } else if head && col >= it.label {
                    if on {
                        fg = accent;
                        bold = true;
                    }
                } else if !head {
                    fg_a = if on { 0.75 } else { 0.5 };
                }
            }
            if question_row[row] {
                fg = text_fg;
                bold = true;
            }
            if queued_dim[row] {
                fg = if c == '❯' { accent } else { text_fg };
                fg_a = 0.55;
            }
            if let Some(t) = table_at[row].map(|k| &tables[k]).filter(|t| col >= t.left && col <= t.right) {
                // The card replaces the borders; the header text takes the accent.
                let r = row + lead;
                let md_border = t.markdown && (r == t.header.1 + 1 || (c == '|' && (col == t.left || col == t.right || t.seps.contains(&col))));
                if ('\u{2500}'..='\u{257F}').contains(&c) || md_border {
                    c = ' ';
                } else if r >= t.header.0 && r <= t.header.1 {
                    fg = accent;
                    bold = true;
                }
            }
            if headers.iter().any(|h| h.row == row) {
                // The pill replaces Claude's flat tab background.
                bg_default = true;
                if let Some(h) = headers.iter().find(|h| h.row == row && col >= h.glyph && col <= h.end) {
                    if col == h.glyph {
                        c = ' ';
                    } else {
                        fg = if h.active { accent } else { text_fg };
                        fg_a = if h.active { 1.0 } else { 0.65 };
                        bold = h.active;
                    }
                }
            }
            if flags.contains(Flags::INVERSE) && fake.is_none_or(|f| (f.0, f.1) != (row, col)) {
                std::mem::swap(&mut fg, &mut bg);
                bg_default = false;
            }
            let fade = self.glow_at(v.point);
            if fade > 0.0 {
                // Full accent for the first third of the fade, then an ease back to the text color.
                fg = mix(fg, glow_fg, (fade / 0.65).min(1.0).powf(1.5) * self.type_color);
                bold |= fade > 0.65 && self.type_color > 0.0;
            }
            let width = if flags.contains(Flags::WIDE_CHAR) { 2.0 * cw } else { cw };
            // Default background stays transparent so the animated backdrop shows through.
            if !bg_default {
                // Diff lines are padded to the full width: their color stops at the frame.
                let width = if in_diff[row] { width.min(frame_right - x).max(0.0) } else { width };
                self.term_instances.push(rect(x, y, width, ch, to_linear4(bg, 1.0)));
            }
            // No highlight on what DW draws in place of the text: chips, the rules and the "❯ " of the prompt.
            let drawn_over = hide
                || text_end[row].is_none_or(|e| col > e + 1)
                || input.is_some_and(|(t, b)| row == t || row == b || (row > t && row < b && col < 2));
            if !drawn_over && selection.is_some_and(|sel| sel.contains(v.point)) {
                self.term_instances.push(rect(x, y, width, ch, to_linear4(accent, 0.38)));
            }
            if hide {
                continue;
            }
            if block_cursor && row as i32 == crow && col == cursor_col {
                fg = default_bg;
            }
            if c == '⎿' && !flags.contains(Flags::HIDDEN) {
                // Result elbow: rises to the tool line above and turns toward the result text, in the session color.
                // Opaque color: the trunk over the elbow shows no lighter overlap.
                let t = (1.5 * s).round().max(1.0);
                let cx = x + width * 0.5 - t * 0.5;
                let mid = y + self.glyphs.text_mid - t * 0.5;
                let color = to_linear4(mix(default_bg, accent, 0.6), 1.0);
                boxdraw::elbow(&mut overlay, cx, y, mid, x + 2.4 * cw, 0.45 * cw, t, color);
                // A trunk runs left of the diff frame: down to the next elbow of the tool, or to the bottom of the diff.
                let next = trunks.iter().find(|tr| tr.0 == row + lead).and_then(|tr| tr.1).map(|z| z - lead);
                let end = match next {
                    Some(next) => Some(oy + next as f32 * ch + prompt_dy(next) + row_dy[next]),
                    None => trunk_end.iter().find(|te| te.0 == row + lead).map(|te| te.1),
                };
                if let Some(end) = end {
                    overlay.push(ui::rounded([cx.round(), y.round(), t, (end - y).round()], t * 0.5, color));
                }
            } else if let Some(a) = boxdraw::arms(c).filter(|_| !flags.contains(Flags::HIDDEN)) {
                boxdraw::draw(&mut overlay, a, [x, y, width, ch], s.max(1.0).round(), to_linear4(fg, fg_a));
            } else if let Some(q) = annotate::block_quadrants(c) {
                let (hw, hh) = ((width * 0.5).round(), (ch * 0.5).round());
                for (bit, qx, qy, qw, qh) in [
                    (1, 0.0, 0.0, hw, hh),
                    (2, hw, 0.0, width - hw, hh),
                    (4, 0.0, hh, hw, ch - hh),
                    (8, hw, hh, width - hw, ch - hh),
                ] {
                    if q & bit != 0 {
                        overlay.push(rect(x + qx, y + qy, qw, qh, to_linear4(fg, 1.0)));
                    }
                }
            } else if c != ' ' && c != '\0' && !flags.contains(Flags::HIDDEN) {
                let style = ((flags.contains(Flags::BOLD) || bold) as u8 * STYLE_BOLD) | (flags.contains(Flags::ITALIC) as u8 * STYLE_ITALIC);
                if let Some(g) = self.glyphs.get(c, style) {
                    overlay.push(Instance {
                        pos: [x + g.left, y + g.top],
                        size: [g.atlas[2], g.atlas[3]],
                        uv: g.atlas,
                        color: to_linear4(fg, fg_a),
                        kind: if g.color { KIND_COLOR } else { KIND_MASK },
                        _pad: [0; 3],
                    });
                }
            }
            let t = (ch / 16.0).max(1.0).round();
            let hovered_link = link.is_some_and(|i| Some(&links[i].url) == hover_url.as_ref());
            if flags.intersects(Flags::ALL_UNDERLINES) || hovered_link {
                overlay.push(rect(x, y + ch - 2.0 * t, width, t, to_linear4(fg, 1.0)));
            }
            if flags.contains(Flags::STRIKEOUT) {
                overlay.push(rect(x, y + (ch * 0.55).round(), width, t, to_linear4(fg, 1.0)));
            }
        }

        // Inline code has no background; a faint chip under the mouse shows that a click copies it.
        for l in links.iter().filter(|l| l.copy && Some(&l.url) == hover_url.as_ref()) {
            let (dx, from) = shift[l.row];
            let x = ox + l.start as f32 * cw + if l.start >= from { dx } else { 0.0 } - pull_px(l.row, l.start);
            let pad = (3.0 * s).round();
            let chip = [x - pad, oy + l.row as f32 * ch + row_dy[l.row] + (1.0 * s).round(), (l.end - l.start) as f32 * cw + 2.0 * pad, ch - (2.0 * s).round()];
            self.term_instances.push(ui::rounded(chip, (4.0 * s).round(), ui::alpha(fg_default, 0.1)));
        }
        // Artifact links: a chip in place of the URL.
        for l in links.iter().filter(|l| l.artifact) {
            let (dx, from) = shift[l.row];
            let x = ox + l.start as f32 * cw + if l.start >= from { dx } else { 0.0 } - pull_px(l.row, l.start);
            let w = (l.end - l.start) as f32 * cw;
            let y = oy + l.row as f32 * ch + row_dy[l.row];
            let hot = Some(&l.url) == hover_url.as_ref();
            let chip = [x, y + (1.0 * s).round(), w, ch - (2.0 * s).round()];
            overlay.push(ui::rounded(
                chip,
                (chip[3] * 0.5).round(),
                to_linear4(accent, if hot { 0.30 } else { 0.16 }),
            ));
            let label = format!("↗ {}", annotate::artifact_label(&l.url));
            ui::text(
                &mut overlay,
                &mut self.glyphs,
                x + cw * 0.5,
                y,
                &label,
                to_linear4(accent, 1.0),
                w - cw,
                STYLE_BOLD,
            );
        }
        // Clicks and hover use screen rows.
        self.links = links
            .into_iter()
            .filter(|l| l.row >= pad && l.row < pad + self.rows)
            .map(|mut l| {
                l.row -= pad;
                l
            })
            .collect();
        self.row_shift = shift[pad..pad + self.rows].to_vec();
        self.row_pull = pull[pad..pad + self.rows].to_vec();
        self.prompt_box = input.and_then(|(t, b)| (t >= pad && b < pad + self.rows).then(|| (t - pad, b - pad)));
        // The prompt area starts at Claude's notice, the command list or the top rule, whichever is higher.
        self.prompt_floor = input.map(|_| notice.as_ref().map_or(input_top, |n| n.row.min(input_top)).saturating_sub(pad));
        // Same y as the text pass below: popups, list spacing, the prompt card and the agent lift.
        self.row_top = (pad..pad + self.rows)
            .map(|r| {
                let lift = if agents.iter().any(|a| a.row == r) { lift } else { 0.0 };
                (!row_hidden[r] && moved != Some(r)).then(|| r as f32 * ch + prompt_dy(r) + row_dy[r] - lift)
            })
            .collect();

        // Erased letters fade out in the accent where they stood, while their cell stays empty.
        for &(at, p, c) in &self.ghosts {
            let k = 1.0 - at.elapsed().as_secs_f32() / GLOW_LIFE.as_secs_f32();
            let g = p.line.0 + offset + pad as i32;
            let empty = self.caret_rows.get(&(p.line.0, p.column.0)).is_none_or(|c| c.is_whitespace() || *c == '\0');
            if k <= 0.0 || g < 0 || g as usize >= n || !empty {
                continue;
            }
            let g = g as usize;
            let col = p.column.0;
            let x = ox + col as f32 * cw + if col >= shift[g].1 { shift[g].0 } else { 0.0 };
            let y = oy + g as f32 * ch + prompt_dy(g) + row_dy[g];
            let color = mix(theme.colors[theme::FOREGROUND], glow_fg, self.type_color);
            ui::text(&mut overlay, &mut self.glyphs, x, y, &c.to_string(), to_linear4(color, k * k), 2.0 * cw, STYLE_BOLD);
        }
        let thin = (ch / 9.0).max(2.0).round();
        if let Some((r, c, point)) = fake {
            // Claude's own caret becomes a breathing bar on its cell.
            self.cursor_visible = true;
            self.caret_cell = Some(point);
            let x = ox + c as f32 * cw + if c >= shift[r].1 { shift[r].0 } else { 0.0 };
            let y = oy + r as f32 * ch + prompt_dy(r) + row_dy[r];
            self.cursor_target = [x, y, thin, ch];
        } else {
            self.cursor_visible = hw_cursor;
            self.caret_cell = hw_cursor.then_some(cursor.point);
            let (sdx, sfrom) = usize::try_from(cursor_row).ok().and_then(|r| self.row_shift.get(r).copied()).unwrap_or((0.0, 0));
            let cx = ox + cursor_col as f32 * cw + if cursor_col >= sfrom { sdx } else { 0.0 };
            let cy = oy + crow as f32 * ch + if crow >= 0 { prompt_dy(crow as usize) + spread.get(crow as usize).copied().unwrap_or(0.0) } else { 0.0 };
            self.cursor_target = match cursor.shape {
                CursorShape::Beam => [cx, cy, thin, ch],
                CursorShape::Underline => [cx, cy + ch - thin, cw, thin],
                _ => [cx, cy, cw, ch],
            };
        }
        // Placeholder slot; animate() writes the smoothed cursor quad here.
        self.cursor_index = self.term_instances.len();
        self.term_instances.push(rect(0.0, 0.0, 0.0, 0.0, [0.0; 4]));
        self.term_instances.extend(overlay);
        drop(term);

        // The scrolling region: screen rows above the prompt (or its suggestions).
        let region_rows = input_top.saturating_sub(pad).min(self.rows);
        let screen_y = oy + pad as f32 * ch;
        // The hidden pill is no text: its row then moves with the content.
        let texts: Vec<String> = grid[pad..pad + region_rows]
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let end = pill.filter(|p| p.0 == pad + i).map_or(r.len(), |p| p.1);
                r[..end].iter().map(|c| if c.c == '\0' { ' ' } else { c.c }).collect::<String>().trim_end().to_string()
            })
            .collect();
        let wheel = self.app_wheel_at.is_some_and(|t| t.elapsed() < Duration::from_millis(500));
        let shift = if wheel && self.smooth_scroll && self.scroll_frac == 0.0 { annotate::vertical_shift(&self.prev_rows, &texts) } else { None };
        // Fixed rows of the app (a header, a footer, the row of an overlay) stay out of the move.
        // One move can fail to show a fixed row: the rows found by the earlier moves of the same ease stay.
        if let Some(shift) = shift {
            let (top, bottom) = annotate::fixed_rows(&self.prev_rows, &texts, shift);
            self.app_fixed = (self.app_fixed.0.max(top), self.app_fixed.1.max(bottom));
        }
        let (top, bottom) = if self.app_fixed.0 + self.app_fixed.1 < region_rows { self.app_fixed } else { (0, 0) };
        self.region_px = (screen_y + top as f32 * ch, screen_y + (region_rows - bottom) as f32 * ch);
        if let Some(shift) = shift {
            let limit = self.region_px.1 - self.region_px.0;
            self.app_frac = (self.app_frac - shift as f32 * ch).clamp(-limit, limit);
            // Everything on screen before the move, the bands of earlier moves included, rebased on
            // the new screen: fast wheel moves never leave an empty band at the edges.
            let (rt, rb) = self.region_px;
            let mut old = std::mem::take(&mut self.prev_instances);
            old.extend(self.app_old.iter().filter(|i| !in_region(i, rt, rb)));
            let dy = shift as f32 * ch;
            old.retain_mut(|i| {
                i.pos[1] += dy;
                i.pos[1] + i.size[1] > rt - limit && i.pos[1] < rb + limit
            });
            self.app_old = old;
        }
        self.prev_rows = texts;
        let (rt, rb) = self.region_px;
        self.prev_instances = self.term_instances.iter().filter(|i| in_region(i, rt, rb)).copied().collect();

        if self.glyphs.atlas_reset {
            // Atlas was cleared mid-frame: draw again with fresh glyphs next frame.
            self.glyphs.atlas_reset = false;
            self.dirty = true;
        }
    }

    /// Returns true while the cursor is still moving.
    fn animate(&mut self) -> bool {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        // Without the focus the cursor jumps: a glide would draw frames at the display rate.
        if self.snap_cursor || !self.focused {
            self.snap_cursor = false;
            self.cursor_smooth = self.cursor_target;
        }
        // Typing moves the cursor one cell at a time: a very short glide stays fluid without smearing the text.
        let (dx, dy) = (
            self.cursor_target[0] - self.cursor_smooth[0],
            self.cursor_target[1] - self.cursor_smooth[1],
        );
        let typing = dy.abs() < 0.5 && dx.abs() <= 2.5 * self.glyphs.cell_w;
        let k = 1.0 - (-dt * if typing { CURSOR_EASE_TYPING } else { CURSOR_EASE }).exp();
        let mut moving = false;
        for i in 0..4 {
            let d = self.cursor_target[i] - self.cursor_smooth[i];
            if d.abs() > 0.3 {
                moving = true;
                self.cursor_smooth[i] += d * k;
            } else {
                self.cursor_smooth[i] = self.cursor_target[i];
            }
        }
        if self.scroll_frac != 0.0 {
            self.scroll_frac -= self.scroll_frac * (1.0 - (-dt * SCROLL_EASE).exp());
            if self.scroll_frac.abs() < 0.5 {
                self.scroll_frac = 0.0;
            }
            moving = true;
        } else if self.scroll_pad > 0 {
            self.dirty = true;
            moving = true;
        }
        if self.app_frac != 0.0 {
            self.app_frac -= self.app_frac * (1.0 - (-dt * SCROLL_EASE).exp());
            if self.app_frac.abs() < 0.5 {
                self.app_frac = 0.0;
                self.app_fixed = (0, 0);
                self.app_old.clear();
            }
            moving = true;
        }
        let d = self.list_scroll_target - self.list_scroll;
        if d.abs() > 0.5 {
            self.list_scroll += d * (1.0 - (-dt * 20.0).exp());
            moving = true;
        } else {
            self.list_scroll = self.list_scroll_target;
        }
        let c = self.cursor_smooth;
        let color = self.accent_now();
        let inst = if !self.cursor_visible {
            rect(0.0, 0.0, 0.0, 0.0, [0.0; 4])
        } else if self.focused {
            Instance {
                pos: [c[0], c[1]],
                size: [c[2], c[3]],
                uv: [c[2] * 0.5, c[3] * 0.5, 2.0 * self.scale(), 0.0],
                color: [color[0], color[1], color[2], self.caret_alpha()],
                kind: KIND_CURSOR,
                _pad: [0; 3],
            }
        } else {
            rect(c[0], c[1], c[2], c[3], [color[0], color[1], color[2], 0.30])
        };
        if let Some(slot) = self.term_instances.get_mut(self.cursor_index) {
            *slot = inst;
        }
        let had_glows = !self.glows.is_empty() || !self.ghosts.is_empty();
        self.glows.retain(|g| g.0.elapsed() < GLOW_LIFE);
        self.ghosts.retain(|g| g.0.elapsed() < GLOW_LIFE);
        // The letter colors are built in rebuild(): one rebuild per frame while a fade runs, and one after.
        if had_glows {
            self.dirty = true;
        }
        moving || had_glows
    }

    /// Fade of a typed letter: 1 just after the key, 0 at the end.
    fn glow_at(&self, p: Point) -> f32 {
        self.glows
            .iter()
            .filter(|g| g.1 == p)
            .map(|g| 1.0 - g.0.elapsed().as_secs_f32() / GLOW_LIFE.as_secs_f32())
            .fold(0.0, f32::max)
            .max(0.0)
    }

    /// The caret breathes: full while the user types, then a slow fade in and out.
    fn caret_alpha(&self) -> f32 {
        let idle = self.last_key.elapsed().as_secs_f32() - CARET_HOLD;
        if idle <= 0.0 {
            return 0.92;
        }
        let breath = 0.5 + 0.5 * (std::f32::consts::TAU * idle / CARET_PERIOD).cos();
        0.3 + 0.62 * breath
    }


    /// Updates per-tab status: (a task just finished, a task still runs, a task started or finished).
    fn update_status(&mut self) -> (bool, bool, bool) {
        let active = self.active;
        let mut finished = false;
        let mut running = false;
        let mut changed = false;
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let working = tab.working();
            running |= working;
            changed |= working != tab.was_working;
            if working != tab.was_working {
                tab.changed_at = Some(Instant::now());
                if !working {
                    tab.refresh_branch();
                }
            }
            // Parked sessions finish quietly: no breath for done or set-aside work.
            if tab.was_working && !working && !tab.mark.parks() {
                finished = true;
                if i != active {
                    tab.done = true;
                    tab.flash_at = Some(Instant::now());
                }
            }
            tab.was_working = working;
        }
        (finished, running, changed)
    }

    fn sidebar_click(&mut self, hit: Hit, app: &AppCtx) -> bool {
        match hit {
            Hit::NewSession => {
                self.spawn_tab(app.proxy, app.program, app.args, app.cwd);
                true
            }
            Hit::Select(i) => {
                let now = Instant::now();
                let double = self.last_tab_click.1 == i && now.duration_since(self.last_tab_click.0) < DOUBLE_CLICK;
                self.last_tab_click = (now, i);
                self.activate(i);
                if double {
                    self.start_rename(i);
                }
                true
            }
            Hit::Close(i) => self.close_tab(i),
            Hit::Settings => {
                self.toggle_settings();
                true
            }
            Hit::Approve(i) => {
                self.set_mark(i, Mark::Done);
                true
            }
            Hit::Resize => true,
            Hit::Action(i) => {
                self.run_action(i, app);
                true
            }
            Hit::AddAction => {
                self.open_action_form(None, app.theme);
                true
            }
        }
    }

    /// New tab: the command runs once (Claude prompt or PowerShell). Current tab: typed, then Enter.
    fn run_action(&mut self, i: usize, app: &AppCtx) {
        let Some(a) = self.actions.get(i).cloned() else { return };
        self.action_run = Some((i, Instant::now()));
        if a.target == actions::Target::Current {
            if self.tabs.is_empty() {
                return;
            }
            self.paste_text(a.command.trim_end());
            // Enter apart from the text: Claude takes a fast burst with Enter as one pasted block.
            let (proxy, tab) = (app.proxy.clone(), self.tabs[self.active].id);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(250));
                let _ = proxy.send_event(UserEvent::ActionEnter(tab));
            });
            return;
        }
        let cwd = a.cwd.clone().filter(|p| p.is_dir()).or_else(|| app.cwd.map(std::path::Path::to_path_buf));
        let (program, once) = match a.program {
            actions::Program::Claude => ("claude", vec![a.command.trim().to_string()]),
            actions::Program::PowerShell => (shell_program(), actions::shell_args(&a.command)),
        };
        let before = self.tabs.len();
        let id = self.next_id;
        let launch = Launch {
            program: program.to_string(),
            args: Vec::new(),
            cwd: cwd.or_else(|| std::env::current_dir().ok()),
        };
        let mut tab = Tab::new(id, launch, a.color % TAB_COLORS.len());
        self.next_id += 1;
        if persist::is_claude(program) {
            let claimed: Vec<String> = self.tabs.iter().filter_map(|t| t.claude_id.clone()).collect();
            tab.claude_id = take_claude_id(&mut tab.launch.args, tab.launch.cwd.as_deref(), &claimed);
        }
        tab.name = Some(a.name.clone());
        tab.once = once;
        start_session(&self.proxy, &self.sync, &mut tab, self.cols, self.rows, self.glyphs.cell_w, self.glyphs.cell_h);
        if tab.session.is_some() {
            self.tabs.push(tab);
            self.activate(before);
            self.persist();
        }
    }

    fn open_action_form(&mut self, index: Option<usize>, theme: &Theme) {
        if self.action_form.is_some() || self.sync_form.is_some() {
            return;
        }
        let action = index.and_then(|i| self.actions.get(i).cloned()).unwrap_or(actions::Action {
            name: String::new(),
            color: self.actions.len() % TAB_COLORS.len(),
            target: actions::Target::NewTab,
            program: actions::Program::Claude,
            cwd: None,
            command: String::new(),
        });
        let (w, h) = self.renderer.size();
        let css = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        let colors = sync_form::Colors {
            bg_rgba: {
                let c = theme.colors[theme::BACKGROUND];
                (c.r, c.g, c.b, 255)
            },
            bg: css(theme.colors[theme::BACKGROUND]),
            fg: css(theme.colors[theme::FOREGROUND]),
            accent: css(self.tabs[self.active].accent()),
        };
        self.action_form = action_form::Form::open(&self.window, &self.proxy, action_form::rect(w, h, self.scale()), &colors, index, &action).map(|f| (f, index));
    }

    /// The action launched in the last 1.5 s: its tile shows a spinner.
    fn launched_action(&self) -> Option<usize> {
        self.action_run.filter(|(_, at)| at.elapsed() < Duration::from_millis(1500)).map(|(i, _)| i)
    }
}

/// Index of the action for a digit-row key, 1 to 9.
fn action_key(key: PhysicalKey) -> Option<usize> {
    const DIGITS: [KeyCode; 9] = [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    let PhysicalKey::Code(code) = key else { return None };
    DIGITS.iter().position(|d| *d == code)
}

/// The last two parts of a path: "BL\ETL".
fn short_path(p: &std::path::Path) -> String {
    let parts: Vec<String> = p.components().rev().take(2).map(|c| c.as_os_str().to_string_lossy().trim_end_matches(['\\', '/']).to_string()).collect();
    parts.into_iter().rev().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(std::path::MAIN_SEPARATOR_STR)
}

/// "now", "4 min", "2 h", "3 d".
fn age(d: Duration) -> String {
    match d.as_secs() / 60 {
        0 => "now".to_string(),
        m @ 1..60 => format!("{m} min"),
        m @ 60..1440 => format!("{} h", m / 60),
        m => format!("{} d", m / 1440),
    }
}

/// Second line of an action tile: "pwsh · BL\ETL", or "claude · this tab".
fn action_meta(a: &actions::Action) -> String {
    let program = match a.program {
        actions::Program::Claude => "claude",
        actions::Program::PowerShell => actions::SHELL_SHORT,
    };
    if a.target == actions::Target::Current {
        return format!("{program} · this tab");
    }
    let folder = a.cwd.as_deref().map(short_path);
    match folder {
        Some(f) if !f.is_empty() => format!("{program} · {f}"),
        _ => program.to_string(),
    }
}

/// "New tab · Claude · /commit-and-report", for the settings list.
fn action_summary(a: &actions::Action) -> String {
    let place = match (a.target, a.program) {
        (actions::Target::Current, _) => "Current tab",
        (_, actions::Program::Claude) => "New Claude tab",
        (_, actions::Program::PowerShell) => if cfg!(windows) { "New PowerShell tab" } else { "New shell tab" },
    };
    format!("{place} · {}", a.command.lines().next().unwrap_or(""))
}

/// What a State method needs from App to spawn sessions.
struct AppCtx<'a> {
    proxy: &'a EventLoopProxy<UserEvent>,
    theme: &'a Theme,
    program: &'a str,
    args: &'a [String],
    cwd: Option<&'a std::path::Path>,
}

/// Most recent first, no duplicates, favorites excluded, five at most.
fn remember_recent(cfg: &mut config::Config, path: &str) {
    cfg.recents.retain(|p| !p.eq_ignore_ascii_case(path));
    if !cfg.favorites.iter().any(|p| p.eq_ignore_ascii_case(path)) {
        cfg.recents.insert(0, path.to_string());
        cfg.recents.truncate(5);
    }
    config::save_list("recents", &cfg.recents);
}

fn toggle_favorite(cfg: &mut config::Config, path: &str) {
    if cfg.favorites.iter().any(|p| p.eq_ignore_ascii_case(path)) {
        cfg.favorites.retain(|p| !p.eq_ignore_ascii_case(path));
        cfg.recents.insert(0, path.to_string());
        cfg.recents.truncate(5);
    } else {
        cfg.favorites.push(path.to_string());
        cfg.recents.retain(|p| !p.eq_ignore_ascii_case(path));
    }
    config::save_list("favorites", &cfg.favorites);
    config::save_list("recents", &cfg.recents);
}

/// Native folder picker, modal over the window.
fn pick_folder(window: &Window, start: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_parent(window);
    if let Some(dir) = start {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

/// Owned result of a launcher click, taken before the launcher borrow ends.
enum LaunchCmd {
    Preset(launcher::Preset),
    Folder(String),
    Star(String),
    Choose,
    Close,
    Nothing,
}

impl App {
    /// Settings changed on another PC: written to config.txt, then applied as the settings panel does.
    fn apply_settings(&mut self, changes: Vec<(String, String)>) {
        for (k, v) in &changes {
            if k == actions::SYNC_KEY {
                if let Some(list) = actions::from_sync_value(v) {
                    actions::save(&list);
                    if let Some(st) = self.state.as_mut() {
                        st.actions = list;
                    }
                }
            } else if config::SHARED.contains(&k.as_str()) {
                config::write(k, v);
            }
        }
        let new = config::load();
        let Some(st) = self.state.as_mut() else {
            self.theme = Theme::index_of(&self.themes, &new.theme);
            self.config = new;
            return;
        };
        let theme = Theme::index_of(&self.themes, &new.theme);
        if theme != self.theme {
            self.theme = theme;
            let light = self.themes[theme].name == "Paper";
            st.window.set_theme(Some(if light { winit::window::Theme::Light } else { winit::window::Theme::Dark }));
        }
        if (new.font_size - st.default_pt).abs() > 0.01 {
            st.set_font(new.font_size);
            st.default_pt = st.font_pt;
        }
        st.animate_bg = new.animate;
        st.smooth_scroll = new.smooth_scroll;
        st.color_fade = new.color_fade;
        st.type_color = new.type_color;
        st.type_white = new.type_white;
        if st.type_glow != new.type_glow {
            st.type_glow = new.type_glow;
            st.glows.clear();
        }
        if st.erase_fade != new.erase_fade {
            st.erase_fade = new.erase_fade;
            st.ghosts.clear();
        }
        usage::ENABLED.store(new.usage, std::sync::atomic::Ordering::Relaxed);
        st.show_usage = new.usage;
        if new.auto_update && !self.update_started {
            self.update_started = true;
            update::spawn(self.event_proxy.clone());
        }
        // A font family takes effect at the next start: the glyph cache is built once.
        self.config = new;
        st.mark_dirty();
    }

    /// Flashes the taskbar and plays the chime when a task finishes. Also runs with no frame to draw.
    fn check_status(&mut self) {
        let Some(st) = self.state.as_mut() else {
            return;
        };
        let (finished, running, changed) = st.update_status();
        if changed {
            st.window.request_redraw();
        }
        if finished && !st.focused {
            st.window
                .request_user_attention(Some(winit::window::UserAttentionType::Informational));
        }
        if finished && (!st.focused || self.config.sound_focused) && self.config.sound && !(self.config.sound_wait_all && running) {
            sound::play_done(self.config.done_sound.as_deref());
        }
    }

    /// `force` draws now: resizes need their frame at once. Other frames wait for the display rate,
    /// and a hidden window draws none.
    fn redraw(&mut self, force: bool) {
        self.check_status();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        if !force {
            if st.is_hidden() {
                return;
            }
            if st.last_frame.elapsed() < st.frame_floor() {
                st.frame_pending = true;
                return;
            }
        }
        st.frame_pending = false;
        let inner = st.window.inner_size();
        let (sw, sh) = st.renderer.size();
        if inner.width > 0 && inner.height > 0 && (inner.width as f32 != sw || inner.height as f32 != sh) {
            if st.renderer.resize(inner.width, inner.height) {
                log_line(&format!("surface {sw}x{sh} != window {}x{}", inner.width, inner.height));
                st.relayout();
            }
        }
        if st.dirty {
            st.dirty = false;
            st.rebuild(&self.themes[self.theme]);
            if st.dirty {
                st.rebuild(&self.themes[self.theme]);
                st.dirty = false;
            }
        }
        st.update_accent();
        let accent = st.accent_now();
        st.animating = st.animate();

        let (w, h) = st.renderer.size();
        if st.focused {
            st.clock = self.start.elapsed().as_secs_f32();
        }
        let time = st.clock;
        st.frame_instances.clear();
        let rows = build_rows(&st.tabs, st.active, st.rename.as_ref(), st.rename_selected);
        let layout = sidebar::Layout::new(
            st.sidebar_visible,
            st.sidebar_width,
            h,
            st.window.scale_factor() as f32,
            st.glyphs.cell_w,
            st.glyphs.cell_h,
            &rows,
            st.actions.len(),
            st.list_scroll,
        )
        .with_tab_pad(st.tab_pad);
        // Keep the scroll in range, and bring the active row into view after a switch.
        st.list_scroll_target = st.list_scroll_target.clamp(0.0, layout.max_scroll());
        if std::mem::take(&mut st.reveal_active) {
            if let Some(r) = layout.row_of(st.active) {
                let pad = (6.0 * st.window.scale_factor() as f32).round();
                if r[1] < layout.list_top {
                    st.list_scroll_target = st.list_scroll - (layout.list_top - r[1]) - pad;
                } else if r[1] + r[3] > layout.list_bottom {
                    st.list_scroll_target = st.list_scroll + (r[1] + r[3] - layout.list_bottom) + pad;
                }
                st.list_scroll_target = st.list_scroll_target.clamp(0.0, layout.max_scroll());
            }
        }
        let draw_state = sidebar::DrawState {
            hover: st.hover,
            resizing: st.resizing,
            settings_open: st.settings_open,
            accent: accent,
            time,
            launched: st.launched_action(),
        };
        let tiles: Vec<sidebar::ActionTile> = st
            .actions
            .iter()
            .map(|a| sidebar::ActionTile { name: &a.name, meta: action_meta(a), color: to_linear4(TAB_COLORS[a.color % TAB_COLORS.len()], 1.0) })
            .collect();
        let (list_start, list_end) = sidebar::draw(&mut st.frame_instances, &mut st.glyphs, &self.themes[self.theme], &layout, &rows, &tiles, &draw_state);
        drop(tiles);
        drop(rows);
        st.renderer.set_clip(Some((list_start as u32, list_end as u32, layout.list_clip())));
        if st.app_frac != 0.0 && st.scroll_frac == 0.0 && st.scroll_pad == 0 {
            // The app scrolled itself: the region above the prompt eases from its old place,
            // and the band it reveals shows the screen before the move.
            let (rt, rb) = st.region_px;
            let w = st.renderer.size().0;
            let x0 = st.sidebar_px();
            let dy = st.app_frac.round();
            let start = st.frame_instances.len();
            for i in st.term_instances.iter().filter(|i| in_region(i, rt, rb)) {
                let mut i = *i;
                i.pos[1] += dy;
                st.frame_instances.push(i);
            }
            let end = st.frame_instances.len();
            // The new screen stops where the band of the old one starts: frames cut at the edge stay out of the band.
            let (gy, gh) = if dy < 0.0 { (rb + dy, -dy) } else { (rt, dy) };
            let (ny, nh) = if dy < 0.0 { (rt, (rb - rt + dy).max(0.0)) } else { (rt + dy, (rb - rt - dy).max(0.0)) };
            st.renderer.add_clip(start as u32, end as u32, [x0, ny, w - x0, nh]);
            if gh > 0.0 {
                let start = st.frame_instances.len();
                for i in &st.app_old {
                    let mut i = *i;
                    i.pos[1] += dy;
                    st.frame_instances.push(i);
                }
                let end = st.frame_instances.len();
                st.renderer.add_clip(start as u32, end as u32, [x0, gy, w - x0, gh]);
            }
            st.frame_instances.extend(st.term_instances.iter().filter(|i| !in_region(i, rt, rb)));
        } else {
            // Whole pixels keep the text crisp. The same scissor at rest and in motion cuts the rows at the
            // title strip: they slide under it line by line, and the top block never jumps when a scroll starts.
            let dy = st.scroll_frac.round();
            let top = (chrome::TITLE_H * st.scale()).round();
            let (w, h) = st.renderer.size();
            let x0 = st.sidebar_px();
            let start = st.frame_instances.len();
            st.frame_instances.extend(st.term_instances.iter().map(|i| {
                let mut i = *i;
                i.pos[1] += dy;
                i
            }));
            let end = st.frame_instances.len();
            st.renderer.add_clip(start as u32, end as u32, [x0, top, w - x0, h - top]);
        }
        if st.viewer.open {
            let l = st.viewer_layout();
            viewer::draw(&mut st.frame_instances, &mut st.glyphs, &self.themes[self.theme], &l, &st.viewer, st.viewer_hover, accent, time);
        }
        let chrome = st.chrome();
        let active_tab = &st.tabs[st.active];
        let title = active_tab.display_name().to_string();
        let folder = active_tab.folder().map(|d| short_path(&d));
        let branch = active_tab.branch.clone();
        let header = chrome::Header {
            name: &title,
            color: to_linear4(active_tab.accent(), 1.0),
            folder: folder.as_deref(),
            branch: branch.as_deref(),
        };
        let title_x = st.origin().0;
        let maximized = st.window.is_maximized();
        chrome::draw(
            &mut st.frame_instances,
            &mut st.glyphs,
            &self.themes[self.theme],
            &chrome,
            st.chrome_hover,
            maximized,
            &header,
            title_x,
        );
        let quick_rect = st.quick_rect();
        let mark = st.tabs[st.active].mark;
        let scale = st.window.scale_factor() as f32;
        quick::draw(
            &mut st.frame_instances,
            &mut st.glyphs,
            &self.themes[self.theme],
            quick_rect,
            mark,
            st.quick_hover,
            scale,
        );
        if let (Some(r), Some(found)) = (st.update_rect(), st.update.as_ref()) {
            let label = quick::update_label(found);
            quick::draw_update(&mut st.frame_instances, &mut st.glyphs, r, &label, accent, st.update_hover, scale);
        }
        if let (Some(r), Some((label, takeover))) = (st.sync_rect(), st.sync_label()) {
            let icon = if takeover { '→' } else { '!' };
            quick::draw_chip(&mut st.frame_instances, &mut st.glyphs, r, icon, &label, accent, st.sync_hover, scale);
        }
        if let (Some(r), Some(label)) = (st.control_rect(), st.control_label()) {
            let icon = if st.control_left().is_some() { '×' } else { '→' };
            quick::draw_chip(&mut st.frame_instances, &mut st.glyphs, r, icon, &label, accent, st.control_hover, scale);
        }
        if st.settings_open {
            let l = st.settings_layout(self.themes.len());
            let view = settings::View {
                theme: self.theme,
                font_pt: st.font_pt,
                animate: st.animate_bg,
                smooth_scroll: st.smooth_scroll,
                color_fade: st.color_fade,
                cleartype: self.config.cleartype,
                sound: self.config.sound,
                sound_wait_all: self.config.sound_wait_all,
                sound_focused: self.config.sound_focused,
                auto_update: self.config.auto_update,
                usage: self.config.usage,
                type_glow: self.config.type_glow,
                erase_fade: self.config.erase_fade,
                type_white: self.config.type_white,
                viewer: self.config.viewer,
                remote_control: self.config.remote_control,
                type_color: st.type_color,
                conversation_gap: st.conversation_gap,
                tab_pad: st.tab_pad,
                sound_file: self.config.done_sound.as_ref().map(|p| p.to_string_lossy().to_string()),
                folder: self
                    .config
                    .base_dir
                    .clone()
                    .or_else(|| std::env::current_dir().ok())
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default(),
                sync: st.sync_status.account().unwrap_or_default().to_string(),
                actions: st.actions.iter().map(|a| (a.name.clone(), to_linear4(TAB_COLORS[a.color % TAB_COLORS.len()], 1.0), action_summary(a))).collect(),
                hover: st.settings_hover,
                accent: accent,
            };
            let (a, b) = settings::draw(&mut st.frame_instances, &mut st.glyphs, &self.themes, &l, [w, h], &view);
            st.renderer.add_clip(a as u32, b as u32, l.card);
        }
        if let Some(m) = &st.launcher {
            let l = launcher::Layout::new(m, (w, h), st.window.scale_factor() as f32, &st.glyphs);
            launcher::draw(&mut st.frame_instances, &mut st.glyphs, &self.themes[self.theme], &l, m, accent);
        }
        if let Some(m) = &st.menu {
            let l = menu::Layout::new(m.anchor, (w, h), st.window.scale_factor() as f32, &st.glyphs);
            let current = st.tabs.get(m.tab).map_or(Mark::None, |t| t.mark);
            menu::draw(
                &mut st.frame_instances,
                &mut st.glyphs,
                &self.themes[self.theme],
                &l,
                m.hover,
                current,
                accent,
            );
        }
        st.renderer.upload_glyphs(&mut st.glyphs.uploads);
        st.renderer.set_instances(&st.frame_instances);

        let globals = Globals {
            screen: [w, h],
            // A frozen clock stops the backdrop; the sidebar keeps the real time.
            time: if st.animate_bg { time } else { 0.0 },
            focus: if st.focused { 1.0 } else { 0.0 },
            cursor: if st.cursor_visible {
                st.cursor_smooth
            } else {
                [-1000.0, -1000.0, 0.0, 0.0]
            },
            bg: to_linear4(self.themes[self.theme].colors[BACKGROUND], 1.0),
            accent: accent,
            accent2: to_linear4(self.themes[self.theme].accent2, 1.0),
            ui_time: time,
            _pad: [0.0; 3],
            text_ratios: st.glyphs.text_params().0,
            text_contrast: [st.glyphs.text_params().1, 0.0, 0.0, 0.0],
        };
        // A stopped clock leaves only the cursor halo and the accent to move the backdrop.
        let still_bg = !st.focused || !st.animate_bg;
        if !st.renderer.render(&globals, still_bg) {
            st.frame_pending = true;
        } else if !st.shown {
            st.shown = true;
            log_line("first frame");
        }
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("DW Terminal")
            // Screenshots and tests open the window without taking the keyboard focus.
            .with_active(std::env::var_os("DWTERM_BACKGROUND").is_none())
            .with_inner_size(LogicalSize::new(1320.0, 800.0))
            .with_theme(Some(winit::window::Theme::Dark))
            .with_window_icon(app_icon())
            .with_visible(true);
        #[cfg(windows)]
        let attrs = attrs.with_decorations(false).with_undecorated_shadow(false).with_taskbar_icon(app_icon());
        // Native frame for the traffic lights, rounded corners and resizing: macOS has no drag_resize_window.
        #[cfg(target_os = "macos")]
        let attrs = attrs.with_titlebar_transparent(true).with_title_hidden(true).with_fullsize_content_view(true);
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        log_line("window");

        // GPU init is the longest step: run it in parallel with fonts and the child process.
        let (instance, surface) = Renderer::create_surface(window.clone());
        let gpu = {
            let window = window.clone();
            let size = window.inner_size();
            move || Renderer::new(instance, surface, window, size)
        };
        // Metal wants its layer configured on the main thread: there the renderer starts at join time.
        #[cfg(not(target_os = "macos"))]
        let gpu = {
            let thread = std::thread::spawn(gpu);
            move || thread.join().expect("gpu thread")
        };

        let scale = window.scale_factor() as f32;
        let glyphs = GlyphCache::new(font_px(self.config.font_size, scale), self.config.font.as_deref());
        log_line("fonts");

        // The renderer is not ready yet: compute the first grid from the window size.
        let size = window.inner_size();
        let layout = sidebar::Layout::new(true, self.config.sidebar_width, size.height as f32, scale, glyphs.cell_w, glyphs.cell_h, &[], 0, 0.0);
        let pad = (PADDING * scale).round();
        let gap = (self.config.conversation_gap * scale).round();
        let cols = ((size.width as f32 - layout.width - gap - pad) / glyphs.cell_w - RESERVE_COLS).floor().max(2.0) as usize;
        let rows = ((size.height as f32 - (chrome::TITLE_H * scale).round() - (BOTTOM_PAD * scale).round()) / glyphs.cell_h)
            .floor()
            .max(1.0) as usize;

        // Restore the saved sessions (default Claude launch only). Only the active one starts now.
        // Launched with arguments from a shell: start where the shell is. Otherwise: the base folder.
        let base = if self.args.is_empty() { self.config.base_dir.clone() } else { None }.or_else(|| std::env::current_dir().ok());
        let (saved, saved_active) = if self.args.is_empty() && persist::is_claude(&self.program) {
            persist::load()
        } else {
            (Vec::new(), 0)
        };
        let mut tabs: Vec<Tab> = saved
            .into_iter()
            .enumerate()
            .map(|(i, s)| {
                let launch = Launch {
                    program: s.program,
                    args: Vec::new(),
                    cwd: s.cwd.or_else(|| base.clone()),
                };
                let mut t = Tab::new(i as u64, launch, s.color % TAB_COLORS.len());
                t.claude_id = s.claude_id;
                t.name = s.name;
                if let Some(title) = s.title {
                    // Titles saved by older versions can still carry Claude's status glyph.
                    t.title = clean_title(&title);
                }
                t.mark = s.mark;
                t
            })
            .collect();
        if tabs.is_empty() {
            let launch = Launch {
                program: self.program.clone(),
                args: self.args.clone(),
                cwd: base.clone(),
            };
            let mut t = Tab::new(0, launch, 0);
            if persist::is_claude(&self.program) {
                t.claude_id = take_claude_id(&mut t.launch.args, base.as_deref(), &[]);
            }
            tabs.push(t);
        }
        let active = saved_active.min(tabs.len() - 1);
        // Start the child before waiting on the GPU: it boots in parallel.
        start_session(&self.event_proxy, &self.sync, &mut tabs[active], cols, rows, glyphs.cell_w, glyphs.cell_h);
        log_line("pty");
        let renderer = gpu();
        let mut glyphs = glyphs;
        glyphs.set_cleartype(renderer.subpixel && self.config.cleartype);
        log_line("gpu");
        if tabs[active].session.is_none() {
            event_loop.exit();
            return;
        }
        let next_id = tabs.len() as u64;

        if self.config.auto_update {
            self.update_started = true;
            update::spawn(self.event_proxy.clone());
        }
        usage::ENABLED.store(self.config.usage, std::sync::atomic::Ordering::Relaxed);
        usage::spawn(self.event_proxy.clone());
        let min_frame = refresh_period(&window);
        // Launched in the background, the window gets no Focused event to say it has none.
        let focused = window.has_focus();
        self.state = Some(State {
            proxy: self.event_proxy.clone(),
            window,
            renderer,
            glyphs,
            tabs,
            active,
            next_id,
            cols,
            rows,
            sidebar_visible: true,
            sidebar_width: self.config.sidebar_width.clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH),
            resizing: false,
            viewer: viewer::Viewer::new(self.config.viewer_width),
            viewer_drag: false,
            viewer_hover: None,
            viewer_owner: None,
            artifact_due: None,
            dropped: Vec::new(),
            settings_open: false,
            settings_hover: None,
            quick_hover: false,
            settings_scroll: 0.0,
            update: None,
            update_hover: false,
            sync: self.sync.clone(),
            sync_status: self.sync.status(),
            remote: std::collections::HashMap::new(),
            pending_activate: None,
            sync_alert: false,
            sync_hover: false,
            live: self.live.clone(),
            control_until: None,
            control_code: None,
            control_note: None,
            control_hover: false,
            watching: None,
            hosted: Vec::new(),
            sync_form: None,
            actions: actions::load(),
            action_run: None,
            action_form: None,
            chrome_hover: None,
            last_strip_click: Instant::now() - Duration::from_secs(1),
            list_scroll: 0.0,
            list_scroll_target: 0.0,
            reveal_active: false,
            animate_bg: self.config.animate,
            smooth_scroll: self.config.smooth_scroll,
            color_fade: self.config.color_fade,
            scroll_frac: 0.0,
            scroll_pad: 0,
            wheel_acc: 0.0,
            app_wheel_at: None,
            app_frac: 0.0,
            app_fixed: (0, 0),
            app_old: Vec::new(),
            prev_rows: Vec::new(),
            prev_instances: Vec::new(),
            region_px: (0.0, 0.0),
            cursor_icon: CursorIcon::Default,
            accent_from: to_linear4(TAB_COLORS[0], 1.0),
            accent_to: to_linear4(TAB_COLORS[0], 1.0),
            accent_since: Instant::now() - ACCENT_FADE,
            hover: None,
            menu: None,
            launcher: None,
            links: Vec::new(),
            row_shift: Vec::new(),
            row_pull: Vec::new(),
            row_top: Vec::new(),
            prompt_box: None,
            prompt_floor: None,
            sel_zone: SelZone::Free,
            prompt_all: None,
            link_hover: None,
            rename: None,
            rename_selected: false,
            usage: None,
            show_usage: self.config.usage,
            glows: Vec::new(),
            type_glow: self.config.type_glow,
            erase_fade: self.config.erase_fade,
            type_color: self.config.type_color,
            conversation_gap: self.config.conversation_gap,
            tab_pad: self.config.tab_pad,
            slider_drag: None,
            type_white: self.config.type_white,
            caret_cell: None,
            typed_at: None,
            erased_at: None,
            ghosts: Vec::new(),
            caret_rows: std::collections::HashMap::new(),
            last_key: Instant::now(),
            last_tab_click: (Instant::now() - Duration::from_secs(1), usize::MAX),
            term_instances: Vec::with_capacity(16 * 1024),
            frame_instances: Vec::with_capacity(16 * 1024),
            cursor_index: 0,
            dirty: true,
            focused,
            modifiers: ModifiersState::empty(),
            mouse_px: PhysicalPosition::new(0.0, 0.0),
            mouse_down: None,
            selecting: false,
            last_click: Instant::now() - Duration::from_secs(1),
            last_click_cell: (usize::MAX, usize::MAX),
            clicks: 0,
            cursor_target: [0.0; 4],
            cursor_smooth: [0.0; 4],
            cursor_visible: false,
            snap_cursor: true,
            last_frame: Instant::now(),
            min_frame,
            frame_pending: false,
            animating: false,
            hidden: false,
            hidden_at: None,
            #[cfg(not(windows))]
            occluded: false,
            hidden_handled: false,
            clock: 0.0,
            font_pt: self.config.font_size,
            default_pt: self.config.font_size,
            shown: false,
        });
        for e in std::mem::take(&mut self.sync_backlog) {
            match e {
                sync::SyncEvent::Settings(changes) => self.apply_settings(changes),
                e => {
                    if let Some(st) = self.state.as_mut() {
                        st.on_sync(e);
                    }
                }
            }
        }
        self.redraw(true);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(st) = self.state.as_mut() else {
            // The sync thread can answer before the window exists: keep its events.
            if let UserEvent::Sync(e) = event {
                self.sync_backlog.push(e);
            }
            return;
        };
        let (id, event) = match event {
            UserEvent::Term(id, event) => (id, event),
            UserEvent::Update(found) => {
                log_line(&format!("update {} installed={}", found.version, found.installed));
                st.update = Some(found);
                return st.window.request_redraw();
            }
            UserEvent::Usage(u) => {
                st.usage = Some(u);
                return st.mark_dirty();
            }
            UserEvent::Viewer(viewer::ViewerEvent::ToggleFull) => return st.set_viewer_full(!st.viewer.full),
            UserEvent::Viewer(viewer::ViewerEvent::LeaveFull) => return st.set_viewer_full(false),
            UserEvent::Viewer(e) => {
                st.viewer.on_event(e);
                return st.window.request_redraw();
            }
            UserEvent::Live(e) => {
                st.on_live(e);
                return;
            }
            UserEvent::Sync(sync::SyncEvent::Settings(changes)) => {
                self.apply_settings(changes);
                return;
            }
            UserEvent::Sync(e) => {
                if !st.on_sync(e) {
                    event_loop.exit();
                }
                return;
            }
            UserEvent::ActionForm(msg) => {
                match msg {
                    action_form::Msg::Save { index, action } => {
                        match index.filter(|&i| i < st.actions.len()) {
                            Some(i) => st.actions[i] = action,
                            None => st.actions.push(action),
                        }
                        actions::save(&st.actions);
                        st.sync.send(sync::Cmd::Setting(actions::SYNC_KEY.to_string(), actions::sync_value(&st.actions)));
                    }
                    action_form::Msg::Delete(i) if i < st.actions.len() => {
                        st.actions.remove(i);
                        actions::save(&st.actions);
                        st.sync.send(sync::Cmd::Setting(actions::SYNC_KEY.to_string(), actions::sync_value(&st.actions)));
                    }
                    _ => {}
                }
                st.action_form = None;
                st.take_focus();
                return st.mark_dirty();
            }
            UserEvent::FormLoaded => {
                if let Some(f) = &st.sync_form {
                    f.show();
                }
                if let Some((f, _)) = &st.action_form {
                    f.show();
                }
                return;
            }
            UserEvent::ActionEnter(tab) => {
                if let Some(t) = st.tabs.iter().find(|t| t.id == tab)
                    && let Some(session) = &t.session
                {
                    session.write(b"\r".as_slice());
                }
                return;
            }
            UserEvent::SyncForm(msg) => {
                match msg {
                    sync_form::Msg::Submit(f) => st.sync.send(sync::Cmd::Login {
                        url: f.url,
                        user: f.user,
                        password: f.password,
                        invite: f.invite,
                        device: f.device,
                    }),
                    sync_form::Msg::Cancel => {
                        st.sync_form = None;
                        st.take_focus();
                    }
                }
                return st.window.request_redraw();
            }
        };
        let Some(index) = st.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let is_active = index == st.active;
        let Some(session) = st.tabs[index].session.as_ref() else {
            return;
        };
        // A live screen answers nothing: its replies would reach the other PC as keys. Nor does it write
        // the clipboard of this PC. The exit of the copy it replaced comes late, under the same tab id:
        // it must not close the tab.
        if session.is_mirror()
            && matches!(
                event,
                TermEvent::PtyWrite(_)
                    | TermEvent::ClipboardStore(..)
                    | TermEvent::ClipboardLoad(..)
                    | TermEvent::ColorRequest(..)
                    | TermEvent::TextAreaSizeRequest(_)
                    | TermEvent::Exit
                    | TermEvent::ChildExit(_)
            )
        {
            return;
        }
        match event {
            TermEvent::Wakeup => {
                let tab = &mut st.tabs[index];
                let now = Instant::now();
                // The app may have erased the lines under the selection to draw them again.
                if let (Some(kept), Some(session)) = (tab.kept.as_mut(), tab.session.as_ref()) {
                    if !kept.restore(&mut session.term.lock(), now) {
                        tab.kept = None;
                    }
                }
                if now.duration_since(tab.last_output) > ACTIVITY_WINDOW {
                    tab.burst_start = now;
                }
                tab.last_output = now;
                if is_active {
                    st.dirty = true;
                }
                // The owner session printed: look for new artifacts once the output settles.
                if st.viewer.open && st.viewer_owner == Some(id) {
                    st.artifact_due = Some(now + ARTIFACT_SETTLE);
                }
                // A background tab only changes its status: the steady frames draw it.
                if is_active {
                    st.window.request_redraw();
                }
            }
            TermEvent::Title(t) => {
                // The frozen copy of a conversation another PC runs has an old title: the shared list has the new one.
                let held = matches!(st.tabs[index].sync, TabSync::Held(_));
                if held && !session.is_mirror() {
                    return;
                }
                st.tabs[index].title_busy = match t.trim_start().chars().next() {
                    Some(c) if ('\u{2800}'..='\u{28FF}').contains(&c) => Some(true),
                    Some('✳') => Some(false),
                    _ => None,
                };
                // Claude shows its generic title until a new turn names the topic: keep the restored one.
                if !is_generic_claude_title(&t) {
                    let title = clean_title(&t);
                    if title != st.tabs[index].title {
                        st.tabs[index].title = title;
                        // A new topic goes to the other PCs through the shared list.
                        if !held {
                            st.persist();
                        }
                    }
                }
                if is_active {
                    st.refresh_title();
                }
                st.window.request_redraw();
            }
            TermEvent::ResetTitle => st.tabs[index].title = format!("Session {}", id + 1),
            TermEvent::PtyWrite(s) => session.write(s.into_bytes()),
            TermEvent::ClipboardStore(_, text) => {
                let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
            }
            TermEvent::ClipboardLoad(_, format) => {
                let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
                session.write(format(&text).into_bytes());
            }
            TermEvent::ColorRequest(i, format) => {
                let color = session.term.lock().colors()[i];
                let rgb = color.unwrap_or(self.themes[self.theme].colors[i.min(theme::COLOR_COUNT - 1)]);
                session.write(format(rgb).into_bytes());
            }
            TermEvent::TextAreaSizeRequest(format) => {
                let ws = window_size(st.cols, st.rows, st.glyphs.cell_w, st.glyphs.cell_h);
                session.write(format(ws).into_bytes());
            }
            TermEvent::Bell => {
                if !is_active || !st.focused {
                    st.tabs[index].bell = true;
                    st.window
                        .request_user_attention(Some(winit::window::UserAttentionType::Informational));
                    st.window.request_redraw();
                }
            }
            TermEvent::Exit | TermEvent::ChildExit(_) => {
                if !st.close_tab(index) {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let ctx = AppCtx {
            proxy: &self.event_proxy,
            theme: &self.themes[self.theme],
            program: &self.program,
            args: &self.args,
            cwd: self.config.base_dir.as_deref(),
        };
        let Some(st) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => {
                st.persist();
                event_loop.exit();
            }
            WindowEvent::Resized(event_size) => {
                // Resized events can arrive late during a drag: the window's current size is the truth.
                let size = st.window.inner_size();
                log_line(&format!("resized {}x{} (event {}x{})", size.width, size.height, event_size.width, event_size.height));
                st.hidden_at = None;
                if st.renderer.resize(size.width, size.height) || st.renderer.resize(event_size.width, event_size.height) {
                    st.relayout();
                    self.redraw(true);
                }
            }
            WindowEvent::Moved(_) => {
                st.min_frame = refresh_period(&st.window);
                st.hidden_at = None;
            }
            #[cfg(not(windows))]
            WindowEvent::Occluded(occluded) => {
                st.occluded = occluded;
                st.hidden_at = None;
                st.mark_dirty();
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                st.min_frame = refresh_period(&st.window);
                let pt = st.font_pt;
                st.set_font(pt);
            }
            WindowEvent::Focused(f) => {
                st.focused = f;
                st.hidden_at = None;
                if f && st.viewer.full {
                    st.viewer.focus();
                }
                if st.mode().contains(TermMode::FOCUS_IN_OUT) {
                    st.session().write(if f { b"\x1b[I".as_slice() } else { b"\x1b[O".as_slice() });
                }
                st.mark_dirty();
            }
            WindowEvent::ModifiersChanged(m) => st.modifiers = m.state(),
            WindowEvent::DroppedFile(path) => st.dropped.push(path),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let m = st.modifiers;
                // The page hides the terminal: no key goes to a session out of sight.
                if st.viewer.full {
                    if event.logical_key == Key::Named(NamedKey::Escape) {
                        st.set_viewer_full(false);
                    }
                    return;
                }
                if st.rename.is_some() {
                    let selected = std::mem::replace(&mut st.rename_selected, false);
                    match &event.logical_key {
                        Key::Named(NamedKey::Enter) => st.commit_rename(),
                        Key::Named(NamedKey::Escape) => st.rename = None,
                        Key::Named(NamedKey::Backspace | NamedKey::Delete) => {
                            if let Some((_, b)) = st.rename.as_mut() {
                                if selected {
                                    b.clear();
                                } else {
                                    b.pop();
                                }
                            }
                        }
                        Key::Character(c) if input::primary(m) && c.eq_ignore_ascii_case("a") => st.rename_selected = true,
                        Key::Character(c) if input::primary(m) && c.eq_ignore_ascii_case("v") => {
                            let pasted = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
                            if let Some((_, b)) = st.rename.as_mut() {
                                if selected {
                                    b.clear();
                                }
                                b.extend(pasted.chars().filter(|c| !c.is_control()));
                            }
                        }
                        // Arrows drop the selection and leave the caret at the end.
                        Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Home | NamedKey::End) => {}
                        // Printable input, Space included, replaces a selected name.
                        _ if !input::primary(m) && event.text.as_ref().is_some_and(|t| t.chars().any(|c| !c.is_control())) => {
                            if let (Some(t), Some((_, b))) = (event.text.as_ref(), st.rename.as_mut()) {
                                if selected {
                                    b.clear();
                                }
                                b.extend(t.chars().filter(|c| !c.is_control()));
                            }
                        }
                        // Modifier keys alone keep the selection.
                        _ => st.rename_selected = selected,
                    }
                    return st.window.request_redraw();
                }
                if st.launcher.is_some() {
                    if event.logical_key == Key::Named(NamedKey::Escape) {
                        st.launcher = None;
                        st.window.request_redraw();
                    }
                    return;
                }
                if st.menu.is_some() {
                    if event.logical_key == Key::Named(NamedKey::Escape) {
                        st.menu = None;
                        st.window.request_redraw();
                    }
                    return;
                }
                // Ctrl+T (Cmd+T on macOS): new session, before the child app sees the key.
                if input::primary(m) && !m.alt_key() {
                    if let Key::Character(c) = &event.logical_key {
                        if c.eq_ignore_ascii_case("t") && !st.settings_open {
                            return st.spawn_tab(ctx.proxy, ctx.program, ctx.args, ctx.cwd);
                        }
                    }
                }
                if st.settings_open {
                    if event.logical_key == Key::Named(NamedKey::Escape) {
                        st.toggle_settings();
                    }
                    return;
                }
                // Ctrl+C copies a selection, else reaches the app as an interrupt.
                // Ctrl+V pastes clipboard text, else reaches the app (Claude pastes images itself).
                if input::primary(m) && !m.shift_key() && !m.alt_key() {
                    if let Key::Character(c) = &event.logical_key {
                        // Ctrl+A selects the text of Claude's prompt (Claude itself has no selection).
                        if c.eq_ignore_ascii_case("a") && persist::is_claude(&st.tabs[st.active].launch.program) {
                            if let Some((a, b, n)) = st.prompt_span() {
                                st.select(SelectionType::Simple, (a, Side::Left), (b, Side::Right));
                                st.prompt_all = Some(n);
                                return st.mark_dirty();
                            }
                        }
                        // A terminal selection cannot be removed: cut copies it, like copy.
                        // The prompt selected by Ctrl+A is the exception: cut erases it.
                        if (c.eq_ignore_ascii_case("c") || c.eq_ignore_ascii_case("x")) && st.copy_selection() {
                            if c.eq_ignore_ascii_case("x") {
                                st.clear_prompt();
                            }
                            st.prompt_all = None;
                            st.clear_selection();
                            return st.mark_dirty();
                        }
                        if c.eq_ignore_ascii_case("v") && st.paste() {
                            return;
                        }
                        // Without a selection, Ctrl+C would clear Claude's prompt and its pasted images; Esc interrupts.
                        if c.eq_ignore_ascii_case("c") && persist::is_claude(&st.tabs[st.active].launch.program) {
                            return;
                        }
                    }
                }
                // Ctrl+Shift+1..9 runs the action of that tile. Physical key: the digit row on any layout.
                if input::primary(m) && m.shift_key() && !m.alt_key() {
                    if let Some(i) = action_key(event.physical_key) {
                        // A held key must not launch the action again.
                        if i < st.actions.len() && !event.repeat {
                            st.run_action(i, &ctx);
                            st.window.request_redraw();
                        }
                        return;
                    }
                }
                // Terminal shortcuts take priority over the child app.
                if input::primary(m) && m.shift_key() {
                    if let Key::Character(c) = &event.logical_key {
                        match c.to_ascii_lowercase().as_str() {
                            "v" => {
                                st.paste();
                                return;
                            }
                            "c" => {
                                st.copy_selection();
                                return;
                            }
                            "w" => {
                                let i = st.active;
                                if !st.close_tab(i) {
                                    event_loop.exit();
                                }
                                return;
                            }
                            "b" => {
                                st.sidebar_visible = !st.sidebar_visible;
                                return st.relayout();
                            }
                            // Shows or hides the viewer, on the last page of this session.
                            "a" => {
                                if st.viewer.open {
                                    st.close_viewer();
                                } else if !st.tabs[st.active].viewer_url.is_empty() {
                                    let url = st.tabs[st.active].viewer_url.clone();
                                    let bg = self.themes[self.theme].colors[BACKGROUND];
                                    st.open_viewer(&url, bg);
                                }
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                // Session navigation follows the sidebar order, groups included.
                if m.control_key() && event.logical_key == Key::Named(NamedKey::Tab) {
                    let order = display_order(&st.tabs);
                    let n = order.len();
                    let pos = order.iter().position(|&i| i == st.active).unwrap_or(0);
                    let next = if m.shift_key() { (pos + n - 1) % n } else { (pos + 1) % n };
                    return st.activate(order[next]);
                }
                // Alt+1..9 (Cmd+1..9 on macOS, where Option types characters) opens that session.
                let tab_digit = if cfg!(target_os = "macos") { m.super_key() && !m.shift_key() } else { m.alt_key() && !m.control_key() };
                if tab_digit {
                    if let Key::Character(c) = &event.logical_key {
                        if let Some(d) = c.chars().next().and_then(|c| c.to_digit(10)).filter(|d| *d >= 1) {
                            if let Some(&i) = display_order(&st.tabs).get(d as usize - 1) {
                                return st.activate(i);
                            }
                            return;
                        }
                    }
                }
                if input::primary(m) && !m.alt_key() {
                    match &event.logical_key {
                        Key::Character(c) if c == "=" || c == "+" => return st.set_font(st.font_pt + 1.0),
                        Key::Character(c) if c == "-" && !m.shift_key() => return st.set_font(st.font_pt - 1.0),
                        Key::Character(c) if c == "0" => return st.set_font(st.default_pt),
                        _ => {}
                    }
                }
                // Ctrl+Home / Ctrl+End move the caret through the text of Claude's prompt;
                // with an empty prompt they reach Claude (top and bottom of the conversation).
                if m.control_key() && !m.shift_key() && !m.alt_key() && persist::is_claude(&st.tabs[st.active].launch.program) {
                    if let Key::Named(k @ (NamedKey::Home | NamedKey::End)) = event.logical_key {
                        if let Some(n) = st.prompt_jump(k == NamedKey::End) {
                            let app = st.mode().contains(TermMode::APP_CURSOR);
                            let key = match (k == NamedKey::End, app) {
                                (true, true) => "\x1bOC",
                                (true, false) => "\x1b[C",
                                (false, true) => "\x1bOD",
                                (false, false) => "\x1b[D",
                            };
                            st.session().term.lock().scroll_display(Scroll::Bottom);
                            if n > 0 {
                                st.session().write(key.repeat(n).into_bytes());
                            }
                            st.last_key = Instant::now();
                            return st.mark_dirty();
                        }
                    }
                }
                if m.shift_key()
                    && matches!(event.logical_key, Key::Named(NamedKey::PageUp | NamedKey::PageDown))
                    && !st.mode().contains(TermMode::ALT_SCREEN)
                {
                    let page = st.rows as i32 - 1;
                    let delta = if event.logical_key == Key::Named(NamedKey::PageUp) {
                        page
                    } else {
                        -page
                    };
                    st.session().term.lock().scroll_display(Scroll::Delta(delta));
                    return st.mark_dirty();
                }
                if st.session().is_mirror() && st.control_left().is_none() {
                    return st.control_key(&event);
                }
                if let Some(bytes) = input::encode_key(&event, m, st.mode()) {
                    // After Ctrl+A, typing replaces the prompt and an erase key clears it; other keys keep it.
                    if st.prompt_all.is_some() {
                        let typed = event.text.as_ref().is_some_and(|t| t.chars().any(|c| !c.is_control())) && !m.control_key() && !m.alt_key();
                        let erase = matches!(event.logical_key, Key::Named(NamedKey::Backspace | NamedKey::Delete));
                        if typed || erase {
                            st.clear_prompt();
                        }
                        st.prompt_all = None;
                        if erase {
                            st.last_key = Instant::now();
                            return st.mark_dirty();
                        }
                    }
                    st.clear_selection();
                    st.session().term.lock().scroll_display(Scroll::Bottom);
                    st.session().write(bytes);
                    st.last_key = Instant::now();
                    let printable = event.text.as_ref().is_some_and(|t| t.chars().any(|c| !c.is_control()));
                    // The letters fade where the caret moves next: rebuild() compares the caret before and after the echo.
                    if st.type_glow && printable && !m.control_key() && !m.alt_key() {
                        st.typed_at = Some(Instant::now());
                    }
                    if st.erase_fade && matches!(event.logical_key, Key::Named(NamedKey::Backspace | NamedKey::Delete)) {
                        st.erased_at = Some(Instant::now());
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if st.settings_open {
                    let px = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y * st.glyphs.cell_h * 3.0,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32,
                    };
                    let max = st.settings_layout(self.themes.len()).max_scroll;
                    st.settings_scroll = (st.settings_scroll - px).clamp(0.0, max);
                    return st.window.request_redraw();
                }
                if st.menu.is_some() {
                    return;
                }
                if (st.mouse_px.x as f32) < st.sidebar_px() {
                    // Session list: one notch moves about one row.
                    let px = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y * st.glyphs.cell_h * 2.2,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32,
                    };
                    let max = st.layout().max_scroll();
                    st.list_scroll_target = (st.list_scroll_target - px).clamp(0.0, max);
                    return st.window.request_redraw();
                }
                st.wheel_acc += match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * 3.0,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / st.glyphs.cell_h,
                };
                let lines = st.wheel_acc.trunc();
                st.wheel_acc -= lines;
                st.scroll(lines as i32);
            }
            WindowEvent::CursorLeft { .. } => {
                st.hover = None;
                st.chrome_hover = None;
                st.quick_hover = false;
                st.window.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let old = st.cell_at(st.mouse_px);
                st.mouse_px = position;
                if st.resizing {
                    let logical = (position.x as f32 / st.scale()).clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH);
                    if (logical - st.sidebar_width).abs() >= 0.5 {
                        st.sidebar_width = logical;
                        st.relayout();
                    }
                    return;
                }
                if st.viewer_drag {
                    let w = st.renderer.size().0;
                    let logical = ((w - position.x as f32) / st.scale()).max(viewer::MIN_WIDTH);
                    if (logical - st.viewer.width).abs() >= 0.5 {
                        st.viewer.width = logical;
                        st.relayout();
                    }
                    return;
                }
                if st.viewer.open && !st.settings_open && st.launcher.is_none() && st.menu.is_none() {
                    let hit = st.viewer_layout().hit(position.x as f32, position.y as f32);
                    if hit != st.viewer_hover {
                        st.viewer_hover = hit;
                        st.window.request_redraw();
                    }
                    match hit {
                        Some(viewer::ViewerHit::Resize) => return st.set_cursor_icon(CursorIcon::ColResize),
                        Some(viewer::ViewerHit::Header) => return st.set_cursor_icon(CursorIcon::Default),
                        Some(_) => return st.set_cursor_icon(CursorIcon::Pointer),
                        None => {}
                    }
                }
                if let Some(m) = &st.launcher {
                    let (w, h) = st.renderer.size();
                    let l = launcher::Layout::new(m, (w, h), st.scale(), &st.glyphs);
                    let hover = match l.hit(m, position.x as f32, position.y as f32, st.glyphs.cell_h) {
                        launcher::LauncherHit::Action(a) => Some(a),
                        _ => None,
                    };
                    if let Some(m) = st.launcher.as_mut() {
                        if m.hover != hover {
                            m.hover = hover;
                            st.window.request_redraw();
                        }
                    }
                    st.set_cursor_icon(if hover.is_some() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                    return;
                }
                if let Some(m) = &st.menu {
                    let hover = match st.menu_layout(m).hit(position.x as f32, position.y as f32) {
                        menu::MenuHit::Item(a) => Some(a),
                        _ => None,
                    };
                    if st.menu.as_ref().is_some_and(|m| m.hover != hover) {
                        st.menu.as_mut().unwrap().hover = hover;
                        st.window.request_redraw();
                    }
                    st.set_cursor_icon(if hover.is_some() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                    return;
                }
                if let Some(hit) = st.slider_drag.filter(|_| st.settings_open) {
                    let v = st.settings_layout(self.themes.len()).slider_at(hit, position.x as f32);
                    st.set_slider(hit, v);
                    return st.window.request_redraw();
                }
                if st.settings_open {
                    let hit = st.settings_layout(self.themes.len()).hit(position.x as f32, position.y as f32);
                    let hover = (!matches!(hit, settings::Hit::Card | settings::Hit::Outside)).then_some(hit);
                    if hover != st.settings_hover {
                        st.settings_hover = hover;
                        st.window.request_redraw();
                    }
                    st.set_cursor_icon(if hover.is_some() {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    });
                    return;
                }
                let chrome_hit = st.chrome().hit(position.x as f32, position.y as f32, st.window.is_maximized());
                if chrome_hit != st.chrome_hover {
                    st.chrome_hover = chrome_hit;
                    st.window.request_redraw();
                }
                match chrome_hit {
                    Some(chrome::Hit::Resize(d)) => return st.set_cursor_icon(resize_cursor(d)),
                    Some(chrome::Hit::Minimize | chrome::Hit::Maximize | chrome::Hit::Close) => {
                        return st.set_cursor_icon(CursorIcon::Default);
                    }
                    _ => {}
                }
                let on_control = st.on_control_chip(position.x as f32, position.y as f32);
                if on_control != st.control_hover {
                    st.control_hover = on_control;
                    st.window.request_redraw();
                }
                if on_control && st.mouse_down.is_none() && !st.selecting {
                    st.set_cursor_icon(CursorIcon::Pointer);
                    return;
                }
                let on_sync = st.on_sync_chip(position.x as f32, position.y as f32);
                if on_sync != st.sync_hover {
                    st.sync_hover = on_sync;
                    st.window.request_redraw();
                }
                if on_sync && st.mouse_down.is_none() && !st.selecting {
                    st.set_cursor_icon(CursorIcon::Pointer);
                    return;
                }
                let on_update = st.on_update(position.x as f32, position.y as f32);
                if on_update != st.update_hover {
                    st.update_hover = on_update;
                    st.window.request_redraw();
                }
                if on_update && st.mouse_down.is_none() && !st.selecting {
                    st.set_cursor_icon(CursorIcon::Pointer);
                    return;
                }
                let on_quick = st.on_quick(position.x as f32, position.y as f32);
                if on_quick != st.quick_hover {
                    st.quick_hover = on_quick;
                    st.window.request_redraw();
                }
                if on_quick && st.mouse_down.is_none() && !st.selecting {
                    st.set_cursor_icon(CursorIcon::Pointer);
                    return;
                }
                if chrome_hit == Some(chrome::Hit::Drag) && !st.selecting && st.mouse_down.is_none() {
                    return st.set_cursor_icon(CursorIcon::Default);
                }
                let hover = st.layout().hit(position.x as f32, position.y as f32);
                if hover != st.hover {
                    st.hover = hover;
                    st.window.request_redraw();
                }
                let link = st.link_at(position);
                if link != st.link_hover {
                    st.link_hover = link;
                    st.mark_dirty();
                    // The mouse goes to an artifact: start the WebView now, the click then shows the page at once.
                    if let Some(i) = link.filter(|_| self.config.viewer) {
                        if viewer::viewable(&st.links[i].url).is_some() {
                            st.viewer.warm(&st.window, &st.proxy);
                        }
                    }
                }
                let icon = match hover {
                    Some(Hit::Resize) => CursorIcon::ColResize,
                    Some(_) => CursorIcon::Pointer,
                    None if link.is_some() => CursorIcon::Pointer,
                    None if (position.x as f32) < st.sidebar_px() => CursorIcon::Default,
                    None => CursorIcon::Text,
                };
                st.set_cursor_icon(icon);
                if st.selecting {
                    // From the kept anchor: the app may have erased the terminal's selection mid-drag.
                    let end = st.clamp_to_zone(st.grid_point(position));
                    let tab = &mut st.tabs[st.active];
                    if let (Some(kept), Some(session)) = (tab.kept.as_mut(), tab.session.as_ref()) {
                        kept.extend(&mut session.term.lock(), end);
                    }
                    return st.mark_dirty();
                }
                let mode = st.mode();
                if let Some(b) = st.mouse_down {
                    let cell = st.cell_at(position);
                    if cell != old && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                        if let Some(bytes) = input::encode_mouse(b + 32, cell.0, cell.1, true, mode) {
                            st.session().write(bytes);
                        }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                if let Some(m) = &st.launcher {
                    if !pressed {
                        return;
                    }
                    let (w, h) = st.renderer.size();
                    let l = launcher::Layout::new(m, (w, h), st.scale(), &st.glyphs);
                    let cmd = match l.hit(m, st.mouse_px.x as f32, st.mouse_px.y as f32, st.glyphs.cell_h) {
                        launcher::LauncherHit::Action(launcher::Action::Preset(p)) => LaunchCmd::Preset(p),
                        launcher::LauncherHit::Action(launcher::Action::Folder(i)) => {
                            m.folder(i).map_or(LaunchCmd::Nothing, |(p, _)| LaunchCmd::Folder(p.to_string()))
                        }
                        launcher::LauncherHit::Action(launcher::Action::Star(i)) => {
                            m.folder(i).map_or(LaunchCmd::Nothing, |(p, _)| LaunchCmd::Star(p.to_string()))
                        }
                        launcher::LauncherHit::Action(launcher::Action::Choose) => LaunchCmd::Choose,
                        launcher::LauncherHit::Outside => LaunchCmd::Close,
                        launcher::LauncherHit::Inside => LaunchCmd::Nothing,
                    };
                    let base = self.config.base_dir.clone();
                    match cmd {
                        LaunchCmd::Preset(p) => {
                            st.launcher = None;
                            let mut args = self.args.clone();
                            match p {
                                launcher::Preset::New => st.spawn_tab(&self.event_proxy, &self.program, &args, base.as_deref()),
                                launcher::Preset::Continue | launcher::Preset::Resume => {
                                    args.push(
                                        if p == launcher::Preset::Continue {
                                            "--continue"
                                        } else {
                                            "--resume"
                                        }
                                        .into(),
                                    );
                                    st.spawn_tab(&self.event_proxy, &self.program, &args, base.as_deref());
                                }
                                launcher::Preset::Shell => {
                                    st.spawn_tab(&self.event_proxy, shell_program(), &SHELL_ARGS.iter().map(|a| a.to_string()).collect::<Vec<_>>(), base.as_deref())
                                }
                            }
                        }
                        LaunchCmd::Folder(path) => {
                            st.launcher = None;
                            st.spawn_tab(&self.event_proxy, &self.program, &self.args, Some(std::path::Path::new(&path)));
                            remember_recent(&mut self.config, &path);
                        }
                        LaunchCmd::Star(path) => {
                            // The launcher stays open and rebuilds its lists around the new favorite.
                            toggle_favorite(&mut self.config, &path);
                            let anchor = m.anchor;
                            st.launcher = Some(launcher::Launcher::new(anchor, &self.config.favorites, &self.config.recents));
                        }
                        LaunchCmd::Choose => {
                            st.launcher = None;
                            if let Some(dir) = pick_folder(&st.window, base.as_deref()) {
                                st.spawn_tab(&self.event_proxy, &self.program, &self.args, Some(&dir));
                                remember_recent(&mut self.config, &dir.to_string_lossy());
                            }
                        }
                        LaunchCmd::Close => st.launcher = None,
                        LaunchCmd::Nothing => {}
                    }
                    return st.window.request_redraw();
                }
                if let Some(m) = &st.menu {
                    if !pressed {
                        return;
                    }
                    let tab = m.tab;
                    match st.menu_layout(m).hit(st.mouse_px.x as f32, st.mouse_px.y as f32) {
                        menu::MenuHit::Item(action) => {
                            st.menu = None;
                            match action {
                                menu::Action::Rename => st.start_rename(tab),
                                menu::Action::Mark(mark) => st.set_mark(tab, mark),
                                menu::Action::Close => {
                                    if !st.close_tab(tab) {
                                        event_loop.exit();
                                    }
                                }
                            }
                        }
                        menu::MenuHit::Outside => st.menu = None,
                        menu::MenuHit::Inside => {}
                    }
                    return st.window.request_redraw();
                }
                // Hit-test at click time: the stored hover can be stale after a layout change.
                let hit = st.layout().hit(st.mouse_px.x as f32, st.mouse_px.y as f32);
                // A click anywhere but the field being edited validates the new name.
                if pressed && st.rename.is_some() && !matches!(hit, Some(Hit::Select(i)) if st.rename.as_ref().is_some_and(|r| r.0 == i)) {
                    st.commit_rename();
                }
                // Window chrome: resize edges, buttons and the drag strip.
                if !st.settings_open && pressed && button == MouseButton::Left {
                    let (x, y) = (st.mouse_px.x as f32, st.mouse_px.y as f32);
                    let maximized = st.window.is_maximized();
                    match st.chrome().hit(x, y, maximized) {
                        Some(chrome::Hit::Resize(d)) => {
                            let _ = st.window.drag_resize_window(d);
                            return;
                        }
                        Some(chrome::Hit::Minimize) => return st.window.set_minimized(true),
                        Some(chrome::Hit::Maximize) => return st.window.set_maximized(!maximized),
                        Some(chrome::Hit::Close) => {
                            st.persist();
                            return event_loop.exit();
                        }
                        Some(chrome::Hit::Drag) if !st.on_quick(x, y) && !st.on_update(x, y) && !st.on_sync_chip(x, y) => {
                            let now = Instant::now();
                            if now.duration_since(st.last_strip_click) < DOUBLE_CLICK {
                                st.window.set_maximized(!maximized);
                            } else {
                                let _ = st.window.drag_window();
                            }
                            st.last_strip_click = now;
                            return;
                        }
                        _ => {}
                    }
                }
                // Update chip: restart into the installed version, or open the release page.
                if !st.settings_open && pressed && button == MouseButton::Left && st.on_update(st.mouse_px.x as f32, st.mouse_px.y as f32) {
                    if st.update.as_ref().is_some_and(|f| f.installed) {
                        st.persist();
                        update::restart();
                        return event_loop.exit();
                    }
                    annotate::open_url(update::RELEASES);
                    return;
                }
                // Control chip: ask for the mail code, cancel it, or release the control.
                if !st.settings_open && pressed && button == MouseButton::Left && st.on_control_chip(st.mouse_px.x as f32, st.mouse_px.y as f32) {
                    return st.control_click();
                }
                // Sync chip: take the conversation over from the other PC.
                if !st.settings_open && pressed && button == MouseButton::Left && st.on_sync_chip(st.mouse_px.x as f32, st.mouse_px.y as f32) {
                    if st.sync_label().is_some_and(|(_, takeover)| takeover) {
                        st.take_over();
                    }
                    return;
                }
                // Viewer panel: the drag handle, then the header buttons. A click elsewhere gives the keyboard back.
                if !st.settings_open && st.viewer.open && button == MouseButton::Left {
                    if !pressed && std::mem::take(&mut st.viewer_drag) {
                        self.config.viewer_width = st.viewer.width;
                        config::save("viewer_width", &format!("{}", st.viewer.width.round()));
                        return;
                    }
                    if pressed {
                        match st.viewer_layout().hit(st.mouse_px.x as f32, st.mouse_px.y as f32) {
                            Some(viewer::ViewerHit::Resize) => {
                                st.viewer_drag = true;
                                return;
                            }
                            Some(viewer::ViewerHit::Back) => return st.viewer.back(),
                            Some(viewer::ViewerHit::Reload) => {
                                st.viewer.reload();
                                return st.window.request_redraw();
                            }
                            Some(viewer::ViewerHit::Lock) => return st.toggle_viewer_lock(),
                            Some(viewer::ViewerHit::Browser) => return annotate::open_url(&st.viewer.url),
                            Some(viewer::ViewerHit::Close) => return st.close_viewer(),
                            Some(viewer::ViewerHit::Header) => return,
                            None => st.viewer.focus_parent(),
                        }
                    }
                }
                // Top-right quick action: advance the active session to its next triage step.
                if !st.settings_open && pressed && button == MouseButton::Left && st.on_quick(st.mouse_px.x as f32, st.mouse_px.y as f32) {
                    let target = quick::next(st.tabs[st.active].mark).0;
                    let active = st.active;
                    st.set_mark(active, target);
                    return st.window.request_redraw();
                }
                if st.settings_open {
                    // The slider value is saved once, when the drag ends.
                    if !pressed && button == MouseButton::Left && let Some(hit) = st.slider_drag.take() {
                        match hit {
                            settings::Hit::ConversationGap => {
                                self.config.conversation_gap = st.conversation_gap;
                                config::save("conversation_gap", &format!("{}", st.conversation_gap));
                            }
                            settings::Hit::TabPad => {
                                self.config.tab_pad = st.tab_pad;
                                config::save("tab_pad", &format!("{}", st.tab_pad));
                            }
                            _ => {
                                self.config.type_color = st.type_color;
                                config::save("type_color", &format!("{}", (st.type_color * 100.0).round()));
                            }
                        }
                        return;
                    }
                    if !(pressed && button == MouseButton::Left) {
                        return;
                    }
                    let hit = st
                        .settings_layout(self.themes.len())
                        .hit(st.mouse_px.x as f32, st.mouse_px.y as f32);
                    match hit {
                        settings::Hit::Theme(i) => {
                            self.theme = i;
                            let light = self.themes[i].name == "Paper";
                            st.window.set_theme(Some(if light {
                                winit::window::Theme::Light
                            } else {
                                winit::window::Theme::Dark
                            }));
                            config::save("theme", self.themes[i].name);
                            st.mark_dirty();
                        }
                        settings::Hit::FontMinus | settings::Hit::FontPlus => {
                            let step = if hit == settings::Hit::FontPlus { 1.0 } else { -1.0 };
                            st.set_font(st.font_pt.round() + step);
                            st.default_pt = st.font_pt;
                            config::save("font_size", &format!("{}", st.font_pt));
                        }
                        settings::Hit::Animate => {
                            st.animate_bg = !st.animate_bg;
                            config::save("animate", if st.animate_bg { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::ColorFade => {
                            st.color_fade = !st.color_fade;
                            config::save("color_fade", if st.color_fade { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::SmoothScroll => {
                            st.smooth_scroll = !st.smooth_scroll;
                            config::save("smooth_scroll", if st.smooth_scroll { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::Sound => {
                            self.config.sound = !self.config.sound;
                            config::save("sound", if self.config.sound { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::AutoUpdate => {
                            self.config.auto_update = !self.config.auto_update;
                            config::save("auto_update", if self.config.auto_update { "true" } else { "false" });
                            if self.config.auto_update && !self.update_started {
                                self.update_started = true;
                                update::spawn(self.event_proxy.clone());
                            }
                        }
                        settings::Hit::SoundWaitAll => {
                            self.config.sound_wait_all = !self.config.sound_wait_all;
                            config::save("sound_wait_all", if self.config.sound_wait_all { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::SoundFocused => {
                            self.config.sound_focused = !self.config.sound_focused;
                            config::save("sound_focused", if self.config.sound_focused { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::ClearType => {
                            self.config.cleartype = !self.config.cleartype;
                            config::save("cleartype", if self.config.cleartype { "true" } else { "false" });
                            let on = st.renderer.subpixel && self.config.cleartype;
                            st.glyphs.set_cleartype(on);
                            st.mark_dirty();
                        }
                        hit @ (settings::Hit::TypeColor | settings::Hit::ConversationGap | settings::Hit::TabPad) => {
                            st.slider_drag = Some(hit);
                            let v = st.settings_layout(self.themes.len()).slider_at(hit, st.mouse_px.x as f32);
                            st.set_slider(hit, v);
                            st.window.request_redraw();
                        }
                        settings::Hit::RemoteControl => {
                            self.config.remote_control = !self.config.remote_control;
                            config::save("remote_control", if self.config.remote_control { "true" } else { "false" });
                            st.live.set_allow(self.config.remote_control);
                            st.window.request_redraw();
                        }
                        settings::Hit::Viewer => {
                            self.config.viewer = !self.config.viewer;
                            config::save("viewer", if self.config.viewer { "true" } else { "false" });
                            st.window.request_redraw();
                        }
                        settings::Hit::TypeWhite => {
                            self.config.type_white = !self.config.type_white;
                            config::save("type_white", if self.config.type_white { "true" } else { "false" });
                            st.type_white = self.config.type_white;
                            st.window.request_redraw();
                        }
                        settings::Hit::EraseFade => {
                            self.config.erase_fade = !self.config.erase_fade;
                            config::save("erase_fade", if self.config.erase_fade { "true" } else { "false" });
                            st.erase_fade = self.config.erase_fade;
                            st.ghosts.clear();
                            st.window.request_redraw();
                        }
                        settings::Hit::TypeGlow => {
                            self.config.type_glow = !self.config.type_glow;
                            config::save("type_glow", if self.config.type_glow { "true" } else { "false" });
                            st.type_glow = self.config.type_glow;
                            st.glows.clear();
                            st.window.request_redraw();
                        }
                        settings::Hit::Usage => {
                            self.config.usage = !self.config.usage;
                            config::save("usage", if self.config.usage { "true" } else { "false" });
                            usage::ENABLED.store(self.config.usage, std::sync::atomic::Ordering::Relaxed);
                            st.show_usage = self.config.usage;
                            st.mark_dirty();
                        }
                        settings::Hit::SoundReset if self.config.done_sound.is_some() => {
                            self.config.done_sound = None;
                            config::save("done_sound", "");
                            sound::play_done(None);
                            st.window.request_redraw();
                        }
                        // Without a chosen file, the reset slot is part of the picker row.
                        settings::Hit::SoundFile | settings::Hit::SoundReset => {
                            let start = self.config.done_sound.as_deref().and_then(|p| p.parent());
                            let mut dialog = rfd::FileDialog::new().set_parent(&st.window).add_filter("WAV sound", &["wav"]);
                            if let Some(dir) = start {
                                dialog = dialog.set_directory(dir);
                            }
                            if let Some(file) = dialog.pick_file() {
                                config::save("done_sound", &file.to_string_lossy());
                                self.config.done_sound = Some(file);
                                // A preview, so the choice is heard at once.
                                sound::play_done(self.config.done_sound.as_deref());
                            }
                            st.window.request_redraw();
                        }
                        settings::Hit::Folder => {
                            if let Some(dir) = pick_folder(&st.window, self.config.base_dir.as_deref()) {
                                config::save("base_dir", &dir.to_string_lossy());
                                self.config.base_dir = Some(dir);
                            }
                            st.window.request_redraw();
                        }
                        settings::Hit::Sync => {
                            if st.sync_status.account().is_some() {
                                st.sync.send(sync::Cmd::Logout);
                            } else {
                                st.toggle_settings();
                                st.open_sync_form(&self.themes[self.theme]);
                            }
                            st.window.request_redraw();
                        }
                        settings::Hit::Action(i) => st.open_action_form(Some(i), &self.themes[self.theme]),
                        settings::Hit::NewAction => st.open_action_form(None, &self.themes[self.theme]),
                        settings::Hit::Close | settings::Hit::Outside => st.toggle_settings(),
                        settings::Hit::Card => {}
                    }
                    return;
                }
                if button == MouseButton::Left && (st.resizing || (pressed && hit == Some(Hit::Resize))) {
                    st.resizing = pressed;
                    if !pressed {
                        config::save("sidebar_width", &format!("{}", st.sidebar_width.round()));
                    }
                    return st.window.request_redraw();
                }
                if (st.mouse_px.x as f32) < st.sidebar_px() && !st.selecting {
                    if pressed && button == MouseButton::Right {
                        if hit == Some(Hit::NewSession) {
                            let anchor = (st.mouse_px.x as f32, st.mouse_px.y as f32);
                            st.launcher = Some(launcher::Launcher::new(anchor, &self.config.favorites, &self.config.recents));
                            st.window.request_redraw();
                            return;
                        }
                        if let Some(Hit::Action(i)) = hit {
                            st.open_action_form(Some(i), &self.themes[self.theme]);
                            return st.window.request_redraw();
                        }
                        if let Some(Hit::Select(i) | Hit::Close(i)) = hit {
                            let anchor = (st.mouse_px.x as f32, st.mouse_px.y as f32);
                            st.menu = Some(menu::Menu {
                                tab: i,
                                anchor,
                                hover: None,
                            });
                            st.window.request_redraw();
                        }
                        return;
                    }
                    if pressed && button == MouseButton::Left {
                        if let Some(hit) = hit {
                            if !st.sidebar_click(hit, &ctx) {
                                event_loop.exit();
                            }
                        }
                    }
                    return;
                }
                // Links open in the browser; the click does not reach the app.
                if pressed && button == MouseButton::Left && !st.modifiers.shift_key() {
                    if let Some(i) = st.link_at(st.mouse_px) {
                        if st.links[i].copy {
                            st.select_link(i);
                        } else if let Some(url) = viewer::viewable(&st.links[i].url).filter(|_| self.config.viewer) {
                            // Artifacts and local HTML pages open in the panel, next to the session.
                            let bg = self.themes[self.theme].colors[BACKGROUND];
                            let full = input::primary(st.modifiers);
                            st.open_viewer(&url, bg);
                            if full {
                                st.set_viewer_full(true);
                            }
                        } else {
                            annotate::open_url(&st.links[i].url);
                        }
                        return;
                    }
                }
                let mode = st.mode();
                // Shift bypasses app mouse reporting, like in other terminals.
                if !mode.intersects(TermMode::MOUSE_MODE) || st.modifiers.shift_key() || st.selecting {
                    match (button, pressed) {
                        (MouseButton::Left, true) => st.start_selection(),
                        (MouseButton::Left, false) if st.selecting => {
                            st.selecting = false;
                            // A click without a drag selects nothing: nothing to keep.
                            if !st.copy_selection() {
                                st.clear_selection();
                            }
                        }
                        (MouseButton::Right, true) => {
                            st.paste();
                        }
                        _ => {}
                    }
                    return;
                }
                let b = match button {
                    MouseButton::Left => 0,
                    MouseButton::Middle => 1,
                    MouseButton::Right => 2,
                    _ => return,
                };
                st.mouse_down = if pressed { Some(b) } else { None };
                let (col, row) = st.cell_at(st.mouse_px);
                if let Some(bytes) = input::encode_mouse(b, col, row, pressed, mode) {
                    st.session().write(bytes);
                }
            }
            WindowEvent::RedrawRequested => self.redraw(false),
            _ => {}
        }
    }

    /// Quit from the menu or the Dock (Cmd+Q) sends no CloseRequested on macOS, and AppKit ends
    /// the process without returning from run_app.
    #[cfg(target_os = "macos")]
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        if !self.shut_down
            && let Some(st) = self.state.as_mut()
        {
            st.persist();
        }
        self.shutdown();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // A task can end by timeout, with no event and no frame: check at every wake.
        self.check_status();
        let Some(st) = self.state.as_mut() else {
            return;
        };
        // Also while hidden: a PC left alone is the one others watch.
        st.update_live();
        let was_hidden = st.hidden_handled;
        st.hidden_handled = st.is_hidden();
        if st.hidden_handled {
            if !was_hidden {
                log_line("window hidden: no frames");
                // The WebView renders on its own: a hidden one draws nothing either.
                st.viewer.cover(true);
            }
            // No event says the window shows again: poll.
            let next = st.run_pauses().map_or(Instant::now() + HIDDEN_POLL, |at| at.min(Instant::now() + HIDDEN_POLL));
            event_loop.set_control_flow(ControlFlow::WaitUntil(next));
            return;
        }
        if was_hidden {
            log_line("window visible");
            st.viewer.cover(st.settings_open);
            st.mark_dirty();
        }
        if st.artifact_due.is_some_and(|at| at <= Instant::now()) {
            st.update_viewer();
        }
        if !st.dropped.is_empty() {
            let files = std::mem::take(&mut st.dropped);
            st.paste_paths(&files);
        }
        let next_pause = match (st.run_pauses(), st.artifact_due) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // Glides, scrolls, fades and pending output follow the display. Loops run slow, and not at all
        // without the focus: its clock stops. Nothing moves: sleep.
        let transient = st.animating || st.accent_fading() || !st.glows.is_empty();
        let spinning = st.tabs.iter().any(|t| t.working()) || st.launched_action().is_some() || (st.viewer.open && st.viewer.loading);
        let breathing = st.tabs.iter().any(|t| t.done || t.bell || t.flashing()) || st.rename.is_some();
        let frame = if transient {
            Some(st.min_frame)
        } else if st.frame_pending {
            Some(st.frame_floor())
        } else if !st.focused {
            None
        } else if spinning || st.animate_bg || st.cursor_visible {
            Some(FRAME_ANIM)
        } else if breathing {
            Some(FRAME_SLOW)
        } else {
            None
        };
        if let Some(frame) = frame {
            let now = Instant::now();
            let mut wake = st.last_frame + frame;
            if wake <= now {
                st.window.request_redraw();
                wake = now + frame;
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(next_pause.map_or(wake, |at| at.min(wake))));
        } else if let Some(at) = next_pause {
            event_loop.set_control_flow(ControlFlow::WaitUntil(at));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

/// One refresh of the window's display, or `FRAME_UI` if unknown.
fn refresh_period(window: &Window) -> Duration {
    window
        .current_monitor()
        .and_then(|m| m.refresh_rate_millihertz())
        .filter(|&mhz| mhz >= 30_000)
        .map_or(FRAME_UI, |mhz| Duration::from_micros(1_000_000_000 / mhz as u64))
}

/// Markers a parent Claude session leaves in the environment. Inherited, they make every child Claude
/// a sub-session without transcript, so --resume would have nothing to reopen.
const PARENT_SESSION_VARS: [&str; 11] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_PID",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_VERSION",
    "CLAUDE_CODE_EXECPATH",
];

/// The PATH of the login shell. An app opened from the Finder or the Dock gets only
/// /usr/bin:/bin:/usr/sbin:/sbin, where neither claude nor node is.
#[cfg(target_os = "macos")]
fn login_path() -> Option<String> {
    // Started from a terminal: the PATH is already the user's.
    if std::env::var_os("TERM").is_some() {
        return None;
    }
    let path = shell_path().or_else(|| std::env::var("PATH").ok()).unwrap_or_default();
    // The usual install folders of Claude Code and Homebrew, when the rc files do not add them.
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(&path).collect();
    let home = config::home_dir();
    let extra = [home.map(|h| h.join(".local").join("bin")), Some("/opt/homebrew/bin".into()), Some("/usr/local/bin".into())];
    for dir in extra.into_iter().flatten() {
        if dir.is_dir() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).ok()?.into_string().ok()
}

/// What the login shell prints for $PATH, in 3 s at most.
#[cfg(target_os = "macos")]
fn shell_path() -> Option<String> {
    use std::process::{Command, Stdio};
    const MARK: &str = "__DWTERM_PATH__";
    // Interactive too: most users extend the PATH in .zshrc. The marks skip what the rc files print.
    let mut child = Command::new(shell_program())
        .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split(MARK).nth(1).filter(|p| !p.is_empty()).map(str::to_string)
}

fn main() {
    // Run by Claude as a hook: no window, nothing printed.
    if std::env::args().nth(1).as_deref() == Some(hook::ARG) {
        hook::run();
        return;
    }
    let start = *START.get_or_init(Instant::now);
    for var in PARENT_SESSION_VARS {
        // SAFETY: single-threaded here, before any thread or child process exists.
        unsafe { std::env::remove_var(var) };
    }
    #[cfg(target_os = "macos")]
    if let Some(path) = login_path() {
        // SAFETY: single-threaded here, before any thread or child process exists.
        unsafe { std::env::set_var("PATH", path) };
    }
    // The Finder gives no locale: without one, shells and Claude read accented input as bytes.
    #[cfg(target_os = "macos")]
    if ["LANG", "LC_ALL", "LC_CTYPE"].iter().all(|v| std::env::var_os(v).is_none()) {
        // SAFETY: single-threaded here, before any thread or child process exists.
        unsafe { std::env::set_var("LANG", "en_US.UTF-8") };
    }
    // The Finder starts apps in "/": sessions without a folder start in the user folder instead.
    #[cfg(target_os = "macos")]
    if std::env::current_dir().is_ok_and(|d| d == std::path::Path::new("/"))
        && let Some(home) = config::home_dir()
    {
        let _ = std::env::set_current_dir(home);
    }
    let mut argv = std::env::args().skip(1);
    let program = argv.next().unwrap_or_else(|| "claude".to_string());
    let args: Vec<String> = argv.collect();

    config::migrate();
    let config = config::load();
    let themes = Theme::all();
    let theme = Theme::index_of(&themes, &config.theme);

    let event_loop = EventLoop::<UserEvent>::with_user_event().build().expect("event loop");
    let event_proxy = event_loop.create_proxy();
    // Only a channel and a thread here: the sync thread reads its files itself.
    let sync_handle = sync::spawn(event_proxy.clone());
    let hook = sync_handle.clone();
    config::on_shared_save(Box::new(move |k, v| hook.send(sync::Cmd::Setting(k.to_string(), v.to_string()))));
    let live_handle = live::spawn(event_proxy.clone(), sync_handle.creds(), config.remote_control);
    let mut app = App {
        start,
        config,
        event_proxy,
        program,
        args,
        themes,
        theme,
        state: None,
        update_started: false,
        sync: sync_handle,
        sync_backlog: Vec::new(),
        live: live_handle,
        shut_down: false,
    };
    let _ = event_loop.run_app(&mut app);
    app.shutdown();
    // ConPTY teardown can block; the OS reclaims everything.
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    #[test]
    fn rows_above_a_long_list_move_by_whole_rows() {
        // 28 menu items: 27 gaps of 1 px lift the rows above by 27 px, more than a row of 20 px.
        let mut dy = vec![0.0f32; 40];
        let items: Vec<(usize, usize)> = (10..38).map(|r| (r, r)).collect();
        super::spread_rows(&mut dy, &items, 8.0, 40.0);
        assert_eq!(dy[0], -27.0);
        super::snap_top(&mut dy, 20.0, 10);
        assert!(dy[..10].iter().all(|&d| d == -40.0), "{:?}", &dy[..10]);
        assert_eq!(dy[10], -27.0, "the list keeps its spacing");
    }

    #[test]
    #[cfg(windows)]
    fn npm_shim_target() {
        let dir = std::env::temp_dir().join(format!("dw-shim-{}", std::process::id()));
        let bin = dir.join("node_modules").join("@anthropic-ai").join("claude-code").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("claude.exe"), b"").unwrap();
        let shim = dir.join("claude.cmd");
        std::fs::write(&shim, "@ECHO off\r\nCALL :find_dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n").unwrap();
        assert_eq!(super::shim_target(&dir, &shim), Some(dir.join(r"node_modules\@anthropic-ai\claude-code\bin\claude.exe")));
        // An older shim runs node on cli.js.
        std::fs::write(dir.join("node_modules/@anthropic-ai/claude-code/cli.js"), b"").unwrap();
        std::fs::write(&shim, r#""%_prog%"  "%dp0%\node_modules\@anthropic-ai\claude-code\cli.js" %*"#).unwrap();
        assert_eq!(super::shim_target(&dir, &shim), Some(dir.join(r"node_modules\@anthropic-ai\claude-code\cli.js")));
        std::fs::write(&shim, r#""%dp0%\missing.exe" %*"#).unwrap();
        assert_eq!(super::shim_target(&dir, &shim), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn list_spread_keeps_the_last_item() {
        let mut dy = vec![0.0; 8];
        // Three options on rows 3, 4-5 (wrapped) and 6; row 7 below stays.
        spread_rows(&mut dy, &[(3, 3), (4, 5), (6, 6)], 8.0, 40.0);
        assert_eq!(dy, vec![-16.0, -16.0, -16.0, -16.0, -8.0, -8.0, 0.0, 0.0]);
        let mut capped = vec![0.0; 12];
        spread_rows(&mut capped, &(1..11).map(|r| (r, r)).collect::<Vec<_>>(), 8.0, 36.0);
        assert_eq!(capped[0], -36.0);
    }

    #[test]
    fn chip_pull_round_trips() {
        let p = [(20, 10), (40, 5)];
        assert_eq!((pulled(&p, 9), pulled(&p, 20), pulled(&p, 45)), (0, 10, 15));
        // Columns 10..20 and 35..40 hold hidden URL cells: never drawn.
        for col in (0..10).chain(20..35).chain(40..60) {
            assert_eq!(unpull(&p, col - pulled(&p, col)), col);
        }
    }
}
