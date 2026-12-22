//! Test stand-in for `sd-server` (stable-diffusion.cpp; adım 6, MIMARI §16.2). It is not an
//! engine: it answers the endpoints Orkestra uses on the address it is given, so the tests can run
//! an image job without a model or a graphics card.
//!
//! Endpoints (shapes from examples/server/api.md): `GET /v1/models`, `GET /sdcpp/v1/capabilities`,
//! `POST /sdcpp/v1/img_gen` (202 + job id), `GET /sdcpp/v1/jobs/{id}` (status, progress in steps,
//! `result.images[].b64_json`), `POST /sdcpp/v1/jobs/{id}/cancel`, `POST /v1/images/edits`
//! (multipart, synchronous).
//!
//! The "edit": every RGB value of the input (`init_image`, else the first `ref_images` item, else
//! the first `image[]` part) becomes 255 − value; with a mask only where the mask is white
//! (first channel ≥ 128) — elsewhere each value moves by 1, as the real engine's decoder does. With
//! a mask and `strength` below 1 (default 0.75) nothing is edited. "Generate": a solid (10, 200, 30)
//! image. The result is `width` x `height` (`size` on the edits endpoint; input and mask are scaled
//! to it); without them it is 512x512 and the input is cut at the top left corner.
//!
//! Behaviour from the environment:
//! - `SAHTE_SD_STEP_MS` (30): time of one step; `sample_params.sample_steps` (4) steps.
//! - `SAHTE_SD_LOAD_MS` (100): `/v1/models` and capabilities answer 503 this long after start.
//! - `SAHTE_SD_CRASH_ONCE`: a marker path; the first `img_gen` while it is missing creates it and
//!   exits with code 3 after writing to standard error.
//! - `SAHTE_SD_NO_IMG_GEN`: `img_gen` answers 404 (the driver falls back to `/v1/images/edits`).
//! - `SAHTE_SD_TAMPER`: a path; every `img_gen` appends `BOZUK` to it (the original file guard's red test).
//! - `SAHTE_SD_PROBE_PORT`: at start the stand-in tries 127.0.0.1:<port> and records whether
//!   something listened (the card sharing test: the language model engine must be gone).
//!
//! `--help` prints `help.txt` next to the program when it exists, else a built-in flag list.
//! Every start and every request is one JSON line in `sd-record.jsonl` next to the program.

// The daemon decodes with it; the stand-in only encodes.
#[allow(dead_code)]
#[path = "../media_png.rs"]
mod media_png;

use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HELP: &str = "usage: sd-server [options]\n  --listen-ip <ip>\n  --listen-port <port>\n  --diffusion-model <path>\n  --vae <path>\n  --llm <path>\n  --llm_vision <path>\n  --clip_l <path>\n  --t5xxl <path>\n  --offload-to-cpu\n  --model-args <args>\n  --weight-residency-ttl <s>\n";

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn env_u64(k: &str, d: u64) -> u64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

struct Rec(PathBuf);
impl Rec {
    fn add(&self, v: Value) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.0) {
            let _ = writeln!(f, "{v}");
        }
    }
}

#[derive(Clone)]
struct Job {
    status: String,
    step: u64,
    total: u64,
    cancel: bool,
    result: Option<String>,
    error: Option<String>,
}

type Jobs = Arc<Mutex<HashMap<String, Job>>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    // needs-runtime.txt beside the program: like a missing DLL, it exits silently unless PATH has a `.runtime` folder.
    let has_runtime = || std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|p| p.to_string_lossy().ends_with(".runtime"));
    if exe_dir.join("needs-runtime.txt").exists() && !has_runtime() {
        std::process::exit(53);
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        match std::fs::read_to_string(exe_dir.join("help.txt")) {
            Ok(t) => print!("{t}"),
            Err(_) => print!("{HELP}"),
        }
        return;
    }
    let rec = Arc::new(Rec(exe_dir.join("sd-record.jsonl")));
    let llama_alive = std::env::var("SAHTE_SD_PROBE_PORT").ok().and_then(|p| p.parse::<u16>().ok()).map(|p| TcpStream::connect_timeout(&([127, 0, 0, 1], p).into(), Duration::from_millis(500)).is_ok());
    rec.add(json!({"event": "start", "args": args, "pid": std::process::id(), "ms": now_ms(), "llama_alive": llama_alive}));
    let ip = arg(&args, "--listen-ip").unwrap_or_else(|| "127.0.0.1".into());
    let port = arg(&args, "--listen-port").unwrap_or_else(|| "1234".into());
    let listener = match TcpListener::bind(format!("{ip}:{port}")) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("bind {ip}:{port}: {e}");
            std::process::exit(2);
        }
    };
    let start = Instant::now();
    let jobs: Jobs = Arc::new(Mutex::new(HashMap::new()));
    let next = Arc::new(Mutex::new(0u64));
    for conn in listener.incoming() {
        let Ok(s) = conn else { continue };
        let (jobs, rec, next) = (jobs.clone(), rec.clone(), next.clone());
        std::thread::spawn(move || {
            let _ = serve(s, start, &jobs, &rec, &next);
        });
    }
}

fn respond(s: &mut TcpStream, code: u16, body: &Value) -> std::io::Result<()> {
    let text = body.to_string();
    let reason = match code {
        200 => "OK",
        202 => "Accepted",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    write!(s, "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len())?;
    s.flush()
}

fn serve(mut s: TcpStream, start: Instant, jobs: &Jobs, rec: &Rec, next: &Mutex<u64>) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
    let mut len = 0usize;
    let mut ctype = String::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
            break;
        }
        let lower = h.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            len = v.trim().parse().unwrap_or(0);
        }
        if lower.starts_with("content-type:") {
            ctype = h["content-type:".len()..].trim().to_string();
        }
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let loaded = start.elapsed() >= Duration::from_millis(env_u64("SAHTE_SD_LOAD_MS", 100));
    match (method.as_str(), path.as_str()) {
        ("GET", "/v1/models") => {
            if !loaded {
                return respond(&mut s, 503, &json!({"error": {"code": "model_not_loaded"}}));
            }
            respond(&mut s, 200, &json!({"data": [{"id": "sd-cpp-local", "object": "model", "owned_by": "local"}]}))
        }
        ("GET", "/sdcpp/v1/capabilities") => {
            if !loaded {
                return respond(&mut s, 503, &json!({"error": {"code": "model_not_loaded"}}));
            }
            respond(&mut s, 200, &json!({"model": {"name": "sahte", "stem": "sahte", "path": ""}, "current_mode": "img_gen", "supported_modes": ["img_gen"], "output_formats": ["png"], "limits": {"min_width": 64, "max_width": 4096, "min_height": 64, "max_height": 4096, "max_batch_count": 1, "max_queue_size": 64}}))
        }
        ("POST", "/sdcpp/v1/img_gen") => {
            if std::env::var_os("SAHTE_SD_NO_IMG_GEN").is_some() {
                return respond(&mut s, 404, &json!({"error": "not found"}));
            }
            let req: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
            if let Some(m) = std::env::var_os("SAHTE_SD_CRASH_ONCE").map(PathBuf::from) {
                if !m.exists() {
                    let _ = std::fs::write(&m, b"1");
                    rec.add(json!({"event": "crash"}));
                    eprintln!("sahte sd-server: crash on purpose");
                    std::process::exit(3);
                }
            }
            if let Some(t) = std::env::var_os("SAHTE_SD_TAMPER") {
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(t) {
                    let _ = f.write_all(b"BOZUK");
                }
            }
            let steps = req.pointer("/sample_params/sample_steps").and_then(Value::as_u64).unwrap_or(4).max(1);
            rec.add(json!({
                "event": "img_gen", "prompt": req["prompt"], "steps": steps, "seed": req["seed"],
                "width": req["width"], "height": req["height"], "strength": req["strength"], "output_format": req["output_format"],
                "init_image": req["init_image"].is_string(), "mask_image": req["mask_image"].is_string(),
                "mask_sha": req["mask_image"].as_str().map(|m| sha_hex(&b64(m))),
                "ref_images": req["ref_images"].as_array().map(|a| a.len()).unwrap_or(0),
                "ref_type": req.pointer("/ref_images/0").and_then(Value::as_str).map(|r| r.split(';').next().unwrap_or("").to_string()),
            }));
            let id = {
                let mut n = next.lock().unwrap();
                *n += 1;
                format!("job_{n}")
            };
            jobs.lock().unwrap().insert(id.clone(), Job { status: "queued".into(), step: 0, total: steps, cancel: false, result: None, error: None });
            let (jobs2, id2) = (jobs.clone(), id.clone());
            std::thread::spawn(move || run_job(&jobs2, &id2, &req, steps));
            respond(&mut s, 202, &json!({"id": id, "kind": "img_gen", "status": "queued", "created": now_ms(), "poll_url": format!("/sdcpp/v1/jobs/{id}")}))
        }
        ("GET", p) if p.starts_with("/sdcpp/v1/jobs/") => {
            let id = &p["/sdcpp/v1/jobs/".len()..];
            let j = jobs.lock().unwrap().get(id).cloned();
            match j {
                None => respond(&mut s, 404, &json!({"error": "no job"})),
                Some(j) => respond(
                    &mut s,
                    200,
                    &json!({
                        "id": id, "kind": "img_gen", "status": j.status,
                        "progress": {"stage": "sampling", "completed": j.step, "total": j.total, "unit": "steps"},
                        "result": j.result.as_ref().map(|b| json!({"output_format": "png", "images": [{"index": 0, "b64_json": b}]})),
                        "error": j.error,
                    }),
                ),
            }
        }
        ("POST", p) if p.starts_with("/sdcpp/v1/jobs/") && p.ends_with("/cancel") => {
            let id = p["/sdcpp/v1/jobs/".len()..p.len() - "/cancel".len()].to_string();
            rec.add(json!({"event": "cancel", "id": id}));
            let mut g = jobs.lock().unwrap();
            match g.get_mut(&id) {
                None => respond(&mut s, 404, &json!({"error": "no job"})),
                Some(j) => {
                    j.cancel = true;
                    let st = j.status.clone();
                    drop(g);
                    respond(&mut s, 200, &json!({"id": id, "status": st, "cancel_requested": true}))
                }
            }
        }
        ("POST", "/v1/images/edits") => {
            let parts = multipart(&ctype, &body);
            let image = parts.iter().find(|(n, _)| n == "image[]" || n == "image").map(|(_, b)| b.clone());
            let mask = parts.iter().find(|(n, _)| n == "mask").map(|(_, b)| b.clone());
            let raw = parts.iter().find(|(n, _)| n == "prompt").map(|(_, b)| String::from_utf8_lossy(b).to_string()).unwrap_or_default();
            let (prompt, extra) = raw.split_once("<sd_cpp_extra_args>").unwrap_or((&raw, ""));
            let extra: Value = serde_json::from_str(extra.trim_end_matches("</sd_cpp_extra_args>")).unwrap_or(Value::Null);
            let size = parts.iter().find(|(n, _)| n == "size").map(|(_, b)| String::from_utf8_lossy(b).to_string());
            let target = size.as_deref().and_then(|s| s.split_once('x')).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            rec.add(json!({"event": "edits", "size": size, "strength": extra["strength"], "prompt": prompt, "image": image.is_some(), "mask_image": mask.is_some(), "mask_sha": mask.as_ref().map(|m| sha_hex(m))}));
            match image.map(|i| edit(&i, mask.as_deref(), target, extra["strength"].as_f64(), false)) {
                Some(Ok(png)) => respond(&mut s, 200, &json!({"created": now_ms() / 1000, "output_format": "png", "data": [{"b64_json": base64::engine::general_purpose::STANDARD.encode(png)}]})),
                Some(Err(e)) => respond(&mut s, 400, &json!({"error": e})),
                None => respond(&mut s, 400, &json!({"error": "image is required"})),
            }
        }
        _ => respond(&mut s, 404, &json!({"error": "not found"})),
    }
}

fn run_job(jobs: &Jobs, id: &str, req: &Value, steps: u64) {
    let step_ms = env_u64("SAHTE_SD_STEP_MS", 30);
    for i in 1..=steps {
        {
            let mut g = jobs.lock().unwrap();
            let j = g.get_mut(id).unwrap();
            if j.cancel {
                j.status = "cancelled".into();
                return;
            }
            j.status = "generating".into();
        }
        std::thread::sleep(Duration::from_millis(step_ms));
        jobs.lock().unwrap().get_mut(id).unwrap().step = i;
    }
    let src = req["init_image"].as_str().or_else(|| req["ref_images"].as_array().and_then(|a| a.first()).and_then(Value::as_str));
    let target = req["width"].as_u64().zip(req["height"].as_u64()).map(|(w, h)| (w as u32, h as u32));
    let out = match src {
        Some(i) => edit(&b64(i), req["mask_image"].as_str().map(b64).as_deref(), target, req["strength"].as_f64(), req["output_format"] == "jpeg"),
        None => {
            let (w, h) = target.unwrap_or((512, 512));
            let px: Vec<u8> = (0..w * h).flat_map(|_| [10u8, 200, 30, 255]).collect();
            media_png::encode(w, h, &px)
        }
    };
    let mut g = jobs.lock().unwrap();
    let j = g.get_mut(id).unwrap();
    if j.cancel {
        j.status = "cancelled".into();
        return;
    }
    match out {
        Ok(png) => {
            j.result = Some(base64::engine::general_purpose::STANDARD.encode(png));
            j.status = "completed".into();
        }
        Err(e) => {
            j.error = Some(e);
            j.status = "failed".into();
        }
    }
}

fn b64(s: &str) -> Vec<u8> {
    let raw = s.split_once("base64,").map(|(_, b)| b).unwrap_or(s);
    base64::engine::general_purpose::STANDARD.decode(raw.trim()).unwrap_or_default()
}

fn sha_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Scales to `target` (nearest), or without one keeps the top left 512x512 (black where the image ends).
fn fit(img: image::RgbaImage, target: Option<(u32, u32)>) -> image::RgbaImage {
    match target {
        Some((w, h)) => image::imageops::resize(&img, w, h, image::imageops::FilterType::Nearest),
        None => image::RgbaImage::from_fn(512, 512, |x, y| *img.get_pixel_checked(x, y).unwrap_or(&image::Rgba([0, 0, 0, 255]))),
    }
}

fn edit(image: &[u8], mask: Option<&[u8]>, target: Option<(u32, u32)>, strength: Option<f64>, jpeg: bool) -> Result<Vec<u8>, String> {
    let load = |b: &[u8]| image::load_from_memory(b).map(|i| i.into_rgba8()).map_err(|e| format!("image: {e}"));
    let img = load(image)?;
    let m = match mask {
        Some(b) => {
            let m = load(b)?;
            if m.dimensions() != img.dimensions() {
                return Err(format!("mask is {:?}, image is {:?}", m.dimensions(), img.dimensions()));
            }
            Some(fit(m, target))
        }
        None => None,
    };
    let mut img = fit(img, target);
    let too_weak = m.is_some() && strength.unwrap_or(0.75) < 1.0;
    for (x, y, p) in img.enumerate_pixels_mut() {
        let white = m.as_ref().is_none_or(|m| m.get_pixel(x, y).0[0] >= 128);
        for c in 0..3 {
            p.0[c] = match (white, too_weak) {
                (true, false) => 255 - p.0[c],
                (true, true) => p.0[c],
                (false, _) => if p.0[c] == 255 { 254 } else { p.0[c] + 1 },
            };
        }
    }
    let (w, h) = img.dimensions();
    if !jpeg {
        return media_png::encode(w, h, img.as_raw());
    }
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img).into_rgb8().write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg).map_err(|e| format!("jpeg: {e}"))?;
    Ok(out)
}

/// Splits a multipart body into (name, bytes) parts.
fn multipart(ctype: &str, body: &[u8]) -> Vec<(String, Vec<u8>)> {
    let Some(b) = ctype.split(';').find_map(|p| p.trim().strip_prefix("boundary=")) else { return Vec::new() };
    let delim = format!("--{}", b.trim_matches('"'));
    let d = delim.as_bytes();
    let mut out = Vec::new();
    let mut at = 0usize;
    let find = |hay: &[u8], from: usize, needle: &[u8]| hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from);
    while let Some(s) = find(body, at, d) {
        let start = s + d.len();
        if body[start..].starts_with(b"--") {
            break;
        }
        let Some(end) = find(body, start, d) else { break };
        let part = &body[start..end];
        let part = part.strip_prefix(b"\r\n").unwrap_or(part);
        let part = part.strip_suffix(b"\r\n").unwrap_or(part);
        if let Some(hend) = find(part, 0, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&part[..hend]).to_string();
            let name = head.split(';').find_map(|p| p.trim().strip_prefix("name=").map(|n| n.trim_matches('"').to_string())).unwrap_or_default();
            out.push((name, part[hend + 4..].to_vec()));
        }
        at = end;
    }
    out
}
