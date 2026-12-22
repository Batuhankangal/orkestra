// Pure logic for the card rows added with the handover work: context percent, warnings,
// handover links and the news line ("Haberler").

import type { CardKit, CardLimit, ContextInfo, HandoverRef, Notice } from "./types";

export type ContextView =
  | { kind: "percent"; percent: number; at: string | null }
  | { kind: "unreadable"; reason: string };

/** null for non-agents (no row); rounded percent with the report time, or the unreadable reason. */
export function contextView(context: ContextInfo | null | undefined): ContextView | null {
  if (!context) return null;
  if (context.readable) {
    return { kind: "percent", percent: Math.round(context.used_percentage), at: context.reported_at_local ?? null };
  }
  return { kind: "unreadable", reason: context.reason ?? "" };
}

export interface WarningRow {
  kind: "limit" | "kit";
  message: string;
}

/** Limit warning first, then kit warning; a card with neither gets no rows. */
export function warningRows(item: { limit?: CardLimit | null; kit?: CardKit | null }): WarningRow[] {
  const rows: WarningRow[] = [];
  if (item.limit) rows.push({ kind: "limit", message: item.limit.message });
  if (item.kit) rows.push({ kind: "kit", message: item.kit.message });
  return rows;
}

export interface HandoverLink {
  direction: "to" | "from";
  name: string;
}

/** "devredildi → ad" first, then "ad işini devraldı". */
export function handoverLinks(item: { handed_over_to?: HandoverRef | null; handed_over_from?: HandoverRef | null }): HandoverLink[] {
  const links: HandoverLink[] = [];
  if (item.handed_over_to) links.push({ direction: "to", name: item.handed_over_to.name });
  if (item.handed_over_from) links.push({ direction: "from", name: item.handed_over_from.name });
  return links;
}

/** Open records first, newest first inside each group; ties keep the core's order. */
export function sortNotices(notices: Notice[]): Notice[] {
  return notices
    .map((notice, index) => ({ notice, index }))
    .sort((a, b) => {
      const open = Number(a.notice.closed_at !== null) - Number(b.notice.closed_at !== null);
      if (open !== 0) return open;
      if (a.notice.created_at !== b.notice.created_at) return a.notice.created_at < b.notice.created_at ? 1 : -1;
      return a.index - b.index;
    })
    .map((entry) => entry.notice);
}

/** Open count and the newest open title (null when nothing is open). */
export function noticeSummary(notices: Notice[]): { open: number; newest: string | null } {
  const open = sortNotices(notices).filter((notice) => notice.closed_at === null);
  return { open: open.length, newest: open[0]?.title ?? null };
}

/** Adds a created record; a record already listed is replaced, not doubled. */
export function addNotice(list: Notice[], notice: Notice): Notice[] {
  return [notice, ...list.filter((item) => item.notice_id !== notice.notice_id)];
}

/** Removes closed records from the open list. */
export function dropNotices(list: Notice[], ids: string[]): Notice[] {
  return list.filter((item) => !ids.includes(item.notice_id));
}
