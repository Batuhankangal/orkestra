import { useCallback, useEffect, useState } from "react";
import { core, errorCode } from "../core";
import { useT } from "../i18n";
import { attachReviewEvents, listReviews, showReview, startReview, stopReview } from "../reviews";
import type { Debate, ReviewShow } from "../types";
import ReviewView from "./ReviewView";

export default function ReviewPanel({ epoch, onDebate }: { epoch: number; onDebate: (debate: Debate) => void }) {
  const t = useT();
  const [shows, setShows] = useState<ReviewShow[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [path, setPath] = useState("");
  const [base, setBase] = useState("");
  const [error, setError] = useState("");

  const failed = useCallback((cause: unknown) => setError(t("review.failed", { code: errorCode(cause) })), [t]);
  const upsert = useCallback((show: ReviewShow) => {
    setShows((list) => {
      const at = list.findIndex((item) => item.review.review_id === show.review.review_id);
      if (at < 0) return [...list, show];
      const next = list.slice();
      next[at] = show;
      return next;
    });
  }, []);

  useEffect(() => {
    if (epoch === 0) return;
    listReviews().then(
      (reviews) => Promise.all(reviews.map((review) => showReview(review.review_id))).then(setShows, failed),
      failed,
    );
  }, [epoch, failed]);

  useEffect(() => {
    const client = core();
    if (!client) return;
    return attachReviewEvents(client, { onReview: upsert, onError: failed });
  }, [upsert, failed]);

  async function start() {
    setError("");
    try {
      const review = await startReview({ path: path.trim(), base });
      upsert(await showReview(review.review_id));
      setSelectedId(review.review_id);
    } catch (cause) {
      failed(cause);
    }
  }

  async function stop(reviewId: string) {
    setError("");
    try {
      await stopReview(reviewId);
      upsert(await showReview(reviewId));
    } catch (cause) {
      failed(cause);
    }
  }

  const selected = shows.find((show) => show.review.review_id === selectedId) ?? null;
  return (
    <div className="decision-columns">
      <section className="room-list" aria-label={t("review.list_label")}>
        <form
          className="debate-form"
          onSubmit={(event) => {
            event.preventDefault();
            start();
          }}
        >
          <label htmlFor="review-path">{t("review.form.path")}</label>
          <input id="review-path" value={path} onChange={(event) => setPath(event.target.value)} />
          <label htmlFor="review-base">{t("review.form.base")}</label>
          <input id="review-base" value={base} onChange={(event) => setBase(event.target.value)} />
          <button className="button primary" type="submit" disabled={path.trim() === ""}>{t("review.form.start")}</button>
        </form>
        <ul>
          {shows.map((show) => (
            <li key={show.review.review_id}>
              <button
                className={`room-pick${show.review.review_id === selectedId ? " selected" : ""}`}
                onClick={() => setSelectedId(show.review.review_id)}
              >
                <span className="room-title">{show.review.review_id}</span>
                <span className="card-meta">{`P0 ${show.counts.P0 ?? 0} · P1 ${show.counts.P1 ?? 0} · P2 ${show.counts.P2 ?? 0} · P3 ${show.counts.P3 ?? 0}`}</span>
              </button>
            </li>
          ))}
        </ul>
        {shows.length === 0 && <p className="card-meta">{t("review.none")}</p>}
      </section>
      <section className="room-thread" aria-label={t("review.card_label")}>
        {selected ? (
          <>
            <ReviewView t={t} show={selected} onDebateOpened={onDebate} onError={failed} />
            {selected.reviewers.some((reviewer) => reviewer.state === "running") && (
              <button className="button" onClick={() => stop(selected.review.review_id)}>{t("review.stop")}</button>
            )}
          </>
        ) : (
          <p className="card-meta">{t("review.pick")}</p>
        )}
        {error && <p className="inline-error" role="alert">{error}</p>}
      </section>
    </div>
  );
}
