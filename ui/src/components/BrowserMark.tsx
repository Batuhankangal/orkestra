import type { Translate } from "../i18n";
import type { TreeNode } from "../types";

interface ViewProps {
  t: Translate;
  mode: TreeNode["browser"];
  last: TreeNode["browser_last"];
}

/**
 * Browser mark of an agent node: "using" shows the mark, a last action shows as its own line.
 * There is no button: the browser is stopped by closing it or turning the feature off.
 * A node without either field shows nothing.
 */
export function BrowserMarkView({ t, mode, last }: ViewProps) {
  const text = typeof last === "string" ? last.trim() : "";
  const using = mode === "using";
  if (!using && !text) return null;
  return (
    <div className="browser-control" data-browser={using ? "using" : "idle"}>
      {using && (
        <span className="browser-mark" role="status">
          {t("browser.using")}
        </span>
      )}
      {text && <span className="browser-last">{t("browser.last", { action: text })}</span>}
    </div>
  );
}

/** The same component serves the desktop tree and the phone tree. */
export default function BrowserMark({ t, node }: { t: Translate; node: Pick<TreeNode, "browser" | "browser_last"> }) {
  return <BrowserMarkView t={t} mode={node.browser} last={node.browser_last} />;
}
