//! Sürümün tek kaynağı çalışma alanıdır (MIMARI §16.3): program `--version` ile aynı numarayı bildirir.

#[test]
fn reports_the_workspace_version() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_orkestra-desktop")).arg("--version").stdin(std::process::Stdio::null()).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.trim(), concat!("orkestra-desktop ", env!("CARGO_PKG_VERSION")), "status {:?}", out.status);
}
