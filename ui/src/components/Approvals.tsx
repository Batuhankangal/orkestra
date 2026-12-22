import { useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import type { Approval } from "../types";

interface Props {
  approvals: Approval[];
  onDone: (approvalId: string) => void;
}

/** One waiting approval with deny and approve buttons; used as a desktop toast and as a phone list item. */
export function ApprovalCard({ approval, onDone, className }: { approval: Approval; onDone: (id: string) => void; className: string }) {
  const t = useT();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function respond(approve: boolean) {
    setBusy(true);
    setError("");
    try {
      await invoke("approval.respond", { approval_id: approval.approval_id, approve });
      onDone(approval.approval_id);
    } catch (cause) {
      setError(t("approval.failed", { code: errorCode(cause) }));
      setBusy(false);
    }
  }

  type Mark = { rule?: string; rule_title?: string; category?: string; category_title?: string };
  const raw = (approval.params ?? {}) as Mark & { command?: string; _critical?: Mark };
  // A tool-check card carries the rule at the top; a screen or browser action (`pc.*`, `browser.*`) carries it in `_critical`.
  const card: Mark & { command?: string } = raw._critical?.rule ? { ...raw._critical, command: raw.command } : raw;
  const command = typeof card.command === "string" ? card.command : "";
  const rest = command || card.rule ? Object.fromEntries(Object.entries(raw).filter(([key]) => !["command", "rule", "rule_title", "category", "category_title", "_critical"].includes(key))) : approval.params ?? {};
  const params = JSON.stringify(rest, null, 2);
  return (
    <div className={className} role="alertdialog" aria-labelledby={`approval-${approval.approval_id}`}>
      <p id={`approval-${approval.approval_id}`} className="toast-title">
        {t("approval.title", { actor: approval.actor })}
      </p>
      {approval.title && <p className="toast-command-title">{approval.title}</p>}
      <p className="mono toast-command">{approval.command_id}</p>
      {command && (
        <p className="toast-command-title">
          {t("approval.command")}: <span className="mono" data-approval-command="">{command}</span>
        </p>
      )}
      {card.rule && (
        <p className="toast-command-title" data-approval-rule={card.rule}>
          {t("approval.rule", { rule: card.rule_title ?? card.rule, category: card.category_title ?? card.category ?? "" })}
        </p>
      )}
      {params !== "{}" && <pre className="code toast-params">{params}</pre>}
      {error && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
      <div className="toast-actions">
        <button className="button" data-deny="" disabled={busy} onClick={() => respond(false)}>
          {t("approval.deny")}
        </button>
        <button className="button danger" data-approve="" disabled={busy} onClick={() => respond(true)}>
          {t("approval.approve")}
        </button>
      </div>
    </div>
  );
}

/** Desktop: approvals float at the bottom right. */
export default function Approvals({ approvals, onDone }: Props) {
  const t = useT();
  if (approvals.length === 0) return null;
  return (
    <div className="toasts" role="region" aria-label={t("approval.region")}>
      {approvals.map((approval) => (
        <ApprovalCard key={approval.approval_id} approval={approval} onDone={onDone} className="toast" />
      ))}
    </div>
  );
}

/** Phone: approvals as a list in the page; `quiet` hides the empty message (tree screen). */
export function ApprovalList({ approvals, onDone, quiet = false }: Props & { quiet?: boolean }) {
  const t = useT();
  if (approvals.length === 0) return quiet ? null : <p className="screen-empty">{t("phone.approvals_empty")}</p>;
  return (
    <div className="approval-list" role="region" aria-label={t("approval.region")}>
      {approvals.map((approval) => (
        <ApprovalCard key={approval.approval_id} approval={approval} onDone={onDone} className="approval-item" />
      ))}
    </div>
  );
}
