import { useEffect, useState } from "react";
import { core, errorCode } from "../core";
import { attachAdvisor, attachAdvisorEvents, deliveredTextKey, detachAdvisor, listAdvisors, severityTextKey } from "../advisors";
import { useT, type Translate } from "../i18n";
import type { Advisor } from "../types";

/** The advisor list of one terminal; notes carry a severity colour, the delivery place and the reason. */
export function AdvisorListView({ t, advisors, onDetach }: { t: Translate; advisors: Advisor[]; onDetach: (advisorId: string) => void }) {
  return (
    <ul className="advisors">
      {advisors.map((advisor) => (
        <li key={advisor.advisor_id} className="advisor" data-state={advisor.state}>
          <div className="advisor-head">
            <span className="debate-member-name">{[advisor.program, advisor.model].filter(Boolean).join(" · ")}</span>
            <span className="card-meta">
              {t(advisor.state === "running" ? "advisor.state.running" : "advisor.state.stopped")}
              {` · ${t("advisor.turns", { turns: advisor.turns, looks: advisor.looks })}`}
            </span>
            {advisor.state === "running" && (
              <button className="text-button danger-text" data-detach={advisor.advisor_id} onClick={() => onDetach(advisor.advisor_id)}>
                {t("advisor.detach")}
              </button>
            )}
          </div>
          {advisor.last_notes.length === 0 && <p className="card-meta">{t("advisor.notes_none")}</p>}
          <ul className="advisor-notes">
            {advisor.last_notes.map((note, index) => (
              <li key={`${note.at}-${index}`} className={`advisor-note note-${note.severity}`} data-severity={note.severity}>
                <span className="note-severity">{t(severityTextKey(note.severity))}</span>
                <span className="wrap">{note.note}</span>
                <span className="card-meta wrap">
                  {t(deliveredTextKey(note.delivered))}
                  {note.reason ? ` · ${note.reason}` : ""}
                </span>
              </li>
            ))}
          </ul>
        </li>
      ))}
    </ul>
  );
}

/** In a node's detail: attach and detach an advisor for the node's terminal; the list follows `advisor.note`. */
export default function AdvisorNotes({ terminalId, epoch = 1 }: { terminalId: number; epoch?: number }) {
  const t = useT();
  const [advisors, setAdvisors] = useState<Advisor[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    listAdvisors(terminalId).then(
      (list) => live && setAdvisors(list),
      () => undefined,
    );
    const client = core();
    const off = client
      ? attachAdvisorEvents(client, terminalId, (list) => live && setAdvisors(list), (cause) => setError(t("advisor.failed", { code: errorCode(cause) })))
      : undefined;
    return () => {
      live = false;
      off?.();
    };
  }, [terminalId, epoch, t]);

  async function attach() {
    setBusy(true);
    setError("");
    try {
      await attachAdvisor(terminalId);
      setAdvisors(await listAdvisors(terminalId));
    } catch (cause) {
      setError(t("advisor.failed", { code: errorCode(cause) }));
    }
    setBusy(false);
  }

  async function detach(advisorId: string) {
    setError("");
    try {
      await detachAdvisor(advisorId);
      setAdvisors(await listAdvisors(terminalId));
    } catch (cause) {
      setError(t("advisor.failed", { code: errorCode(cause) }));
    }
  }

  const running = advisors.some((advisor) => advisor.state === "running");
  return (
    <section className="advisor-section" aria-label={t("advisor.title")}>
      <div className="advisor-title">
        <h3>{t("advisor.title")}</h3>
        {!running && (
          <button className="button" disabled={busy} onClick={attach}>
            {t("advisor.attach")}
          </button>
        )}
      </div>
      {advisors.length === 0 && <p className="card-meta">{t("advisor.none")}</p>}
      <AdvisorListView t={t} advisors={advisors} onDetach={detach} />
      {error && <p className="inline-error" role="alert">{error}</p>}
    </section>
  );
}
