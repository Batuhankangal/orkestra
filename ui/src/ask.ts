// Pure logic of the agent tools (agent_tools): question cards and the task line of a tree node.

import type { Ask, TreeNode } from "./types";

/** "2/5" and the running task text; null when the session has no task list. */
export function taskLine(tasks: TreeNode["tasks"]): { count: string; current: string } | null {
  if (!tasks || typeof tasks.total !== "number" || tasks.total <= 0) return null;
  return { count: `${Math.max(0, tasks.done)}/${tasks.total}`, current: (tasks.current ?? "").trim() };
}

/** Oldest question first; a list the core sent is never reordered in place. */
export function sortAsks(list: Ask[]): Ask[] {
  return [...list].sort((a, b) => (a.at_ms ?? 0) - (b.at_ms ?? 0));
}

/** Adds an ask unless it is already listed. */
export function addAsk(list: Ask[], ask: Ask): Ask[] {
  return list.some((item) => item.ask_id === ask.ask_id) ? list : sortAsks([...list, ask]);
}

export function dropAsk(list: Ask[], id: unknown): Ask[] {
  return list.filter((item) => item.ask_id !== id);
}

/**
 * The `answer` parameter of ask.answer: the chosen options (a list when several can be chosen, one text otherwise),
 * or the typed text for a question without options. Null while the form is not ready to send.
 */
export function answerParam(ask: Pick<Ask, "options" | "multi">, chosen: string[], text: string): string | string[] | null {
  if (ask.options.length > 0) {
    const valid = chosen.filter((item) => ask.options.includes(item));
    if (valid.length === 0) return null;
    return ask.multi ? valid : valid[0];
  }
  const typed = text.trim();
  return typed ? typed : null;
}

/** Toggles one option of a multi-choice card. */
export function toggleChoice(chosen: string[], option: string): string[] {
  return chosen.includes(option) ? chosen.filter((item) => item !== option) : [...chosen, option];
}
