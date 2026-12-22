import { taskLine } from "../ask";
import type { Translate } from "../i18n";
import type { TreeNode } from "../types";

/** "Task 2/5 · running task" and the open question of a session (agent_tools); nothing when it has neither. */
export default function TaskLine({ t, node }: { t: Translate; node: Pick<TreeNode, "tasks" | "ask"> }) {
  const line = taskLine(node.tasks);
  const ask = node.ask?.question?.trim();
  if (!line && !ask) return null;
  const text = line ? (line.current ? t("tree.tasks_current", line) : t("tree.tasks", { count: line.count })) : "";
  return (
    <>
      {line && (
        <span className="node-doing" data-task-line={line.count} title={text}>
          {text}
        </span>
      )}
      {ask && (
        <span className="node-doing" data-ask-line="" title={ask}>
          {t("tree.ask", { question: ask })}
        </span>
      )}
    </>
  );
}
