import { useState } from "react";
import { answerParam, toggleChoice } from "../ask";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import type { Ask } from "../types";

interface Props {
  asks: Ask[];
  onDone: (askId: string) => void;
}

/** One question card an agent opened: option buttons, a checklist for several choices, or a text box. */
export function AskCard({ ask, onDone, className }: { ask: Ask; onDone: (id: string) => void; className: string }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [chosen, setChosen] = useState<string[]>([]);
  const [text, setText] = useState("");

  async function send(answer: string | string[] | null) {
    if (answer === null) return;
    setBusy(true);
    setError("");
    try {
      await invoke("ask.answer", { ask_id: ask.ask_id, answer });
      onDone(ask.ask_id);
    } catch (cause) {
      const code = errorCode(cause);
      // The question is gone (answered elsewhere, timed out, or the session closed): the card goes away.
      if (code === "not_found") onDone(ask.ask_id);
      else {
        setError(t("ask.failed", { code }));
        setBusy(false);
      }
    }
  }

  const single = ask.options.length > 0 && !ask.multi;
  const ready = answerParam(ask, chosen, text);
  return (
    <div className={className} role="alertdialog" aria-labelledby={`ask-${ask.ask_id}`} data-ask={ask.ask_id}>
      <p id={`ask-${ask.ask_id}`} className="toast-title">
        {t("ask.title", { session: ask.session || ask.actor })}
      </p>
      <p className="toast-command-title ask-question" data-ask-question="">
        {ask.question}
      </p>
      {single && (
        <div className="ask-options">
          {ask.options.map((option) => (
            <button key={option} className="button" data-ask-option={option} disabled={busy} onClick={() => send(option)}>
              {option}
            </button>
          ))}
        </div>
      )}
      {ask.options.length > 0 && ask.multi && (
        <div className="ask-options" role="group" aria-label={t("ask.multi")}>
          {ask.options.map((option) => (
            <label key={option} className="ask-check">
              <input type="checkbox" data-ask-check={option} checked={chosen.includes(option)} disabled={busy} onChange={() => setChosen((list) => toggleChoice(list, option))} />
              {option}
            </label>
          ))}
        </div>
      )}
      {ask.options.length === 0 && (
        <input
          className="text-input ask-text"
          data-ask-text=""
          value={text}
          disabled={busy}
          placeholder={t("ask.placeholder")}
          aria-label={t("ask.placeholder")}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") send(ready);
          }}
        />
      )}
      {error && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
      {!single && (
        <div className="toast-actions">
          <button className="button primary" data-ask-send="" disabled={busy || ready === null} onClick={() => send(ready)}>
            {t("ask.send")}
          </button>
        </div>
      )}
    </div>
  );
}

/** Desktop: question cards float with the approvals at the bottom right. */
export default function AskCards({ asks, onDone }: Props) {
  const t = useT();
  if (asks.length === 0) return null;
  return (
    <div className="toasts ask-toasts" role="region" aria-label={t("ask.region")}>
      {asks.map((ask) => (
        <AskCard key={ask.ask_id} ask={ask} onDone={onDone} className="toast" />
      ))}
    </div>
  );
}

/** Phone: question cards as a list above the approvals. */
export function AskList({ asks, onDone }: Props) {
  const t = useT();
  if (asks.length === 0) return null;
  return (
    <div className="approval-list" role="region" aria-label={t("ask.region")}>
      {asks.map((ask) => (
        <AskCard key={ask.ask_id} ask={ask} onDone={onDone} className="approval-item" />
      ))}
    </div>
  );
}
