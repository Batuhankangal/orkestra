// Dar ekran denetimi: opens a URL in headless Microsoft Edge at phone size (390x844) and checks
// over the Chrome DevTools Protocol that
//   - the page has no horizontal overflow (document.documentElement.scrollWidth <= 390),
//   - every approve/deny button ([data-approve], [data-deny]) is at least 44x44 px,
//   - at least one such button was measured (zero measured is a failure, not a pass).
// Waits up to 20 s for [data-tree]. Prints a JSON verdict; exit 0 = pass, 1 = fail, 2 = could not run.
// Node built-ins only (Node 22+ global WebSocket). Edge is closed by its own PID and the temp
// profile folder is deleted in every case.
//
// Usage: node scripts/dar-ekran.mjs <url> [device.json]
//   device.json (optional): a stored device record {device_id,name,scope,key}; it is put into
//   localStorage before the page loads, so the page opens in device mode (a paired phone).

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

const WIDTH = 390;
const HEIGHT = 844;
const MIN_TOUCH = 44;
const TREE_WAIT_MS = 20000;
const EDGE_PATHS = [
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
];

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.unref();
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function getJson(url, timeoutMs) {
  const until = Date.now() + timeoutMs;
  let last;
  while (Date.now() < until) {
    try {
      const response = await fetch(url);
      if (response.ok) return await response.json();
      last = new Error(`HTTP ${response.status}`);
    } catch (cause) {
      last = cause;
    }
    await sleep(200);
  }
  throw new Error(`no answer from ${url}: ${last?.message ?? "timeout"}`);
}

class Cdp {
  constructor(url) {
    this.next = 1;
    this.pending = new Map();
    this.socket = new WebSocket(url);
    this.socket.onmessage = (message) => {
      const data = JSON.parse(String(message.data));
      const entry = data.id !== undefined ? this.pending.get(data.id) : undefined;
      if (!entry) return;
      this.pending.delete(data.id);
      if (data.error) entry.reject(new Error(data.error.message));
      else entry.resolve(data.result);
    };
  }
  open() {
    return new Promise((resolve, reject) => {
      this.socket.onopen = resolve;
      this.socket.onerror = () => reject(new Error("DevTools socket did not open"));
    });
  }
  send(method, params = {}) {
    const id = this.next++;
    this.socket.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      setTimeout(() => {
        if (this.pending.delete(id)) reject(new Error(`${method} timed out`));
      }, 10000);
    });
  }
  async evaluate(expression) {
    const result = await this.send("Runtime.evaluate", { expression, returnByValue: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.text ?? "evaluate failed");
    return result.result.value;
  }
  close() {
    try {
      this.socket.close();
    } catch {
      // already closed
    }
  }
}

const MEASURE = `(() => {
  const buttons = [...document.querySelectorAll("[data-approve], [data-deny]")].map((el) => {
    const box = el.getBoundingClientRect();
    return {
      kind: el.hasAttribute("data-approve") ? "approve" : "deny",
      width: Math.round(box.width * 100) / 100,
      height: Math.round(box.height * 100) / 100,
      text: (el.textContent || "").trim().slice(0, 40),
    };
  });
  return {
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
    buttons,
  };
})()`;

/** Edge processes whose command line names our temp profile folder (to prove the cleanup). */
function edgeLeftovers(profile) {
  const needle = profile.replace(/'/g, "''");
  const result = spawnSync(
    "powershell",
    [
      "-NoProfile", "-Command",
      `@(Get-CimInstance Win32_Process -Filter "Name='msedge.exe'" | Where-Object { $_.CommandLine -like '*${needle}*' }).Count`,
    ],
    { encoding: "utf8" },
  );
  const count = Number.parseInt(String(result.stdout).trim(), 10);
  return Number.isNaN(count) ? null : count;
}

async function main() {
  const url = process.argv[2];
  if (!url) {
    console.log(JSON.stringify({ pass: false, error: "usage: node scripts/dar-ekran.mjs <url>" }));
    return 2;
  }
  const edge = EDGE_PATHS.find((path) => existsSync(path));
  if (!edge) {
    console.log(JSON.stringify({ pass: false, error: "Microsoft Edge not found", looked: EDGE_PATHS }));
    return 2;
  }

  const port = await freePort();
  const profile = mkdtempSync(join(tmpdir(), "orkestra-dar-ekran-"));
  let child = null;
  let cdp = null;
  let verdict;
  try {
    child = spawn(
      edge,
      [
        "--headless=new", `--remote-debugging-port=${port}`, `--window-size=${WIDTH},${HEIGHT}`, `--user-data-dir=${profile}`,
        "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-sync", "about:blank",
      ],
      { stdio: "ignore", windowsHide: true },
    );
    child.on("error", () => undefined);

    await getJson(`http://127.0.0.1:${port}/json/version`, 15000);
    const targets = await getJson(`http://127.0.0.1:${port}/json/list`, 5000);
    const page = targets.find((target) => target.type === "page" && target.webSocketDebuggerUrl);
    if (!page) throw new Error("no page target");

    cdp = new Cdp(page.webSocketDebuggerUrl);
    await cdp.open();
    await cdp.send("Emulation.setDeviceMetricsOverride", { width: WIDTH, height: HEIGHT, deviceScaleFactor: 1, mobile: true });
    await cdp.send("Page.navigate", { url });
    if (process.argv[3]) {
      // Device mode: store the record on the page's own origin, then load the page again.
      const device = JSON.stringify(JSON.parse(readFileSync(process.argv[3], "utf8")));
      const stored = `(() => { localStorage.setItem("orkestra.device", ${JSON.stringify(device)}); return localStorage.getItem("orkestra.device") !== null; })()`;
      const storeUntil = Date.now() + 10000;
      let ok = false;
      while (!ok && Date.now() < storeUntil) {
        try {
          ok = (await cdp.evaluate(`location.origin`)) === new URL(url).origin && (await cdp.evaluate(stored)) === true;
        } catch {
          // page still loading
        }
        if (!ok) await sleep(250);
      }
      if (!ok) throw new Error("could not store the device record");
      await cdp.send("Page.navigate", { url: "about:blank" });
      await cdp.send("Page.navigate", { url });
    }

    const until = Date.now() + TREE_WAIT_MS;
    let treeFound = false;
    while (Date.now() < until) {
      try {
        if (await cdp.evaluate(`!!document.querySelector("[data-tree]")`)) {
          treeFound = true;
          break;
        }
      } catch {
        // page still loading
      }
      await sleep(250);
    }

    const measured = await cdp.evaluate(MEASURE);
    const small = measured.buttons.filter((item) => item.width < MIN_TOUCH || item.height < MIN_TOUCH);
    const reasons = [];
    if (!treeFound) reasons.push("[data-tree] did not appear within 20 s");
    if (measured.scrollWidth > WIDTH) reasons.push(`horizontal overflow: scrollWidth ${measured.scrollWidth} > ${WIDTH}`);
    if (measured.buttons.length === 0) reasons.push("no approve/deny button measured");
    if (small.length > 0) reasons.push(`${small.length} approve/deny button(s) under ${MIN_TOUCH}x${MIN_TOUCH}`);
    verdict = { pass: reasons.length === 0, url, width: WIDTH, treeFound, ...measured, reasons };
  } catch (cause) {
    verdict = { pass: false, url, error: cause instanceof Error ? cause.message : String(cause) };
  } finally {
    // Close Edge: politely over DevTools, then by its own PID (tree), then delete the profile.
    if (cdp) {
      try {
        const browser = await getJson(`http://127.0.0.1:${port}/json/version`, 1000);
        const root = new Cdp(browser.webSocketDebuggerUrl);
        await root.open();
        root.send("Browser.close").catch(() => undefined);
        await sleep(300);
        root.close();
      } catch {
        // fall through to taskkill
      }
      cdp.close();
    }
    if (child && child.pid) {
      const exited = await new Promise((resolve) => {
        if (child.exitCode !== null) return resolve(true);
        const timer = setTimeout(() => resolve(false), 3000);
        child.once("exit", () => {
          clearTimeout(timer);
          resolve(true);
        });
      });
      if (!exited) spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    }
    let leftover = edgeLeftovers(profile);
    if (leftover && child?.pid) {
      spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
      await sleep(500);
      leftover = edgeLeftovers(profile);
    }
    try {
      rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    } catch {
      // reported below
    }
    verdict = { ...verdict, cleanup: { edgeLeft: leftover, profileDeleted: !existsSync(profile) } };
    if (verdict.cleanup.edgeLeft !== 0 || !verdict.cleanup.profileDeleted) verdict.pass = false;
  }
  console.log(JSON.stringify(verdict, null, 2));
  return verdict.pass ? 0 : 1;
}

main().then(
  (code) => process.exit(code),
  (cause) => {
    console.log(JSON.stringify({ pass: false, error: String(cause) }));
    process.exit(2);
  },
);
