import { contextView, handoverLinks, warningRows } from "../cardinfo";
import { isOn, useFeatures } from "../features";
import { useT } from "../i18n";
import type { CardKit, CardLimit, ContextInfo, HandoverRef } from "../types";

interface Item {
  limit?: CardLimit | null;
  kit?: CardKit | null;
  context?: ContextInfo | null;
  handed_over_to?: HandoverRef | null;
  handed_over_from?: HandoverRef | null;
}

/**
 * Extra card rows: handover links, warnings (limit, kit) and the context percent.
 * Each row belongs to a feature and takes no space while that feature is off:
 * handover links to handover, the limit warning and context percent to usage, the kit warning to kit.
 */
export default function CardRows({ item }: { item: Item }) {
  const t = useT();
  const features = useFeatures();
  const usage = isOn(features, "usage");
  const context = usage ? contextView(item.context) : null;
  const links = isOn(features, "handover") ? handoverLinks(item) : [];
  const warnings = warningRows(item).filter((row) => (row.kind === "limit" ? usage : isOn(features, "kit")));
  return (
    <>
      {links.map((link) => (
        <span key={link.direction} className="card-status state-handed_over">
          {link.direction === "to" ? t("helper.handed_over_to", { name: link.name }) : t("helper.handed_over_from", { name: link.name })}
        </span>
      ))}
      {warnings.map((row) => {
        const text = row.kind === "limit" ? t("card.warn_limit", { message: row.message }) : t("card.warn_kit", { message: row.message });
        return (
          <span key={row.kind} className="card-warn" role="status" title={text}>
            {text}
          </span>
        );
      })}
      {context?.kind === "percent" && (
        <span className="card-meta" title={t("card.context_at", { at: context.at ?? "–" })}>
          {t("card.context", { percent: context.percent })}
        </span>
      )}
      {context?.kind === "unreadable" && (
        <span className="card-meta" title={context.reason}>
          {t("card.context_unreadable")}
        </span>
      )}
    </>
  );
}
