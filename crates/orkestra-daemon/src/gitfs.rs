//! Git location from files only (no git process): which worktree holds a folder and which
//! main project the worktree belongs to. Used by terminal.identity, project.root and the
//! ORKESTRA_WORKTREE variable of every terminal.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitLoc {
    /// Root of the worktree (or of the plain repository) that holds the folder.
    pub worktree_root: PathBuf,
    /// Root of the main project (the folder that holds the shared `.git` folder).
    pub main_root: PathBuf,
    /// True for a linked worktree (`.git` is a file pointing into the main `.git/worktrees`).
    pub is_linked: bool,
    /// Checked-out branch, None when detached or unreadable.
    pub branch: Option<String>,
}

pub fn slash(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

fn branch_of(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_string)
}

fn resolve(base: &Path, p: &str) -> PathBuf {
    let p = Path::new(p.trim());
    let joined = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
    // Remove `.` and `..` without touching the disk (the folders exist; canonicalize would add `\\?\`).
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Walk up from `start` (a folder or a file) to the first folder with `.git`.
pub fn locate(start: &Path) -> Option<GitLoc> {
    let mut dir = if start.is_file() { start.parent()?.to_path_buf() } else { start.to_path_buf() };
    loop {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some(GitLoc { worktree_root: dir.clone(), main_root: dir.clone(), is_linked: false, branch: branch_of(&dot_git) });
        }
        if dot_git.is_file() {
            let text = std::fs::read_to_string(&dot_git).ok()?;
            let gitdir = text.lines().find_map(|l| l.strip_prefix("gitdir:")).map(|g| resolve(&dir, g))?;
            let branch = branch_of(&gitdir);
            // A linked worktree's git folder names the shared one in `commondir`; a submodule's does not.
            return match std::fs::read_to_string(gitdir.join("commondir")) {
                Ok(common) => {
                    let common = resolve(&gitdir, &common);
                    let main_root = if common.file_name().and_then(|n| n.to_str()) == Some(".git") {
                        common.parent()?.to_path_buf()
                    } else {
                        common
                    };
                    Some(GitLoc { worktree_root: dir.clone(), main_root, is_linked: true, branch })
                }
                Err(_) => Some(GitLoc { worktree_root: dir.clone(), main_root: dir.clone(), is_linked: false, branch }),
            };
        }
        if !dir.pop() {
            return None;
        }
    }
}
