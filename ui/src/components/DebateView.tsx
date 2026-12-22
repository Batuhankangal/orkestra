import type { Translate } from "../i18n";
import { opinionTextKey, phaseTextKey } from "../debates";
import type { Debate, DebateDecision } from "../types";

/** The debate as the user sees it: every opinion in every phase (the core hides them only from agents). */
export default function DebateView({ t, debate }: { t: Translate; debate: Debate }) {
  const live = debate.phase === "opinion" || debate.phase === "rebuttal" || debate.phase === "decision";
  return (
    <div className="debate" data-phase={debate.phase}>
      <p className="debate-question">{debate.question}</p>
      <p className="card-meta wrap">
        <span className={`debate-phase phase-${debate.phase}`}>{t(phaseTextKey(debate.phase))}</span>
        {" · "}
        {t("debate.round", { round: debate.round, rounds: debate.rounds })}
        {" · "}
        {t(debate.decider === "user" ? "debate.decider.user" : "debate.decider.han")}
        {live && debate.deadline_at ? ` · ${t("debate.deadline", { at: debate.deadline_at })}` : ""}
      </p>

      <h3>{t("debate.members")}</h3>
      <ul className="debate-members">
        {debate.members.map((member) => (
          <li key={member.name}>
            <span className="debate-member-name">{member.name}</span>
            <span className="card-meta">
              {[member.program, member.model, member.effort].filter(Boolean).join(" · ")}
            </span>
            <span className={`opinion-state opinion-${member.opinion}`}>{t(opinionTextKey(member.opinion))}</span>
          </li>
        ))}
      </ul>

      <h3>{t("debate.opinions")}</h3>
      {debate.opinions.length === 0 && <p className="card-meta">{t("debate.opinions_none")}</p>}
      <ul className="debate-opinions">
        {debate.opinions.map((opinion) => (
          <li key={opinion.member} className="opinion">
            <span className="debate-member-name">{opinion.member}</span>
            {opinion.missing ? (
              <span className="opinion-state opinion-none">{t("debate.opinion.none")}</span>
            ) : (
              <dl className="opinion-fields">
                <dt>{t("debate.proposal")}</dt>
                <dd>{opinion.proposal}</dd>
                <dt>{t("debate.rationale")}</dt>
                <dd>{opinion.rationale}</dd>
                <dt>{t("debate.simplest_path")}</dt>
                <dd>{opinion.simplest_path}</dd>
                <dt>{t("debate.risk")}</dt>
                <dd>{opinion.risk}</dd>
              </dl>
            )}
          </li>
        ))}
      </ul>

      {(debate.rebuttals.length > 0 || debate.objections > 0) && (
        <>
          <h3>{t("debate.rebuttals", { count: debate.objections })}</h3>
          <ul className="debate-rebuttals">
            {debate.rebuttals.map((rebuttal) => (
              <li key={`${rebuttal.member}-${rebuttal.round}`}>
                <span className="debate-member-name">{rebuttal.member}</span>
                <span className="card-meta">
                  {t(rebuttal.own === "change" ? "debate.own.change" : "debate.own.keep")}
                  {rebuttal.change_note ? ` · ${rebuttal.change_note}` : ""}
                </span>
                <ul className="rebuttal-responses">
                  {rebuttal.responses.map((response) => (
                    <li key={response.member} className={response.stance === "object" ? "stance-object" : "stance-agree"}>
                      <span>{t(response.stance === "object" ? "debate.stance.object" : "debate.stance.agree", { member: response.member })}</span>
                      {response.reason && <span className="card-meta wrap">{response.reason}</span>}
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </>
      )}

      {debate.decision && <DecisionView t={t} decision={debate.decision} file={debate.decision_file} />}
    </div>
  );
}

export function DecisionView({ t, decision, file }: { t: Translate; decision: DebateDecision; file: string | null }) {
  return (
    <section className="decision" aria-label={t("debate.decision")}>
      <h3>{t("debate.decision")}</h3>
      <p className="decision-text">{decision.decision}</p>
      <p className="card-meta wrap">{decision.rationale}</p>
      <p className="card-meta">{t("debate.decided_by", { name: decision.decided_by })}</p>
      {decision.agreed.length > 0 && (
        <>
          <h3>{t("debate.agreed")}</h3>
          <ul className="decision-agreed">
            {decision.agreed.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        </>
      )}
      {decision.divergent.length > 0 && (
        <div className="divergent-block" role="group" aria-label={t("debate.divergent")}>
          <h3>{t("debate.divergent")}</h3>
          <ul>
            {decision.divergent.map((entry) => (
              <li key={entry.item} className="divergent-item">
                <span className="divergent-title">{entry.item}</span>
                <ul>
                  {entry.positions.map((position, index) => (
                    <li key={`${position.member}-${index}`}>
                      <span className="debate-member-name">{position.member}</span>
                      <span className="wrap">{position.says}</span>
                    </li>
                  ))}
                </ul>
              </li>
            ))}
          </ul>
        </div>
      )}
      {decision.rejected.length > 0 && (
        <>
          <h3>{t("debate.rejected")}</h3>
          <ul className="decision-rejected">
            {decision.rejected.map((item) => (
              <li key={item.member}>
                <span className="debate-member-name">{item.member}</span>
                <span className="wrap">{item.reason}</span>
              </li>
            ))}
          </ul>
        </>
      )}
      {file && <p className="card-meta wrap mono">{t("debate.file", { path: file })}</p>}
    </section>
  );
}
