// The program features view: status filter and the open-issue count.

import type { FeatureStatus, ProgramFeatureRow, ProgramFeatureTable } from "./types";

export type StatusFilter = "all" | FeatureStatus;

export function filterRows(rows: ProgramFeatureRow[], filter: StatusFilter): ProgramFeatureRow[] {
  return filter === "all" ? rows : rows.filter((row) => row.status === filter);
}

/** Rows that do not work are the open issues; they are counted from the rows, not from the counts field. */
export function openIssueCount(tables: ProgramFeatureTable[]): number {
  return tables.reduce((sum, table) => sum + table.rows.filter((row) => row.status === "calismiyor").length, 0);
}
