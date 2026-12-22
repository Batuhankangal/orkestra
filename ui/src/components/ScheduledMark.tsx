import type { Translate } from "../i18n";
import type { TreeNode } from "../types";

/** Mark of a session that a scheduled job opened (INT-008). A node without the field shows nothing. */
export default function ScheduledMark({ t, node }: { t: Translate; node: Pick<TreeNode, "scheduled"> }) {
  const info = node.scheduled;
  if (!info) return null;
  return (
    <div className="browser-control" data-scheduled={info.job_id}>
      <span className="browser-mark" role="status">
        {t("schedule.marked", { name: info.name || info.job_id })}
      </span>
    </div>
  );
}
