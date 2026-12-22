// Paket üretim betiğinin kuru koşusu (scripts/paket.mjs --kuru): adımları ve dosya listesini yazar, derlemez.
import { describe, expect, it } from "vitest";
// @ts-expect-error Node modules; the UI project has no Node type definitions.
import { spawnSync } from "node:child_process";
// @ts-expect-error Same.
import { existsSync, readFileSync } from "node:fs";

declare const process: { execPath: string; cwd(): string };

const root = `${process.cwd()}/..`;
const run = (...args: string[]) => spawnSync(process.execPath, [`${root}/scripts/paket.mjs`, ...args], { cwd: root, encoding: "utf8" });
const EXPECTED = ["orkestra-desktop", "orkestrad", "orkestra", "orkestra-fetch", "orkestra-agent", "orkestra-hands", "orkestra-browser", "orkestra-media"].map((name) => `${name}.exe`);

describe("paket.mjs --kuru", () => {
  it("lists the eight programs, exits 0 and writes nothing", () => {
    const manifest = readFileSync(`${root}/Cargo.toml`, "utf8");
    const hadStaging = existsSync(`${root}/desktop/binaries`);
    const result = run("--kuru", "--json");
    expect(result.status, result.stderr).toBe(0);
    const plan = JSON.parse(result.stdout);
    const names: string[] = plan.programs;
    expect([...names].sort()).toEqual([...EXPECTED].sort());
    expect(readFileSync(`${root}/Cargo.toml`, "utf8")).toBe(manifest);
    expect(existsSync(`${root}/desktop/binaries`)).toBe(hadStaging);
  }, 60000);

  it("rejects a version that is not X.Y.Z", () => {
    expect(run("--kuru", "--surum", "1.2").status).not.toBe(0);
  }, 60000);
});

describe(".github/workflows/paket.yml", () => {
  it("starts only by hand and publishes nothing", () => {
    const text: string = readFileSync(`${root}/.github/workflows/paket.yml`, "utf8").replace(/\r/g, "");
    const events = text.slice(text.indexOf("\non:\n") + 5, text.indexOf("\npermissions:"));
    expect([...events.matchAll(/^  (\w+):/gm)].map((match) => match[1])).toEqual(["workflow_dispatch"]);
    expect(text).toContain("contents: read");
    expect(text).not.toMatch(/gh release|action-gh-release|create-release|tauri-action|git (tag|push)/);
  });
});
