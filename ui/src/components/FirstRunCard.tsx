import { useEffect, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import { installable } from "../install";
import type { PresetInfo, ProgramInfo } from "../types";

interface Props {
  programs: ProgramInfo[];
  busy: boolean;
  onInstall: (program: ProgramInfo) => void;
  onCheck: () => void;
}

/** New installation with no agent program: the official install command and a ready preset. */
export default function FirstRunCard({ programs, busy, onInstall, onCheck }: Props) {
  const t = useT();
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  const [message, setMessage] = useState("");

  useEffect(() => {
    let live = true;
    invoke("preset.list", {})
      .then((result) => live && setPresets((result?.presets ?? []) as PresetInfo[]))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, []);

  async function apply(preset: PresetInfo) {
    setMessage("");
    try {
      await invoke("preset.apply", { name: preset.name });
      setMessage(t("first_run.preset_done", { title: preset.title || preset.name }));
    } catch (cause) {
      setMessage(t("features.failed", { code: errorCode(cause) }));
    }
  }

  return (
    <section className="first-run" aria-label={t("first_run.heading")} data-first-run>
      <h2>{t("first_run.heading")}</h2>
      <p>{t("first_run.body")}</p>
      <ul className="first-run-list">
        {installable(programs).map((program) => (
          <li key={program.name} data-program={program.name}>
            <span className="program-name">{program.title || program.name}</span>
            <code className="mono wrap">{program.install_command}</code>
            <button className="button" disabled={busy} onClick={() => onInstall(program)}>
              {t("first_run.run", { name: program.title || program.name })}
            </button>
          </li>
        ))}
      </ul>
      <div className="empty-actions">
        <button className="text-button" disabled={busy} onClick={onCheck}>
          {t("first_run.check")}
        </button>
      </div>
      {presets.length > 0 && (
        <div className="first-run-presets">
          <p>{t("first_run.preset")}</p>
          {presets.map((preset) => (
            <button key={preset.name} className="button" data-preset={preset.name} title={preset.summary} onClick={() => apply(preset)}>
              {preset.title || preset.name}
            </button>
          ))}
        </div>
      )}
      {message && <p role="status">{message}</p>}
    </section>
  );
}
