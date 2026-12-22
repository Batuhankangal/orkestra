import { useState } from "react";
import { errorCode, invoke } from "../core";
import type { Translate } from "../i18n";
import type { TreeNode } from "../types";

export type HandsAction = "stop" | "resume";

/** Stop releases the control (pc.release); Give back resumes the agent (pc.status with resume: true). */
export async function callHands(action: HandsAction): Promise<void> {
  if (action === "stop") await invoke("pc.release", {});
  else await invoke("pc.status", { resume: true });
}

interface ViewProps {
  t: Translate;
  mode: TreeNode["hands"];
  name: string;
  busy: boolean;
  error: string;
  onAction: (action: HandsAction) => void;
}

/**
 * Hands mark of an agent node: "using" shows the mark and a Stop button, "user" shows
 * "You have control" and a Give back button. A node without the field shows nothing.
 */
export function HandsControlView({ t, mode, name, busy, error, onAction }: ViewProps) {
  if (mode !== "using" && mode !== "user") return null;
  return (
    <div className="hands-control" data-hands={mode}>
      <span className="hands-mark" role="status">
        {mode === "using" ? t("hands.using") : t("hands.user")}
      </span>
      {mode === "using" ? (
        <button className="button hands-button" data-hands-stop disabled={busy} aria-label={t("hands.stop_label", { name })} onClick={() => onAction("stop")}>
          {t("hands.stop")}
        </button>
      ) : (
        <button className="button hands-button" data-hands-resume disabled={busy} aria-label={t("hands.resume_label", { name })} onClick={() => onAction("resume")}>
          {t("hands.resume")}
        </button>
      )}
      {error && (
        <span className="inline-error" role="alert">
          {error}
        </span>
      )}
    </div>
  );
}

/** The same component serves the desktop tree and the phone tree. */
export default function HandsControl({ t, node, name }: { t: Translate; node: Pick<TreeNode, "hands">; name: string }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function act(action: HandsAction) {
    setBusy(true);
    setError("");
    try {
      await callHands(action);
    } catch (cause) {
      setError(t("hands.failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
    }
  }
  return <HandsControlView t={t} mode={node.hands} name={name} busy={busy} error={error} onAction={act} />;
}
