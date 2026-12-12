//! Current git branch of a folder, read from `.git/HEAD` without running git.
use std::fs;
use std::path::{Path, PathBuf};

/// Branch name, or the short commit id when HEAD is detached. None outside a repository.
pub fn branch(dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir(dir)?.join("HEAD")).ok()?;
    parse_head(&head)
}

/// The `.git` folder of `dir` or of a parent. A worktree has a `.git` file that names its folder.
fn git_dir(dir: &Path) -> Option<PathBuf> {
    for d in dir.ancestors() {
        let dot = d.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        if dot.is_file() {
            let text = fs::read_to_string(&dot).ok()?;
            let target = text.trim().strip_prefix("gitdir:")?.trim();
            return Some(d.join(target));
        }
    }
    None
}

fn parse_head(head: &str) -> Option<String> {
    let head = head.trim();
    if let Some(r) = head.strip_prefix("ref:") {
        let r = r.trim();
        return Some(r.strip_prefix("refs/heads/").unwrap_or(r).to_string());
    }
    (head.len() >= 7 && head.bytes().all(|b| b.is_ascii_hexdigit())).then(|| head[..7].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_parsing() {
        assert_eq!(parse_head("ref: refs/heads/main\n").as_deref(), Some("main"));
        assert_eq!(parse_head("ref: refs/heads/feat/sidebar").as_deref(), Some("feat/sidebar"));
        assert_eq!(parse_head("72f6619d0c5e4b1a2f3e4d5c6b7a8f9e0d1c2b3a").as_deref(), Some("72f6619"));
        assert_eq!(parse_head("garbage"), None);
    }

    #[test]
    fn worktree_file_and_parent_lookup() {
        let root = std::env::temp_dir().join(format!("dwgit-test-{}", std::process::id()));
        let repo = root.join("repo");
        let sub = repo.join("src");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&sub).unwrap();
        fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(branch(&sub).as_deref(), Some("main"));
        let wt = root.join("wt");
        let wt_git = root.join("wt-git");
        fs::create_dir_all(&wt).unwrap();
        fs::create_dir_all(&wt_git).unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_git.display())).unwrap();
        assert_eq!(branch(&wt).as_deref(), Some("topic"));
        let _ = fs::remove_dir_all(&root);
    }
}
