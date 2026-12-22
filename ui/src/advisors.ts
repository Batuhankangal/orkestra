// Advisors on a watched terminal (MIMARI §13.4).

import { invoke } from "./core";
import type { EventSource } from "./rooms";
import type { Advisor, AdvisorSeverity } from "./types";

export async function listAdvisors(terminalId: number): Promise<Advisor[]> {
  const result = await invoke("advisor.list", { terminal_id: terminalId });
  return (result?.advisors ?? []) as Advisor[];
}

export async function attachAdvisor(terminalId: number, program?: string): Promise<Advisor> {
  const params: Record<string, unknown> = { terminal_id: terminalId };
  if (program) params.program = program;
  const result = await invoke("advisor.attach", params);
  return result.advisor as Advisor;
}

export async function detachAdvisor(advisorId: string): Promise<Advisor> {
  const result = await invoke("advisor.detach", { advisor_id: advisorId });
  return result.advisor as Advisor;
}

export function severityTextKey(severity: AdvisorSeverity) {
  if (severity === "blocker") return "advisor.severity.blocker" as const;
  if (severity === "concern") return "advisor.severity.concern" as const;
  return "advisor.severity.nit" as const;
}

export function deliveredTextKey(delivered: "terminal" | "card" | "none") {
  if (delivered === "terminal") return "advisor.delivered.terminal" as const;
  if (delivered === "card") return "advisor.delivered.card" as const;
  return "advisor.delivered.none" as const;
}

/** On `advisor.note` for the watched terminal the list is read again. */
export function attachAdvisorEvents(
  source: EventSource,
  terminalId: number,
  onList: (advisors: Advisor[]) => void,
  onError?: (cause: unknown) => void,
): () => void {
  return source.onEvent((event) => {
    if (event.kind !== "advisor.note") return;
    if (event.data?.watched_terminal_id !== terminalId) return;
    listAdvisors(terminalId).then(onList, (cause) => onError?.(cause));
  });
}
