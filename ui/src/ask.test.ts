import { describe, expect, it } from "vitest";
import { addAsk, answerParam, dropAsk, sortAsks, taskLine, toggleChoice } from "./ask";
import { countNodes, nodeState, stateKey, treeCounts } from "./tree";
import type { Ask, TreeNode } from "./types";

const ask = (id: string, at: number, extra: Partial<Ask> = {}): Ask => ({
  ask_id: id, question: "q", options: [], multi: false, terminal_id: 1, session: "s", actor: "agent:1", at: "", at_ms: at, expires_ms: at + 1000, ...extra,
});

describe("task line", () => {
  it("shows done/total and the running task", () => {
    expect(taskLine({ done: 2, total: 5, current: " yaz " })).toEqual({ count: "2/5", current: "yaz" });
  });
  it("is empty without a list or with an empty one", () => {
    expect(taskLine(undefined)).toBeNull();
    expect(taskLine(null)).toBeNull();
    expect(taskLine({ done: 0, total: 0, current: null })).toBeNull();
  });
  it("has no running text when nothing runs", () => {
    expect(taskLine({ done: 5, total: 5, current: null })).toEqual({ count: "5/5", current: "" });
  });
});

describe("question cards", () => {
  it("adds once and keeps the oldest first", () => {
    const list = addAsk(addAsk([], ask("b", 20)), ask("a", 10));
    expect(list.map((a) => a.ask_id)).toEqual(["a", "b"]);
    expect(addAsk(list, ask("a", 10))).toBe(list);
  });
  it("drops by id and ignores an unknown id", () => {
    const list = sortAsks([ask("a", 1), ask("b", 2)]);
    expect(dropAsk(list, "a").map((a) => a.ask_id)).toEqual(["b"]);
    expect(dropAsk(list, "zzz")).toHaveLength(2);
  });
  it("builds the answer: single option, several options, free text", () => {
    expect(answerParam({ options: ["a", "b"], multi: false }, ["b"], "")).toBe("b");
    expect(answerParam({ options: ["a", "b"], multi: true }, ["a", "b"], "")).toEqual(["a", "b"]);
    expect(answerParam({ options: [], multi: false }, [], "  merhaba ")).toBe("merhaba");
  });
  it("is not ready with nothing chosen, a choice that is not an option, or empty text", () => {
    expect(answerParam({ options: ["a"], multi: true }, [], "")).toBeNull();
    expect(answerParam({ options: ["a"], multi: false }, ["x"], "")).toBeNull();
    expect(answerParam({ options: [], multi: false }, [], "   ")).toBeNull();
  });
  it("toggles a choice", () => {
    expect(toggleChoice(["a"], "b")).toEqual(["a", "b"]);
    expect(toggleChoice(["a", "b"], "a")).toEqual(["b"]);
  });
});

describe("asking state in the tree", () => {
  const node = (state: string): TreeNode => ({ id: state, kind: "session", name: state, program: null, model: null, effort: null, state: state as never, doing: null, started_at: null, started_at_local: null, opened_by: null, terminal_id: 1, helper_id: null, project_id: null, pending_approvals: 0, children: [], subagents_reported: true, card: null });
  it("is a known state with its own label", () => {
    expect(nodeState("asking")).toBe("asking");
    expect(stateKey("asking")).toBe("tree.state.asking");
  });
  it("counts as waiting", () => {
    expect(countNodes([node("asking"), node("waiting"), node("running")]).waiting).toBe(2);
    expect(treeCounts(null).waiting).toBe(0);
  });
});
