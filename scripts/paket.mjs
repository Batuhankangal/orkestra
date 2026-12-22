// Windows kurulum paketi, tek komut (MIMARI §16.3):
//   node scripts/paket.mjs [--surum X.Y.Z] [--guncelleme-anahtari <özel anahtar dosyası>]
//                          [--indirme-adresi <latest.json içindeki dosyanın klasör adresi>] [--kuru] [--json]
//
// Adımlar: arayüz derlemesi, lisans metni, bütün programların yayın derlemesi, ek dosyaların hedef adı
// ekiyle kopyalanması, NSIS kurulum paketi (kullanıcı başına, yönetici izni istemez). Sonunda paket
// yolu, bayt sayısı ve sha256 yazılır. Anahtar verilirse imza dosyası ve latest.json da üretilir.
// --kuru: hiçbir şey derlemez ve yazmaz; adımları ve dosya listesini gösterir.
//
// İmza anahtarı: yalnız dosya yolu imza aracına verilir; içeriği okunmaz ve yazdırılmaz. Açık anahtar
// (<dosya>.pub) derlemeye gömülür. Parola TAURI_SIGNING_PRIVATE_KEY_PASSWORD değişkenindedir.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { cargoPath, programs, ROOT, TARGET } from "./lisanslar.mjs";

const REPO = "https://github.com/Batuhankangal/orkestra";
const DESKTOP = join(ROOT, "desktop");
const BINARIES = join(DESKTOP, "binaries");
const UI = join(ROOT, "ui");
const TAURI = join(UI, "node_modules", "@tauri-apps", "cli", "tauri.js");
const NSIS_OUT = join(ROOT, "target", "release", "bundle", "nsis");

function parseArgs(argv) {
  const out = { kuru: false, json: false, surum: null, anahtar: null, adres: null };
  for (let i = 0; i < argv.length; i++) {
    const value = () => {
      const v = argv[++i];
      if (!v || v.startsWith("--")) throw new Error(`${argv[i - 1]} bir değer ister`);
      return v;
    };
    if (argv[i] === "--kuru") out.kuru = true;
    else if (argv[i] === "--json") out.json = true;
    else if (argv[i] === "--surum") out.surum = value();
    else if (argv[i] === "--guncelleme-anahtari") out.anahtar = value();
    else if (argv[i] === "--indirme-adresi") out.adres = value();
    else throw new Error(`bilinmeyen seçenek: ${argv[i]}`);
  }
  if (out.surum && !/^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$/.test(out.surum)) throw new Error(`--surum X.Y.Z biçiminde olmalı: ${out.surum}`);
  return out;
}

export function workspaceVersion(text) {
  const m = text.match(/\[workspace\.package\][^[]*?\nversion = "([^"]+)"/);
  if (!m) throw new Error("Cargo.toml içinde [workspace.package] version yok");
  return m[1];
}

/** Tek sürüm kaynağı: çalışma alanının sürümü. */
export function withVersion(text, version) {
  return text.replace(/(\[workspace\.package\][^[]*?\nversion = ")[^"]+(")/, `$1${version}$2`);
}

/** Paketleme ayarı: ek dosyalar programlar listesinden üretilir; kaynaklar kurulum klasöründeki adlarıyla. */
export function overlay(list) {
  return {
    bundle: {
      externalBin: list.programs.filter((p) => !p.window).map((p) => `binaries/${p.name}`),
      resources: {
        "../agents/*.toml": "agents/",
        "../ui/dist": "ui",
        "binaries/LISANSLAR.txt": "LISANSLAR.txt",
      },
    },
  };
}

export function plan(options) {
  const list = programs();
  const version = options.surum ?? workspaceVersion(readFileSync(join(ROOT, "Cargo.toml"), "utf8"));
  const config = overlay(list);
  const steps = [
    "arayüz derlemesi (ui: vite build)",
    "lisans listesi ve metni (scripts/lisanslar.mjs)",
    `yayın derlemesi: cargo build --release ${list.programs.map((p) => `-p ${p.package}`).join(" ")}`,
    `ek dosyaların kopyalanması: desktop/binaries/<ad>-${TARGET}.exe`,
    "kurulum paketi: tauri build (NSIS, kullanıcı başına)",
  ];
  if (options.anahtar) steps.push("imza (.sig) ve latest.json");
  return {
    version,
    target: TARGET,
    programs: list.programs.map((p) => `${p.name}.exe`),
    resources: Object.values(config.bundle.resources),
    config,
    steps,
  };
}

function run(label, command, args, opts = {}) {
  console.log(`\n== ${label}`);
  const r = spawnSync(command, args, { cwd: ROOT, stdio: "inherit", ...opts });
  if (r.status !== 0) throw new Error(`${label} başarısız (çıkış ${r.status ?? r.error?.message})`);
}

function sha256(file) {
  return createHash("sha256").update(readFileSync(file)).digest("hex");
}

function build(options, p) {
  if (!existsSync(TAURI)) throw new Error("paketleme aracı yok: cd ui && npm install");
  const env = { ...process.env };
  let key = null;
  if (options.anahtar) {
    key = resolve(options.anahtar);
    if (!existsSync(key)) throw new Error(`anahtar dosyası yok: ${key}`);
    if (!existsSync(`${key}.pub`)) throw new Error(`açık anahtar dosyası yok: ${key}.pub`);
    env.ORKESTRA_UPDATE_PUBKEY = readFileSync(`${key}.pub`, "utf8").trim();
  }

  const manifests = [join(ROOT, "Cargo.toml"), join(ROOT, "Cargo.lock")];
  const originals = manifests.map((f) => readFileSync(f));
  let changed = false;
  const restore = () => {
    if (changed) manifests.forEach((f, i) => writeFileSync(f, originals[i]));
    changed = false;
  };
  const onSignal = () => {
    restore();
    process.exit(130);
  };
  process.once("SIGINT", onSignal);
  process.once("SIGTERM", onSignal);
  try {
    if (options.surum) {
      changed = true;
      writeFileSync(manifests[0], withVersion(originals[0].toString("utf8"), options.surum));
      run("sürüm numarası Cargo.lock dosyasına işlenir", cargoPath(), ["update", "--workspace", "--offline"]);
    }
    run("arayüz derlemesi", process.execPath, [join(UI, "node_modules", "vite", "bin", "vite.js"), "build"], { cwd: UI });
    run("lisans listesi", process.execPath, [join(ROOT, "scripts", "lisanslar.mjs")]);
    run("lisans metni", process.execPath, [join(ROOT, "scripts", "lisanslar.mjs"), "--metin", join(BINARIES, "LISANSLAR.txt")]);
    const list = programs();
    run("yayın derlemesi", cargoPath(), ["build", "--release", ...list.programs.flatMap((x) => ["-p", x.package])], { env });
    for (const x of list.programs.filter((x) => !x.window)) {
      copyFileSync(join(ROOT, "target", "release", `${x.name}.exe`), join(BINARIES, `${x.name}-${TARGET}.exe`));
    }
    const config = join(BINARIES, "tauri.paket.json");
    mkdirSync(BINARIES, { recursive: true });
    writeFileSync(config, JSON.stringify(p.config, null, 2));
    rmSync(NSIS_OUT, { recursive: true, force: true });
    run("kurulum paketi", process.execPath, [TAURI, "build", "--config", config], { cwd: DESKTOP, env });

    const setup = readdirSync(NSIS_OUT).find((f) => f.endsWith("-setup.exe"));
    if (!setup) throw new Error(`kurulum dosyası bulunamadı: ${NSIS_OUT}`);
    const installer = join(NSIS_OUT, setup);
    const bytes = readFileSync(installer).length;
    console.log(`\npaket: ${installer}\nbayt: ${bytes}\nsha256: ${sha256(installer)}`);

    if (key) {
      const signEnv = { ...env, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? "" };
      delete signEnv.TAURI_SIGNING_PRIVATE_KEY;
      delete signEnv.TAURI_SIGNING_PRIVATE_KEY_PATH;
      run("imza", process.execPath, [TAURI, "signer", "sign", "-f", key, installer], { env: signEnv, stdio: ["ignore", "ignore", "inherit"] });
      const base = (options.adres ?? `${REPO}/releases/download/v${p.version}`).replace(/\/+$/, "");
      const manifest = {
        version: p.version,
        notes: `Orkestra ${p.version}`,
        pub_date: new Date().toISOString(),
        platforms: { "windows-x86_64": { signature: readFileSync(`${installer}.sig`, "utf8").trim(), url: `${base}/${encodeURIComponent(setup)}` } },
      };
      const latest = join(NSIS_OUT, "latest.json");
      writeFileSync(latest, JSON.stringify(manifest, null, 2));
      console.log(`imza: ${installer}.sig\nlatest.json: ${latest}`);
    }
  } finally {
    restore();
    process.removeListener("SIGINT", onSignal);
    process.removeListener("SIGTERM", onSignal);
  }
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  const p = plan(options);
  if (options.kuru) {
    if (options.json) console.log(JSON.stringify(p, null, 2));
    else {
      console.log(`kuru koşu: Orkestra ${p.version} (${p.target}); hiçbir şey derlenmez ve yazılmaz\n\nadımlar:`);
      p.steps.forEach((s, i) => console.log(`  ${i + 1}. ${s}`));
      console.log(`\nçalışır dosyalar (${p.programs.length}):`);
      p.programs.forEach((f) => console.log(`  ${f}`));
      console.log(`\nkurulum klasörüne giren kaynaklar: ${p.resources.join(", ")}`);
    }
    return;
  }
  build(options, p);
}

if (process.argv[1] && resolve(process.argv[1]) === resolve(import.meta.filename)) {
  try {
    main();
  } catch (e) {
    console.error(`paket: ${e.message}`);
    process.exit(1);
  }
}
