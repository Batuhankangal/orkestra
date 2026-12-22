import { useCallback, useEffect, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import type { TreeNode } from "../types";

interface Props {
  node: TreeNode | null;
  epoch: number;
  /** Increments when the tree reloads; the screen text is read again then. */
  treeVersion: number;
}

/**
 * Phone terminal screen: the screen text from terminal.read, not a live terminal. A live view would
 * fit the shared terminal to the phone's width and change it on the computer too.
 */
export default function TerminalRead({ node, epoch, treeVersion }: Props) {
  const t = useT();
  const [text, setText] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const terminalId = node?.terminal_id ?? null;

  const read = useCallback(() => {
    if (terminalId === null || epoch === 0) return;
    setBusy(true);
    setError("");
    invoke("terminal.read", { terminal_id: terminalId, lines: 200 })
      .then((result) => setText(typeof result?.text === "string" ? result.text : ""))
      .catch((cause) => setError(t("phone.terminal_failed", { code: errorCode(cause) })))
      .finally(() => setBusy(false));
  }, [terminalId, epoch, t]);

  useEffect(() => {
    setText(null);
  }, [terminalId]);

  useEffect(() => {
    read();
  }, [read, treeVersion]);

  if (!node || terminalId === null) return <p className="screen-empty">{t("phone.terminal_pick")}</p>;
  const name = node.name || node.program || String(terminalId);
  return (
    <section className="terminal-read" aria-label={t("terminal.region", { title: name })}>
      <div className="screen-head">
        <span className="screen-title">{name}</span>
        <button className="button" onClick={read} disabled={busy}>
          {t("phone.terminal_refresh")}
        </button>
      </div>
      {error && <p className="inline-error" role="alert">{error}</p>}
      {text !== null && (text.trim() === "" ? <p className="screen-empty">{t("phone.terminal_empty")}</p> : <pre className="terminal-text">{text.replace(/\s+$/, "")}</pre>)}
    </section>
  );
}
