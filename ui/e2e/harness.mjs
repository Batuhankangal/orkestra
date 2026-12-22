// Uçtan uca düzenek: çekirdeği hata ayıklama derlemesinden boş veri klasörüyle, boş bir portta,
// yalnız 127.0.0.1'de başlatır; kurulu Edge'i başsız açar; vekil programın aldığı baytları okur.
// Yalnız geliştirme aracıdır (playwright-core ui/ içinde devDependency); ürün paketine girmez.
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

export const UI = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const ROOT = resolve(UI, "..");
const DEBUG = join(ROOT, "target", "debug");
export const VEKIL = join(DEBUG, "orkestra-vekil.exe");
/** PDF ajanının sınama için indirdiği Pdfium (bblanchon pdfium-win-x64). */
export const PDFIUM_DLL = join(tmpdir(), "orkestra-test-media", "pdfium", "lib", "bin", "pdfium.dll");
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Oyun açıksa tarayıcılı sınama koşmaz (karar 3). Açık oyun sayısını döndürür. */
export function gamesRunning() {
  const out = spawnSync("tasklist", ["/FO", "CSV", "/NH"], { encoding: "utf8" }).stdout || "";
  return out.split(/\r?\n/).filter((l) => /"(League of Legends|LeagueClient)\.exe"/i.test(l)).length;
}

/** Üst süreci `parentPid` olan, adı verilen süreçlerin sayısı (başka sınamaların aynı adlı süreçleri sayılmaz). */
export function countChildren(parentPid, name) {
  const ps = `(Get-CimInstance Win32_Process -Filter "Name='${name}' AND ParentProcessId=${Number(parentPid)}" | Measure-Object).Count`;
  const out = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", ps], { encoding: "utf8" }).stdout || "";
  return Number(out.trim()) || 0;
}

/** Adı verilen süreçlerin sayısı (temizlik doğrulaması). */
export function countProcesses(names) {
  const out = spawnSync("tasklist", ["/FO", "CSV", "/NH"], { encoding: "utf8" }).stdout || "";
  return out.split(/\r?\n/).filter((l) => names.some((n) => l.toLowerCase().startsWith(`"${n.toLowerCase()}"`))).length;
}

export function freePort() {
  return new Promise((res, rej) => {
    const s = createServer();
    s.unref();
    s.on("error", rej);
    s.listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => res(port));
    });
  });
}

function killTree(pid) {
  if (pid) spawnSync("taskkill", ["/PID", String(pid), "/T", "/F"], { stdio: "ignore" });
}

export function buildDebug() {
  const cargo = process.env.CARGO || "cargo";
  const r = spawnSync(cargo, ["build", "-p", "orkestra-daemon", "-p", "orkestra-cli", "-p", "orkestra-hands", "-p", "orkestra-browser", "-p", "orkestra-media", "-p", "orkestra-fetch", "-j", "4"], { cwd: ROOT, stdio: "inherit" });
  if (r.status !== 0) throw new Error("hata ayıklama derlemesi başarısız");
}

/** Arayüzü kaynaktan derler: sınama `ui/dist` içindeki eski derlemeyi değil bugünkü kaynağı dener. */
export function buildUi() {
  const r = spawnSync(process.execPath, [join(UI, "node_modules", "vite", "bin", "vite.js"), "build"], { cwd: UI, stdio: ["ignore", "ignore", "inherit"] });
  if (r.status !== 0) throw new Error("arayüz derlemesi başarısız");
}

/** Çekirdeği başlatır; { home, port, token, call(id, params), stop() } döndürür. */
/** `agentFiles` ({ dosya adı: metin }) verilirse ajan klasörü depodan kopyalanmaz, yalnız bu dosyalardan oluşur. */
export async function startCore({ agentFiles = null } = {}) {
  const exe = join(DEBUG, "orkestrad.exe");
  if (!existsSync(exe)) throw new Error(`çekirdek derlemesi yok: ${exe}`);
  if (!existsSync(join(UI, "dist", "index.html"))) throw new Error("ui/dist yok: önce `npm run build`");
  const home = mkdtempSync(join(tmpdir(), "orkestra-e2e-home-"));
  const port = await freePort();
  // Ajan tanımları: depodakiler + vekil programı ajan olarak (ağaçta görünsün diye). Depodaki dosyalara yazılmaz.
  const agents = mkdtempSync(join(tmpdir(), "orkestra-e2e-agents-"));
  if (agentFiles) {
    for (const [name, text] of Object.entries(agentFiles)) writeFileSync(join(agents, name), text);
  } else for (const f of readdirSync(join(ROOT, "agents"))) copyFileSync(join(ROOT, "agents", f), join(agents, f));
  if (!agentFiles) writeFileSync(join(agents, "vekil.toml"), `name = "vekil"\ntitle = "Vekil"\nprogram = ${JSON.stringify(VEKIL)}\nargs = []\n`);
  if (!agentFiles) writeFileSync(join(agents, "kabuk.toml"), `name = "kabuk"\ntitle = "Kabuk ajan"\nprogram = "cmd.exe"\nargs = ["/k", "echo kabuk-hazir"]\n\n[launch]\ntool_matcher = "*"\nshell_tools = ["Bash", "PowerShell"]\nfile_write_tools = ["Write", "Edit"]\n`);
  const child = spawn(exe, ["--home", home], {
    cwd: ROOT,
    env: {
      ...process.env,
      ORKESTRA_PORT: String(port),
      ORKESTRA_NO_TRAY: "1",
      ORKESTRA_TEST_NO_BROWSER: "1",
      ORKESTRA_UI_DIR: join(UI, "dist"),
      ORKESTRA_AGENTS_DIR: agents,
      // Eller: sahte arka uç (gerçek fare, klavye ve ekran kullanılmaz); çekirdek orkestra-hands'i bu ortamı miras alarak başlatır.
      ORKESTRA_HANDS_BACKEND: "mock",
      // Tarayıcı kolu: penceresiz, geçici profilli; kullanıcının profiline dokunulmaz (çekirdek `orkestra-browser`ı bu ortamla başlatır).
      ORKESTRA_BROWSER_ARGS: "--headless=new --no-sandbox",
      ORKESTRA_BROWSER_PROFILE: join(home, "e2e-browser-profile"),
      // Görsel ve PDF: PDF ajanının indirdiği Pdfium kitaplığı varsa orkestra-media onu kullanır (yoksa senaryo
      // Orkestra'nın kendi indirme yolunu, image.models.pull pdfium-win-x64, dener).
      ...(existsSync(PDFIUM_DLL) ? { ORKESTRA_PDFIUM: PDFIUM_DLL } : {}),
    },
    stdio: ["ignore", "ignore", "pipe"],
    windowsHide: true,
  });
  let stderr = "";
  child.stderr.on("data", (d) => (stderr += d));
  const deadline = Date.now() + 30000;
  let info = null;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) throw new Error(`çekirdek çıktı (${child.exitCode}): ${stderr}`);
    try {
      info = JSON.parse(readFileSync(join(home, "daemon.json"), "utf8"));
      if (info.port) break;
    } catch {}
    await sleep(100);
  }
  if (!info) throw new Error(`çekirdek açılmadı: ${stderr}`);
  const token = readFileSync(join(home, "token"), "utf8").trim();
  const base = `http://127.0.0.1:${info.port}`;
  // `actor` (örn. "agent:3") verilirse çağrı o ajan oturumunun kimliğiyle gider; yoksa jeton sahibinin kimliğiyle.
  const call = async (id, params = {}, actor = undefined) => {
    const r = await fetch(`${base}/v1/invoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
      body: JSON.stringify(actor ? { id, params, actor } : { id, params }),
    });
    const j = await r.json();
    if (!j.ok) throw new Error(`${id}: ${j.error?.code} ${j.error?.message}`);
    return j.result;
  };
  return {
    home,
    pid: child.pid,
    port: info.port,
    base,
    token,
    call,
    stop() {
      killTree(child.pid);
      for (const d of [home, agents]) {
        try {
          rmSync(d, { recursive: true, force: true });
        } catch {}
      }
    },
  };
}

/** Kurulu Edge'i başsız açar (indirme yok). */
export async function startBrowser() {
  const browser = await chromium.launch({ channel: "msedge", headless: true });
  return browser;
}

/** WebSocket gönderilerini kaydeden betik: app.open_url çağrısı yakalanır ve çekirdeğe GİTMEZ. */
export const SPY = `
(() => {
  window.__sent = [];
  const send = WebSocket.prototype.send;
  WebSocket.prototype.send = function (data) {
    if (typeof data === "string") {
      let msg = null;
      try { msg = JSON.parse(data); } catch {}
      const id = msg && (msg.id || msg.cmd || msg.command);
      window.__sent.push({ text: data });
      if (data.includes('"app.open_url"')) { window.__opened = (window.__opened || []).concat(data); return; }
    }
    return send.call(this, data);
  };
})();
`;

/** Sayfayı açar (masaüstü kipi: belirteç adres çubuğunda). */
export async function openPage(context, core, { width = 1280, height = 800, device = null } = {}) {
  const page = await context.newPage();
  await page.setViewportSize({ width, height });
  await page.addInitScript(SPY);
  if (device) await page.addInitScript((d) => localStorage.setItem("orkestra.device", JSON.stringify(d)), device);
  await page.goto(device ? `${core.base}/` : `${core.base}/#token=${encodeURIComponent(core.token)}`);
  return page;
}

/** Vekil programla terminal açar; girdiyi okuyan yardımcılar döndürür. */
export async function openVekil(core, name, { print = null, args = [], agent = false, program = "vekil" } = {}) {
  const cwd = mkdtempSync(join(tmpdir(), `orkestra-e2e-${name}-`));
  if (print !== null) writeFileSync(join(cwd, "vekil-print.bin"), print);
  const { terminal } = agent ? await core.call("agent.launch", { program, cwd }) : await core.call("terminal.open", { program: VEKIL, cwd, args });
  const input = join(cwd, "vekil-out", "input.bin");
  return {
    id: terminal.id,
    cwd,
    read: () => (existsSync(input) ? readFileSync(input) : Buffer.alloc(0)),
    /** Girdi tam beklenen baytlara eşit olana dek bekler; sonra kısa süre ek bayt gelmediğini doğrular. */
    async expect(expected, label, from = 0) {
      const want = Buffer.isBuffer(expected) ? expected : Buffer.from(expected, "latin1");
      const deadline = Date.now() + 6000;
      while (Date.now() < deadline && this.read().length < from + want.length) await sleep(50);
      await sleep(300);
      const got = this.read().subarray(from);
      if (!got.equals(want)) throw new Error(`${label}: beklenen ${JSON.stringify(want.toString("latin1"))} gelen ${JSON.stringify(got.toString("latin1"))}`);
      return from + want.length;
    },
    async close() {
      await core.call("terminal.close", { terminal_id: terminal.id, confirm: true }).catch(() => undefined);
      try {
        rmSync(cwd, { recursive: true, force: true });
      } catch {}
    },
  };
}

/** Terminal sekmesini seçer ve vekil açılış satırı görünene dek bekler. */
export async function showTerminal(page, term) {
  await page.locator(`#tab-${term.id}`).click({ timeout: 15000 });
  await page.locator(".xterm-rows", { hasText: "vekil-hazir" }).waitFor({ timeout: 15000 });
  await page.locator(".xterm-helper-textarea").focus();
}

export function listFiles(dir) {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) out.push(...listFiles(p));
    else out.push(p);
  }
  return out;
}

export { mkdirSync, writeFileSync, join, tmpdir };
