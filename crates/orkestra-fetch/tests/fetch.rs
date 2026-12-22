//! orkestra-fetch tests. Network: only the std proxy server on 127.0.0.1 (no real network).

#[path = "support/range_server.rs"]
mod range_server;

use range_server::Server;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_orkestra-fetch");

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn tmp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let d = std::env::temp_dir().join(format!("orkfetch-{}-{tag}-{n}-{nanos}", std::process::id()));
    fs::create_dir_all(&d).unwrap();
    d
}

fn sample(len: usize) -> Vec<u8> {
    let mut x: u32 = 12345;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect()
}

fn sha_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

struct Out {
    code: i32,
    lines: Vec<Value>,
    stdout: String,
    stderr: String,
}

impl Out {
    fn last(&self) -> &Value {
        self.lines.last().expect("no output line")
    }
    fn event(&self, name: &str) -> Option<&Value> {
        self.lines.iter().find(|l| l["event"] == name)
    }
}

fn run(args: &[&str], env: &[(&str, &str)]) -> Out {
    let mut c = Command::new(BIN);
    c.args(args);
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().expect("start program");
    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
    let lines = stdout
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap_or_else(|_| panic!("not JSON: {l}")))
        .collect();
    Out {
        code: o.status.code().unwrap_or(-1),
        lines,
        stdout,
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn part_of(out: &Path) -> PathBuf {
    PathBuf::from(format!("{}.part", out.display()))
}

// 1. Expected: run 1 exits non-zero, `.part` is exactly 70000 bytes; run 2 sends `bytes=70000-`,
//    exits 0, file equals the data, start.resumed_from = 70000, digest_verified = true.
#[test]
fn interrupted_download_resumes_from_the_byte_it_stopped_at() {
    let data = sample(200_000);
    let srv = Server::start();
    srv.add_file("/m.bin", data.clone());
    srv.cut_after("/m.bin", 70_000);
    let dir = tmp_dir("resume");
    let out = dir.join("m.bin");
    let sha = sha_hex(&data);
    let url = srv.url("/m.bin");

    let r1 = run(&["get", "--url", &url, "--out", s(&out), "--sha256", &sha], &[]);
    assert_ne!(r1.code, 0, "first run must fail: {}", r1.stdout);
    assert_eq!(r1.last()["event"], "error");
    assert_eq!(fs::metadata(part_of(&out)).unwrap().len(), 70_000);
    assert!(!out.exists());

    let r2 = run(&["get", "--url", &url, "--out", s(&out), "--sha256", &sha], &[]);
    assert_eq!(r2.code, 0, "{}", r2.stdout);
    let gets = srv.requests_for("/m.bin");
    assert_eq!(gets.len(), 2);
    assert_eq!(gets[0].range, None);
    assert_eq!(gets[1].range.as_deref(), Some("bytes=70000-"));
    assert_eq!(r2.event("start").unwrap()["resumed_from"], 70_000);
    assert_eq!(r2.event("start").unwrap()["range_ignored"], false);
    assert_eq!(fs::read(&out).unwrap(), data);
    assert!(!part_of(&out).exists());
    let done = r2.last();
    assert_eq!(done["event"], "done");
    assert_eq!(done["digest_verified"], true);
    assert_eq!(done["bytes"], 200_000);
    assert_eq!(done["sha256"], sha);
}

// Expected: a server that ignores Range and answers 200 makes the program start over;
// start.range_ignored = true; result is still byte-identical.
#[test]
fn server_that_ignores_range_restarts_from_zero() {
    let data = sample(50_000);
    let srv = Server::start();
    srv.add_file("/m.bin", data.clone());
    srv.ignore_range("/m.bin");
    let dir = tmp_dir("ignore");
    let out = dir.join("m.bin");
    fs::write(part_of(&out), &data[..1000]).unwrap();
    let r = run(&["get", "--url", &srv.url("/m.bin"), "--out", s(&out)], &[]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(r.event("start").unwrap()["range_ignored"], true);
    assert_eq!(r.event("start").unwrap()["resumed_from"], 0);
    assert_eq!(fs::read(&out).unwrap(), data);
    // No --sha256 given: digest cannot be called verified.
    assert_eq!(r.last()["digest_verified"], false);
}

// 2. Expected: wrong --sha256 -> exit != 0, no output file, no .part, last line digest_mismatch.
#[test]
fn wrong_digest_never_becomes_a_finished_file() {
    let data = sample(30_000);
    let srv = Server::start();
    srv.add_file("/m.bin", data);
    let dir = tmp_dir("digest");
    let out = dir.join("m.bin");
    let wrong = "a".repeat(64);
    let r = run(&["get", "--url", &srv.url("/m.bin"), "--out", s(&out), "--sha256", &wrong], &[]);
    assert_ne!(r.code, 0);
    assert!(!out.exists());
    assert!(!part_of(&out).exists());
    assert_eq!(r.last()["event"], "error");
    assert_eq!(r.last()["code"], "digest_mismatch");
}

// Expected: --size that does not match -> size_mismatch, no output, no .part.
#[test]
fn wrong_size_never_becomes_a_finished_file() {
    let srv = Server::start();
    srv.add_file("/m.bin", sample(30_000));
    let dir = tmp_dir("size");
    let out = dir.join("m.bin");
    let r = run(&["get", "--url", &srv.url("/m.bin"), "--out", s(&out), "--size", "29999"], &[]);
    assert_ne!(r.code, 0);
    assert_eq!(r.last()["code"], "size_mismatch");
    assert!(!out.exists());
    assert!(!part_of(&out).exists());
}

// 3. Expected: http://10.255.255.1/x is refused as insecure_url in well under 2 s (no connect
//    attempt; a connect would hang). The same address behind a redirect is refused too, and the
//    proxy sees only the first request.
#[test]
fn plain_http_is_refused_without_connecting() {
    let dir = tmp_dir("http");
    let out = dir.join("x.bin");
    let t = Instant::now();
    let r = run(&["get", "--url", "http://10.255.255.1/x", "--out", s(&out)], &[]);
    assert!(t.elapsed() < Duration::from_secs(2), "took {:?}", t.elapsed());
    assert_ne!(r.code, 0);
    assert_eq!(r.last()["code"], "insecure_url");
    for cmd in [vec!["info", "--url", "http://10.255.255.1/x"]] {
        let t = Instant::now();
        let r = run(&cmd, &[]);
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(r.last()["code"], "insecure_url");
    }
    // `127.0.0.1@evil` style tricks: the host is what follows the @.
    let r = run(&["info", "--url", "http://127.0.0.1@10.255.255.1/x"], &[]);
    assert_eq!(r.last()["code"], "insecure_url");
}

#[test]
fn redirect_to_plain_http_is_refused() {
    let srv = Server::start();
    srv.add_redirect("/r", 302, "http://10.255.255.1/x");
    let dir = tmp_dir("redir");
    let out = dir.join("x.bin");
    let t = Instant::now();
    let r = run(&["get", "--url", &srv.url("/r"), "--out", s(&out)], &[]);
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_ne!(r.code, 0);
    assert_eq!(r.last()["code"], "insecure_url");
    assert_eq!(srv.requests().len(), 1);
    assert!(!out.exists());
}

// Expected: a redirect loop stops with too_many_redirects after at most 11 requests;
// a normal 302 is followed and the final file arrives.
#[test]
fn redirects_are_followed_by_hand_and_bounded() {
    let srv = Server::start();
    srv.add_redirect("/loop", 302, &srv.url("/loop"));
    srv.add_redirect("/go", 307, "/real.bin");
    srv.add_file("/real.bin", sample(1000));
    let dir = tmp_dir("loop");
    let r = run(&["get", "--url", &srv.url("/loop"), "--out", s(&dir.join("a.bin"))], &[]);
    assert_eq!(r.last()["code"], "too_many_redirects");
    assert_eq!(srv.requests_for("/loop").len(), 11);
    let r = run(&["get", "--url", &srv.url("/go"), "--out", s(&dir.join("b.bin"))], &[]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(fs::read(dir.join("b.bin")).unwrap(), sample(1000));
}

// 4. Expected: server log shows `Authorization: Bearer <value>` (positive control); the value is in
//    no stdout, stderr, directory entry name or .part; also not after a 404.
//    Across a host (port) change the header is dropped.
#[test]
fn token_is_sent_but_never_written_anywhere() {
    let value = format!("tok-{:x}-SECRETVALUE", std::process::id() as u64 * 7919 + 13);
    let srv = Server::start();
    srv.add_file("/m.bin", sample(70_000));
    srv.cut_after("/m.bin", 20_000);
    let dir = tmp_dir("token");
    let out = dir.join("m.bin");
    let env = [("ORK_TEST_TOKEN", value.as_str())];

    // Interrupted run leaves a .part behind.
    let r1 = run(&["get", "--url", &srv.url("/m.bin"), "--out", s(&out), "--token-env", "ORK_TEST_TOKEN"], &env);
    assert_ne!(r1.code, 0);
    let r2 = run(&["get", "--url", &srv.url("/m.bin"), "--out", s(&out), "--token-env", "ORK_TEST_TOKEN"], &env);
    assert_eq!(r2.code, 0);
    let r3 = run(&["get", "--url", &srv.url("/missing"), "--out", s(&dir.join("n.bin")), "--token-env", "ORK_TEST_TOKEN"], &env);
    assert_ne!(r3.code, 0);
    assert_eq!(r3.last()["code"], "http_404");
    let r4 = run(&["info", "--url", &srv.url("/m.bin"), "--token-env", "ORK_TEST_TOKEN"], &env);
    assert_eq!(r4.code, 0);

    // Positive control: the server really did receive the header.
    let want = format!("Bearer {value}");
    let seen = srv.requests();
    assert!(seen.iter().all(|q| q.authorization.as_deref() == Some(want.as_str())), "{seen:?}");
    assert!(seen.len() >= 4);

    for r in [&r1, &r2, &r3, &r4] {
        assert!(!r.stdout.contains(&value));
        assert!(!r.stderr.contains(&value));
    }
    for e in fs::read_dir(&dir).unwrap() {
        let e = e.unwrap();
        assert!(!e.file_name().to_string_lossy().contains(&value));
        assert!(!String::from_utf8_lossy(&fs::read(e.path()).unwrap()).contains(&value));
    }

    // Missing variable: refused before any request, name only in the message.
    let before = srv.requests().len();
    let r5 = run(&["info", "--url", &srv.url("/m.bin"), "--token-env", "ORK_TEST_NOT_SET"], &[]);
    assert_eq!(r5.last()["code"], "token_missing");
    assert_eq!(srv.requests().len(), before);

    // No option that takes the value itself.
    let r6 = run(&["info", "--url", &srv.url("/m.bin"), "--token", "abc"], &[]);
    assert_eq!(r6.last()["code"], "usage");
}

#[test]
fn authorization_is_dropped_when_the_host_changes() {
    let a = Server::start();
    let b = Server::start();
    b.add_file("/f.bin", sample(500));
    a.add_redirect("/r", 302, &b.url("/f.bin"));
    let dir = tmp_dir("hostchg");
    let r = run(
        &["get", "--url", &a.url("/r"), "--out", s(&dir.join("f.bin")), "--token-env", "ORK_TEST_TOKEN2"],
        &[("ORK_TEST_TOKEN2", "second-secret-value")],
    );
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(a.requests()[0].authorization.as_deref(), Some("Bearer second-secret-value"));
    assert_eq!(b.requests()[0].authorization, None);
}

// Expected: 429 with Retry-After: 7 -> code http_429 and message contains 7.
#[test]
fn http_errors_carry_their_status_code() {
    let srv = Server::start();
    srv.add_error("/busy", 429, &[("Retry-After", "7")]);
    let dir = tmp_dir("http429");
    let r = run(&["get", "--url", &srv.url("/busy"), "--out", s(&dir.join("x"))], &[]);
    assert_eq!(r.last()["code"], "http_429");
    assert!(r.last()["message"].as_str().unwrap().contains('7'));
    let r = run(&["get", "--url", &srv.url("/nope"), "--out", s(&dir.join("y"))], &[]);
    assert_eq!(r.last()["code"], "http_404");
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in entries {
        w.start_file(*name, opts).unwrap();
        w.write_all(body).unwrap();
    }
    w.finish().unwrap().into_inner()
}

// 5. Expected: harmless zip -> extracted_to set, files inside, zip deleted.
//    Zip with ../kacak.txt -> unsafe_archive, nothing outside the target, no target, no .tmp- folder.
#[test]
fn zip_is_extracted_and_escape_attempts_are_stopped() {
    let srv = Server::start();
    srv.add_file("/ok.zip", zip_bytes(&[("bin/tool.txt", b"hello"), ("readme.txt", b"hi")]));
    srv.add_file("/evil.zip", zip_bytes(&[("fine.txt", b"x"), ("../kacak.txt", b"escaped")]));
    srv.add_file("/abs.zip", zip_bytes(&[("/abs-escaped.txt", b"x")]));
    let work = tmp_dir("zip");

    let dest = work.join("engine");
    let r = run(
        &["get", "--url", &srv.url("/ok.zip"), "--out", s(&work.join("ok.zip")), "--extract-to", s(&dest)],
        &[],
    );
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert!(r.last()["extracted_to"].as_str().unwrap().len() > 0);
    assert_eq!(fs::read(dest.join("bin").join("tool.txt")).unwrap(), b"hello");
    assert_eq!(fs::read(dest.join("readme.txt")).unwrap(), b"hi");
    assert!(!work.join("ok.zip").exists());

    // Target exists -> `exists`, nothing replaced.
    let r = run(
        &["get", "--url", &srv.url("/ok.zip"), "--out", s(&work.join("ok2.zip")), "--extract-to", s(&dest)],
        &[],
    );
    assert_eq!(r.last()["code"], "exists");

    for (name, escaped) in [("evil.zip", "kacak.txt"), ("abs.zip", "abs-escaped.txt")] {
        let nested = work.join(format!("n-{name}"));
        fs::create_dir_all(&nested).unwrap();
        let dest = nested.join("target");
        let r = run(
            &[
                "get", "--url", &srv.url(&format!("/{name}")), "--out", s(&nested.join(name)),
                "--extract-to", s(&dest),
            ],
            &[],
        );
        assert_ne!(r.code, 0);
        assert_eq!(r.last()["code"], "unsafe_archive", "{}", r.stdout);
        assert!(!dest.exists());
        assert!(!nested.join(escaped).exists());
        assert!(!work.join(escaped).exists());
        let left: Vec<String> = fs::read_dir(&nested)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(left.iter().all(|n| !n.contains(".tmp-")), "{left:?}");
    }
}

// 6. Expected: size 123 and the 64-hex oid for the lfs entry; url .../acme/model/resolve/main/sub/m.gguf;
//    entry without lfs -> sha256 null (size 5); missing entry -> not_found.
#[test]
fn hf_info_reads_size_and_digest_from_the_tree_answer() {
    let srv = Server::start();
    let oid = "0123456789abcdef".repeat(4);
    srv.add_hf_tree(
        "acme/model", "main", "sub",
        &[("sub/m.gguf", 123, Some(&oid)), ("sub/readme.md", 5, None), ("sub/bad.bin", 9, Some("short"))],
    );
    srv.add_hf_tree("acme/model", "main", "", &[("top.gguf", 77, Some(&oid))]);
    let base = srv.base();
    let a = |file: &str| {
        run(&["hf-info", "--repo", "acme/model", "--file", file, "--base", &base], &[])
    };
    let r = a("sub/m.gguf");
    assert_eq!(r.code, 0, "{}", r.stdout);
    let l = r.last();
    assert_eq!(l["event"], "info");
    assert_eq!(l["size"], 123);
    assert_eq!(l["sha256"], oid.as_str());
    assert_eq!(l["name"], "m.gguf");
    assert_eq!(l["url"], format!("{base}/acme/model/resolve/main/sub/m.gguf"));

    let r = a("sub/readme.md");
    assert_eq!(r.last()["size"], 5);
    assert!(r.last()["sha256"].is_null());
    let r = a("sub/bad.bin");
    assert!(r.last()["sha256"].is_null(), "non-hex oid must not be taken");
    let r = a("top.gguf");
    assert_eq!(r.last()["size"], 77);
    assert_eq!(r.last()["sha256"], oid.as_str());
    let r = a("sub/absent.bin");
    assert_ne!(r.code, 0);
    assert_eq!(r.last()["code"], "not_found");
    let reqs = srv.requests();
    assert_eq!(reqs[0].path, "/api/models/acme/model/tree/main/sub?recursive=false");
    assert_eq!(reqs[3].path, "/api/models/acme/model/tree/main?recursive=false");
}

// 7. Expected: with --progress-ms 0 every chunk reports; lines parse; bytes strictly increase;
//    last progress bytes == 100000 == total; at least 3 progress lines; start comes first, done last.
#[test]
fn progress_lines_are_json_and_increase() {
    let srv = Server::start();
    srv.add_file("/m.bin", sample(100_000));
    srv.throttle(8192, 3);
    let dir = tmp_dir("progress");
    let r = run(
        &["get", "--url", &srv.url("/m.bin"), "--out", s(&dir.join("m.bin")), "--progress-ms", "0"],
        &[],
    );
    assert_eq!(r.code, 0);
    assert_eq!(r.lines[0]["event"], "start");
    assert_eq!(r.lines[0]["total"], 100_000);
    assert_eq!(r.last()["event"], "done");
    let prog: Vec<&Value> = r.lines.iter().filter(|l| l["event"] == "progress").collect();
    assert!(prog.len() >= 3, "{}", prog.len());
    let mut prev = 0u64;
    for p in &prog {
        let b = p["bytes"].as_u64().unwrap();
        assert!(b > prev);
        assert_eq!(p["total"], 100_000);
        assert!(p["speed_bps"].is_u64());
        prev = b;
    }
    assert_eq!(prev, 100_000);
}

// Expected: info via HEAD gives size and accept_ranges true; when HEAD answers 405 the
// Range 0-0 fallback gives the same size from Content-Range; name comes from Content-Disposition.
#[test]
fn info_reads_name_and_size_with_head_or_range_fallback() {
    let srv = Server::start();
    srv.add_file("/dl/a.bin", sample(4321));
    srv.add_file("/dl/b.bin", sample(999));
    srv.no_head("/dl/b.bin");
    srv.add_header("/dl/b.bin", "Content-Disposition", "attachment; filename=\"real name.gguf\"");
    let r = run(&["info", "--url", &srv.url("/dl/a.bin")], &[]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    let l = r.last();
    assert_eq!(l["event"], "info");
    assert_eq!(l["name"], "a.bin");
    assert_eq!(l["size"], 4321);
    assert_eq!(l["accept_ranges"], true);
    assert_eq!(srv.requests()[0].method, "HEAD");

    let r = run(&["info", "--url", &srv.url("/dl/b.bin")], &[]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    let l = r.last();
    assert_eq!(l["size"], 999);
    assert_eq!(l["name"], "real name.gguf");
    assert_eq!(l["accept_ranges"], true);
    let reqs = srv.requests_for("/dl/b.bin");
    assert_eq!(reqs[0].method, "HEAD");
    assert_eq!(reqs[1].method, "GET");
    assert_eq!(reqs[1].range.as_deref(), Some("bytes=0-0"));
}

fn tgz_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, body) in entries {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        let size = format!("{:011o}", body.len());
        h[124..135].copy_from_slice(size.as_bytes());
        h[156] = b'0';
        h[257..262].copy_from_slice(b"ustar");
        tar.extend_from_slice(&h);
        tar.extend_from_slice(body);
        tar.resize(tar.len().div_ceil(512) * 512, 0);
    }
    tar.extend_from_slice(&[0u8; 1024]);
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(&tar).unwrap();
    e.finish().unwrap()
}

// 5b. Expected: harmless .tgz (Pdfium package shape: bin/pdfium.dll) -> files inside with the exact bytes,
//     archive deleted; .tgz with ../kacak.txt -> unsafe_archive and no target folder.
#[test]
fn tgz_is_extracted_and_escape_attempts_are_stopped() {
    let srv = Server::start();
    srv.add_file("/ok.tgz", tgz_bytes(&[("bin/pdfium.dll", b"MZ-fake-dll"), ("LICENSE", b"MIT")]));
    srv.add_file("/evil.tgz", tgz_bytes(&[("fine.txt", b"x"), ("../kacak.txt", b"escaped")]));
    let work = tmp_dir("tgz");
    let dest = work.join("pdfium");
    let r = run(&["get", "--url", &srv.url("/ok.tgz"), "--out", s(&work.join("ok.tgz")), "--extract-to", s(&dest)], &[]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(fs::read(dest.join("bin").join("pdfium.dll")).unwrap(), b"MZ-fake-dll");
    assert_eq!(fs::read(dest.join("LICENSE")).unwrap(), b"MIT");
    assert!(!work.join("ok.tgz").exists());
    let bad = work.join("evil");
    let r = run(&["get", "--url", &srv.url("/evil.tgz"), "--out", s(&work.join("evil.tgz")), "--extract-to", s(&bad)], &[]);
    assert_ne!(r.code, 0);
    assert_eq!(r.last()["code"], "unsafe_archive");
    assert!(!bad.exists());
    assert!(!work.join("kacak.txt").exists());
}
