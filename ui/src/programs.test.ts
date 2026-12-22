import { describe, expect, it } from "vitest";
import { filterRows, openIssueCount } from "./programs";
import type { ProgramFeatureRow, ProgramFeatureTable } from "./types";

const row = (id: string, status: ProgramFeatureRow["status"]): ProgramFeatureRow => ({
  id, feature: id, doc: "", needs_from_terminal: null, orkestra_place: null, status, test: null, tried_at: null, note: null,
});
const table = (program: string, rows: ProgramFeatureRow[]): ProgramFeatureTable => ({
  program, title: program, rows, counts: { calisiyor: 0, calismiyor: 0, denenmedi: 0 },
});

describe("program features view", () => {
  const rows = [row("a", "calisiyor"), row("b", "calismiyor"), row("c", "denenmedi"), row("d", "calismiyor")];

  it("the status filter keeps only that status; all keeps every row", () => {
    expect(filterRows(rows, "all")).toHaveLength(4);
    expect(filterRows(rows, "calismiyor").map((item) => item.id)).toEqual(["b", "d"]);
    expect(filterRows(rows, "denenmedi").map((item) => item.id)).toEqual(["c"]);
  });

  it("rows that do not work are the open issues, summed over programs", () => {
    expect(openIssueCount([table("claude", rows), table("codex", [row("x", "calismiyor"), row("y", "calisiyor")])])).toBe(3);
    expect(openIssueCount([])).toBe(0);
  });
});
