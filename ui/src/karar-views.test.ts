import { createElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const calls: { id: string; params: any }[] = [];
vi.mock("./core", () => ({
  invoke: vi.fn(async (id: string, params: any = {}) => {
    calls.push({ id, params });
    return { debate: { debate_id: "d9" } };
  }),
}));

import { translator } from "./i18n";
import AdvisorNotesModule, { AdvisorListView } from "./components/AdvisorNotes";
import DebateView from "./components/DebateView";
import ReviewView from "./components/ReviewView";
import { MessageList } from "./components/RoomPanel";
import type { Advisor, Debate, ReviewShow, RoomMessage } from "./types";

void AdvisorNotesModule;
const t = translator("tr");
const en = translator("en");

// Walks a returned element tree (host elements only) and collects the elements a test asks for.
function find(node: ReactNode, test: (element: ReactElement<any>) => boolean, found: ReactElement<any>[] = []): ReactElement<any>[] {
  if (Array.isArray(node)) node.forEach((child) => find(child, test, found));
  else if (node && typeof node === "object" && "props" in node) {
    const element = node as ReactElement<any>;
    if (test(element)) found.push(element);
    find(element.props.children, test, found);
  }
  return found;
}

beforeEach(() => {
  calls.length = 0;
});

const baseDebate = (patch: Partial<Debate>): Debate =>
  ({
    debate_id: "d1", room_id: "r1", question: "Hangi veritabanı?", phase: "opinion", round: 1, rounds: 1, decider: "user",
    deadline_at: null, timeout_minutes: 20, started_at: "t", members: [], opinions: [], rebuttals: [], objections: 0,
    decision: null, decision_file: null, ...patch,
  }) as Debate;

describe("debate card", () => {
  const phase1 = baseDebate({
    members: [
      { name: "claude-1", program: "claude", model: "opus", effort: null, terminal_id: 3, started_at: "t", state: "running", opinion: "given" },
      { name: "codex-1", program: "codex", model: null, effort: null, terminal_id: 4, started_at: "t", state: "running", opinion: "given" },
      { name: "gemini-1", program: "gemini", model: null, effort: null, terminal_id: 5, started_at: "t", state: "running", opinion: "pending" },
    ],
    opinions: [
      { member: "claude-1", proposal: "ISARET-ALFA", rationale: "r1", simplest_path: "s1", risk: "k1" },
      { member: "codex-1", proposal: "ISARET-BETA", rationale: "r2", simplest_path: "s2", risk: "k2" },
      { member: "gemini-1", missing: true },
    ],
  });

  it("in phase 1 the user sees every opinion, the missing one marked, and each member's state", () => {
    const html = renderToStaticMarkup(createElement(DebateView, { t, debate: phase1 }));
    expect(html).toContain("ISARET-ALFA");
    expect(html).toContain("ISARET-BETA");
    expect(html).toContain("Aşama 1: görüş");
    expect(html).toContain("görüş verdi");
    expect(html).toContain("görüş bekleniyor");
    expect(html).toContain("görüş vermedi");
    expect(html).toContain("En basit yol");
  });

  it("the decision shows divergent items prominently with positions, plus agreed and rejected", () => {
    const decided = baseDebate({
      phase: "done",
      objections: 2,
      decision: {
        decision: "SQLite", rationale: "basit", agreed: ["yedek alınır"], decided_by: "user", at: "t",
        divergent: [{ item: "Ad verme", positions: [{ member: "claude-1", says: "kısa ad" }, { member: "codex-1", says: "uzun ad" }] }],
        rejected: [{ member: "gemini-1", reason: "karmaşık" }],
      },
      decision_file: "C:/oda/karar.md",
    });
    const html = renderToStaticMarkup(createElement(DebateView, { t, debate: decided }));
    expect(html).toContain('class="divergent-block"');
    expect(html).toContain("AYRIŞAN maddeler");
    expect(html).toContain("Ad verme");
    expect(html).toContain("kısa ad");
    expect(html).toContain("uzun ad");
    expect(html).toContain("yedek alınır");
    expect(html).toContain("karmaşık");
    expect(html).toContain("C:/oda/karar.md");
    const noDivergence = renderToStaticMarkup(createElement(DebateView, { t, debate: baseDebate({ phase: "done", decision: { decision: "A", rationale: "b", agreed: [], divergent: [], rejected: [], decided_by: "han", at: "t" } }) }));
    expect(noDivergence).not.toContain("divergent-block");
  });

  it("both languages render and the English table is used", () => {
    const html = renderToStaticMarkup(createElement(DebateView, { t: en, debate: phase1 }));
    expect(html).toContain("Phase 1: opinion");
    expect(html).toContain("Simplest path");
  });
});

const review = (): ReviewShow =>
  ({
    review: { review_id: "v1" },
    counts: { P0: 1, P1: 0, P2: 2, P3: 0 },
    reviewers: [
      { name: "claude-r", terminal_id: 1, program: "claude", state: "no_findings", parts: [1] },
      { name: "codex-r", terminal_id: 2, program: "codex", state: "no_answer", parts: [1] },
      { name: "gemini-r", terminal_id: 3, program: "gemini", state: "found", parts: [2] },
    ],
    parts: [],
    groups: [
      { group_id: "g1", file: "src/a.rs", line_from: 10, line_to: 12, severity: "P0", divergent: true, findings: [
        { reviewer: "gemini-r", severity: "P0", line: 10, finding: "kilit yok", evidence: "satır 10", verdict: "issue" },
        { reviewer: "claude-r", severity: "P2", line: 11, finding: "sorun yok", evidence: null, verdict: "ok" },
      ] },
      { group_id: "g2", file: "src/b.rs", line_from: 3, line_to: 3, severity: "P2", divergent: false, findings: [
        { reviewer: "gemini-r", severity: "P2", line: 3, finding: "ad kötü", evidence: null, verdict: "issue" },
      ] },
    ],
    divergent: ["g1"],
    debate_prefill: { g1: { question: "g1 sorusu", members: [{ program: "claude" }, { program: "codex" }], from_review: { review_id: "v1", group_id: "g1" } } },
  }) as unknown as ReviewShow;

describe("review summary", () => {
  const props = { t, show: review(), onDebateOpened: () => undefined, onError: () => undefined };

  it("'no findings' and 'no answer' are two separate states with their own text", () => {
    const tree = ReviewView(props);
    const rows = find(tree, (el) => typeof el.props["data-state"] === "string");
    const states = Object.fromEntries(rows.map((row) => [row.props["data-state"], renderToStaticMarkup(row as ReactElement)]));
    expect(Object.keys(states).sort()).toEqual(["found", "no_answer", "no_findings"]);
    expect(states.no_findings).toContain("bulgu yok");
    expect(states.no_findings).not.toContain("cevap yok");
    expect(states.no_answer).toContain("cevap yok");
    expect(states.no_answer).not.toContain("bulgu yok");
    expect(states.found).not.toContain("cevap yok");
  });

  it("shows severity counts and marks the divergent group; the other group is not marked", () => {
    const html = renderToStaticMarkup(createElement(ReviewView, props));
    expect(html).toMatch(/sev-P0[^>]*><span class="sev-name">P0<\/span><span class="sev-count">1</);
    expect(html).toMatch(/sev-P2[^>]*><span class="sev-name">P2<\/span><span class="sev-count">2</);
    expect(html.match(/review-group divergent/g)?.length).toBe(1);
    expect(html).toContain("AYRIŞAN");
    expect(html).toContain("src/a.rs:10–12");
  });

  it("only the divergent group has the debate button, and clicking it calls debate.start with that group's debate_prefill", async () => {
    const opened: any[] = [];
    const tree = ReviewView({ ...props, onDebateOpened: (debate) => opened.push(debate) });
    const buttons = find(tree, (el) => el.props["data-open-debate"] !== undefined);
    expect(buttons.map((button) => button.props["data-open-debate"])).toEqual(["g1"]);
    buttons[0].props.onClick();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(calls).toEqual([{ id: "debate.start", params: review().debate_prefill.g1 }]);
    expect(opened.length).toBe(1);
  });
});

describe("advisor notes", () => {
  const advisor = {
    advisor_id: "a1", watched_terminal_id: 7, advisor_terminal_id: 8, program: "claude", model: "opus", effort: null, state: "running",
    looks: 3, turns: 4, held_turns: 0, immune_left: 0, notes: { nit: 1, concern: 1, blocker: 1 }, attached_at: "t",
    last_notes: [
      { severity: "nit", note: "küçük not", delivered: "card", reason: null, at: "1" },
      { severity: "concern", note: "kaygı notu", delivered: "terminal", reason: "yeni bakış", at: "2" },
      { severity: "blocker", note: "engel notu", delivered: "none", reason: "oturum durduruldu", at: "3" },
    ],
  } as Advisor;

  it("each note carries its severity class, delivery place and reason", () => {
    const html = renderToStaticMarkup(createElement(AdvisorListView, { t, advisors: [advisor], onDetach: () => undefined }));
    expect(html).toContain("note-nit");
    expect(html).toContain("note-concern");
    expect(html).toContain("note-blocker");
    expect(html).toContain("küçük");
    expect(html).toContain("kaygı");
    expect(html).toContain("engel");
    expect(html).toContain("yalnız kartta");
    expect(html).toContain("terminale yazıldı");
    expect(html).toContain("teslim edilmedi");
    expect(html).toContain("oturum durduruldu");
  });

  it("the detach button hands the advisor id to the handler", () => {
    const ids: string[] = [];
    const tree = AdvisorListView({ t, advisors: [advisor], onDetach: (id) => ids.push(id) });
    const button = find(tree, (el) => el.props["data-detach"] === "a1")[0];
    button.props.onClick();
    expect(ids).toEqual(["a1"]);
  });
});

describe("room messages", () => {
  it("a long message shows its text start and the file path", () => {
    const long: RoomMessage = { seq: 1, room_id: "r", from: "claude-1", from_terminal: 3, to: ["user"], text: "ilk satır", file: "C:/oda/mesaj-1.md", at: "t" };
    const html = renderToStaticMarkup(createElement(MessageList, { t, messages: [long] }));
    expect(html).toContain("ilk satır");
    expect(html).toContain("C:/oda/mesaj-1.md");
    expect(renderToStaticMarkup(createElement(MessageList, { t, messages: [] }))).toContain("Odada mesaj yok");
  });
});
