import { useState } from "react";
import { errorCode, invoke } from "../core";
import { isOn, useFeatures } from "../features";
import { useT, type TextKey } from "../i18n";
import { joinStatus, modelText, usageText } from "../status";
import { nodeState, stateKey, statusNotReported } from "../tree";
import type { NodeCard, TreeNode, TreeUsage } from "../types";
import CardRows from "./CardRows";
import AdvisorNotes from "./AdvisorNotes";
import LaunchInfo from "./LaunchInfo";
import ControlLevel from "./ControlLevel";
import TaskLine from "./TaskLine";

interface Props {
  node: TreeNode;
  /** Usage from the 5 s card refresh (terminal.list / helper.list); fresher than the tree's copy. */
  usage: TreeUsage | null | undefined;
  onTerminal?: (node: TreeNode) => void;
  terminalLabel?: string;
}

const HELPER_LIVE = new Set(["running", "waiting"]);

/** Everything the old sidebar card showed, for one tree node. */
export default function NodeDetail({ node, usage, onTerminal, terminalLabel }: Props) {
  const t = useT();
  const features = useFeatures();
  const handoverOn = isOn(features, "handover");
  const [error, setError] = useState("");
  const card: NodeCard = node.card ?? {};
  const helperId = node.helper_id ?? card.helper_id ?? null;
  const helperState = typeof card.state === "string" ? card.state : null;
  const helperRunning = helperState ? HELPER_LIVE.has(helperState) : HELPER_LIVE.has(nodeState(node.state));

  const status = joinStatus([
    t(stateKey(node.state)),
    helperState && helperState !== node.state && helperLabel(helperState),
    // Han kararı 6: the result file came from the terminal, not from the helper.
    card.result_source === "terminal" && t("helper.source_terminal"),
    card.agent_status,
    node.pending_approvals > 0 && t("status.approvals", { count: node.pending_approvals }),
    card.parent_note,
  ]);
  const meta = joinStatus([
    t(`tree.kind.${node.kind}` as const),
    modelText(node),
    typeof card.eta_min === "number" && t("helper.eta", { eta: card.eta_min }),
    usageText(usage ?? card.usage),
  ]);
  const who = joinStatus([
    node.opened_by && t("tree.opened_by", { name: node.opened_by }),
    (node.started_at_local ?? node.started_at) && t("tree.started", { at: node.started_at_local ?? node.started_at ?? "" }),
  ]);
  const account = joinStatus([
    card.account && t("tree.account", { account: card.account }),
    card.tier && t("tree.tier", { tier: card.tier }),
    card.permission_mode && t("tree.permission", { mode: card.permission_mode }),
  ]);

  async function helperAction() {
    if (!helperId) return;
    setError("");
    try {
      // helper.stop is destructive: the user's click is the confirmation (MIMARI §5).
      if (helperRunning) await invoke("helper.stop", { helper_id: helperId, confirm: true });
      else await invoke("helper.remove", { helper_id: helperId });
    } catch (cause) {
      setError(t("helper.action_failed", { code: errorCode(cause) }));
    }
  }

  function helperLabel(state: string): string {
    const key = (STATE_KEYS as Record<string, TextKey | undefined>)[state];
    return key ? t(key) : state;
  }

  // The core's flag decides; a sub agent cannot have sub agents of its own.
  const sessionLike = node.kind !== "subagent";
  return (
    <div className="node-detail">
      <span className={`card-status state-${nodeState(node.state)}`}>{status}</span>
      {node.doing && <p className="node-detail-doing">{node.doing}</p>}
      <TaskLine t={t} node={node} />
      {statusNotReported(node) && <span className="card-meta">{t("tree.status_not_reported")}</span>}
      {meta && <span className="card-meta">{meta}</span>}
      {who && <span className="card-meta">{who}</span>}
      {account && <span className="card-meta">{account}</span>}
      {card.quiet && isOn(features, "quiet") && <span className="card-meta">{t("terminal.quiet", { programs: (card.quiet_because ?? []).join(", ") })}</span>}
      {handoverOn && (card.target || card.handover_note) && (
        <span className="card-meta wrap">
          {joinStatus([card.target && t("helper.target", { target: card.target }), card.handover_note && t("helper.note", { path: card.handover_note })])}
        </span>
      )}
      {helperId && (card.brief || card.result) && (
        <span className="card-meta wrap mono">{t("helper.paths", { brief: card.brief ?? "–", result: card.result ?? "–" })}</span>
      )}
      <CardRows item={card} />
      <LaunchInfo card={card} />
      {node.terminal_id !== null && node.control_level && !helperId && <ControlLevel version={node.control_level} terminalId={node.terminal_id} compact />}
      {sessionLike && node.subagents_reported === false && <span className="card-meta">{t("tree.subagents_not_reported")}</span>}
      {(onTerminal && node.terminal_id !== null) || helperId ? (
        <div className="node-actions">
          {onTerminal && node.terminal_id !== null && (
            <button className="button" onClick={() => onTerminal(node)}>
              {terminalLabel ?? t("tree.show_terminal")}
            </button>
          )}
          {helperId && (
            <button className="button" onClick={helperAction}>
              {helperRunning ? t("helper.stop", { name: node.name }) : t("helper.remove", { name: node.name })}
            </button>
          )}
        </div>
      ) : null}
      {isOn(features, "advisor") && node.terminal_id !== null && node.kind !== "advisor" && <AdvisorNotes terminalId={node.terminal_id} />}
      {error && <p className="inline-error" role="alert">{error}</p>}
    </div>
  );
}

// Helper card states that have their own label (status.* keys of the old cards).
const STATE_KEYS = {
  running: "status.running",
  waiting: "status.waiting",
  done: "status.done",
  error: "status.error",
  stopped: "status.stopped",
  done_no_result: "status.done_no_result",
  handed_over: "status.handed_over",
} as const;
