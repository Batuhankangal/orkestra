//! Data folder files: lock, token, daemon.json (docs/PROTOKOL.md §1).

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub port: u16,
    pub version: String,
    pub started_at: String,
}

/// Holds the exclusive lock on `daemon.lock` while the core runs.
pub struct InstanceLock {
    _file: File,
    home: PathBuf,
}

pub enum LockResult {
    Acquired(InstanceLock),
    AlreadyRunning,
}

/// Orkestra'nın kendi oluşturduğu (ya da boş bulduğu) veri klasörünün işareti. Kaldırıcı özel bir klasörü
/// (`ORKESTRA_HOME`) yalnız işaret varsa bütün olarak siler (`desktop/nsis/kancalar.nsh`).
pub const OWN_MARK: &str = ".orkestra-ev";

pub fn acquire_lock(home: &Path) -> anyhow::Result<LockResult> {
    let own = match std::fs::read_dir(home) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    std::fs::create_dir_all(home)?;
    if own {
        std::fs::write(home.join(OWN_MARK), b"")?;
    }
    let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(home.join("daemon.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(LockResult::Acquired(InstanceLock { _file: file, home: home.to_path_buf() })),
        Err(std::fs::TryLockError::WouldBlock) => Ok(LockResult::AlreadyRunning),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

impl InstanceLock {
    pub fn write_info(&self, info: &DaemonInfo) -> anyhow::Result<()> {
        write_atomic(&self.home.join("daemon.json"), serde_json::to_string_pretty(info)?.as_bytes())
    }
    pub fn remove_info(&self) {
        let _ = std::fs::remove_file(self.home.join("daemon.json"));
    }
}

/// Read or create the client token (64 hex characters).
pub fn load_or_create_token(home: &Path) -> anyhow::Result<String> {
    let path = home.join("token");
    if let Ok(s) = std::fs::read_to_string(&path) {
        let t = s.trim().to_string();
        if t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(t);
        }
    }
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    write_atomic(&path, token.as_bytes())?;
    Ok(token)
}

/// Write to a temp file and rename, so a crash never leaves a half-written file.
pub fn write_atomic(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn read_info(home: &Path) -> Option<DaemonInfo> {
    serde_json::from_str(&std::fs::read_to_string(home.join("daemon.json")).ok()?).ok()
}
