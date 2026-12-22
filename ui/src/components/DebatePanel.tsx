import { useCallback, useEffect, useState } from "react";
import { core, errorCode, invoke } from "../core";
import { MAX_MEMBERS, MIN_MEMBERS, attachDebateEvents, buildDivergent, buildMembers, decideDebate, isLive, isUserDecision, listDebates, membersValid, parseLines, parsePairs, startDebate, stopDebate, upsertDebate, type DivergentDraft } from "../debates";
import { useT } from "../i18n";
import { phaseTextKey } from "../debates";
import type { AgentProgram, Debate } from "../types";
import DebateView from "./DebateView";

function StartForm({ epoch, onStarted }: { epoch: number; onStarted: (debate: Debate) => void }) {
  const t = useT();
  const [programs, setPrograms] = useState<AgentProgram[]>([]);
  const [question, setQuestion] = useState("");
  const [counts, setCounts] = useState<Record<string, number>>({});
  const [rounds, setRounds] = useState(1);
  const [minutes, setMinutes] = useState(20);
  const [decider, setDecider] = useState<"han" | "user">("han");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (epoch === 0) return;
    invoke("agent.list", {})
      .then((result) => setPrograms(((result?.agents ?? []) as AgentProgram[]).filter((item) => item.available)))
      .catch(() => undefined);
  }, [epoch]);

  const names = programs.map((program) => program.name);
  const members = buildMembers(names, counts);
  const valid = question.trim() !== "" && membersValid(members);

  async function submit() {
    setBusy(true);
    setError("");
    try {
      const debate = await startDebate({ question: question.trim(), members, rounds, timeout_minutes: minutes, decider });
      setQuestion("");
      onStarted(debate);
    } catch (cause) {
      setError(t("debate.start_failed", { code: errorCode(cause) }));
    }
    setBusy(false);
  }

  return (
    <form
      className="debate-form"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <label htmlFor="debate-question">{t("debate.form.question")}</label>
      <input id="debate-question" value={question} onChange={(event) => setQuestion(event.target.value)} />
      <fieldset>
        <legend>{t("debate.form.members", { min: MIN_MEMBERS, max: MAX_MEMBERS, count: members.length })}</legend>
        {programs.map((program) => (
          <label key={program.name} className="count-row">
            <span>{program.title}</span>
            <input
              type="number"
              min={0}
              max={MAX_MEMBERS}
              value={counts[program.name] ?? 0}
              onChange={(event) => setCounts((current) => ({ ...current, [program.name]: Math.max(0, Math.min(MAX_MEMBERS, Number(event.target.value) || 0)) }))}
            />
          </label>
        ))}
      </fieldset>
      <div className="form-row">
        <label>
          {t("debate.form.rounds")}
          <select value={rounds} onChange={(event) => setRounds(Number(event.target.value))}>
            {[1, 2, 3].map((value) => (
              <option key={value} value={value}>{value}</option>
            ))}
          </select>
        </label>
        <label>
          {t("debate.form.minutes")}
          <input type="number" min={1} value={minutes} onChange={(event) => setMinutes(Math.max(1, Number(event.target.value) || 1))} />
        </label>
        <label>
          {t("debate.form.decider")}
          <select value={decider} onChange={(event) => setDecider(event.target.value === "user" ? "user" : "han")}>
            <option value="han">{t("debate.decider.han")}</option>
            <option value="user">{t("debate.decider.user")}</option>
          </select>
        </label>
      </div>
      <button className="button primary" type="submit" disabled={!valid || busy}>{t("debate.form.start")}</button>
      {error && <p className="inline-error" role="alert">{error}</p>}
    </form>
  );
}

function DecideForm({ debate, onDecided }: { debate: Debate; onDecided: (debate: Debate) => void }) {
  const t = useT();
  const [decision, setDecision] = useState("");
  const [rationale, setRationale] = useState("");
  const [agreed, setAgreed] = useState("");
  const [divergent, setDivergent] = useState<DivergentDraft[]>([]);
  const [rejected, setRejected] = useState("");
  const [error, setError] = useState("");

  async function submit() {
    setError("");
    try {
      const done = await decideDebate({
        debate_id: debate.debate_id,
        decision: decision.trim(),
        rationale: rationale.trim(),
        agreed: parseLines(agreed),
        divergent: buildDivergent(divergent),
        rejected: parsePairs(rejected).map((pair) => ({ member: pair.name, reason: pair.text })),
      });
      onDecided(done);
    } catch (cause) {
      const code = errorCode(cause);
      setError(code === "divergence_required" ? t("debate.decide.divergence_required", { count: debate.objections }) : t("debate.decide.failed", { code }));
    }
  }

  const patch = (index: number, change: Partial<DivergentDraft>) =>
    setDivergent((list) => list.map((draft, at) => (at === index ? { ...draft, ...change } : draft)));

  return (
    <form
      className="debate-form decide-form"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
    >
      <h3>{t("debate.decide.title")}</h3>
      {debate.objections > 0 && <p className="card-meta">{t("debate.decide.objections", { count: debate.objections })}</p>}
      <label htmlFor="decide-decision">{t("debate.decision")}</label>
      <input id="decide-decision" value={decision} onChange={(event) => setDecision(event.target.value)} />
      <label htmlFor="decide-rationale">{t("debate.rationale")}</label>
      <textarea id="decide-rationale" rows={3} value={rationale} onChange={(event) => setRationale(event.target.value)} />
      <label htmlFor="decide-agreed">{t("debate.decide.agreed")}</label>
      <textarea id="decide-agreed" rows={3} value={agreed} onChange={(event) => setAgreed(event.target.value)} />
      <fieldset className={`divergent-fields${debate.objections > 0 ? " required" : ""}`}>
        <legend>{debate.objections > 0 ? t("debate.decide.divergent_required") : t("debate.divergent")}</legend>
        {divergent.map((draft, index) => (
          <div key={index} className="divergent-row">
            <input value={draft.item} placeholder={t("debate.decide.item")} aria-label={t("debate.decide.item")} onChange={(event) => patch(index, { item: event.target.value })} />
            <textarea rows={2} value={draft.says} placeholder={t("debate.decide.says")} aria-label={t("debate.decide.says")} onChange={(event) => patch(index, { says: event.target.value })} />
          </div>
        ))}
        <button type="button" className="text-button" onClick={() => setDivergent((list) => [...list, { item: "", says: "" }])}>{t("debate.decide.add_divergent")}</button>
      </fieldset>
      <label htmlFor="decide-rejected">{t("debate.decide.rejected")}</label>
      <textarea id="decide-rejected" rows={2} value={rejected} onChange={(event) => setRejected(event.target.value)} />
      <button className="button primary" type="submit" disabled={decision.trim() === "" || rationale.trim() === ""}>{t("debate.decide.send")}</button>
      {error && <p className="inline-error" role="alert">{error}</p>}
    </form>
  );
}

export default function DebatePanel({ epoch, focusId, onFocused }: { epoch: number; focusId: string | null; onFocused: () => void }) {
  const t = useT();
  const [debates, setDebates] = useState<Debate[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState("");

  const failed = useCallback((cause: unknown) => setError(t("debate.failed", { code: errorCode(cause) })), [t]);

  useEffect(() => {
    if (epoch > 0) listDebates(true).then(setDebates, failed);
  }, [epoch, failed]);

  useEffect(() => {
    const client = core();
    if (!client) return;
    return attachDebateEvents(client, { onDebate: (debate) => setDebates((list) => upsertDebate(list, debate)), onError: failed });
  }, [failed]);

  useEffect(() => {
    if (!focusId) return;
    setSelectedId(focusId);
    setStarting(false);
    onFocused();
  }, [focusId, onFocused]);

  const selected = debates.find((debate) => debate.debate_id === selectedId) ?? null;

  async function stop(debate: Debate) {
    setError("");
    try {
      const stopped = await stopDebate(debate.debate_id);
      setDebates((list) => upsertDebate(list, stopped));
    } catch (cause) {
      failed(cause);
    }
  }

  return (
    <div className="decision-columns">
      <section className="room-list" aria-label={t("debate.list_label")}>
        <button className="button" onClick={() => setStarting((value) => !value)}>{t("debate.new")}</button>
        <ul>
          {debates.map((debate) => (
            <li key={debate.debate_id}>
              <button
                className={`room-pick${debate.debate_id === selectedId ? " selected" : ""}`}
                onClick={() => {
                  setSelectedId(debate.debate_id);
                  setStarting(false);
                }}
              >
                <span className="room-title">{debate.question}</span>
                <span className="card-meta">{t(phaseTextKey(debate.phase))}</span>
              </button>
            </li>
          ))}
        </ul>
        {debates.length === 0 && <p className="card-meta">{t("debate.none")}</p>}
      </section>
      <section className="room-thread" aria-label={t("debate.card_label")}>
        {starting ? (
          <StartForm
            epoch={epoch}
            onStarted={(debate) => {
              setDebates((list) => upsertDebate(list, debate));
              setSelectedId(debate.debate_id);
              setStarting(false);
            }}
          />
        ) : selected ? (
          <>
            <DebateView t={t} debate={selected} />
            {isLive(selected) && (
              <button className="button" onClick={() => stop(selected)}>{t("debate.stop")}</button>
            )}
            {isUserDecision(selected) && (
              <DecideForm debate={selected} onDecided={(debate) => setDebates((list) => upsertDebate(list, debate))} />
            )}
          </>
        ) : (
          <p className="card-meta">{t("debate.pick")}</p>
        )}
        {error && <p className="inline-error" role="alert">{error}</p>}
      </section>
    </div>
  );
}
