//! Registry rule (c) for registry/commands/image.toml and pdf.toml (adım 6, MIMARI §16.2): every image.* and pdf.*
//! command once, successfully, against a PowerShell stand-in for `orkestra-media` (echo) and small files in the test
//! folder. No real model, engine or server. The deeper tests live in tests/media.rs.
//!
//! `image.edit` and `image.generate` run against the sd-server stand-in `orkestra-sahte-sd` (installed under
//! `engines/sd-server/cov/cpu`); each job is waited for, so no engine process is left behind.

use super::super::ok;
use orkestra_daemon::Running;
use serde_json::json;
use std::path::{Path, PathBuf};

pub async fn run(r: &Running, home: &Path) {
    let script = home.join("cov-media.ps1");
    std::fs::write(
        &script,
        r#"$o = [Console]::Out
$o.WriteLine('{"event":"media.ready","data":{"pid":1}}')
while ($true) {
  $l = [Console]::In.ReadLine()
  if ($l -eq $null) { break }
  $id = 0
  if ($l -match '"id":(\d+)') { $id = $Matches[1] }
  $o.WriteLine('{"id":' + $id + ',"ok":true,"result":{"echo":true}}')
}
"#,
    )
    .unwrap();
    *r.daemon.media.test_command.lock().unwrap() =
        Some((PathBuf::from("powershell.exe"), vec!["-NoProfile".into(), "-NonInteractive".into(), "-ExecutionPolicy".into(), "Bypass".into(), "-File".into(), script.display().to_string()]));
    *r.daemon.local.test_bin_dir.lock().unwrap() = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug"));
    let set = |k: &str, v: serde_json::Value| r.core.write_setting_as(k, "", Some(&v), "user:cli", None).unwrap();
    set("media.enabled", json!(true));

    // Catalog: one installed edit model (file on disk) and one whose server is a closed port.
    std::fs::create_dir_all(home.join("media")).unwrap();
    std::fs::write(
        home.join("media/image-models.toml"),
        "hf_base = \"\"\n[[model]]\nid = \"cov\"\nkind = \"edit\"\nlicense = \"Apache-2.0\"\n[[model.files]]\nname = \"cov.bin\"\nbytes = 3\nurl = \"http://127.0.0.1:1/cov.bin\"\n\
         [[model]]\nid = \"yok\"\nkind = \"edit\"\nlicense = \"Apache-2.0\"\n[[model.files]]\nname = \"yok.bin\"\nbytes = 3\nurl = \"http://127.0.0.1:1/yok.bin\"\n",
    )
    .unwrap();
    let mdir = home.join("media-models/cov");
    std::fs::create_dir_all(&mdir).unwrap();
    std::fs::write(mdir.join("cov.bin"), b"cov").unwrap();

    let pdf = home.join("cov.pdf");
    std::fs::write(&pdf, b"%PDF-1.4 cov").unwrap();
    let png = home.join("cov.png");
    std::fs::write(&png, b"png").unwrap();
    let (p, i) = (pdf.display().to_string(), png.display().to_string());

    ok(r, "image.models.list", json!({})).await;
    let pull = ok(r, "image.models.pull", json!({"model": "yok"})).await;
    ok(r, "image.job.status", json!({"job_id": pull["job_id"]})).await;
    ok(r, "image.job.cancel", json!({"job_id": pull["job_id"]})).await;
    ok(r, "image.models.use", json!({"model": "cov"})).await;
    let sd = home.join("engines/sd-server/cov/cpu");
    std::fs::create_dir_all(&sd).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_orkestra-sahte-sd"), sd.join("sd-server.exe")).unwrap();
    let real = home.join("cov-real.png");
    std::fs::write(&real, orkestra_daemon::media_engine::png_rgba::encode(2, 2, &[9u8; 16]).unwrap()).unwrap();
    let edit = ok(r, "image.edit", json!({"input": real.display().to_string(), "prompt": "cov", "steps": 1})).await;
    let made = ok(r, "image.generate", json!({"prompt": "cov", "steps": 1})).await;
    for j in [&edit["job_id"], &made["job_id"]] {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let v = ok(r, "image.job.status", json!({"job_id": j})).await;
            if v["state"] != "running" {
                assert_eq!(v["state"], "done", "{v}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{v}");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    ok(r, "image.models.remove", json!({"model": "cov", "confirm": true})).await;
    ok(r, "image.engine.status", json!({})).await;
    // The engine catalog's sd-server row has no address (the note does not give it): a test catalog with an installed
    // package makes `image.engine.update` a plain "already installed" answer.
    let own = home.join("local/engines.toml");
    let had = std::fs::read_to_string(&own).ok();
    std::fs::create_dir_all(home.join("local")).unwrap();
    std::fs::write(&own, "version = \"cov\"\nbase = \"http://127.0.0.1:1\"\n[[engine]]\nname = \"sd-server\"\nversion = \"cov\"\nbase = \"http://127.0.0.1:1\"\n[[engine.package]]\nname = \"cpu\"\nbackend = \"cpu\"\nfile = \"sd.zip\"\n").unwrap();
    std::fs::create_dir_all(home.join("engines/sd-server/cov/cpu")).unwrap();
    let u = ok(r, "image.engine.update", json!({"package": "cpu"})).await;
    assert_eq!(u["installed"], true, "{u}");
    match had {
        Some(t) => std::fs::write(&own, t).unwrap(),
        None => std::fs::remove_file(&own).unwrap(),
    }
    ok(r, "image.preview", json!({"input": i})).await;
    ok(r, "image.text.find", json!({"input": i})).await;
    ok(r, "image.text.replace", json!({"input": i, "replacements": [{"from": "a", "to": "b"}]})).await;

    ok(r, "pdf.info", json!({"input": p})).await;
    ok(r, "pdf.text", json!({"input": p})).await;
    ok(r, "pdf.tables", json!({"input": p})).await;
    ok(r, "pdf.render", json!({"input": p})).await;
    ok(r, "pdf.merge", json!({"inputs": [p, p]})).await;
    ok(r, "pdf.split", json!({"input": p})).await;
    ok(r, "pdf.pages.delete", json!({"input": p, "pages": "1"})).await;
    ok(r, "pdf.pages.rotate", json!({"input": p, "degrees": 90})).await;
    ok(r, "pdf.pages.reorder", json!({"input": p, "order": [1]})).await;
    ok(r, "pdf.add_text", json!({"input": p, "text": "cov"})).await;
    ok(r, "pdf.add_image", json!({"input": p, "image": i})).await;
    ok(r, "pdf.form.fields", json!({"input": p})).await;
    ok(r, "pdf.form.fill", json!({"input": p, "values": {"ad": "cov"}})).await;
    ok(r, "pdf.ocr", json!({"input": p})).await;
    ok(r, "feature.disable", json!({"name": "media"})).await;
}
