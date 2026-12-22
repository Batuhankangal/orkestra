import { useCallback, useEffect, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import type { ControlLevelInfo } from "../types";

interface Props {
  /** Reload trigger: moves when any setting changed. */
  version: number | string;
  /** Set: the switch is for this agent session only. */
  terminalId?: number | null;
  compact?: boolean;
}

const ORDER = ["program", "sorar", "kritik", "tam"] as const;

/** The control level switch (MIMARI §5a): four choices and one sentence for the chosen one. */
export default function ControlLevel({ version, terminalId = null, compact = false }: Props) {
  const t = useT();
  const [info, setInfo] = useState<ControlLevelInfo | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const scoped = terminalId !== null;

  const load = useCallback(() => {
    invoke("control.level.get", scoped ? { terminal_id: terminalId } : {})
      .then((result) => setInfo(result as ControlLevelInfo))
      .catch((cause) => setError(t("control.failed", { code: errorCode(cause) })));
  }, [scoped, terminalId, t]);
  useEffect(load, [load, version]);

  async function choose(level: string) {
    if (busy || info?.level === level) return;
    setBusy(true);
    setError("");
    try {
      await invoke("control.level.set", scoped ? { level, scope: "session", terminal_id: terminalId } : { level, scope: "global" });
      load();
    } catch (cause) {
      setError(t("control.failed", { code: errorCode(cause) }));
    }
    setBusy(false);
  }

  async function relaunch() {
    if (terminalId === null) return;
    try {
      await invoke("agent.relaunch", { terminal_id: terminalId, confirm: true });
      load();
    } catch (cause) {
      setError(t("control.failed", { code: errorCode(cause) }));
    }
  }

  const labels: Record<string, string> = Object.fromEntries((info?.levels ?? []).map((l) => [l.value, l.label]));
  return (
    <div className={`control-level${compact ? " compact" : ""}`} data-control-level={info?.level ?? ""}>
      <div className="control-options" role="radiogroup" aria-label={t(scoped ? "control.label_session" : "control.label")}>
        {ORDER.map((level) => (
          <button
            key={level}
            type="button"
            role="radio"
            aria-checked={info?.level === level}
            className={`control-option${info?.level === level ? " selected" : ""}`}
            data-level={level}
            disabled={busy || !info}
            onClick={() => choose(level)}
          >
            {labels[level] ?? level}
          </button>
        ))}
      </div>
      {info && <p className="control-description">{info.description}</p>}
      {info?.relaunch_needed && scoped && (
        <p className="control-description">
          {t("control.relaunch_needed")}{" "}
          <button type="button" className="button" data-relaunch="" onClick={relaunch}>
            {t("control.relaunch")}
          </button>
        </p>
      )}
      {error && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
