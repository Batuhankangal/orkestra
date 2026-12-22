import { describe, expect, it } from "vitest";
import { translator } from "./i18n";
import {
  countNodes, elapsedMinutes, elapsedText, findNode, flattenTree, isOpen, nodeState, programText, readCollapsed,
  stateClass, stateKey, statusNotReported, toggleGroup, treeCounts, OPEN_KEY,
} from "./tree";
import type { AgentTree, TreeNode } from "./types";

function node(id: string, extra: Partial<TreeNode> = {}): TreeNode {
  return {
    id, kind: "session", name: id, program: "claude", model: "opus", effort: null, state: "running", doing: null,
    started_at: null, started_at_local: null, opened_by: null, terminal_id: null, helper_id: null, project_id: null,
    pending_approvals: 0, children: [], subagents_reported: true, card: null, ...extra,
  };
}

const tree: AgentTree = {
  han: node("han", { kind: "han", state: "idle", children: [node("han-sub", { kind: "subagent", state: "running" })] }),
  projects: [
    {
      project_id: "p1", name: "Orkestra", path: "C:/p1",
      sessions: [
        node("s1", {
          state: "waiting", pending_approvals: 2,
          children: [node("h1", { kind: "helper", state: "done", children: [node("sa1", { kind: "subagent", state: "running" })] })],
        }),
      ],
    },
    { project_id: "p2", name: "Boş", path: "C:/p2", sessions: [] },
  ],
  unassigned: [node("u1", { state: "error" }), node("u2", { state: "mystery" as never })],
  counts: { running: 9, waiting: 9, total: 9 },
};

class MemoryStore {
  data = new Map<string, string>();
  getItem(key: string) {
    return this.data.get(key) ?? null;
  }
  setItem(key: string, value: string) {
    this.data.set(key, value);
  }
}

describe("tree state", () => {
  it("known states pass through; anything else stays unknown", () => {
    expect(nodeState("running")).toBe("running");
    expect(nodeState("closed")).toBe("closed");
    expect(nodeState("mystery")).toBe("unknown");
    expect(nodeState(undefined)).toBe("unknown");
    expect(nodeState(null)).toBe("unknown");
    expect(stateClass("waiting")).toBe("mark-waiting");
    expect(stateClass(42)).toBe("mark-unknown");
    expect(stateKey("unknown")).toBe("tree.state.unknown");
    expect(stateKey("bogus")).toBe("tree.state.unknown");
  });

  it("every state has a label in both languages", () => {
    for (const lang of ["tr", "en"] as const) {
      const t = translator(lang);
      for (const state of ["running", "waiting", "idle", "done", "error", "closed", "unknown"]) {
        const key = stateKey(state);
        expect(t(key), key).not.toBe(key);
      }
    }
  });
});

describe("tree nesting", () => {
  it("flattens in display order with depth and group", () => {
    const flat = flattenTree(tree).map((item) => `${item.node.id}:${item.depth}:${item.group}`);
    expect(flat).toEqual(["han:0:han", "han-sub:1:han", "s1:0:p1", "h1:1:p1", "sa1:2:p1", "u1:0:", "u2:0:"]);
  });

  it("finds a nested node by id", () => {
    expect(findNode(tree, "sa1")?.kind).toBe("subagent");
    expect(findNode(tree, "nope")).toBeNull();
    expect(findNode(null, "han")).toBeNull();
  });

  it("counts a group with everything nested under it", () => {
    expect(countNodes(tree.projects[0].sessions)).toEqual({ running: 1, waiting: 1, done: 1, total: 3, pending: 2 });
    expect(countNodes(tree.projects[1].sessions)).toEqual({ running: 0, waiting: 0, done: 0, total: 0, pending: 0 });
    // The unknown state is counted in the total but neither as running nor waiting.
    expect(countNodes(tree.unassigned)).toEqual({ running: 0, waiting: 0, done: 0, total: 2, pending: 0 });
  });

  it("whole-tree counts come from the core when present, otherwise counted", () => {
    expect(treeCounts(tree)).toEqual({ running: 9, waiting: 9, total: 9 });
    const noCounts = { ...tree, counts: undefined } as unknown as AgentTree;
    expect(treeCounts(noCounts)).toEqual({ running: 2, waiting: 1, total: 7 });
    expect(treeCounts(null)).toEqual({ running: 0, waiting: 0, total: 0 });
  });

  it("program and model text leaves out empty parts", () => {
    expect(programText({ program: "claude", model: "opus" })).toBe("claude · opus");
    expect(programText({ program: "codex", model: null })).toBe("codex");
    expect(programText({ program: null, model: "" })).toBe("");
  });
});

describe("elapsed text", () => {
  const start = "2026-12-19T10:00:00Z";
  const at = (minutes: number) => Date.parse(start) + minutes * 60000;
  const t = translator("tr");

  it("minutes since start; missing or bad start gives null", () => {
    expect(elapsedMinutes(start, at(0))).toBe(0);
    expect(elapsedMinutes(start, at(75.9))).toBe(75);
    expect(elapsedMinutes(start, at(-5))).toBe(0);
    expect(elapsedMinutes(null, at(5))).toBeNull();
    expect(elapsedMinutes("dün", at(5))).toBeNull();
  });

  it("renders under a minute, minutes, hours and days", () => {
    expect(elapsedText(t, start, at(0.5))).toBe("1 dk'dan az");
    expect(elapsedText(t, start, at(7))).toBe("7 dk");
    expect(elapsedText(t, start, at(125))).toBe("2 sa 5 dk");
    expect(elapsedText(t, start, at(60 * 27))).toBe("1 g 3 sa");
    expect(elapsedText(t, null, at(5))).toBe("");
  });
});

describe("open groups", () => {
  it("groups start open; a toggle is written and read back", () => {
    const store = new MemoryStore();
    let collapsed = readCollapsed(store);
    expect(isOpen(collapsed, "p1")).toBe(true);
    collapsed = toggleGroup(store, collapsed, "p1");
    expect(isOpen(collapsed, "p1")).toBe(false);
    expect(store.getItem(OPEN_KEY)).toBe('["p1"]');
    expect(isOpen(readCollapsed(store), "p1")).toBe(false);
    collapsed = toggleGroup(store, collapsed, "p1");
    expect(isOpen(readCollapsed(store), "p1")).toBe(true);
  });

  it("broken stored value reads as all open", () => {
    const store = new MemoryStore();
    store.setItem(OPEN_KEY, "{bozuk");
    expect(readCollapsed(store).size).toBe(0);
    expect(readCollapsed(null).size).toBe(0);
  });
});

describe("statusNotReported", () => {
  it("says so only for a running agent node without any status text", () => {
    expect(statusNotReported(node("a"))).toBe(true);
    expect(statusNotReported(node("a", { doing: "çalışıyor" }))).toBe(false);
    expect(statusNotReported(node("a", { state: "waiting" }))).toBe(false);
    expect(statusNotReported(node("a", { state: "done" }))).toBe(false);
    expect(statusNotReported(node("a", { kind: "subagent" }))).toBe(false);
    expect(statusNotReported(node("a", { kind: "han" }))).toBe(true);
  });
});
