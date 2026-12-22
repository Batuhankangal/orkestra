//! `orkestrad` entry point.

use orkestra_daemon::home::{self, DaemonInfo, LockResult};
use std::process::ExitCode;

const USAGE: &str = "Usage: orkestrad [--home <folder>]\n\n\
Starts the Orkestra core (listens only on 127.0.0.1).\n\n\
Options:\n  \
--home <folder>  data folder (default: ORKESTRA_HOME, else %APPDATA%/Orkestra)\n  \
-h, --help       print this help and exit (the core does not start)\n  \
-V, --version    print the version and exit (the core does not start)\n";

/// What the command line asks for (adım 5a, MIMARI §13.8).
#[derive(Debug, PartialEq, Eq)]
enum Args {
    Run { home: Option<std::path::PathBuf> },
    Help,
    Version,
    /// Güncelleme uygulayıcısı (guncelleme.rs); çekirdek başlatmaz.
    Apply(std::path::PathBuf),
}

/// Parses the arguments before anything touches the data folder: `--help`, `--version` and an
/// unknown argument never start the core (19.12.2026 21:05). Accepted: every argument the
/// window (none), the sign-in record (`--home <folder>`, service.rs) and the tray (none) pass.
fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut home = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => return Ok(Args::Help),
            "-V" | "--version" => return Ok(Args::Version),
            "--apply-update" => match it.next() {
                Some(v) if !v.is_empty() => return Ok(Args::Apply(std::path::PathBuf::from(v))),
                _ => return Err("--apply-update needs a plan file".into()),
            },
            "--home" => match it.next() {
                Some(v) if !v.is_empty() => home = Some(std::path::PathBuf::from(v)),
                _ => return Err("--home needs a folder: orkestrad --home <folder>".into()),
            },
            other => match other.strip_prefix("--home=") {
                Some(v) if !v.is_empty() => home = Some(std::path::PathBuf::from(v)),
                _ => return Err(format!("unknown argument {other:?}; see orkestrad --help")),
            },
        }
    }
    Ok(Args::Run { home })
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `--home <folder>`: the data folder (the sign-in record passes it, adım 4 karar 10).
    let home_dir = match parse_args(&args) {
        Ok(Args::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Args::Version) => {
            println!("orkestrad {}", orkestra_core::VERSION);
            return ExitCode::SUCCESS;
        }
        Ok(Args::Apply(plan)) => {
            return match orkestra_daemon::guncelleme::apply_from_file(&plan) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("orkestrad: update not installed: {e}");
                    ExitCode::from(1)
                }
            };
        }
        // Göreli ev klasörü mutlak yola çevrilir: tarayıcı göreli profil yolunu kendi klasörüne göre çözer ve açılış düşer (Han ölçümü 20.12.2026).
        Ok(Args::Run { home: Some(h) }) => std::path::absolute(&h).unwrap_or(h),
        Ok(Args::Run { home: None }) => orkestra_core::default_home(),
        Err(e) => {
            eprintln!("orkestrad: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let lock = match home::acquire_lock(&home_dir) {
        Ok(LockResult::Acquired(l)) => l,
        Ok(LockResult::AlreadyRunning) => {
            eprintln!("orkestrad is already running (lock: {})", home_dir.join("daemon.lock").display());
            return ExitCode::from(3);
        }
        Err(e) => {
            eprintln!("orkestrad: cannot take the lock: {e}");
            return ExitCode::from(1);
        }
    };
    // Two worker threads are plenty: the core mostly waits for terminals and sockets.
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("orkestrad: runtime: {e}");
            return ExitCode::from(1);
        }
    };
    let code = rt.block_on(async move {
        let running = match orkestra_daemon::start(&home_dir, orkestra_daemon::port_preference(), orkestra_daemon::agents::agents_dir()).await {
            Ok(r) => r,
            Err(e) => {
                eprintln!("orkestrad: start failed: {e:#}");
                return ExitCode::from(1);
            }
        };
        let info = DaemonInfo {
            pid: std::process::id(),
            port: running.port,
            version: orkestra_core::VERSION.to_string(),
            started_at: running.core.runtime().started_at,
        };
        if let Err(e) = lock.write_info(&info) {
            eprintln!("orkestrad: cannot write daemon.json: {e}");
        }
        eprintln!(
            "orkestrad {} listening on http://127.0.0.1:{} (home {}, restored terminals: {})",
            info.version,
            running.port,
            home_dir.display(),
            running.restored
        );

        // Tray icon (the window can close; the core stays here).
        let tray = if std::env::var_os("ORKESTRA_NO_TRAY").is_none() {
            let core = &running.core;
            let labels = orkestra_daemon::tray::TrayLabels {
                tooltip: core.text("tray.tooltip"),
                open_window: core.text("tray.open_window"),
                quit: core.text("tray.quit"),
            };
            let d = running.daemon.clone();
            match orkestra_daemon::tray::spawn(
                labels,
                Box::new(|| {
                    let _ = orkestra_daemon::tray::open_desktop_window();
                }),
                Box::new(move || d.request_shutdown()),
            ) {
                Ok(t) => Some(t),
                Err(e) => {
                    eprintln!("orkestrad: tray icon unavailable: {e}");
                    None
                }
            }
        } else {
            None
        };

        let d = running.daemon.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                d.request_shutdown();
            }
        });

        running.wait().await;
        if let Some(t) = tray {
            t.shutdown();
        }
        lock.remove_info();
        ExitCode::SUCCESS
    });
    // Do not wait for blocked reader threads of killed terminals.
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Args, String> {
        parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn arguments_of_every_caller_are_accepted() {
        assert_eq!(p(&[]), Ok(Args::Run { home: None }));
        assert_eq!(p(&["--home", "C:/x y"]), Ok(Args::Run { home: Some("C:/x y".into()) }));
        assert_eq!(p(&["--home=C:/x"]), Ok(Args::Run { home: Some("C:/x".into()) }));
        assert_eq!(p(&["--help"]), Ok(Args::Help));
        assert_eq!(p(&["--home", "C:/x", "-h"]), Ok(Args::Help));
        assert_eq!(p(&["-V"]), Ok(Args::Version));
        assert_eq!(p(&["--apply-update", "C:/p.json"]), Ok(Args::Apply("C:/p.json".into())));
        assert!(p(&["--apply-update"]).is_err());
        assert!(p(&["--home"]).is_err());
        assert!(p(&["--port", "1"]).is_err());
        assert!(p(&["help"]).is_err());
    }
}
