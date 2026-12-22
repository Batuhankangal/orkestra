import { describe, expect, it } from "vitest";
import { addNotice, contextView, dropNotices, handoverLinks, noticeSummary, sortNotices, warningRows } from "./cardinfo";
import type { Notice } from "./types";

function notice(id: string, created: string, over: Partial<Notice> = {}): Notice {
  return {
    notice_id: id, kind: "threshold", program: null, account: null, title: `t-${id}`, body: "", data: null,
    created_at: created, created_at_local: null, closed_at: null, closed_by: null, ...over,
  };
}

describe("contextView", () => {
  it("rounds the percent and keeps the local time", () => {
    expect(contextView({ readable: true, used_percentage: 41.6, reported_at: "x", reported_at_local: "10:05", source: "status_line" }))
      .toEqual({ kind: "percent", percent: 42, at: "10:05" });
  });
  it("shows the reason when unreadable", () => {
    expect(contextView({ readable: false, reason: "durum satırı yok" })).toEqual({ kind: "unreadable", reason: "durum satırı yok" });
  });
  it("has no row for non-agents", () => {
    expect(contextView(null)).toBeNull();
    expect(contextView(undefined)).toBeNull();
  });
});

describe("warningRows", () => {
  const limit = { window: "five_hour", used_percentage: 95, remaining_percentage: 5, threshold: 10, resets_at: "", resets_at_local: null, source: "marker" as const, marker: null, message: "kota doluyor" };
  const kit = { state: "different" as const, different: 1, missing: 0, source_missing: 0, items: [], checked_at: "", message: "donanım farklı" };
  it("lists limit before kit", () => {
    expect(warningRows({ limit, kit })).toEqual([{ kind: "limit", message: "kota doluyor" }, { kind: "kit", message: "donanım farklı" }]);
  });
  it("gives none when both are null or absent", () => {
    expect(warningRows({ limit: null, kit: null })).toEqual([]);
    expect(warningRows({})).toEqual([]);
  });
  it("gives only the kit row when only the kit differs", () => {
    expect(warningRows({ kit })).toEqual([{ kind: "kit", message: "donanım farklı" }]);
  });
});

describe("handoverLinks", () => {
  it("names the target and the source", () => {
    expect(handoverLinks({ handed_over_to: { helper_id: "b", name: "Yedek" }, handed_over_from: { helper_id: "a", name: "Ilk" } }))
      .toEqual([{ direction: "to", name: "Yedek" }, { direction: "from", name: "Ilk" }]);
  });
  it("is empty without links", () => {
    expect(handoverLinks({ handed_over_to: null, handed_over_from: null })).toEqual([]);
  });
});

describe("notices", () => {
  const a = notice("a", "2026-12-19T10:00:00Z");
  const b = notice("b", "2026-12-19T11:00:00Z");
  const c = notice("c", "2026-12-19T12:00:00Z", { closed_at: "2026-12-19T12:30:00Z" });
  it("sorts open first, newest first", () => {
    expect(sortNotices([a, c, b]).map((n) => n.notice_id)).toEqual(["b", "a", "c"]);
  });
  it("summarizes the open count and the newest open title", () => {
    expect(noticeSummary([a, b, c])).toEqual({ open: 2, newest: "t-b" });
    expect(noticeSummary([c])).toEqual({ open: 0, newest: null });
    expect(noticeSummary([])).toEqual({ open: 0, newest: null });
  });
  it("adds without doubling and drops closed ids", () => {
    expect(addNotice([a, b], a).map((n) => n.notice_id)).toEqual(["a", "b"]);
    expect(addNotice([a], b).map((n) => n.notice_id)).toEqual(["b", "a"]);
    expect(dropNotices([a, b], ["a"]).map((n) => n.notice_id)).toEqual(["b"]);
  });
});
