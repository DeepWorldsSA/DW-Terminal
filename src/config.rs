use std::path::PathBuf;
use std::sync::OnceLock;

/// Keys the sync shares between PCs: preferences that do not depend on the machine.
/// Paths, pixel widths and ClearType stay local.
pub const SHARED: &[&str] = &[
    "theme",
    "font",
    "font_size",
    "animate",
    "smooth_scroll",
    "color_fade",
    "sound",
    "sound_wait_all",
    "sound_focused",
    "auto_update",
    "usage",
    "type_glow",
    "erase_fade",
    "type_color",
    "type_white",
    "viewer",
];

type SaveHook = Box<dyn Fn(&str, &str) + Send + Sync>;
static SAVE_HOOK: OnceLock<SaveHook> = OnceLock::new();

/// Called after each `save` of a shared key: the sync sends the change to the other PCs.
pub fn on_shared_save(hook: SaveHook) {
    let _ = SAVE_HOOK.set(hook);
}

/// Upper bound of the conversation gap and of the tab pad, in logical px.
pub const MAX_GAP: f32 = 64.0;

pub struct Config {
    pub font: Option<String>,
    pub font_size: f32,
    pub sidebar_width: f32,
    /// Space between the sidebar edge and the conversation, in logical px.
    pub conversation_gap: f32,
    /// Right space inside a session row of the sidebar, in logical px.
    pub tab_pad: f32,
    pub theme: String,
    pub animate: bool,
    pub smooth_scroll: bool,
    pub color_fade: bool,
    pub sound: bool,
    pub sound_wait_all: bool,
    /// The completion sound also plays while the window has the focus.
    pub sound_focused: bool,
    /// Installs new releases from GitHub in the background.
    pub auto_update: bool,
    /// Plan usage chip in the mode bar, read from the Claude account.
    pub usage: bool,
    /// Each typed letter fades in from the accent color.
    pub type_glow: bool,
    /// Each erased letter fades out where it stood.
    pub erase_fade: bool,
    /// Strength of the typed letter color, 0 to 1 (saved in percent).
    pub type_color: f32,
    /// The typing effects use a white glow instead of the session color.
    pub type_white: bool,
    /// Artifacts and local HTML pages open in the built-in viewer, not the browser.
    pub viewer: bool,
    /// Width of the viewer panel in logical px.
    pub viewer_width: f32,
    /// Other PCs of the sync account may type in the sessions of this PC, with a mailed code.
    /// Local: never shared, or another PC could turn it on.
    pub remote_control: bool,
    /// WAV played when a task finishes. None = the default chime.
    pub done_sound: Option<PathBuf>,
    /// ClearType text (subpixel, RGB-stripe LCD only). Off by default: it fringes on OLED panels.
    pub cleartype: bool,
    /// Working folder of new sessions. None = the folder DW Terminal started in.
    pub base_dir: Option<PathBuf>,
    pub favorites: Vec<String>,
    pub recents: Vec<String>,
}

const DEFAULT: &str = "\
# DW Terminal configuration. One `key = value` per line.
# font: family name of an installed font. Empty = Cascadia Mono.
# Suggested: JetBrains Mono, Iosevka Term, Commit Mono, Maple Mono, Berkeley Mono
font =
font_size = 11
sidebar_width = 236
# conversation_gap, tab_pad: in px, 0 to 64.
conversation_gap = 32.5
tab_pad = 32.5
# theme: Ember, Abyss, Grove, Graphite or Paper
theme = Ember
animate = true
smooth_scroll = true
color_fade = true
sound = true
sound_wait_all = false
sound_focused = false
auto_update = true
usage = true
type_glow = true
erase_fade = true
# type_color: strength of the typed letter color, 0 to 100.
type_color = 100
type_white = false
viewer = true
viewer_width = 560
# remote_control: other PCs of the sync account may type here once they hold a mailed code.
remote_control = false
# done_sound: path of a WAV file. Empty = the default chime.
done_sound =
# Folders: favorites and recents are separated by |
base_dir =
favorites =
recents =
";

fn path() -> Option<PathBuf> {
    data_dir().map(|d| d.join("config.txt"))
}

pub fn load() -> Config {
    let mut cfg = Config {
        font: None,
        font_size: 11.0,
        sidebar_width: 236.0,
        conversation_gap: 32.5,
        tab_pad: 32.5,
        theme: "Ember".into(),
        animate: true,
        smooth_scroll: true,
        color_fade: true,
        sound: true,
        sound_wait_all: false,
        sound_focused: false,
        auto_update: true,
        usage: true,
        type_glow: true,
        erase_fade: true,
        type_color: 1.0,
        type_white: false,
        viewer: true,
        viewer_width: 560.0,
        remote_control: false,
        done_sound: None,
        cleartype: false,
        base_dir: None,
        favorites: Vec::new(),
        recents: Vec::new(),
    };
    let Some(path) = path() else { return cfg };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            // First run: write a documented default file.
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, DEFAULT);
            return cfg;
        }
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim();
        match key.trim() {
            "font" if !value.is_empty() => cfg.font = Some(value.to_string()),
            "font_size" => cfg.font_size = value.parse().unwrap_or(cfg.font_size).clamp(6.0, 40.0),
            "sidebar_width" => cfg.sidebar_width = value.parse().unwrap_or(cfg.sidebar_width),
            "conversation_gap" => cfg.conversation_gap = value.parse().unwrap_or(cfg.conversation_gap).clamp(0.0, MAX_GAP),
            "tab_pad" => cfg.tab_pad = value.parse().unwrap_or(cfg.tab_pad).clamp(0.0, MAX_GAP),
            "theme" if !value.is_empty() => cfg.theme = value.to_string(),
            "animate" => cfg.animate = value != "false",
            "smooth_scroll" => cfg.smooth_scroll = value != "false",
            "color_fade" => cfg.color_fade = value != "false",
            "sound" => cfg.sound = value != "false",
            "sound_wait_all" => cfg.sound_wait_all = value == "true",
            "sound_focused" => cfg.sound_focused = value == "true",
            "auto_update" => cfg.auto_update = value != "false",
            "usage" => cfg.usage = value != "false",
            "type_glow" => cfg.type_glow = value != "false",
            "erase_fade" => cfg.erase_fade = value != "false",
            "type_white" => cfg.type_white = value == "true",
            "viewer" => cfg.viewer = value != "false",
            "remote_control" => cfg.remote_control = value == "true",
            "viewer_width" => cfg.viewer_width = value.parse().unwrap_or(cfg.viewer_width),
            "type_color" => cfg.type_color = value.parse::<f32>().map_or(cfg.type_color, |p| (p / 100.0).clamp(0.0, 1.0)),
            "done_sound" if !value.is_empty() => cfg.done_sound = Some(PathBuf::from(value)),
            "cleartype" => cfg.cleartype = value != "false",
            "base_dir" if !value.is_empty() => cfg.base_dir = Some(PathBuf::from(value)),
            "favorites" => cfg.favorites = split_list(value),
            "recents" => cfg.recents = split_list(value),
            _ => {}
        }
    }
    cfg
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split('|')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(String::from)
        .collect()
}

pub fn save_list(key: &str, items: &[String]) {
    save(key, &items.join(" | "));
}

/// The shared keys as config.txt holds them now: the first settings sent to an empty server.
pub fn shared_pairs() -> Vec<(String, String)> {
    let text = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .filter(|(k, _)| SHARED.contains(&k.as_str()))
        .collect()
}

/// Saves a change made on this PC: a shared key also goes to the sync.
pub fn save(key: &str, value: &str) {
    write(key, value);
    if SHARED.contains(&key)
        && let Some(hook) = SAVE_HOOK.get()
    {
        hook(key, value);
    }
}

/// Rewrites one `key = value` line, or appends it. Keeps comments and other keys.
pub fn write(key: &str, value: &str) {
    let Some(path) = path() else { return };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut found = false;
    let mut lines: Vec<String> = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((k, _)) if k.trim() == key => {
                found = true;
                format!("{key} = {value}")
            }
            _ => line.to_string(),
        })
        .collect();
    if !found {
        lines.push(format!("{key} = {value}"));
    }
    let _ = std::fs::write(&path, lines.join("\n") + "\n");
}

/// %APPDATA%\DWTerminal: settings and saved sessions.
#[cfg(windows)]
pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("DWTerminal"))
}

/// ~/Library/Application Support/DWTerminal: settings and saved sessions.
#[cfg(not(windows))]
pub fn data_dir() -> Option<PathBuf> {
    home_dir().map(|h| h.join("Library").join("Application Support").join("DWTerminal"))
}

/// The user folder: Claude keeps ~/.claude there.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// Moves the data of the former name (ClaudeTerm) to the current folder, once.
pub fn migrate() {
    let Some(new) = data_dir() else {
        return;
    };
    if let Some(old) = new.parent().map(|p| p.join("ClaudeTerm")) {
        if old.is_dir() && !new.exists() {
            let _ = std::fs::rename(&old, &new);
        }
    }
}
