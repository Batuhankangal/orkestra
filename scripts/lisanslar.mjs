// Üçüncü taraf lisans bildirimi (MIMARI §16.3).
//   node scripts/lisanslar.mjs            crates/orkestra-core/registry/licenses.json dosyasını yazar (app.licenses)
//   node scripts/lisanslar.mjs --dogrula  dosya güncel değilse 1 ile çıkar
//   node scripts/lisanslar.mjs --metin <dosya>  paketle giden tam bildirim metnini yazar
// Kapsam: paketteki programların (registry/programs.json) Windows'ta derlemeye giren bağımlılıkları
// (normal ve derleme; sınama bağımlılıkları değil) ve arayüzün çalışma zamanı npm bağımlılıkları.
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
export const TARGET = "x86_64-pc-windows-msvc";
const OUT = join(ROOT, "crates/orkestra-core/registry/licenses.json");

export function cargoPath() {
  if (process.env.CARGO) return process.env.CARGO;
  const home = join(homedir(), ".cargo", "bin", process.platform === "win32" ? "cargo.exe" : "cargo");
  return existsSync(home) ? home : "cargo";
}

export function programs() {
  return JSON.parse(readFileSync(join(ROOT, "crates/orkestra-core/registry/programs.json"), "utf8"));
}

function cargoPackages() {
  const r = spawnSync(cargoPath(), ["metadata", "--format-version", "1", "--filter-platform", TARGET, "--locked"], { cwd: ROOT, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 });
  if (r.status !== 0) throw new Error(`cargo metadata başarısız:\n${r.stderr}`);
  const meta = JSON.parse(r.stdout);
  const byId = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const names = new Set(programs().programs.map((p) => p.package));
  const stack = meta.packages.filter((p) => names.has(p.name) && meta.workspace_members.includes(p.id)).map((p) => p.id);
  const seen = new Set(stack);
  while (stack.length) {
    for (const dep of nodes.get(stack.pop())?.deps ?? []) {
      if (dep.dep_kinds.some((k) => k.kind !== "dev") && !seen.has(dep.pkg)) {
        seen.add(dep.pkg);
        stack.push(dep.pkg);
      }
    }
  }
  return [...seen]
    .filter((id) => !meta.workspace_members.includes(id))
    .map((id) => byId.get(id))
    .map((p) => ({ name: p.name, version: p.version, license: p.license ?? (p.license_file ? `bkz. ${p.license_file}` : "belirtilmemiş"), source: "cargo", dir: dirname(p.manifest_path), repository: p.repository }));
}

function npmPackages() {
  const lock = JSON.parse(readFileSync(join(ROOT, "ui/package-lock.json"), "utf8"));
  return Object.entries(lock.packages)
    .filter(([path, p]) => path.startsWith("node_modules/") && !p.dev && !p.devOptional)
    .map(([path, p]) => {
      const dir = join(ROOT, "ui", path);
      const manifest = existsSync(join(dir, "package.json")) ? JSON.parse(readFileSync(join(dir, "package.json"), "utf8")) : {};
      return { name: path.split("node_modules/").pop(), version: p.version, license: p.license ?? manifest.license ?? "belirtilmemiş", source: "npm", dir, repository: manifest.repository?.url ?? manifest.repository };
    });
}

export function packages() {
  return [...cargoPackages(), ...npmPackages()].sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.version < b.version ? -1 : 1));
}

export function json(list) {
  return "[\n" + list.map(({ name, version, license, source }) => "  " + JSON.stringify({ name, version, license, source })).join(",\n") + "\n]\n";
}

export function noticeText(list) {
  const own = join(ROOT, "LICENSE");
  if (!existsSync(own)) throw new Error(`LICENSE dosyası yok: ${own}`);
  const parts = ["Orkestra", "", readFileSync(own, "utf8").trimEnd(), "", "Orkestra üçüncü taraf lisans bildirimleri / Third party notices", ""];
  for (const p of list) {
    parts.push("=".repeat(78), `${p.name} ${p.version} (${p.source}) - ${p.license}`, "");
    // MPL-2.0: the notice must say where the source code of the package can be obtained.
    if (p.license.includes("MPL-2.0")) {
      const fallback = p.source === "cargo" ? `https://crates.io/crates/${p.name}/${p.version}` : `https://www.npmjs.com/package/${p.name}/v/${p.version}`;
      parts.push(`Kaynak / Source: ${p.repository || fallback}`, "");
    }
    const files = existsSync(p.dir) ? readdirSync(p.dir).filter((f) => /^(license|licence|copying|notice|unlicense)/i.test(f) && statSync(join(p.dir, f)).isFile()).sort() : [];
    for (const f of files) parts.push(`--- ${f} ---`, readFileSync(join(p.dir, f), "utf8").trimEnd(), "");
    if (!files.length) parts.push("(Paket ayrı bir lisans dosyası taşımıyor; yukarıdaki lisans kimliği geçerlidir.)", "");
  }
  return parts.join("\n");
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const args = process.argv.slice(2);
  const list = packages();
  const text = args.indexOf("--metin");
  if (text >= 0) {
    mkdirSync(dirname(args[text + 1]), { recursive: true });
    writeFileSync(args[text + 1], noticeText(list));
  } else if (args.includes("--dogrula")) {
    const now = readFileSync(OUT, "utf8").replace(/\r\n/g, "\n");
    if (now !== json(list)) {
      console.error("licenses.json güncel değil: node scripts/lisanslar.mjs");
      process.exit(1);
    }
  } else {
    writeFileSync(OUT, json(list));
  }
  console.log(`${list.length} paket (${list.filter((p) => p.source === "cargo").length} cargo, ${list.filter((p) => p.source === "npm").length} npm)`);
}
