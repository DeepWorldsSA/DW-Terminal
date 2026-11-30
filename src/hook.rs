//! SessionStart hook of Claude. `dw-terminal --session-hook` runs once per Claude start, /clear,
//! /resume or compact, and writes the current session id of its tab. The app reads it to follow the id.
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const ARG: &str = "--session-hook";
/// Tab key given to the Claude child, passed on to its hooks.
pub const ENV: &str = "DWTERM_TAB";

pub fn dir() -> Option<PathBuf> {
    crate::config::data_dir().map(|d| d.join("session-hooks"))
}

/// Runs instead of the app. Prints nothing: Claude adds the output of SessionStart hooks to the conversation.
pub fn run() {
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let key = std::env::var(ENV).unwrap_or_default();
    if let (Some(id), true, Some(dir)) = (session_id(&input), valid_key(&key), dir()) {
        let _ = write(&dir, &key, &id);
    }
}

/// `--settings` value that adds the hook. User and project hooks still run: Claude merges the hooks of all settings.
pub fn settings_arg(exe: &Path) -> String {
    let command = format!("\"{}\" {ARG}", exe.to_string_lossy().replace('\\', "/"));
    serde_json::json!({ "hooks": { "SessionStart": [{ "hooks": [{ "type": "command", "command": command }] }] } }).to_string()
}

/// The session id of a hook payload, as a lowercase UUID.
pub fn session_id(payload: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    let id = uuid::Uuid::parse_str(v["session_id"].as_str()?).ok()?;
    Some(id.hyphenated().to_string())
}

/// A tab key is also a file name: 1 to 64 ASCII letters, digits or '-'.
pub fn valid_key(key: &str) -> bool {
    (1..=64).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn write(dir: &Path, key: &str, id: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{key}.tmp"));
    fs::write(&tmp, id)?;
    fs::rename(&tmp, dir.join(key))
}

/// True when an answer waits in `dir`.
pub fn pending(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut it| it.any(|e| e.is_ok_and(|e| valid_key(&e.file_name().to_string_lossy()))))
}

/// Answers in `dir` as (tab key, session id). Each file is removed once read.
pub fn take(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let key = e.file_name().to_string_lossy().to_string();
        if !valid_key(&key) {
            continue;
        }
        let text = fs::read_to_string(e.path()).unwrap_or_default();
        let _ = fs::remove_file(e.path());
        if let Ok(id) = uuid::Uuid::parse_str(text.trim()) {
            out.push((key, id.hyphenated().to_string()));
        }
    }
    out
}

/// Removes every answer: at startup, all tab keys are new.
pub fn clear(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Tabs whose session id changed: (tab index, new id). `tabs` yields (tab key, current id).
pub fn changes<'a>(tabs: impl Iterator<Item = (&'a str, Option<&'a str>)>, answers: &[(String, String)]) -> Vec<(usize, String)> {
    tabs.enumerate()
        .filter_map(|(i, (key, current))| {
            let (_, id) = answers.iter().rev().find(|(k, _)| k == key)?;
            (current != Some(id.as_str())).then(|| (i, id.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    #[test]
    fn payload_parsing_and_validation() {
        let payload = format!(r#"{{"session_id":"{}","transcript_path":"C:\\x.jsonl","cwd":"C:\\","hook_event_name":"SessionStart","source":"clear"}}"#, ID.to_uppercase());
        assert_eq!(session_id(&payload).as_deref(), Some(ID));
        assert!(session_id(r#"{"session_id":"../../evil"}"#).is_none());
        assert!(session_id(r#"{"source":"clear"}"#).is_none());
        assert!(session_id("not json").is_none());
        assert!(valid_key("3b241101-e2bb-4255-8caf-4136c566a962"));
        assert!(!valid_key(""));
        assert!(!valid_key("../x"));
        assert!(!valid_key("a.tmp"));
        assert!(!valid_key(&"a".repeat(65)));
    }

    #[test]
    fn write_take_round_trip() {
        let dir = std::env::temp_dir().join(format!("dwhook-test-{}", std::process::id()));
        write(&dir, "tab-1", ID).unwrap();
        fs::write(dir.join("tab-2"), "garbage").unwrap();
        assert!(pending(&dir));
        let got = take(&dir);
        assert_eq!(got, vec![("tab-1".to_string(), ID.to_string())]);
        assert!(!pending(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tab_key_mapping_update() {
        let tabs = [("k1", Some("old-1")), ("k2", Some(ID)), ("k3", None), ("k4", Some("same"))];
        let answers = vec![
            ("k1".to_string(), "new-1".to_string()),
            ("k2".to_string(), ID.to_string()),
            ("k3".to_string(), "new-3".to_string()),
            ("k9".to_string(), "unknown".to_string()),
        ];
        let got = changes(tabs.iter().copied(), &answers);
        assert_eq!(got, vec![(0, "new-1".to_string()), (2, "new-3".to_string())]);
    }

    #[test]
    fn settings_arg_quotes_the_exe() {
        let arg = settings_arg(Path::new(r"C:\Program Files\DW Terminal\dw-terminal.exe"));
        let v: serde_json::Value = serde_json::from_str(&arg).unwrap();
        let command = v["hooks"]["SessionStart"][0]["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(command, "\"C:/Program Files/DW Terminal/dw-terminal.exe\" --session-hook");
    }
}
