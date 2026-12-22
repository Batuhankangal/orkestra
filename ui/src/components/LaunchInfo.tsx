import { useT, type Translate } from "../i18n";
import type { CardLaunch, LaunchAddition } from "../types";

const NOT_REPORTED = ["session", "agent_door", "sub_agents", "model", "effort"];
type NotReportedKey = "card.not_reported.session" | "card.not_reported.agent_door" | "card.not_reported.sub_agents" | "card.not_reported.model" | "card.not_reported.effort";

/** One line for one addition: what Orkestra added. */
export function additionText(t: Translate, addition: LaunchAddition): string {
  if (addition.kind === "flag") return t("card.addition_flag", { args: (addition.args ?? []).join(" ") });
  if (addition.kind === "file") return t("card.addition_file", { name: addition.name ?? (addition.args ?? []).join(" ") });
  return t("card.addition_env", { name: addition.name ?? "", value: addition.value ?? "" });
}

/**
 * The launch facts of a card: what Orkestra added to the program launch (and how to turn each
 * off), a plain launch, "cannot be resumed", the program's own title and the source of the status.
 */
export default function LaunchInfo({ card }: { card: CardLaunch }) {
  const t = useT();
  const additions = card.launch_additions ?? [];
  const source = card.agent_status_source ?? null;
  const title = (card.osc_title ?? "").trim();
  const notReported = (card.not_reported ?? []).filter((key) => NOT_REPORTED.includes(key));
  const nothing = additions.length === 0 && !card.plain && card.resumable !== false && !title && !source && notReported.length === 0;
  if (nothing) return null;
  return (
    <div className="launch-info">
      {card.plain === true && <span className="card-meta wrap">{t("card.plain")}</span>}
      {card.plain !== true && additions.length > 0 && (
        <>
          <span className="card-meta wrap">{t("card.additions")}</span>
          <ul className="launch-additions">
            {additions.map((addition, index) => (
              <li key={`${addition.kind}-${index}`} className="card-meta wrap">
                <span className="mono">{additionText(t, addition)}</span>
                {addition.why ? ` · ${addition.why}` : ""}
                {addition.off ? ` · ${t("card.addition_off", { off: addition.off })}` : ""}
              </li>
            ))}
          </ul>
        </>
      )}
      {card.resumable === false && <span className="card-meta wrap">{t("card.not_resumable")}</span>}
      {notReported.length > 0 && (
        <span className="card-meta wrap">
          {t("card.not_reported", { list: notReported.map((key) => t(`card.not_reported.${key}` as NotReportedKey)).join(", ") })}
        </span>
      )}
      {title && <span className="card-meta wrap">{t("card.osc_title", { title })}</span>}
      {source && <span className="card-meta wrap">{t(`card.status_source.${source}` as const)}</span>}
    </div>
  );
}
