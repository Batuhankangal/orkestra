import { describe, expect, it } from "vitest";
import { installable, installTerminalParams, needsFirstRun, showUpdate, type UpdateStatus } from "./install";
import type { ProgramInfo } from "./types";

const program = (name: string, installed: boolean, command: string | null): ProgramInfo => ({
  name, title: name.toUpperCase(), installed, path: null, version: null, install_url: null, install_command: command, error: null,
});

const status = (version: string | null): UpdateStatus => ({
  current: "0.1.0", available: version ? { version, notes: "" } : null, agents_running: 2, installed: true, installing: false, error: null, last_result: null,
});

describe("first run card", () => {
  it("shows only when no installable agent program is installed", () => {
    expect(needsFirstRun([])).toBe(false);
    expect(needsFirstRun([program("a", false, "x"), program("b", false, "y")])).toBe(true);
    expect(needsFirstRun([program("a", true, "x"), program("b", false, "y")])).toBe(false);
    // Orkestra's own agent has no install command and does not count.
    expect(needsFirstRun([program("own", true, null), program("a", false, "x")])).toBe(true);
    expect(installable([program("own", true, null), program("a", false, "x")]).map((p) => p.name)).toEqual(["a"]);
  });

  it("runs the command in a PowerShell terminal that stays open", () => {
    expect(installTerminalParams(program("a", false, "npm install -g x"))).toEqual({ shell: "powershell", args: ["-NoExit", "-Command", "npm install -g x"], title: "A" });
  });
});

describe("update notice", () => {
  it("shows a newer version until the user postpones that version", () => {
    expect(showUpdate(null, "")).toBe(false);
    expect(showUpdate(status(null), "")).toBe(false);
    expect(showUpdate(status("0.1.1"), "")).toBe(true);
    expect(showUpdate(status("0.1.1"), "0.1.1")).toBe(false);
    expect(showUpdate(status("0.1.2"), "0.1.1")).toBe(true);
  });
});
