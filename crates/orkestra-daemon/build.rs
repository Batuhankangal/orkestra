// The tray menu library (muda, through tray-icon) can call TaskDialogIndirect,
// which only exists in Common Controls v6. When the whole workspace is built
// together, the window crate turns that feature on for every crate that uses
// tray-icon. Without a manifest asking for v6, Windows refuses to load the
// program (STATUS_ENTRYPOINT_NOT_FOUND, seen on `cargo test --workspace`).
//
// The manifest is compiled into a resource file here and handed to the linker
// with `rustc-link-arg`, which reaches the binary, the unit tests and the
// integration tests of this package. `/MANIFEST:EMBED` is not used: it makes
// LINK.EXE look for rc.exe on PATH, which a portable toolchain may not have.
use std::path::PathBuf;
use std::process::Command;

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RC");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !(windows && msvc) {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = out.join("orkestrad.manifest");
    let rc = out.join("orkestrad.rc");
    let res = out.join("orkestrad.res");
    std::fs::write(&manifest, MANIFEST).expect("write manifest");
    // 1 = CREATEPROCESS_MANIFEST_RESOURCE_ID, 24 = RT_MANIFEST
    let escaped = manifest.display().to_string().replace('\\', "\\\\");
    std::fs::write(&rc, format!("1 24 \"{escaped}\"\n")).expect("write rc");

    let compiler = std::env::var("RC").unwrap_or_else(|_| "rc.exe".to_string());
    let status = Command::new(&compiler)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&rc)
        .status()
        .unwrap_or_else(|e| {
            panic!("cannot run the resource compiler `{compiler}` (set RC to rc.exe's path): {e}")
        });
    assert!(status.success(), "resource compiler `{compiler}` failed: {status}");
    println!("cargo:rustc-link-arg={}", res.display());
}
