use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::sidebar::Mark;

/// One saved session: enough to reopen it and resume its Claude conversation.
pub struct Saved {
    pub claude_id: Option<String>,
    pub program: String,
    pub cwd: Option<PathBuf>,
    pub name: Option<String>,
    /// Last title the child app set, shown while the session is not started yet.
    pub title: Option<String>,
    pub mark: Mark,
    pub color: usize,
}

fn file() -> Option<PathBuf> {
    crate::config::data_dir().map(|d| d.join("sessions.txt"))
}

fn mark_key(m: Mark) -> &'static str {
    match m {
        Mark::None => "none",
        Mark::ToTest => "totest",
        Mark::Done => "done",
        Mark::SetAside => "aside",
    }
}

fn parse_mark(s: &str) -> Mark {
    match s {
        "totest" => Mark::ToTest,
        "done" => Mark::Done,
        "aside" => Mark::SetAside,
        _ => Mark::None,
    }
}

pub fn save(tabs: &[Saved], active: usize) {
    let Some(path) = file() else { return };
    let out = encode(tabs, active);
    // Write then rename: a crash mid-write never leaves a truncated file.
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, out).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// Tab-separated lines: id, program, cwd, name, mark, color, title. The first line holds the active index.
pub fn encode(tabs: &[Saved], active: usize) -> String {
    let mut out = format!("active\t{active}\n");
    for t in tabs {
        let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            t.claude_id.as_deref().unwrap_or(""),
            clean(&t.program),
            t.cwd.as_ref().map(|p| clean(&p.to_string_lossy())).unwrap_or_default(),
            t.name.as_deref().map(clean).unwrap_or_default(),
            mark_key(t.mark),
            t.color,
            t.title.as_deref().map(clean).unwrap_or_default(),
        ));
    }
    out
}

pub fn load() -> (Vec<Saved>, usize) {
    match file().and_then(|p| std::fs::read_to_string(p).ok()) {
        Some(text) => decode(&text),
        None => (Vec::new(), 0),
    }
}

pub fn decode(text: &str) -> (Vec<Saved>, usize) {
    let mut active = 0;
    let mut tabs = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.first() == Some(&"active") {
            active = f.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            continue;
        }
        if f.len() < 6 {
            continue;
        }
        let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
        tabs.push(Saved {
            claude_id: some(f[0]),
            program: f[1].to_string(),
            cwd: some(f[2]).map(PathBuf::from),
            name: some(f[3]),
            mark: parse_mark(f[4]),
            color: f[5].parse().unwrap_or(0),
            title: f.get(6).copied().and_then(some),
        });
    }
    (tabs, active)
}

pub fn is_claude(program: &str) -> bool {
    Path::new(program).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("claude"))
}

/// Claude stores the transcripts of a folder in ~/.claude/projects/<path with every non-alphanumeric char as '-'>.
pub fn project_dir(cwd: &Path) -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")?;
    let slug: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Some(PathBuf::from(home).join(".claude").join("projects").join(slug))
}

/// A conversation exists once Claude wrote its transcript (after the first message).
pub fn transcript_exists(cwd: &Path, id: &str) -> bool {
    transcript_path(cwd, id).is_some_and(|p| p.is_file())
}

pub fn transcript_path(cwd: &Path, id: &str) -> Option<PathBuf> {
    project_dir(cwd).map(|d| d.join(format!("{id}.jsonl")))
}

/// Most recently written conversation of a folder, optionally newer than `after`, not in `exclude`.
pub fn newest_session(cwd: &Path, after: Option<SystemTime>, exclude: &[String]) -> Option<String> {
    let dir = project_dir(cwd)?;
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let id = path.file_stem()?.to_string_lossy().to_string();
            (path.extension()? == "jsonl").then_some(())?;
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((id, modified))
        })
        .filter(|(id, m)| after.is_none_or(|a| *m >= a) && !exclude.contains(id))
        .max_by_key(|(_, m)| *m)
        .map(|(id, _)| id)
}
