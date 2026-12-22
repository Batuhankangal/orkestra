// Uçtan uca sınama (brif orkestra-uc-1, madde 2-7). Olağan `vitest run` koşusuna girmez: `npm run e2e`.
// Oyun açıksa koşmaz. Gerçek çekirdek + kurulu Edge (başsız) + vekil program.
import assert from "node:assert/strict";
import { copyFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { tmpdir } from "node:os";
import { buildDebug, buildUi, countChildren, countProcesses, freePort, gamesRunning, join, listFiles, openPage, openVekil, PDFIUM_DLL, showTerminal, sleep, startBrowser, startCore, UI } from "./harness.mjs";

const sha = (p) => createHash("sha256").update(readFileSync(p)).digest("hex");

const results = [];
const only = process.env.E2E_ONLY;

if (gamesRunning() > 0) {
  console.log("oyun açıktı, koşmadı");
  process.exit(0);
}
if (!process.env.E2E_NO_BUILD) {
  buildDebug();
  buildUi();
}

const edgeBefore = countProcesses(["msedge.exe"]);
const core = await startCore();
const browser = await startBrowser();
const context = await browser.newContext({ permissions: ["clipboard-read", "clipboard-write"], baseURL: core.base });

// Beklenen baytlar (sınamadan ÖNCE yazıldı):
const ESC = "\x1b";
const KEYS = [
  ["Enter", "Enter", "\r"],
  ["Shift+Enter (kitty kapalı)", "Shift+Enter", `${ESC}\r`],
  ["Ctrl+C (seçim yok)", "Control+c", "\x03"],
  ["Alt+a", "Alt+a", `${ESC}a`],
  ["ArrowUp", "ArrowUp", `${ESC}[A`],
  ["ArrowDown", "ArrowDown", `${ESC}[B`],
  ["ArrowRight", "ArrowRight", `${ESC}[C`],
  ["ArrowLeft", "ArrowLeft", `${ESC}[D`],
];

async function scenario(name, fn) {
  if (only && !name.includes(only)) return;
  const started = Date.now();
  try {
    await fn();
    results.push({ name, ok: true });
    console.log(`GEÇTİ  ${name} (${Date.now() - started} ms)`);
  } catch (e) {
    results.push({ name, ok: false, error: String(e?.stack || e) });
    console.log(`DÜŞTÜ  ${name}: ${e?.message || e}`);
  }
}

const sent = (page) => page.evaluate(() => window.__sent.map((s) => s.text));
const clip = (page) => page.evaluate(() => navigator.clipboard.readText());
/** Pano metni koşulu sağlayana dek bekler (waitForFunction vaadi beklemez; bu yüzden elle yoklanır). */
async function clipUntil(page, test, label, ms = 6000) {
  const end = Date.now() + ms;
  let last = "";
  while (Date.now() < end) {
    last = await clip(page);
    if (test(last)) return last;
    await sleep(100);
  }
  throw new Error(`${label}: pano ${JSON.stringify(last)}`);
}

try {
  await scenario("2 ilk açılış ve özellik aç/kapat", async () => {
    const page = await openPage(context, core);
    await page.locator("nav.sidebar").waitFor({ timeout: 20000 });
    // Boş kurulumda yalnız çekirdek ekranları: Terminaller, Fark, Özellikler, Ayarlar.
    const nav = (await page.locator(".sidebar-nav button").allInnerTexts()).map((s) => s.trim());
    assert.deepEqual(nav, ["Terminaller", "Fark", "Özellikler", "Ayarlar"], `nav=${JSON.stringify(nav)}`);
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    const row = page.locator('[data-feature="local_models"]');
    await row.waitFor();
    assert.equal(await row.getAttribute("data-enabled"), "false");
    await row.locator('button[role="switch"]').click();
    await page.locator('[data-feature="local_models"][data-enabled="true"]').waitFor({ timeout: 10000 });
    await page.locator(".sidebar-nav button", { hasText: "Yerel modeller" }).waitFor({ timeout: 10000 });
    await page.locator(".sidebar-nav button", { hasText: "Yerel modeller" }).click();
    await page.locator("section, .local-page, main").filter({ hasText: /motor|model/i }).first().waitFor({ timeout: 10000 });
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    await page.locator('[data-feature="local_models"] button[role="switch"]').click();
    await page.locator('[data-feature="local_models"][data-enabled="false"]').waitFor({ timeout: 10000 });
    assert.equal(await page.locator(".sidebar-nav button", { hasText: "Yerel modeller" }).count(), 0, "kapalı özelliğin menü girişi kaldı");
    await page.close();
  });

  await scenario("3 ajan ağacı", async () => {
    const page = await openPage(context, core);
    await page.locator("[data-tree]").waitFor({ timeout: 20000 });
    const han = page.locator(".node-list.han .node-name");
    await han.waitFor({ timeout: 10000 });
    assert.match(await han.first().innerText(), /Han/);
    assert.match(await page.locator(".node-list.han .node-row").first().getAttribute("class"), /state-closed/, "Han düğümü kapalı olmalı");
    const term = await openVekil(core, "agac", { agent: true });
    const row = page.locator(".node-row", { has: page.locator(".node-name", { hasText: /^Vekil$/ }) }).first();
    await row.waitFor({ timeout: 15000 });
    assert.match(await row.getAttribute("class"), /state-running/, "açılan terminal çalışıyor görünmeli");
    await core.call("terminal.close", { terminal_id: term.id, confirm: true });
    await page.waitForFunction(() => {
      const r = [...document.querySelectorAll(".node-row")].find((x) => /Vekil/.test(x.textContent || ""));
      return !r || !/state-running/.test(r.className);
    }, null, { timeout: 15000 });
    await page.close();
  });

  await scenario("4 tuşlar", async () => {
    const page = await openPage(context, core);
    const term = await openVekil(core, "tus");
    await showTerminal(page, term);
    let at = 0;
    for (const [label, press, want] of KEYS) {
      await page.keyboard.press(press);
      at = await term.expect(want, label, at);
    }
    await term.close();
    await page.close();
  });

  await scenario("4d ek tuşlar", async () => {
    // Beklenenler çalıştırmadan önce yazıldı (xterm'in normal kip dizileri).
    const more = [
      ["Tab", "Tab", "\t"],
      ["Shift+Tab", "Shift+Tab", `${ESC}[Z`],
      ["Escape", "Escape", ESC],
      ["Backspace", "Backspace", "\x7f"],
      ["Delete", "Delete", `${ESC}[3~`],
      ["Home", "Home", `${ESC}[H`],
      ["End", "End", `${ESC}[F`],
      ["PageUp", "PageUp", `${ESC}[5~`],
      ["PageDown", "PageDown", `${ESC}[6~`],
      ["Ctrl+ArrowLeft", "Control+ArrowLeft", `${ESC}[1;5D`],
      ["Ctrl+Enter (kitty kapalı)", "Control+Enter", "\r"],
      ["Ctrl+D", "Control+d", "\x04"],
      ["Ctrl+L", "Control+l", "\x0c"],
      ["Alt+Enter", "Alt+Enter", `${ESC}\r`],
      ["F1", "F1", `${ESC}OP`],
      ["metin é ğ", "KeyA", "a"],
    ];
    const page = await openPage(context, core);
    const term = await openVekil(core, "tus2");
    await showTerminal(page, term);
    let at = 0;
    for (const [label, press, want] of more) {
      await page.keyboard.press(press);
      at = await term.expect(want, label, at);
    }
    await page.keyboard.type("ğü");
    await term.expect(Buffer.from("ğü", "utf8"), "Türkçe harfler", at);
    await term.close();
    await page.close();
  });

  await scenario("4b Shift+Enter kitty açıkken", async () => {
    const page = await openPage(context, core);
    const term = await openVekil(core, "kitty", { print: `${ESC}[>1u` });
    await showTerminal(page, term);
    await page.keyboard.press("Shift+Enter");
    await term.expect(`${ESC}[13;2u`, "Shift+Enter kitty");
    await term.close();
    await page.close();
  });

  await scenario("5 yapıştırma (ayraçsız, ayraçlı, resim)", async () => {
    const page = await openPage(context, core);
    const plain = await openVekil(core, "yap1");
    await showTerminal(page, plain);
    const paste = (text) =>
      page.evaluate((t) => {
        const dt = new DataTransfer();
        dt.setData("text/plain", t);
        document.querySelector(".xterm-helper-textarea").dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
      }, text);
    await paste("a\nb\nc");
    let at = await plain.expect("a\rb\rc", "ayraçsız çok satır");
    // Resim: yerel kipte metin yok ⇒ Ctrl+V baytı (program panoyu kendisi okur).
    await page.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array([137, 80, 78, 71])], "image.png", { type: "image/png" }));
      document.querySelector(".xterm-helper-textarea").dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    at = await plain.expect("\x16", "resim yapıştırma (yerel)", at);
    await plain.close();

    const bracketed = await openVekil(core, "yap2", { print: `${ESC}[?2004h` });
    await showTerminal(page, bracketed);
    await paste("a\nb\nc");
    await bracketed.expect(`${ESC}[200~a\rb\rc${ESC}[201~`, "ayraçlı çok satır");
    await bracketed.close();
    await page.close();
  });

  await scenario("5c gerçek Ctrl+V (metin ve resim panosu)", async () => {
    const page = await openPage(context, core);
    const term = await openVekil(core, "ctrlv");
    await showTerminal(page, term);
    await page.evaluate(() => navigator.clipboard.writeText("x\ny"));
    await page.keyboard.press("Control+v");
    let at = await term.expect("x\ry", "Ctrl+V metin");
    // Panoda yalnız resim: program panoyu kendisi okur; Orkestra yalnız Ctrl+V baytını (0x16) gönderir.
    await page.evaluate(async () => {
      const c = document.createElement("canvas");
      c.width = c.height = 2;
      const blob = await new Promise((r) => c.toBlob(r, "image/png"));
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
    });
    await page.keyboard.press("Control+v");
    await term.expect("\x16", "Ctrl+V resim", at);
    await term.close();
    await page.close();
  });

  await scenario("5b resim yapıştırma (uzak cihaz: yükle ve yol yaz)", async () => {
    // İkinci dinleyici yine yalnız 127.0.0.1'dedir (karar 5: ağa çıkmaz); uzak cihaz kipi böyle kurulur.
    await core.call("settings.set", { key: "remote.port", value: await freePort() });
    const pair = await core.call("device.pair.start", { address: "127.0.0.1" });
    assert.equal(pair.address, "127.0.0.1");
    const resp = await fetch(`${pair.url}v1/invoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ id: "device.pair.claim", params: { code: pair.code, name: "e2e-telefon" } }),
    });
    const claimed = (await resp.json()).result;
    assert.ok(claimed?.key, "eşleştirme anahtarı yok");
    const page = await openPage(context, { ...core, base: pair.url.replace(/\/$/, "") }, { device: { device_id: claimed.device_id, name: claimed.name, scope: claimed.scope, key: claimed.key } });
    const term = await openVekil(core, "yukle");
    await page.locator("[data-tree]").waitFor({ timeout: 20000 });
    await showTerminal(page, term);
    const bytes = [137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3];
    await page.evaluate((b) => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array(b)], "image.png", { type: "image/png" }));
      document.querySelector(".xterm-helper-textarea").dispatchEvent(new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }));
    }, bytes);
    const deadline = Date.now() + 8000;
    let saved = [];
    while (Date.now() < deadline && saved.length === 0) {
      saved = listFiles(join(core.home, "uploads")).filter((p) => p.endsWith("image.png"));
      await sleep(100);
    }
    assert.equal(saved.length, 1, "yüklenen dosya yok");
    assert.deepEqual([...readFileSync(saved[0])], bytes);
    const typed = () => term.read().toString("latin1");
    const d2 = Date.now() + 6000;
    while (Date.now() < d2 && !typed().includes("image.png")) await sleep(100);
    assert.ok(typed().replace(/"/g, "").replace(/\\/g, "/").includes(saved[0].replace(/\\/g, "/")), `yol terminale yazılmadı: ${typed()}`);
    await term.close();
    await page.close();
  });

  await scenario("6 sürükleme, bağlantı, pano", async () => {
    const page = await openPage(context, core);
    const print = `${ESC}]52;c;${Buffer.from("osc52-panoya").toString("base64")}\x07https://example.com/orkestra-e2e ok\r\nkopya-metni-123\r\n`;
    const term = await openVekil(core, "alt", { print });
    // Pano önce boşaltılır: OSC 52 yazımı yoksa sınama düşmeli.
    await page.evaluate(() => navigator.clipboard.writeText("bos"));
    await showTerminal(page, term);
    await page.locator(".xterm-rows", { hasText: "kopya-metni-123" }).waitFor();
    // OSC 52: program panoya yazar.
    await clipUntil(page, (t) => t === "osc52-panoya", "OSC 52 panoya yazmadı");
    // Bağlantı: Ctrl+tık app.open_url çağırır (çağrı yakalanır, tarayıcı açılmaz).
    const pos = await page.evaluate(() => {
      const rows = [...document.querySelectorAll(".xterm-rows > div")];
      const row = rows.find((r) => (r.textContent || "").includes("https://example.com"));
      const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
      let node;
      while ((node = walker.nextNode())) {
        const i = node.textContent.indexOf("https://");
        if (i >= 0) {
          const r = document.createRange();
          r.setStart(node, i + 4);
          r.setEnd(node, i + 5);
          const b = r.getBoundingClientRect();
          return { x: b.x + b.width / 2, y: b.y + b.height / 2 };
        }
      }
      return null;
    });
    assert.ok(pos, "adres satırı bulunamadı");
    await page.mouse.move(pos.x, pos.y);
    await sleep(200);
    await page.keyboard.down("Control");
    await page.mouse.click(pos.x, pos.y);
    await page.keyboard.up("Control");
    await page.waitForFunction(() => (window.__opened || []).length > 0, null, { timeout: 5000 });
    const opened = await page.evaluate(() => window.__opened);
    assert.equal(opened.length, 1);
    assert.ok(opened[0].includes("https://example.com/orkestra-e2e"), opened[0]);
    // Seçili metin: Ctrl+C panoya kopyalar ve programa 0x03 GİTMEZ.
    const rowBox = await page.locator(".xterm-rows > div", { hasText: "kopya-metni-123" }).first().boundingBox();
    await page.mouse.click(rowBox.x + 20, rowBox.y + rowBox.height / 2, { clickCount: 3 });
    await page.evaluate(() => navigator.clipboard.writeText("onceki"));
    await page.keyboard.press("Control+c");
    await clipUntil(page, (t) => t.includes("kopya-metni-123"), "seçim panoya kopyalanmadı");
    // Ctrl+Shift+C de kopyalar.
    await page.evaluate(() => navigator.clipboard.writeText("onceki2"));
    await page.keyboard.press("Control+Shift+C");
    await clipUntil(page, (t) => t.includes("kopya-metni-123"), "seçim panoya kopyalanmadı");
    await sleep(300);
    assert.equal(term.read().length, 0, `seçili kopyalamada programa bayt gitti: ${JSON.stringify(term.read().toString("latin1"))}`);
    // Masaüstü penceresinin sürükleme girişi: yol terminale yazılır.
    const box = await page.locator(".xterm-screen").boundingBox();
    const ratio = await page.evaluate(() => window.devicePixelRatio);
    await page.evaluate(([x, y]) => window.__orkestraDrop(["C:/Temp/a b.txt", "C:/Temp/c.txt"], x, y), [(box.x + box.width / 2) * ratio, (box.y + box.height / 2) * ratio]);
    await term.expect('"C:/Temp/a b.txt" C:/Temp/c.txt', "masaüstü sürükleme");
    // Tarayıcı sürüklemesi: dosya yüklenir, yolu yazılır.
    await page.evaluate(() => {
      const dt = new DataTransfer();
      dt.items.add(new File([new Uint8Array([1, 2, 3])], "surukle.bin", { type: "application/octet-stream" }));
      const target = document.querySelector(".xterm");
      target.dispatchEvent(new DragEvent("dragover", { dataTransfer: dt, bubbles: true, cancelable: true }));
      target.dispatchEvent(new DragEvent("drop", { dataTransfer: dt, bubbles: true, cancelable: true }));
    });
    const d = Date.now() + 8000;
    while (Date.now() < d && !term.read().toString("latin1").includes("surukle.bin")) await sleep(100);
    assert.ok(term.read().toString("latin1").includes("surukle.bin"), "sürüklenen dosyanın yolu yazılmadı");
    assert.ok(listFiles(join(core.home, "uploads")).some((p) => p.endsWith("surukle.bin")));
    await term.close();
    await page.close();
  });

  await scenario("8 kontrol seviyesi (INT-007)", async () => {
    const page = await openPage(context, core, { width: 1280, height: 800 });
    const term = await openVekil(core, "kontrol", { agent: true, program: "kabuk" });
    await page.locator("[data-control-level]").first().waitFor({ timeout: 20000 });
    // Üst çubuktaki anahtar: Kritik'e tıkla, çekirdek de kritik demeli.
    await page.locator(".sidebar-top [data-level=\"kritik\"]").click();
    await page.locator('.sidebar-top [data-control-level="kritik"]').waitFor({ timeout: 8000 });
    assert.equal((await core.call("control.level.get", {})).level, "kritik");
    assert.ok((await page.locator(".sidebar-top .control-description").innerText()).length > 20, "seviye cümlesi yok");
    // Programın araç kancası: orkestra tool-check, ajan terminalinin kimliğiyle.
    let n = 0;
    const exeCli = join(process.cwd(), "..", "target", "debug", "orkestra.exe");
    const hook = async (command) => {
      const tag = `hook${++n}`;
      const inp = join(term.cwd, `${tag}.json`);
      const out = join(term.cwd, `${tag}.out`);
      const fin = join(term.cwd, `${tag}.fin`);
      writeFileSync(inp, JSON.stringify({ session_id: "s", hook_event_name: "PreToolUse", cwd: term.cwd, tool_name: "Bash", tool_input: { command } }));
      await core.call("terminal.write", { terminal_id: term.id, data: `"${exeCli}" tool-check < "${inp}" > "${out}" & echo bitti> "${fin}"\r` });
      return async () => {
        const end = Date.now() + 40000;
        while (Date.now() < end && !existsSync(fin)) await sleep(100);
        assert.ok(existsSync(fin), "tool-check bitmedi");
        return readFileSync(out, "utf8");
      };
    };
    // Kritik olmayan iş sorulmadan geçer (çıktı boş, onay yok).
    assert.equal((await (await hook("ls -la"))()).trim(), "", "kritik olmayan iş çıktı verdi");
    assert.equal((await core.call("approval.list", {})).approvals.length, 0, "kritik olmayan iş onaya düştü");
    // Kritik iş onay listesine düşer; kartta tam komut ve kural görünür; ret → deny.
    const pending = await hook("git push origin main");
    await page.locator("[data-approval-rule]").waitFor({ timeout: 15000 });
    assert.ok((await page.locator("[data-approval-command]").innerText()).includes("git push origin main"));
    assert.ok((await page.locator("[data-approval-rule]").innerText()).toLowerCase().includes("yayin") || (await page.locator("[data-approval-rule]").getAttribute("data-approval-rule")).startsWith("yayin"));
    await page.locator("[data-deny]").first().click();
    assert.ok((await pending()).includes("deny"), "ret deny basmadı");
    // Tam seviyede aynı komut hiç sorulmaz (çalışan oturumda anında).
    await page.locator('.sidebar-top [data-level="tam"]').click();
    await page.locator('.sidebar-top [data-control-level="tam"]').waitFor({ timeout: 8000 });
    assert.equal((await (await hook("git push origin main"))()).trim(), "", "tam seviyede soruldu");
    assert.equal((await core.call("approval.list", {})).approvals.length, 0);
    await core.call("control.level.set", { level: "program", scope: "global" });
    await term.close();
    await page.close();
  });

  await scenario("7 boyut ve dar ekran", async () => {
    const page = await openPage(context, core, { width: 1100, height: 700 });
    const term = await openVekil(core, "boyut", { agent: true });
    await showTerminal(page, term);
    const resizes = async () => (await sent(page)).filter((t) => t.includes('"terminal.resize"')).map((t) => JSON.parse(t).params);
    await page.waitForFunction(() => window.__sent.some((s) => s.text.includes('"terminal.resize"')), null, { timeout: 8000 });
    const first = (await resizes()).at(-1);
    await page.setViewportSize({ width: 800, height: 500 });
    await page.waitForFunction((n) => window.__sent.filter((s) => s.text.includes('"terminal.resize"')).length > n, (await resizes()).length, { timeout: 8000 });
    const second = (await resizes()).at(-1);
    assert.ok(second.cols < first.cols && second.rows < first.rows, `boyut değişmedi: ${JSON.stringify([first, second])}`);
    // Çekirdeğin bildirdiği boyut, arayüzün gönderdiğine eşit.
    const listed = (await core.call("terminal.list", {})).terminals.find((t) => t.id === term.id);
    if (listed && "cols" in listed) assert.deepEqual([listed.cols, listed.rows], [second.cols, second.rows]);
    await page.close();

    const phone = await openPage(context, core, { width: 390, height: 844 });
    await phone.locator(".phone-bar").waitFor({ timeout: 20000 });
    await phone.locator("[data-tree]").waitFor();
    // Telefonda da kontrol seviyesi anahtarı görünür ve tek tıkla çekirdeğin değerini değiştirir.
    const sw = phone.locator('.sidebar-top [data-control-level]');
    await sw.waitFor({ timeout: 10000 });
    await phone.locator('.sidebar-top [data-level="sorar"]').click();
    await phone.locator('.sidebar-top [data-control-level="sorar"]').waitFor({ timeout: 8000 });
    assert.equal((await core.call("control.level.get", {})).level, "sorar");
    await core.call("control.level.set", { level: "program", scope: "global" });
    const overflow = await phone.evaluate(() => document.documentElement.scrollWidth);
    assert.ok(overflow <= 390, `yatay taşma: ${overflow}`);
    await phone.locator(".node-main", { hasText: /Vekil/ }).first().click({ timeout: 15000 });
    await phone.getByRole("button", { name: /terminal/i }).first().click({ timeout: 10000 });
    await phone.locator(".terminal-read").waitFor({ timeout: 10000 });
    await term.close();
    await phone.close();
  });
  await scenario("5 eller: özellik aç, durum, eylem, bırak, kapat", async () => {
    const page = await openPage(context, core);
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    const row = page.locator('[data-feature="hands"]');
    await row.waitFor({ timeout: 20000 });
    // Beklenen: kapalıyken özellik komutları yok, ayar alanı yok.
    assert.equal(await row.getAttribute("data-enabled"), "false");
    assert.equal(await page.locator('[id="setting-hands.stop_key"]').count(), 0, "kapalıyken ayar alanı göründü");
    await assert.rejects(() => core.call("pc.status", {}), "kapalıyken pc.status çalıştı");
    // Aç: satırın altında ayar alanları görünür.
    await row.locator('button[role="switch"]').click();
    await page.locator('[data-feature="hands"][data-enabled="true"]').waitFor({ timeout: 10000 });
    await page.locator('[id="setting-hands.stop_key"]').waitFor({ timeout: 10000 });
    await page.locator('[id="setting-hands.takeover"]').waitFor({ timeout: 5000 });
    // Durum: program ilk eylemde başlar (durum sorusu başlatmaz); ekran görüntüsü; bırak; sonra boşta.
    const status = await core.call("pc.status", {});
    assert.equal(status.state, "stopped", `pc.status=${JSON.stringify(status)}`);
    assert.equal(status.running, false, "durum sorusu programı başlattı");
    const shot = await core.call("pc.screenshot", {});
    assert.ok(shot.image && shot.image.width > 0 && shot.image.height > 0, `pc.screenshot=${JSON.stringify(shot).slice(0, 300)}`);
    await core.call("pc.release", {});
    assert.equal((await core.call("pc.status", {})).state, "idle");
    // Kapat: ayar alanı kaybolur, pc.* komutları kaybolur.
    await page.locator('[id="feature-hands"]').click();
    await page.locator('[data-feature="hands"][data-enabled="false"]').waitFor({ timeout: 10000 });
    assert.equal(await page.locator('[id="setting-hands.stop_key"]').count(), 0, "kapatınca ayar alanı kaldı");
    await assert.rejects(() => core.call("pc.status", {}), "kapatınca pc.status çalışmaya devam etti");
    await assert.rejects(() => core.call("pc.screenshot", {}), "kapatınca pc.screenshot çalışmaya devam etti");
    await page.close();
  });
  await scenario("T tarayıcı kolu: aç, sayfada form doldur, sonucu oku, indir, kapat", async () => {
    const { createServer } = await import("node:http");
    const FORM = `<!doctype html><meta charset="utf-8"><title>Sınama formu</title>
<form id="f"><input id="ad" name="ad"><input id="sehir" name="sehir"><button id="gonder" type="button" onclick="document.getElementById('sonuc').textContent='Merhaba '+document.getElementById('ad').value+' '+document.getElementById('sehir').value">Gönder</button></form>
<p id="sonuc"></p><a id="indir" href="/dosya.txt" download>İndir</a>`;
    const site = createServer((req, res) => {
      if (req.url === "/dosya.txt") {
        res.writeHead(200, { "Content-Type": "text/plain", "Content-Disposition": 'attachment; filename="dosya.txt"' });
        res.end("tarayici-e2e-icerik");
      } else {
        res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
        res.end(FORM);
      }
    });
    await new Promise((r) => site.listen(0, "127.0.0.1", r));
    const url = `http://127.0.0.1:${site.address().port}/`;
    try {
      const page = await openPage(context, core);
      await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
      const row = page.locator('[data-feature="browser"]');
      await row.waitFor({ timeout: 20000 });
      assert.equal(await row.getAttribute("data-enabled"), "false");
      assert.equal(await page.locator('[id="setting-browser.payment_pattern"]').count(), 0, "kapalıyken ayar alanı göründü");
      await assert.rejects(() => core.call("browser.status", {}), "kapalıyken browser.status çalıştı");
      await row.locator('button[role="switch"]').click();
      await page.locator('[data-feature="browser"][data-enabled="true"]').waitFor({ timeout: 10000 });
      await page.locator('[id="setting-browser.payment_pattern"]').waitFor({ timeout: 10000 });
      // Durum sorusu tarayıcıyı başlatmaz.
      assert.equal((await core.call("browser.status", {})).running, false, "durum sorusu tarayıcıyı başlattı");
      await core.call("browser.open", { url });
      const snap = await core.call("browser.snapshot", { interactive_only: true });
      assert.ok(JSON.stringify(snap).includes("Gönder"), `snapshot düğmeyi içermiyor: ${JSON.stringify(snap).slice(0, 300)}`);
      await core.call("browser.fill", { fields: [{ selector: "#ad", value: "Şule" }, { selector: "#sehir", value: "İzmir" }] });
      await core.call("browser.click", { selector: "#gonder" });
      await core.call("browser.wait_for", { text: "Merhaba Şule İzmir", timeout_ms: 8000 });
      const got = await core.call("browser.eval", { expression: "document.getElementById('sonuc').textContent" });
      assert.ok(JSON.stringify(got).includes("Merhaba Şule İzmir"), `eval=${JSON.stringify(got)}`);
      await core.call("browser.click", { selector: "#indir" });
      const dl = await core.call("browser.download.wait", { timeout_ms: 10000 });
      assert.ok(JSON.stringify(dl).includes("dosya"), `indirme=${JSON.stringify(dl)}`);
      const shot = await core.call("browser.screenshot", {});
      assert.ok(shot.image && shot.image.width > 0, `screenshot=${JSON.stringify(shot).slice(0, 200)}`);
      await core.call("browser.close", {});
      assert.equal((await core.call("browser.status", {})).running, false);
      await page.locator('[id="feature-browser"]').click();
      await page.locator('[data-feature="browser"][data-enabled="false"]').waitFor({ timeout: 10000 });
      await assert.rejects(() => core.call("browser.status", {}), "kapatınca browser.status çalışmaya devam etti");
      await page.close();
    } finally {
      site.close();
    }
  });
  await scenario("9 ajan soru sorar, kullanıcı panelden cevaplar (agent_tools)", async () => {
    const page = await openPage(context, core);
    const term = await openVekil(core, "soru", { agent: true, program: "kabuk" });
    const agent = `agent:${term.id}`;
    // Özellik kapalıyken ajan araçları yok.
    await assert.rejects(() => core.call("ask.user", { question: "?" }, agent), "kapalıyken ask.user çalıştı");
    await core.call("feature.enable", { name: "agent_tools" });
    // 1) Seçenekli soru: kart panelde çıkar, ağaçta oturum "soru bekliyor" olur, tıklayınca ajan cevabı alır.
    const first = core.call("ask.user", { question: "Hangi dal?", options: ["ana", "yan"] }, agent);
    await page.locator("[data-ask]").waitFor({ timeout: 15000 });
    assert.ok((await page.locator("[data-ask-question]").innerText()).includes("Hangi dal?"));
    await page.locator(".mark-asking").first().waitFor({ timeout: 15000 });
    await page.locator("[data-ask-line]").first().waitFor({ timeout: 5000 });
    await page.locator('[data-ask-option="yan"]').click();
    const got = await first;
    assert.equal(got.answer, "yan", `cevap=${JSON.stringify(got)}`);
    await page.locator("[data-ask]").waitFor({ state: "detached", timeout: 10000 });
    await page.locator(".mark-asking").first().waitFor({ state: "detached", timeout: 10000 });
    // 2) Serbest metin: yaz, Enter.
    const second = core.call("ask.user", { question: "Adı ne olsun?" }, agent);
    await page.locator("[data-ask-text]").waitFor({ timeout: 15000 });
    await page.locator("[data-ask-text]").fill("deneme-dali");
    await page.locator("[data-ask-text]").press("Enter");
    assert.equal((await second).answer, "deneme-dali");
    // 3) Birden çok seçim.
    const third = core.call("ask.user", { question: "Hangileri?", options: ["a", "b", "c"], multi: true }, agent);
    await page.locator('[data-ask-check="a"]').waitFor({ timeout: 15000 });
    assert.equal(await page.locator("[data-ask-send]").isDisabled(), true, "seçimsiz gönderilebildi");
    await page.locator('[data-ask-check="a"]').check();
    await page.locator('[data-ask-check="c"]').check();
    await page.locator("[data-ask-send]").click();
    assert.deepEqual((await third).answer, ["a", "c"]);
    // 4) Telefon boyutunda kart onay listesiyle birlikte görünür.
    const phone = await openPage(context, core, { width: 390, height: 800 });
    const fourth = core.call("ask.user", { question: "Telefonda mı?", options: ["evet", "hayır"] }, agent);
    await phone.locator("[data-ask]").waitFor({ timeout: 15000 });
    await phone.locator('[data-ask-option="evet"]').click();
    assert.equal((await fourth).answer, "evet");
    await phone.close();
    // 5) Görev satırı: ağaçta "biten/toplam" ve süren görev metni.
    await core.call("task.set", { items: [{ text: "Oku", status: "bitti" }, { text: "Yaz", status: "suruyor" }, { text: "Sına" }] }, agent);
    const line = page.locator("[data-task-line]").first();
    await line.waitFor({ timeout: 15000 });
    assert.equal(await line.getAttribute("data-task-line"), "1/3");
    assert.ok((await line.innerText()).includes("Yaz"), "süren görev metni yok");
    // 6) Özellik kapanınca bekleyen soru iptal olur, kart kalkar.
    const fifth = core.call("ask.user", { question: "Kapanınca?" }, agent);
    await page.locator("[data-ask]").waitFor({ timeout: 15000 });
    await core.call("feature.disable", { name: "agent_tools" });
    await assert.rejects(() => fifth, "özellik kapanınca soru cevapsız döndü");
    await page.locator("[data-ask]").waitFor({ state: "detached", timeout: 10000 });
    await term.close();
    await page.close();
  });
  await scenario("Z zamanlanmış iş: ekle, şimdi koş, geçmişte gör", async () => {
    const page = await openPage(context, core);
    await page.locator("nav.sidebar").waitFor({ timeout: 20000 });
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    const row = page.locator('[data-feature="schedule"]');
    await row.waitFor({ timeout: 20000 });
    assert.equal(await row.getAttribute("data-enabled"), "false");
    // Kapalıyken ekran girişi ve komut yok.
    assert.equal(await page.locator(".sidebar-nav button", { hasText: "Zamanlanmış işler" }).count(), 0, "kapalıyken giriş göründü");
    await assert.rejects(() => core.call("schedule.list", {}), "kapalıyken schedule.list çalıştı");
    await row.locator('button[role="switch"]').click();
    await page.locator('[data-feature="schedule"][data-enabled="true"]').waitFor({ timeout: 10000 });
    const entry = page.locator(".sidebar-nav button", { hasText: "Zamanlanmış işler" });
    await entry.waitFor({ timeout: 10000 });
    await entry.click();
    await page.locator("[data-schedule-page]").waitFor({ timeout: 10000 });
    // Boş ad kaydedilmez ve nedeni söylenir.
    await page.locator("[data-schedule-add]").click();
    await page.locator("[data-schedule-save]").click();
    await page.locator("[data-schedule-error]").waitFor({ timeout: 5000 });
    // Ekle: her 30 dakikada app.info.
    await page.locator("#schedule-name").fill("E2E durum");
    await page.locator("#schedule-command").fill("app.info");
    await page.locator("#schedule-time-value").fill("30");
    await page.locator("[data-schedule-save]").click();
    const job = page.locator("[data-job]").filter({ hasText: "E2E durum" });
    await job.waitFor({ timeout: 10000 });
    assert.ok((await job.innerText()).includes("Her 30 dakikada bir"), await job.innerText());
    assert.equal((await core.call("schedule.list", {})).count, 1);
    // Düzenle: 45 dakika.
    await job.locator('[data-act="edit"]').click();
    await page.locator("#schedule-time-value").fill("45");
    await page.locator("[data-schedule-save]").click();
    await page.locator("[data-job]").filter({ hasText: "Her 45 dakikada bir" }).waitFor({ timeout: 10000 });
    // Şimdi koş, geçmişte gör.
    await page.locator('[data-job] [data-act="run"]').click();
    await page.locator('[data-job] [data-act="history"]').click();
    await page.locator('[data-schedule-history] [data-run-state="tamam"]').waitFor({ timeout: 15000 });
    const history = await core.call("schedule.history", {});
    assert.equal(history.count, 1, JSON.stringify(history));
    assert.equal(history.runs[0].state, "tamam");
    assert.equal(history.runs[0].trigger, "elle");
    // Sil (iki basış) ve özelliği kapat.
    await page.locator('[data-job] [data-act="remove"]').click();
    await page.locator('[data-job] [data-act="remove"]').click();
    await page.locator("[data-job]").waitFor({ state: "detached", timeout: 10000 });
    assert.equal((await core.call("schedule.list", {})).count, 0);
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    await page.locator('[data-feature="schedule"] button[role="switch"]').click();
    await page.locator('[data-feature="schedule"][data-enabled="false"]').waitFor({ timeout: 10000 });
    assert.equal(await page.locator(".sidebar-nav button", { hasText: "Zamanlanmış işler" }).count(), 0, "kapatınca giriş kaldı");
    await assert.rejects(() => core.call("schedule.list", {}), "kapatınca schedule.list çalışmaya devam etti");
    await page.close();
  });
  await scenario("M görsel ve PDF: PDF'i sürükle, iki sayfayı sil, sonucu gör", async () => {
    // Beklenen (koşudan önce yazıldı): 12 sayfalı PDF bırakılınca 12 sayfa kutusu; 3 ve 7 silinince sonuç 10 sayfa,
    // yeni adla girdinin yanında; özgün dosya baytı ve 12 sayfası değişmez; kapatınca giriş ve orkestra-media süreci yok.
    const page = await openPage(context, core);
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    const row = page.locator('[data-feature="media"]');
    await row.waitFor({ timeout: 20000 });
    assert.equal(await row.getAttribute("data-enabled"), "false");
    assert.equal(await page.locator(".sidebar-nav button", { hasText: "Görsel ve PDF" }).count(), 0, "kapalıyken giriş göründü");
    if (!existsSync(PDFIUM_DLL)) {
      // Pdfium yoksa Orkestra'nın kendi indirme yolu (katalog satırı pdfium-win-x64).
      await core.call("feature.enable", { name: "media" });
      const pull = await core.call("image.models.pull", { model: "pdfium-win-x64" });
      const end = Date.now() + 120000;
      let st = null;
      while (Date.now() < end) {
        st = await core.call("image.job.status", { job_id: pull.job_id });
        if (st.state !== "running") break;
        await sleep(500);
      }
      assert.equal(st?.state, "done", `Pdfium indirilemedi: ${JSON.stringify(st)}`);
      await page.locator('[data-feature="media"][data-enabled="true"]').waitFor({ timeout: 10000 });
    } else {
      await row.locator('button[role="switch"]').click();
      await page.locator('[data-feature="media"][data-enabled="true"]').waitFor({ timeout: 10000 });
    }
    const entry = page.locator(".sidebar-nav button", { hasText: "Görsel ve PDF" });
    await entry.waitFor({ timeout: 10000 });
    await entry.click();
    await page.locator("[data-media-page]").waitFor({ timeout: 10000 });
    // Girdi geçici klasörde (sonuç girdinin yanına yazılır; depoya yazılmaz).
    const dir = mkdtempSync(join(tmpdir(), "orkestra-e2e-pdf-"));
    const input = join(dir, "on-iki-sayfa.pdf");
    copyFileSync(join(UI, "e2e", "data", "on-iki-sayfa.pdf"), input);
    const before = sha(input);
    // Masaüstü penceresinin sürükleme girişi: gerçek yol bırakma alanına gelir.
    const box = await page.locator("[data-media-drop]").boundingBox();
    const ratio = await page.evaluate(() => window.devicePixelRatio);
    await page.evaluate(([p, x, y]) => window.__orkestraDrop([p], x, y), [input, (box.x + box.width / 2) * ratio, (box.y + box.height / 2) * ratio]);
    assert.equal(await page.locator("#media-path").inputValue(), input, "bırakılan yol alana yazılmadı");
    const grid = page.locator('[data-pdf-pages="12"]');
    await grid.waitFor({ timeout: 30000 }).catch(async (e) => {
      const err = await page.locator("[data-media-error]").innerText().catch(() => "");
      throw new Error(`12 sayfa görünmedi: ${err || e.message}`);
    });
    assert.equal(await page.locator("[data-page]").count(), 12);
    // Küçük resim şeridi (pdf.render {pages, inline}): her sayfa kutusunda gerçek PNG veri adresli resim.
    const thumbs = page.locator('[data-page] img[src^="data:image/png;base64,"]');
    await page.waitForFunction(() => document.querySelectorAll('[data-page] img[src^="data:image/png;base64,"]').length === 12, null, { timeout: 30000 }).catch(async () => {
      const err = await page.locator("[data-media-error]").innerText().catch(() => "");
      throw new Error(`12 küçük resim görünmedi (${await thumbs.count()} var): ${err}`);
    });
    const thumbSize = await thumbs.first().evaluate((img) => [img.naturalWidth, img.naturalHeight]);
    // Beklenen: 612x792 pt, 36 dpi → 306x396, uzun kenar 160 → 124x160 (306 × 160 / 396 = 123,6).
    assert.deepEqual(thumbSize, [124, 160], `küçük resim boyu ${thumbSize}`);
    // Küçük resme tıklamak sayfayı seçer.
    await page.locator('[data-page="5"] img').click();
    assert.equal(await page.locator('[data-page="5"] input[type="checkbox"]').isChecked(), true, "küçük resme tıklamak sayfayı seçmedi");
    await page.locator('[data-page="5"] img').click();
    assert.equal(await page.locator('[data-page="5"] input[type="checkbox"]').isChecked(), false);
    await page.locator('[data-page="3"] input[type="checkbox"]').check();
    await page.locator('[data-page="7"] input[type="checkbox"]').check();
    // Süreç sayımı denetimi boş geçmesin: açıkken bu çekirdeğin orkestra-media süreci görünür.
    assert.equal(countChildren(core.pid, "orkestra-media.exe"), 1, "açıkken orkestra-media süreci sayılamadı");
    await page.locator('[data-act="delete-pages"]').click();
    const result = page.locator('[data-pdf-result][data-result-pages="10"]');
    await result.waitFor({ timeout: 30000 }).catch(async (e) => {
      const err = await page.locator("[data-media-error]").innerText().catch(() => "");
      throw new Error(`sonuç görünmedi: ${err || e.message}`);
    });
    const text = await result.innerText();
    const out = listFiles(dir).find((p) => p !== input && p.toLowerCase().endsWith(".pdf"));
    assert.ok(out, `sonuç dosyası yok: ${JSON.stringify(listFiles(dir))}`);
    assert.ok(text.includes(out) || text.includes(out.replace(/\\/g, "/")), `ekrandaki yol ${text} ≠ ${out}`);
    assert.equal((await core.call("pdf.info", { input: out })).pages, 10);
    assert.equal(sha(input), before, "özgün dosya değişti");
    assert.equal((await core.call("pdf.info", { input })).pages, 12);
    // Görsel yolu yazılınca "önce" resmi ve maske boyu gelir (`image.preview`).
    const poster = String((await core.call("pdf.render", { input, page: 1, dpi: 36 })).image.path);
    await page.locator("#media-path").fill(poster);
    await page.locator("#media-path").press("Enter");
    const before1 = page.locator('[data-pane="before"] img[data-before-img][src^="data:image/png;base64,"]');
    await before1.waitFor({ timeout: 20000 });
    assert.deepEqual(await before1.evaluate((el) => [el.naturalWidth, el.naturalHeight]), [306, 396], "önce resminin boyu");
    assert.equal(await page.locator("[data-mask] canvas").getAttribute("width"), "306", "maske görselin boyunu almadı");
    // Kapat: giriş kaybolur, komut reddedilir, süreç kalmaz.
    await page.locator(".sidebar-nav button", { hasText: "Özellikler" }).click();
    await page.locator('[data-feature="media"] button[role="switch"]').click();
    await page.locator('[data-feature="media"][data-enabled="false"]').waitFor({ timeout: 10000 });
    assert.equal(await page.locator(".sidebar-nav button", { hasText: "Görsel ve PDF" }).count(), 0, "kapatınca giriş kaldı");
    await assert.rejects(() => core.call("pdf.info", { input }), "kapatınca pdf.info çalıştı");
    const end = Date.now() + 8000;
    while (Date.now() < end && countChildren(core.pid, "orkestra-media.exe") > 0) await sleep(200);
    assert.equal(countChildren(core.pid, "orkestra-media.exe"), 0, "kapatınca orkestra-media kaldı");
    rmSync(dir, { recursive: true, force: true });
    await page.close();
  });

  // Beklenen (koşudan önce yazıldı): kart, kurulu olmayan programın kurulum komutunu aynen gösterir; tek tıkla bir terminal
  // açılır ve komut orada koşar. Komut zararsızdır (yalnız yazı yazar): gerçek bir kurucu HİÇ çalışmaz.
  await scenario("10 ajan programı yokken kart kurulum komutunu gösterir", async () => {
    const command = "Write-Output ('sahte-kurulum-' + (6 * 7))";
    const agentFile = `name = "yok"\ntitle = "Olmayan Ajan"\nprogram = "orkestra-olmayan-program-7"\nargs = []\ninstall_command = ${JSON.stringify(command)}\n`;
    const fresh = await startCore({ agentFiles: { "yok.toml": agentFile } });
    try {
      const page = await openPage(context, fresh);
      const card = page.locator("[data-first-run]");
      await card.waitFor({ timeout: 20000 }).catch(async (e) => {
        const programs = JSON.stringify(await fresh.call("agent.programs", { refresh_path: true }));
        throw new Error(`kart yok: ${e.message}; programlar=${programs}; ekran=${await page.locator("body").innerText()}`);
      });
      assert.equal(await card.locator('[data-program="yok"] code').innerText(), command);
      assert.ok((await card.locator("[data-preset]").count()) >= 1, "hazır düzen düğmesi yok");
      assert.equal((await fresh.call("terminal.list")).terminals.length, 0, "tıklamadan önce terminal açıldı");
      await card.locator('[data-preset="tek-program"]').click();
      await card.locator('p[role="status"]').waitFor({ timeout: 10000 });
      const features = (await fresh.call("feature.list")).features;
      assert.equal(features.find((f) => f.name === "update")?.enabled, true, "tek-program düzeni güncellemeyi açmadı");
      await card.locator('[data-program="yok"] button').click();
      await page.locator(".xterm-rows", { hasText: "sahte-kurulum-42" }).waitFor({ timeout: 20000 });
      const { terminals } = await fresh.call("terminal.list");
      assert.equal(terminals.length, 1);
      await fresh.call("terminal.close", { terminal_id: terminals[0].id, confirm: true });
      await page.close();
    } finally {
      fresh.stop();
    }
  });
} finally {
  await browser.close().catch(() => undefined);
  core.stop();
  await sleep(1500);
}

const left = countProcesses(["orkestrad.exe", "orkestra-vekil.exe", "orkestra-browser.exe", "orkestra-media.exe"]) + Math.max(0, countProcesses(["msedge.exe"]) - edgeBefore);
const failed = results.filter((r) => !r.ok);
console.log(`\nsonuç: ${results.length - failed.length} geçti, ${failed.length} düştü; kalan süreç (orkestrad+vekil+msedge): ${left}`);
for (const f of failed) console.log(`--- ${f.name}\n${f.error}`);
process.exit(failed.length ? 1 : 0);
