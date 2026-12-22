// Debates (MIMARI §13.2). The user sees every opinion in every phase; the core decides what an
// agent may see. `debate.changed` carries no text, so the card calls `debate.show`.

import { invoke } from "./core";
import type { EventSource } from "./rooms";
import type { Debate, DebateDivergent, DebatePhase } from "./types";

export async function listDebates(includeDone = true): Promise<Debate[]> {
  const result = await invoke("debate.list", { include_done: includeDone });
  return (result?.debates ?? []) as Debate[];
}

export async function showDebate(debateId: string): Promise<Debate> {
  const result = await invoke("debate.show", { debate_id: debateId });
  return result.debate as Debate;
}

export interface MemberChoice {
  program: string;
}

export interface DebateStartInput {
  question: string;
  members: MemberChoice[];
  rounds: number;
  timeout_minutes: number;
  decider?: "han" | "user";
}

export async function startDebate(input: DebateStartInput): Promise<Debate> {
  const result = await invoke("debate.start", { ...input });
  return result.debate as Debate;
}

export async function stopDebate(debateId: string): Promise<Debate> {
  const result = await invoke("debate.stop", { debate_id: debateId });
  return result.debate as Debate;
}

export interface DecideInput {
  debate_id: string;
  decision: string;
  rationale: string;
  agreed: string[];
  divergent: DebateDivergent[];
  rejected: { member: string; reason: string }[];
}

export async function decideDebate(input: DecideInput): Promise<Debate> {
  const result = await invoke("debate.decide", { ...input });
  return result.debate as Debate;
}

export const MIN_MEMBERS = 2;
export const MAX_MEMBERS = 8;

/** Program counts (name → how many) to the member list; the order follows the program list. */
export function buildMembers(programs: string[], counts: Record<string, number>): MemberChoice[] {
  const members: MemberChoice[] = [];
  for (const program of programs) {
    for (let i = 0; i < (counts[program] ?? 0); i++) members.push({ program });
  }
  return members;
}

export function membersValid(members: MemberChoice[]): boolean {
  return members.length >= MIN_MEMBERS && members.length <= MAX_MEMBERS;
}

/** "name: text" lines to pairs; a line without a colon belongs to no member. */
export function parsePairs(text: string): { name: string; text: string }[] {
  const out: { name: string; text: string }[] = [];
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "") continue;
    const cut = line.indexOf(":");
    if (cut < 0) out.push({ name: "", text: line });
    else out.push({ name: line.slice(0, cut).trim(), text: line.slice(cut + 1).trim() });
  }
  return out;
}

export function parseLines(text: string): string[] {
  return text.split("\n").map((line) => line.trim()).filter((line) => line !== "");
}

export interface DivergentDraft {
  item: string;
  says: string;
}

export function buildDivergent(drafts: DivergentDraft[]): DebateDivergent[] {
  return drafts
    .filter((draft) => draft.item.trim() !== "")
    .map((draft) => ({
      item: draft.item.trim(),
      positions: parsePairs(draft.says).map((pair) => ({ member: pair.name, says: pair.text })),
    }));
}

export function isUserDecision(debate: Debate): boolean {
  return debate.decider === "user" && debate.phase === "decision" && debate.decision === null;
}

export function isLive(debate: Debate): boolean {
  return debate.phase === "opinion" || debate.phase === "rebuttal" || debate.phase === "decision";
}

export function phaseTextKey(phase: DebatePhase) {
  switch (phase) {
    case "opinion": return "debate.phase.opinion" as const;
    case "rebuttal": return "debate.phase.rebuttal" as const;
    case "decision": return "debate.phase.decision" as const;
    case "done": return "debate.phase.done" as const;
    default: return "debate.phase.stopped" as const;
  }
}

export function opinionTextKey(state: "given" | "none" | "pending") {
  if (state === "given") return "debate.opinion.given" as const;
  if (state === "none") return "debate.opinion.none" as const;
  return "debate.opinion.pending" as const;
}

/** Replaces the debate with the same id, or appends it. */
export function upsertDebate(list: Debate[], debate: Debate): Debate[] {
  const at = list.findIndex((item) => item.debate_id === debate.debate_id);
  if (at < 0) return [...list, debate];
  const next = list.slice();
  next[at] = debate;
  return next;
}

export interface DebateEventHandlers {
  onDebate(debate: Debate): void;
  onError?(cause: unknown): void;
}

/** On `debate.changed` the card asks `debate.show` for that debate. */
export function attachDebateEvents(source: EventSource, handlers: DebateEventHandlers): () => void {
  return source.onEvent((event) => {
    if (event.kind !== "debate.changed") return;
    const debateId = event.data?.debate_id;
    if (typeof debateId !== "string") return;
    showDebate(debateId).then(handlers.onDebate, (cause) => handlers.onError?.(cause));
  });
}
