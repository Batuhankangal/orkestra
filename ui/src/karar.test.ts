import { beforeEach, describe, expect, it, vi } from "vitest";

// A fake core: every command goes through one recorded function, events come from a fake source.
const calls: { id: string; params: any }[] = [];
let answers: Record<string, (params: any) => any> = {};
vi.mock("./core", () => ({
  invoke: vi.fn(async (id: string, params: any = {}) => {
    calls.push({ id, params });
    const answer = answers[id];
    if (!answer) throw new Error(`no fake answer for ${id}`);
    return answer(params);
  }),
}));

import { attachRoomEvents, lastSeq, mergeMessages, readAfter } from "./rooms";
import { attachDebateEvents, buildDivergent, buildMembers, membersValid, parseLines, parsePairs, startDebate, upsertDebate, decideDebate } from "./debates";
import { attachReviewEvents, openDebateFromGroup } from "./reviews";
import { attachAdvisorEvents, attachAdvisor, detachAdvisor } from "./advisors";
import type { CoreEvent } from "./core";
import type { Debate, ReviewShow, RoomMessage } from "./types";

function fakeSource() {
  const handlers: ((event: CoreEvent) => void)[] = [];
  return {
    onEvent(handler: (event: CoreEvent) => void) {
      handlers.push(handler);
      return () => handlers.splice(handlers.indexOf(handler), 1);
    },
    emit(kind: string, data: any) {
      for (const handler of handlers) handler({ kind, at: "now", data });
    },
  };
}
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));
const message = (seq: number, text = "m"): RoomMessage => ({ seq, room_id: "r1", from: "a", from_terminal: null, to: [], text, file: null, at: "t" });

beforeEach(() => {
  calls.length = 0;
  answers = {};
});

describe("room events", () => {
  it("room.message for the shown room reads only that room, after the newest message held", async () => {
    answers["room.read"] = () => ({ messages: [message(6)], phase: "opinion" });
    const source = fakeSource();
    const got: any[] = [];
    attachRoomEvents(source, {
      selected: () => ({ roomId: "r1", after: 5 }),
      known: () => true,
      onMessages: (roomId, messages, phase) => got.push([roomId, messages.length, phase]),
      onUnread: () => got.push("unread"),
      onUnknownRoom: () => got.push("unknown"),
    });
    source.emit("room.message", { room_id: "r1", seq: 6 });
    await flush();
    expect(calls).toEqual([{ id: "room.read", params: { room_id: "r1", after: 5 } }]);
    expect(got).toEqual([["r1", 1, "opinion"]]);
  });

  it("a message for another known room makes no call, only an unread mark; an unknown room asks for the list", async () => {
    const source = fakeSource();
    const got: string[] = [];
    attachRoomEvents(source, {
      selected: () => ({ roomId: "r1", after: 0 }),
      known: (id) => id === "r2",
      onMessages: () => got.push("messages"),
      onUnread: (id) => got.push(`unread ${id}`),
      onUnknownRoom: () => got.push("unknown"),
    });
    source.emit("room.message", { room_id: "r2" });
    source.emit("room.message", { room_id: "r9" });
    source.emit("debate.changed", { debate_id: "d1" });
    await flush();
    expect(got).toEqual(["unread r2", "unknown"]);
    expect(calls).toEqual([]);
  });

  it("merges messages once per sequence number, oldest first", () => {
    const merged = mergeMessages([message(2, "two"), message(1)], [message(2, "two again"), message(3)]);
    expect(merged.map((item) => item.seq)).toEqual([1, 2, 3]);
    expect(merged[1].text).toBe("two again");
    expect(merged.length).toBeGreaterThan(0);
    expect(lastSeq(merged)).toBe(3);
    expect(lastSeq([])).toBe(0);
  });

  it("readAfter sends the after number", async () => {
    answers["room.read"] = () => ({ messages: [], phase: null });
    await readAfter("r1", 0);
    expect(calls[0]).toEqual({ id: "room.read", params: { room_id: "r1", after: 0 } });
  });
});

const debate = (id: string, phase = "opinion"): Debate =>
  ({ debate_id: id, room_id: "r", question: "q", phase, round: 1, rounds: 1, decider: "user", deadline_at: null, timeout_minutes: 20, started_at: "t", members: [], opinions: [], rebuttals: [], objections: 0, decision: null, decision_file: null }) as Debate;

describe("debate commands and events", () => {
  it("debate.changed calls debate.show for that debate and hands the result on", async () => {
    answers["debate.show"] = (p) => ({ debate: debate(p.debate_id, "rebuttal") });
    const source = fakeSource();
    const got: Debate[] = [];
    attachDebateEvents(source, { onDebate: (item) => got.push(item) });
    source.emit("debate.changed", { debate_id: "d7", phase: "rebuttal" });
    source.emit("room.message", { room_id: "r1" });
    await flush();
    expect(calls).toEqual([{ id: "debate.show", params: { debate_id: "d7" } }]);
    expect(got.map((item) => item.phase)).toEqual(["rebuttal"]);
    expect(upsertDebate(got, debate("d7", "done"))[0].phase).toBe("done");
    expect(upsertDebate(got, debate("d8")).length).toBe(2);
  });

  it("the start form input reaches debate.start unchanged", async () => {
    answers["debate.start"] = () => ({ debate: debate("d1") });
    await startDebate({ question: "Q?", members: buildMembers(["claude", "codex"], { claude: 2, codex: 1 }), rounds: 2, timeout_minutes: 30, decider: "user" });
    expect(calls[0]).toEqual({
      id: "debate.start",
      params: { question: "Q?", members: [{ program: "claude" }, { program: "claude" }, { program: "codex" }], rounds: 2, timeout_minutes: 30, decider: "user" },
    });
  });

  it("members must be 2 to 8", () => {
    const names = ["claude", "codex"];
    expect(membersValid(buildMembers(names, { claude: 1 }))).toBe(false);
    expect(membersValid(buildMembers(names, { claude: 1, codex: 1 }))).toBe(true);
    expect(membersValid(buildMembers(names, { claude: 8 }))).toBe(true);
    expect(membersValid(buildMembers(names, { claude: 5, codex: 4 }))).toBe(false);
  });

  it("the decision form sends divergent items, and the core's refusal reaches the caller with its code", async () => {
    const refusal = Object.assign(new Error("divergent required"), { code: "divergence_required" });
    answers["debate.decide"] = (p) => {
      if (p.divergent.length === 0) throw refusal;
      return { debate: debate("d1", "done"), file: "x.md" };
    };
    const base = { debate_id: "d1", decision: "A", rationale: "r", agreed: parseLines("one\n\n two "), rejected: [] };
    await expect(decideDebate({ ...base, divergent: [] })).rejects.toMatchObject({ code: "divergence_required" });
    const divergent = buildDivergent([{ item: " naming ", says: "claude: keep\ncodex: rename" }, { item: "  ", says: "ignored" }]);
    expect(divergent).toEqual([{ item: "naming", positions: [{ member: "claude", says: "keep" }, { member: "codex", says: "rename" }] }]);
    await decideDebate({ ...base, divergent });
    expect(calls.map((call) => call.id)).toEqual(["debate.decide", "debate.decide"]);
    expect(calls[1].params.agreed).toEqual(["one", "two"]);
    expect(parsePairs("a: b: c\nno colon")).toEqual([{ name: "a", text: "b: c" }, { name: "", text: "no colon" }]);
  });
});

const show = (): ReviewShow =>
  ({
    review: { review_id: "v1" },
    counts: { P0: 0, P1: 1, P2: 0, P3: 0 },
    groups: [],
    divergent: ["g1"],
    reviewers: [],
    parts: [],
    debate_prefill: { g1: { question: "Q about g1", members: [{ program: "claude" }, { program: "codex" }], from_review: { review_id: "v1", group_id: "g1" } } },
  }) as unknown as ReviewShow;

describe("review commands and events", () => {
  it("the debate button input is the core's debate_prefill, sent as debate.start", async () => {
    answers["debate.start"] = () => ({ debate: debate("d2") });
    const started = await openDebateFromGroup(show(), "g1");
    expect(started.debate_id).toBe("d2");
    expect(calls).toEqual([{ id: "debate.start", params: show().debate_prefill.g1 }]);
  });

  it("a group without a prefill makes no call", async () => {
    await expect(openDebateFromGroup(show(), "g2")).rejects.toThrow();
    expect(calls).toEqual([]);
  });

  it("review.changed calls review.show", async () => {
    answers["review.show"] = () => show();
    const source = fakeSource();
    const got: ReviewShow[] = [];
    attachReviewEvents(source, { onReview: (item) => got.push(item) });
    source.emit("review.changed", { review_id: "v1", change: "finding" });
    await flush();
    expect(calls).toEqual([{ id: "review.show", params: { review_id: "v1" } }]);
    expect(got.length).toBe(1);
  });
});

describe("advisor commands and events", () => {
  it("advisor.note for the watched terminal reads the list again; another terminal does not", async () => {
    answers["advisor.list"] = () => ({ advisors: [] });
    const source = fakeSource();
    let lists = 0;
    attachAdvisorEvents(source, 7, () => lists++);
    source.emit("advisor.note", { watched_terminal_id: 8 });
    source.emit("advisor.note", { watched_terminal_id: 7, severity: "concern" });
    await flush();
    expect(calls).toEqual([{ id: "advisor.list", params: { terminal_id: 7 } }]);
    expect(lists).toBe(1);
  });

  it("attach and detach are advisor.attach and advisor.detach", async () => {
    answers["advisor.attach"] = () => ({ advisor: { advisor_id: "a1" } });
    answers["advisor.detach"] = () => ({ advisor: { advisor_id: "a1" } });
    await attachAdvisor(7);
    await attachAdvisor(7, "codex");
    await detachAdvisor("a1");
    expect(calls).toEqual([
      { id: "advisor.attach", params: { terminal_id: 7 } },
      { id: "advisor.attach", params: { terminal_id: 7, program: "codex" } },
      { id: "advisor.detach", params: { advisor_id: "a1" } },
    ]);
  });
});
