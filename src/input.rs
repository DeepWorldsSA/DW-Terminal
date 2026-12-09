use alacritty_terminal::term::TermMode;
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

fn modifier_param(m: ModifiersState) -> u8 {
    1 + m.shift_key() as u8 + 2 * m.alt_key() as u8 + 4 * m.control_key() as u8
}

fn csi_letter(letter: char, m: ModifiersState, app_cursor: bool) -> Vec<u8> {
    let p = modifier_param(m);
    if p > 1 {
        format!("\x1b[1;{p}{letter}").into_bytes()
    } else if app_cursor {
        format!("\x1bO{letter}").into_bytes()
    } else {
        format!("\x1b[{letter}").into_bytes()
    }
}

fn csi_tilde(code: u8, m: ModifiersState) -> Vec<u8> {
    let p = modifier_param(m);
    if p > 1 {
        format!("\x1b[{code};{p}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

/// The modifier of app shortcuts: Cmd on macOS, Ctrl elsewhere.
pub fn primary(m: ModifiersState) -> bool {
    if cfg!(target_os = "macos") { m.super_key() } else { m.control_key() }
}

/// Encode a key press as the byte sequence an xterm-compatible app expects.
pub fn encode_key(event: &KeyEvent, m: ModifiersState, mode: TermMode) -> Option<Vec<u8>> {
    // Cmd belongs to the app on macOS: a Cmd shortcut the app does not use types nothing.
    if cfg!(target_os = "macos") && m.super_key() {
        return None;
    }
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let alt_prefix = |mut v: Vec<u8>| {
        if m.alt_key() && !m.control_key() {
            v.insert(0, 0x1b);
        }
        v
    };
    let bytes = match &event.logical_key {
        Key::Named(named) => match named {
            // Shift+Enter and Alt+Enter insert a newline in the Claude Code prompt.
            NamedKey::Enter => {
                if m.shift_key() || m.alt_key() {
                    b"\x1b\r".to_vec()
                } else {
                    b"\r".to_vec()
                }
            }
            NamedKey::Backspace => alt_prefix(if m.control_key() { vec![0x08] } else { vec![0x7f] }),
            NamedKey::Tab => {
                if m.shift_key() {
                    b"\x1b[Z".to_vec()
                } else {
                    b"\t".to_vec()
                }
            }
            NamedKey::Escape => vec![0x1b],
            NamedKey::Space => alt_prefix(if m.control_key() { vec![0] } else { vec![b' '] }),
            NamedKey::ArrowUp => csi_letter('A', m, app_cursor),
            NamedKey::ArrowDown => csi_letter('B', m, app_cursor),
            NamedKey::ArrowRight => csi_letter('C', m, app_cursor),
            NamedKey::ArrowLeft => csi_letter('D', m, app_cursor),
            NamedKey::Home => csi_letter('H', m, app_cursor),
            NamedKey::End => csi_letter('F', m, app_cursor),
            NamedKey::Insert => csi_tilde(2, m),
            NamedKey::Delete => csi_tilde(3, m),
            NamedKey::PageUp => csi_tilde(5, m),
            NamedKey::PageDown => csi_tilde(6, m),
            NamedKey::F1 => csi_letter('P', m, true),
            NamedKey::F2 => csi_letter('Q', m, true),
            NamedKey::F3 => csi_letter('R', m, true),
            NamedKey::F4 => csi_letter('S', m, true),
            NamedKey::F5 => csi_tilde(15, m),
            NamedKey::F6 => csi_tilde(17, m),
            NamedKey::F7 => csi_tilde(18, m),
            NamedKey::F8 => csi_tilde(19, m),
            NamedKey::F9 => csi_tilde(20, m),
            NamedKey::F10 => csi_tilde(21, m),
            NamedKey::F11 => csi_tilde(23, m),
            NamedKey::F12 => csi_tilde(24, m),
            _ => {
                return event.text.as_ref().map(|t| t.as_bytes().to_vec()).filter(|v| !v.is_empty());
            }
        },
        Key::Character(s) => {
            let c = s.chars().next()?;
            // Ctrl+Alt is AltGr on European layouts: trust the produced text.
            if m.control_key() && !m.alt_key() {
                let lower = c.to_ascii_lowercase();
                let code = match lower {
                    'a'..='z' => Some(lower as u8 - b'a' + 1),
                    '@' | '2' => Some(0),
                    '[' | '3' => Some(0x1b),
                    '\\' | '4' => Some(0x1c),
                    ']' | '5' => Some(0x1d),
                    '^' | '6' => Some(0x1e),
                    '_' | '-' | '7' => Some(0x1f),
                    _ => None,
                };
                if let Some(code) = code {
                    return Some(vec![code]);
                }
            }
            let text = event.text.as_ref().map(|t| t.to_string()).unwrap_or_else(|| s.to_string());
            if text.is_empty() {
                return None;
            }
            // Option composes characters on macOS ({ [ | \ ~ on French layouts): send them as typed.
            if cfg!(target_os = "macos") {
                return Some(text.into_bytes());
            }
            alt_prefix(text.into_bytes())
        }
        _ => return None,
    };
    Some(bytes)
}

/// SGR (1006) or legacy X10 mouse report. `button` follows xterm numbering.
pub fn encode_mouse(button: u8, col: usize, row: usize, pressed: bool, mode: TermMode) -> Option<Vec<u8>> {
    let (x, y) = (col + 1, row + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if pressed { 'M' } else { 'm' };
        return Some(format!("\x1b[<{button};{x};{y}{end}").into_bytes());
    }
    if x > 222 || y > 222 {
        return None;
    }
    let b = if pressed { button } else { 3 };
    Some(vec![0x1b, b'[', b'M', 32 + b, 32 + x as u8, 32 + y as u8])
}
