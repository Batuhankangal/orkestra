// Pure logic for the agent tree (tree.show): state marks, nesting, counts, elapsed text,
// and which project groups are open. No core calls here.

import type { Translate } from "./i18n";
import type { AgentTree, NodeState, TreeNode } from "./types";

export const NODE_STATES: NodeState[] = ["running", "waiting", "asking", "idle", "done", "error", "closed", "unknown"];

/** Any value the core did not define is shown as "unknown"; a state is never guessed. */
export function nodeState(value: unknown): NodeState {
  return typeof value === "string" && (NODE_STATES as string[]).includes(value) ? (value as NodeState) : "unknown";
}

/** CSS class of the state mark. */
export function stateClass(value: unknown): string {
  return `mark-${nodeState(value)}`;
}

/** Text key of the state label. */
export function stateKey(value: unknown): `tree.state.${NodeState}` {
  return `tree.state.${nodeState(value)}`;
}

export interface FlatNode {
  node: TreeNode;
  depth: number;
  /** "han", a project id, or "" for the no-project group. */
  group: string;
}

function walk(nodes: TreeNode[] | null | undefined, depth: number, group: string, out: FlatNode[]): void {
  for (const node of nodes ?? []) {
    out.push({ node, depth, group });
    walk(node.children, depth + 1, group, out);
  }
}

/** Every node of the tree in display order with its nesting depth. */
export function flattenTree(tree: AgentTree | null): FlatNode[] {
  if (!tree) return [];
  const out: FlatNode[] = [];
  if (tree.han) out.push({ node: tree.han, depth: 0, group: "han" });
  walk(tree.han?.children, 1, "han", out);
  for (const project of tree.projects ?? []) walk(project.sessions, 0, project.project_id, out);
  walk(tree.unassigned, 0, "", out);
  return out;
}

export interface GroupCounts {
  running: number;
  waiting: number;
  done: number;
  total: number;
  pending: number;
}

/** Counts of a node list and all nodes nested under it. */
export function countNodes(nodes: TreeNode[] | null | undefined): GroupCounts {
  const sum: GroupCounts = { running: 0, waiting: 0, done: 0, total: 0, pending: 0 };
  const visit = (list: TreeNode[] | null | undefined) => {
    for (const node of list ?? []) {
      sum.total += 1;
      const state = nodeState(node.state);
      if (state === "running") sum.running += 1;
      if (state === "waiting" || state === "asking") sum.waiting += 1;
      if (state === "done") sum.done += 1;
      sum.pending += Math.max(0, node.pending_approvals ?? 0);
      visit(node.children);
    }
  };
  visit(nodes);
  return sum;
}

/** Whole-tree counts: the core's numbers when present, otherwise counted here. */
export function treeCounts(tree: AgentTree | null): { running: number; waiting: number; total: number } {
  if (!tree) return { running: 0, waiting: 0, total: 0 };
  if (tree.counts && typeof tree.counts.total === "number") return tree.counts;
  const all = flattenTree(tree).map((item) => item.node);
  const counted = countNodes(all.map((node) => ({ ...node, children: [] })));
  return { running: counted.running, waiting: counted.waiting, total: counted.total };
}

/** Minutes since start, or null when the start time is missing or unreadable. */
export function elapsedMinutes(startedAt: string | null | undefined, now: number): number | null {
  if (!startedAt) return null;
  const start = Date.parse(startedAt);
  if (Number.isNaN(start)) return null;
  return Math.max(0, Math.floor((now - start) / 60000));
}

/** "1 dk", "2 sa 5 dk", "3 g 4 sa"; empty when the start time is not known. */
export function elapsedText(t: Translate, startedAt: string | null | undefined, now: number): string {
  const minutes = elapsedMinutes(startedAt, now);
  if (minutes === null) return "";
  if (minutes < 1) return t("tree.elapsed_under_minute");
  if (minutes < 60) return t("tree.elapsed_m", { m: minutes });
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return t("tree.elapsed_hm", { h: hours, m: minutes % 60 });
  return t("tree.elapsed_dh", { d: Math.floor(hours / 24), h: hours % 24 });
}

/** "claude · opus" — program and model, empty parts left out. */
/**
 * A running agent node whose program reports nothing about what it does (no status sequence, no
 * title sign, no turn report, no screen text): the node says "not reported" instead of staying
 * empty (gerçek-1, karar 6 and 10). A sub agent has no status of its own.
 */
export function statusNotReported(node: Pick<TreeNode, "kind" | "state" | "doing">): boolean {
  return !node.doing && node.kind !== "subagent" && nodeState(node.state) === "running";
}

export function programText(node: Pick<TreeNode, "program" | "model">): string {
  return [node.program, node.model].filter((part) => typeof part === "string" && part.trim() !== "").join(" · ");
}

// Open state of project groups: stored as the set of collapsed group ids, so a new project starts open.

export const OPEN_KEY = "orkestra.tree.collapsed";

export interface KeyStore {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export function readCollapsed(store: KeyStore | null | undefined): Set<string> {
  try {
    const raw = store?.getItem(OPEN_KEY);
    const list = raw ? JSON.parse(raw) : [];
    return new Set(Array.isArray(list) ? list.filter((item): item is string => typeof item === "string") : []);
  } catch {
    return new Set();
  }
}

export function isOpen(collapsed: Set<string>, groupId: string): boolean {
  return !collapsed.has(groupId);
}

/** Flips one group and writes the new set; returns the new set. */
export function toggleGroup(store: KeyStore | null | undefined, collapsed: Set<string>, groupId: string): Set<string> {
  const next = new Set(collapsed);
  if (next.has(groupId)) next.delete(groupId);
  else next.add(groupId);
  try {
    store?.setItem(OPEN_KEY, JSON.stringify([...next].sort()));
  } catch {
    // Storage full or blocked: the open state lives only in memory.
  }
  return next;
}

/** Finds a node by id anywhere in the tree. */
export function findNode(tree: AgentTree | null, id: string | null): TreeNode | null {
  if (!id) return null;
  return flattenTree(tree).find((item) => item.node.id === id)?.node ?? null;
}
