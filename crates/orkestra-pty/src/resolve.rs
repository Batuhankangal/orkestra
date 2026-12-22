//! Program resolution: turns `OpenOptions` into the exact program path and
//! argument list that is spawned inside the pseudo console.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::{OpenOptions, PtyError, ShellKind};

const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";
const GIT_BASH_DEFAULT: &str = "C:/Program Files/Git/bin/bash.exe";

/// Resolves the program and arguments that `open` would spawn.
///
/// * `program` set: resolved via PATH and PATHEXT (or taken as a path when it
///   contains a separator); `.cmd`/`.bat` files are wrapped in `cmd.exe /c`.
/// * otherwise `shell` (default `Powershell`) picks a built-in shell.
///
/// `opts.args` are appended after the shell's own default arguments.
pub fn resolve_program(opts: &OpenOptions) -> Result<(String, Vec<String>), PtyError> {
    if let Some(program) = opts.program.as_deref() {
        let program = program.trim();
        if program.is_empty() {
            return Err(PtyError::ProgramNotFound(String::new()));
        }
        let path =
            find_program(program).ok_or_else(|| PtyError::ProgramNotFound(program.to_string()))?;
        return Ok(wrap_script(path, &opts.args));
    }

    let shell = opts.shell.clone().unwrap_or(ShellKind::Powershell);
    let (path, mut args): (PathBuf, Vec<String>) = match shell {
        ShellKind::Powershell => {
            let path = find_program("powershell.exe")
                .or_else(|| {
                    system_root()
                        .map(|r| r.join("System32/WindowsPowerShell/v1.0/powershell.exe"))
                        .filter(|p| p.is_file())
                })
                .ok_or_else(|| PtyError::ProgramNotFound("powershell.exe".into()))?;
            (path, vec!["-NoLogo".into()])
        }
        ShellKind::Pwsh => {
            let path = find_pwsh().ok_or_else(|| PtyError::ProgramNotFound("pwsh.exe".into()))?;
            (path, vec!["-NoLogo".into()])
        }
        ShellKind::Cmd => {
            let path = comspec().ok_or_else(|| PtyError::ProgramNotFound("cmd.exe".into()))?;
            (path, Vec::new())
        }
        ShellKind::GitBash => {
            let path =
                find_git_bash().ok_or_else(|| PtyError::ProgramNotFound("bash.exe".into()))?;
            (path, vec!["--login".into(), "-i".into()])
        }
    };
    args.extend(opts.args.iter().cloned());
    Ok((path_to_string(&path), args))
}

/// Locates `pwsh.exe` on PATH or in the usual install folders.
pub(crate) fn find_pwsh() -> Option<PathBuf> {
    if let Some(p) = find_program("pwsh.exe") {
        return Some(p);
    }
    let mut candidates = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base).join("PowerShell");
            for ver in ["7", "7-preview", "8", "8-preview"] {
                candidates.push(base.join(ver).join("pwsh.exe"));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn find_git_bash() -> Option<PathBuf> {
    let default = PathBuf::from(GIT_BASH_DEFAULT);
    if default.is_file() {
        return Some(default);
    }
    // Sibling of git.exe: <root>/cmd/git.exe, <root>/bin/git.exe or
    // <root>/mingw64/bin/git.exe all map to <root>/bin/bash.exe.
    let git = find_program("git.exe")?;
    let mut dir = git.parent()?.to_path_buf();
    for _ in 0..3 {
        let candidate = dir.join("bin").join("bash.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = dir.parent()?.to_path_buf();
    }
    None
}

fn comspec() -> Option<PathBuf> {
    if let Some(c) = std::env::var_os("ComSpec").map(PathBuf::from) {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Some(p) = system_root()
        .map(|r| r.join("System32").join("cmd.exe"))
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    find_program("cmd.exe")
}

fn system_root() -> Option<PathBuf> {
    std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("windir"))
        .map(PathBuf::from)
}

fn pathext() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| DEFAULT_PATHEXT.to_string());
    raw.split(';')
        .map(|s| s.trim())
        .filter(|s| s.starts_with('.') && s.len() > 1)
        .map(|s| s.to_string())
        .collect()
}

fn has_extension(name: &str) -> bool {
    Path::new(name)
        .file_name()
        .map(|f| f.to_string_lossy().contains('.'))
        .unwrap_or(false)
}

/// Tries `base` as-is (when it already has an extension) and then with each
/// PATHEXT extension appended (not replaced: `foo.v2` -> `foo.v2.exe`).
fn try_with_exts(base: &Path, exts: &[String]) -> Option<PathBuf> {
    let name = base.file_name()?.to_string_lossy().to_string();
    if has_extension(&name) && base.is_file() {
        return Some(base.to_path_buf());
    }
    for ext in exts {
        let mut os: OsString = base.as_os_str().to_owned();
        os.push(ext);
        let candidate = PathBuf::from(os);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Extension-less files are only accepted as explicit paths (caller).
    None
}

/// Folders searched after PATH (added while the process runs).
static EXTRA_DIRS: std::sync::RwLock<Vec<PathBuf>> = std::sync::RwLock::new(Vec::new());

/// Adds folders to the program search, e.g. what an installer added to the user's PATH after
/// this process started. The environment itself is not changed.
pub fn add_path_dirs(dirs: Vec<PathBuf>) {
    if let Ok(mut extra) = EXTRA_DIRS.write() {
        for d in dirs {
            if !extra.contains(&d) {
                extra.push(d);
            }
        }
    }
}

/// Finds a program by explicit path or by searching PATH with PATHEXT.
pub(crate) fn find_program(program: &str) -> Option<PathBuf> {
    let exts = pathext();
    let as_path = Path::new(program);
    let explicit = program.contains('/') || program.contains('\\') || as_path.is_absolute();
    if explicit {
        if let Some(p) = try_with_exts(as_path, &exts) {
            return Some(absolutize(p));
        }
        if as_path.is_file() {
            return Some(absolutize(as_path.to_path_buf()));
        }
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    let extra = EXTRA_DIRS.read().map(|d| d.clone()).unwrap_or_default();
    for dir in std::env::split_paths(&path_var).chain(extra) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if let Some(p) = try_with_exts(&dir.join(program), &exts) {
            return Some(p);
        }
    }
    None
}

fn absolutize(p: PathBuf) -> PathBuf {
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir().map(|c| c.join(&p)).unwrap_or(p)
    }
}

fn wrap_script(path: PathBuf, args: &[String]) -> (String, Vec<String>) {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "cmd" || ext == "bat" {
        let cmd = comspec()
            .map(|p| path_to_string(&p))
            .unwrap_or_else(|| "cmd.exe".to_string());
        let mut full = vec!["/c".to_string(), path_to_string(&path)];
        full.extend(args.iter().cloned());
        (cmd, full)
    } else {
        (path_to_string(&path), args.to_vec())
    }
}

fn path_to_string(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_shell_resolves_to_existing_file() {
        let opts = OpenOptions {
            shell: Some(ShellKind::Cmd),
            ..Default::default()
        };
        let (prog, args) = resolve_program(&opts).expect("cmd resolves");
        assert!(Path::new(&prog).is_file(), "{prog}");
        assert!(args.is_empty());
    }

    #[test]
    fn default_shell_is_powershell_with_nologo() {
        let (prog, args) = resolve_program(&OpenOptions::default()).expect("powershell resolves");
        assert!(
            prog.to_ascii_lowercase().ends_with("powershell.exe"),
            "{prog}"
        );
        assert_eq!(args, vec!["-NoLogo".to_string()]);
    }

    #[test]
    fn unknown_program_is_not_found() {
        let opts = OpenOptions {
            program: Some("orkestra-surely-missing-program-xyz".into()),
            ..Default::default()
        };
        match resolve_program(&opts) {
            Err(PtyError::ProgramNotFound(name)) => {
                assert_eq!(name, "orkestra-surely-missing-program-xyz")
            }
            other => panic!("expected ProgramNotFound, got {other:?}"),
        }
    }

    #[test]
    fn program_name_is_resolved_via_path_and_pathext() {
        let opts = OpenOptions {
            program: Some("cmd".into()),
            args: vec!["/c".into(), "exit".into()],
            ..Default::default()
        };
        let (prog, args) = resolve_program(&opts).expect("cmd via PATH");
        assert!(prog.to_ascii_lowercase().ends_with("cmd.exe"), "{prog}");
        assert_eq!(args, vec!["/c".to_string(), "exit".to_string()]);
    }
}
