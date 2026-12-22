import { useCallback, useState } from "react";
import { useT } from "../i18n";
import { decisionTabs, useFeatures } from "../features";
import DebatePanel from "./DebatePanel";
import ReviewPanel from "./ReviewPanel";
import RoomPanel from "./RoomPanel";

type Tab = "rooms" | "debates" | "reviews";

/** Rooms, debates and reviews in one page with three tabs. */
export default function DecisionPage({ epoch }: { epoch: number }) {
  const t = useT();
  const features = useFeatures();
  const visible = decisionTabs(features);
  const [picked, setTab] = useState<Tab>("rooms");
  // A tab whose feature is off takes no space; the page falls to the first tab that is still on.
  const tab: Tab | null = visible.includes(picked) ? picked : visible[0] ?? null;
  const [focusDebate, setFocusDebate] = useState<string | null>(null);
  const clearFocus = useCallback(() => setFocusDebate(null), []);
  const labels: Record<Tab, string> = {
    rooms: t("decision.rooms"),
    debates: t("decision.debates"),
    reviews: t("decision.reviews"),
  };
  const tabs = visible.map((id) => ({ id, label: labels[id] }));
  if (tab === null) return null;
  return (
    <div className="decision-page">
      <div className="decision-tabs" role="tablist" aria-label={t("decision.label")}>
        {tabs.map((item) => (
          <button key={item.id} role="tab" aria-selected={tab === item.id} className={tab === item.id ? "selected" : ""} onClick={() => setTab(item.id)}>
            {item.label}
          </button>
        ))}
      </div>
      <div className="decision-body">
        {tab === "rooms" && <RoomPanel epoch={epoch} />}
        {tab === "debates" && <DebatePanel epoch={epoch} focusId={focusDebate} onFocused={clearFocus} />}
        {tab === "reviews" && (
          <ReviewPanel
            epoch={epoch}
            onDebate={(debate) => {
              setFocusDebate(debate.debate_id);
              setTab("debates");
            }}
          />
        )}
      </div>
    </div>
  );
}
