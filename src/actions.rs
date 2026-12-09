//! User actions: a command run in a new tab (Claude or a shell) or typed into the current tab.
//! Stored in %APPDATA%\DWTerminal\actions.txt, one action per line, on this PC only.
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    /// A new tab runs the command once.
    NewTab,
    /// The command is typed into the current tab, then Enter.
    Current,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Program {
    /// The command is the first prompt of a new Claude session.
    Claude,
    PowerShell,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Action {
    pub name: String,
    /// Index in TAB_COLORS.
    pub color: usize,
    pub target: Target,
    pub program: Program,
    /// Working folder of a new tab. None = the Claude folder of the settings.
    pub cwd: Option<PathBuf>,
    pub command: String,
}

fn file() -> Option<PathBuf> {
    crate::config::data_dir().map(|d| d.join("actions.txt"))
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\r', "").replace('\n', "\\n")
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// "name \t color \t new|current \t claude|powershell \t folder \t command" per line.
pub fn encode(actions: &[Action]) -> String {
    let mut out = String::from("# DW Terminal actions: name, color, new|current, claude|powershell, folder, command\n");
    for a in actions {
        let target = if a.target == Target::NewTab { "new" } else { "current" };
        let program = if a.program == Program::Claude { "claude" } else { "powershell" };
        let cwd = a.cwd.as_ref().map_or(String::new(), |p| p.to_string_lossy().to_string());
        out.push_str(&format!("{}\t{}\t{target}\t{program}\t{}\t{}\n", escape(&a.name), a.color, escape(&cwd), escape(&a.command)));
    }
    out
}

pub fn decode(text: &str) -> Vec<Action> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            let [name, color, target, program, cwd, command] = f.as_slice() else { return None };
            let cwd = unescape(cwd);
            Some(Action {
                name: unescape(name),
                color: color.parse().unwrap_or(0) % crate::theme::TAB_COLORS.len(),
                target: if *target == "current" { Target::Current } else { Target::NewTab },
                program: if *program == "powershell" { Program::PowerShell } else { Program::Claude },
                cwd: (!cwd.is_empty()).then(|| PathBuf::from(cwd)),
                command: unescape(command),
            })
        })
        .collect()
}

pub fn load() -> Vec<Action> {
    file().and_then(|p| std::fs::read_to_string(p).ok()).map_or_else(Vec::new, |t| decode(&t))
}

pub fn save(actions: &[Action]) {
    if let Some(p) = file() {
        let _ = std::fs::write(p, encode(actions));
    }
}

/// Key of the actions in the synced settings.
pub const SYNC_KEY: &str = "actions";

/// The list as one settings value: the file text as a JSON string, on one line.
pub fn sync_value(actions: &[Action]) -> String {
    serde_json::to_string(&encode(actions)).unwrap_or_default()
}

pub fn from_sync_value(value: &str) -> Option<Vec<Action>> {
    serde_json::from_str::<String>(value).ok().map(|t| decode(&t))
}

/// The shell of `Program::PowerShell` as the UI names it.
pub const SHELL_NAME: &str = if cfg!(windows) { "PowerShell" } else { "Shell" };
/// Short form, on action tiles and the launcher.
pub const SHELL_SHORT: &str = if cfg!(windows) { "pwsh" } else { "shell" };

/// Shell arguments that run `command` once and keep the shell open.
#[cfg(windows)]
pub fn shell_args(command: &str) -> Vec<String> {
    powershell_args(command)
}

/// The command goes as one argument, so quotes and spaces stay intact; `exec` then keeps a login shell.
#[cfg(not(windows))]
pub fn shell_args(command: &str) -> Vec<String> {
    vec!["-l".into(), "-c".into(), format!("{command}\nexec \"${{SHELL:-/bin/zsh}}\" -l")]
}

/// PowerShell arguments that run `command` once and keep the shell open.
/// -EncodedCommand (UTF-16LE, base64) keeps quotes and paths with spaces intact.
#[cfg(windows)]
pub fn powershell_args(command: &str) -> Vec<String> {
    let utf16: Vec<u8> = command.encode_utf16().flat_map(u16::to_le_bytes).collect();
    vec!["-NoLogo".into(), "-NoExit".into(), "-EncodedCommand".into(), base64(&utf16)]
}

#[cfg(windows)]
fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let list = vec![
            Action {
                name: "Commit and report".into(),
                color: 3,
                target: Target::NewTab,
                program: Program::Claude,
                cwd: Some(PathBuf::from(r"D:\BL\ETL")),
                command: "/commit-and-report".into(),
            },
            Action {
                name: "Build UE".into(),
                color: 6,
                target: Target::Current,
                program: Program::PowerShell,
                cwd: None,
                command: "& \"C:\\Program Files\\UE\\Build.bat\" ETLEditor Win64\tDevelopment\nsecond line".into(),
            },
        ];
        assert_eq!(decode(&encode(&list)), list);
        let value = sync_value(&list);
        assert!(!value.contains('\n'));
        assert_eq!(from_sync_value(&value), Some(list));
    }

    #[test]
    #[cfg(windows)]
    fn powershell_keeps_quotes_and_spaces() {
        let cmd = r#"Write-Output "a  b"; Split-Path "C:\Program Files\x y.txt" -Leaf"#;
        let args = powershell_args(cmd);
        let out = std::process::Command::new("powershell").args(["-NoProfile", "-EncodedCommand", &args[3]]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"), "a  b\nx y.txt\n");
    }

    #[test]
    #[cfg(windows)]
    fn base64_matches_powershell() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        // [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('dir'))
        assert_eq!(powershell_args("dir")[3], "ZABpAHIA");
    }
}
