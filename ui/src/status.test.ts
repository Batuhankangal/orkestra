import { describe, expect, it } from "vitest";
import { chiefTerminals, elapsedParts, groupByProject, joinStatus, placeHelpers, quotaPercent, summarize, terminalStatus, usageText } from "./status";
import type { Approval, HelperCard, TerminalInfo } from "./types";

function term(over: Partial<TerminalInfo>): TerminalInfo {
  return {
    id: 1, title: "t", program: "p", cwd: "c", project_id: "p1", pid: 1, cols: 80, rows: 24,
    running: true, exit_code: null, agent: null, agent_status: null, created_at_ms: 0, ...over,
  };
}
const approval = (actor: string): Approval => ({ approval_id: actor, command_id: "x", actor, params: {} });

describe("terminalStatus", () => {
  it("prefers the core's fields", () => {
    expect(terminalStatus(term({ state: "waiting", pending_approvals: 2 }), [])).toEqual({ state: "waiting", pending: 2 });
  });
  it("derives done when not running", () => {
    expect(terminalStatus(term({ running: false }), []).state).toBe("done");
  });
  it("derives waiting from an approval of the agent session", () => {
    const list = [approval("agent:s1")];
    expect(terminalStatus(term({ session_id: "s1" }), list)).toEqual({ state: "waiting", pending: 1 });
    expect(terminalStatus(term({ session_id: "s2" }), list)).toEqual({ state: "running", pending: 0 });
    expect(terminalStatus(term({ session_id: null }), list).state).toBe("running");
  });
});

describe("summarize and group", () => {
  it("counts states and approvals per project", () => {
    const all = [
      term({ id: 1 }),
      term({ id: 2, state: "waiting", pending_approvals: 3 }),
      term({ id: 3, running: false }),
      term({ id: 4, project_id: null }),
    ];
    const groups = groupByProject(all);
    expect(summarize(groups.get("p1") ?? [], [])).toEqual({ running: 1, waiting: 1, done: 1, pending: 3 });
    expect(summarize(groups.get("") ?? [], [])).toEqual({ running: 1, waiting: 0, done: 0, pending: 0 });
  });
  it("joins only non-empty parts", () => {
    expect(joinStatus(["bekliyor", null, "", "2 onay"])).toBe("bekliyor · 2 onay");
  });
});

function helper(over: Partial<HelperCard>): HelperCard {
  return {
    helper_id: "h", name: "n", terminal_id: 9, parent_terminal_id: null, parent_state: null, parent_note: null,
    program: "claude", model: null, effort: null, tier: null, state: "running", exit_code: null, elapsed_s: 0,
    eta_min: null, brief: "b", result: "r", project_id: null, agent_status: null, pending_approvals: 0, usage: null, ...over,
  };
}

describe("helper cards", () => {
  it("helper terminals are not terminal cards", () => {
    expect(chiefTerminals([term({ id: 1 }), term({ id: 2, helper_id: "h-1" })]).map((x) => x.id)).toEqual([1]);
  });
  it("a helper sits under its listed chief, else it is loose", () => {
    const chiefs = [term({ id: 1 })];
    const placed = placeHelpers([helper({ helper_id: "a", parent_terminal_id: 1 }), helper({ helper_id: "b", parent_terminal_id: 7 }), helper({ helper_id: "c" })], chiefs);
    expect(placed.byChief.get(1)?.map((x) => x.helper_id)).toEqual(["a"]);
    expect(placed.loose.map((x) => x.helper_id)).toEqual(["b", "c"]);
  });
  it("an agent-terminal approval counts for its card", () => {
    expect(terminalStatus(term({ id: 4 }), [approval("agent:4")])).toEqual({ state: "waiting", pending: 1 });
  });
  it("elapsed, usage and quota texts", () => {
    expect(elapsedParts(3725)).toEqual({ h: 1, m: 2, s: 5 });
    expect(usageText({ processes: 2, memory_mb: 12.34, cpu_percent: 3 })).toBe("12.3 MB · %3.0");
    expect(usageText({ processes: 1, memory_mb: 2, cpu_percent: null })).toBe("2.0 MB");
    expect(usageText(null)).toBe("");
    expect(quotaPercent(null)).toBeNull();
    expect(quotaPercent({ readable: false, reason: "x", source: null })).toBeNull();
    expect(quotaPercent({ readable: true, reason: null, source: "status_line", five_hour: { used_percentage: 23.5 }, seven_day: { used_percentage: 41 } })).toBe(41);
  });
});
