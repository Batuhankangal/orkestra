// Pure card-status logic: terminal state, per-project aggregates, and the one-line status text.

import type { Approval, HelperCard, QuotaInfo, TerminalInfo, TreeUsage } from "./types";

export type TerminalState = "running" | "waiting" | "done";

const STATES: TerminalState[] = ["running", "waiting", "done"];

export interface TerminalStatus {
  state: TerminalState;
  pending: number;
}

/** Uses the core's `state` and `pending_approvals` when present; otherwise derives them. */
export function terminalStatus(terminal: TerminalInfo, approvals: Approval[]): TerminalStatus {
  const own = approvals.filter(
    (item) => item.actor === `agent:${terminal.id}` || (terminal.session_id && item.actor === `agent:${terminal.session_id}`),
  ).length;
  const pending = typeof terminal.pending_approvals === "number" ? terminal.pending_approvals : own;
  let state: TerminalState;
  if (terminal.state && STATES.includes(terminal.state)) state = terminal.state;
  else if (!terminal.running) state = "done";
  else state = own > 0 ? "waiting" : "running";
  return { state, pending };
}

export interface Summary {
  running: number;
  waiting: number;
  done: number;
  pending: number;
}

export function summarize(terminals: TerminalInfo[], approvals: Approval[]): Summary {
  const sum: Summary = { running: 0, waiting: 0, done: 0, pending: 0 };
  for (const terminal of terminals) {
    const status = terminalStatus(terminal, approvals);
    sum[status.state] += 1;
    sum.pending += status.pending;
  }
  return sum;
}

/** Terminals grouped by project id; terminals without a project go under "". */
export function groupByProject(terminals: TerminalInfo[]): Map<string, TerminalInfo[]> {
  const groups = new Map<string, TerminalInfo[]>();
  for (const terminal of terminals) {
    const key = terminal.project_id ?? "";
    const list = groups.get(key);
    if (list) list.push(terminal);
    else groups.set(key, [terminal]);
  }
  return groups;
}

/** Joins the non-empty parts of a status line. */
export function joinStatus(parts: (string | null | undefined | false)[]): string {
  return parts.filter((part): part is string => typeof part === "string" && part.trim() !== "").join(" · ");
}

/** Helper terminals are shown as helper cards, not as terminal cards. */
export function chiefTerminals(terminals: TerminalInfo[]): TerminalInfo[] {
  return terminals.filter((terminal) => !terminal.helper_id);
}

/**
 * Helper cards placed in the sidebar: under their chief's card when the chief is listed,
 * otherwise in the project group (the chief closed or a user opened the helper).
 */
export function placeHelpers(helpers: HelperCard[], chiefs: TerminalInfo[]): { byChief: Map<number, HelperCard[]>; loose: HelperCard[] } {
  const ids = new Set(chiefs.map((terminal) => terminal.id));
  const byChief = new Map<number, HelperCard[]>();
  const loose: HelperCard[] = [];
  for (const helper of helpers) {
    const parent = helper.parent_terminal_id;
    if (parent !== null && ids.has(parent)) {
      const list = byChief.get(parent);
      if (list) list.push(helper);
      else byChief.set(parent, [helper]);
    } else loose.push(helper);
  }
  return { byChief, loose };
}

/** 75 → "1 dk 15 sn" style parts: [minutes, seconds] or [hours, minutes]. */
export function elapsedParts(seconds: number): { h: number; m: number; s: number } {
  const total = Math.max(0, Math.floor(seconds));
  return { h: Math.floor(total / 3600), m: Math.floor((total % 3600) / 60), s: total % 60 };
}

/** "12.5 MB · %3.1" from a tree usage; empty when unknown. */
export function usageText(usage: TreeUsage | null | undefined): string {
  if (!usage) return "";
  const cpu = usage.cpu_percent === null || usage.cpu_percent === undefined ? null : `%${usage.cpu_percent.toFixed(1)}`;
  return joinStatus([`${usage.memory_mb.toFixed(1)} MB`, cpu]);
}

/** Model and effort the process got, e.g. "opus · high". */
export function modelText(item: { model?: string | null; effort?: string | null }): string {
  return joinStatus([item.model, item.effort]);
}

/** The quota number to show: the highest used window, or null when there is no reported value. */
export function quotaPercent(info: QuotaInfo | null): number | null {
  if (!info || !info.readable) return null;
  const values = [info.five_hour?.used_percentage, info.seven_day?.used_percentage].filter(
    (value): value is number => typeof value === "number",
  );
  return values.length ? Math.max(...values) : null;
}
