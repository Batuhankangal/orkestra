// terminal.notify events: an in-app toast, plus the browser notification when the window is hidden.

export type NotifyKind = "bell" | "osc9" | "osc777";

export interface NotifyEvent {
  terminal_id: number;
  kind: NotifyKind;
  title?: string | null;
  body?: string | null;
}

export interface NotifyPlan {
  toast: boolean;
  system: boolean;
}

/** The setting `terminal.notifications` off means nothing is shown at all. */
export function notifyPlan(input: { enabled: boolean; windowHidden: boolean; permission: string }): NotifyPlan {
  if (!input.enabled) return { toast: false, system: false };
  return { toast: true, system: input.windowHidden && input.permission === "granted" };
}

export interface Toast {
  id: number;
  terminalId: number;
  kind: NotifyKind | "hands";
  title: string;
  body: string;
}

const MAX_TOASTS = 5;

/** Adds a toast, newest last; the oldest ones drop past the limit. */
export function pushToast(list: Toast[], toast: Toast): Toast[] {
  return [...list, toast].slice(-MAX_TOASTS);
}

export function toastOf(id: number, event: NotifyEvent, fallbackTitle: string): Toast {
  return {
    id,
    terminalId: event.terminal_id,
    kind: event.kind,
    title: (event.title ?? "").trim() || fallbackTitle,
    body: (event.body ?? "").trim(),
  };
}

/** hands.user_took_over: the user took control; this notice always shows (it is not a terminal bell). */
export function handsToast(id: number, reason: unknown, t: (key: "hands.took_over" | "hands.took_over_plain" | "hands.took_over_body", vars?: Record<string, string | number>) => string): Toast {
  const why = typeof reason === "string" ? reason.trim() : "";
  return { id, terminalId: 0, kind: "hands", title: why ? t("hands.took_over", { reason: why }) : t("hands.took_over_plain"), body: t("hands.took_over_body") };
}
