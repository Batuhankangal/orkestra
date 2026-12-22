// Reviews (MIMARI §13.3). "No findings" and "no answer" are different reviewer states.

import { invoke } from "./core";
import type { EventSource } from "./rooms";
import type { Debate, Reviewer, ReviewerState, ReviewShow, Severity } from "./types";

export const SEVERITIES: Severity[] = ["P0", "P1", "P2", "P3"];

export async function listReviews(): Promise<ReviewShow["review"][]> {
  const result = await invoke("review.list", {});
  return (result?.reviews ?? []) as ReviewShow["review"][];
}

export async function showReview(reviewId: string): Promise<ReviewShow> {
  return (await invoke("review.show", { review_id: reviewId })) as ReviewShow;
}

export async function startReview(input: { path: string; base?: string }): Promise<ReviewShow["review"]> {
  const params: Record<string, unknown> = { path: input.path };
  if (input.base && input.base.trim() !== "") params.base = input.base.trim();
  const result = await invoke("review.start", params);
  return result.review as ReviewShow["review"];
}

export async function stopReview(reviewId: string): Promise<ReviewShow["review"]> {
  const result = await invoke("review.stop", { review_id: reviewId });
  return result.review as ReviewShow["review"];
}

/** Opens a debate on a divergent group with the core's own pre-filled input. */
export async function openDebateFromGroup(show: ReviewShow, groupId: string): Promise<Debate> {
  const prefill = show.debate_prefill?.[groupId];
  if (!prefill) throw new Error(`no debate_prefill for group ${groupId}`);
  const result = await invoke("debate.start", { ...prefill });
  return result.debate as Debate;
}

export function reviewerTextKey(state: ReviewerState) {
  switch (state) {
    case "running": return "review.reviewer.running" as const;
    case "found": return "review.reviewer.found" as const;
    case "no_findings": return "review.reviewer.no_findings" as const;
    default: return "review.reviewer.no_answer" as const;
  }
}

export function isDivergent(show: ReviewShow, groupId: string): boolean {
  return show.divergent.includes(groupId);
}

export function reviewerLine(reviewer: Reviewer): string {
  return `${reviewer.name} · ${reviewer.program}`;
}

export interface ReviewEventHandlers {
  onReview(show: ReviewShow): void;
  onError?(cause: unknown): void;
}

/** On `review.changed` the summary asks `review.show` for that review. */
export function attachReviewEvents(source: EventSource, handlers: ReviewEventHandlers): () => void {
  return source.onEvent((event) => {
    if (event.kind !== "review.changed") return;
    const reviewId = event.data?.review_id;
    if (typeof reviewId !== "string") return;
    showReview(reviewId).then(handlers.onReview, (cause) => handlers.onError?.(cause));
  });
}
