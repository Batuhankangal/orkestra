import type { Translate } from "../i18n";
import { openDebateFromGroup, reviewerLine, reviewerTextKey, SEVERITIES } from "../reviews";
import type { Debate, ReviewShow } from "../types";

interface Props {
  t: Translate;
  show: ReviewShow;
  /** Called with the debate the "open as debate" button started. */
  onDebateOpened: (debate: Debate) => void;
  onError: (cause: unknown) => void;
}

/** Review summary: counts, reviewer states, groups; divergent groups stand out and open a debate. */
export default function ReviewView({ t, show, onDebateOpened, onError }: Props) {
  return (
    <div className="review" data-review={show.review.review_id}>
      <ul className="severity-counts" aria-label={t("review.counts")}>
        {SEVERITIES.map((severity) => (
          <li key={severity} className={`sev sev-${severity}`}>
            <span className="sev-name">{severity}</span>
            <span className="sev-count">{show.counts[severity] ?? 0}</span>
          </li>
        ))}
      </ul>

      <h3>{t("review.reviewers")}</h3>
      <ul className="reviewers">
        {show.reviewers.map((reviewer) => (
          <li key={reviewer.name} className={`reviewer reviewer-${reviewer.state}`} data-state={reviewer.state}>
            <span className="debate-member-name">{reviewerLine(reviewer)}</span>
            <span className="reviewer-state">{t(reviewerTextKey(reviewer.state))}</span>
          </li>
        ))}
      </ul>

      <h3>{t("review.groups")}</h3>
      {show.groups.length === 0 && <p className="card-meta">{t("review.groups_none")}</p>}
      <ul className="review-groups">
        {show.groups.map((group) => {
          const divergent = group.divergent || show.divergent.includes(group.group_id);
          return (
            <li key={group.group_id} className={`review-group${divergent ? " divergent" : ""}`} data-group={group.group_id}>
              <div className="review-group-head">
                <span className={`sev-tag sev-${group.severity}`}>{group.severity}</span>
                <span className="mono review-file">
                  {group.file}
                  {group.line_from !== null ? `:${group.line_from}${group.line_to && group.line_to !== group.line_from ? `–${group.line_to}` : ""}` : ""}
                </span>
              </div>
              {divergent && <p className="divergent-mark">{t("review.divergent")}</p>}
              <ul className="review-findings">
                {group.findings.map((finding, index) => (
                  <li key={`${finding.reviewer}-${index}`}>
                    <span className="debate-member-name">{finding.reviewer}</span>
                    <span className="card-meta">{finding.severity}{finding.verdict === "ok" ? ` · ${t("review.verdict_ok")}` : ""}</span>
                    <span className="wrap">{finding.finding}</span>
                    {finding.evidence && <span className="card-meta wrap">{finding.evidence}</span>}
                  </li>
                ))}
              </ul>
              {divergent && (
                <button
                  className="button"
                  data-open-debate={group.group_id}
                  onClick={() => {
                    openDebateFromGroup(show, group.group_id).then(onDebateOpened, onError);
                  }}
                >
                  {t("review.open_debate")}
                </button>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
