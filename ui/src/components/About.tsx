import { useEffect, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import { isOn, useFeatures } from "../features";
import type { InstallInfo } from "../install";

interface License {
  name: string;
  version: string;
  license: string;
  source: string;
}

/** Versions of the installed programs (app.info) and the searchable license list (app.licenses). */
export default function About({ epoch }: { epoch: number }) {
  const t = useT();
  const [info, setInfo] = useState<InstallInfo | null>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [licenses, setLicenses] = useState<{ total: number; packages: License[] } | null>(null);
  const [error, setError] = useState("");
  const updates = isOn(useFeatures(), "update");
  const [checked, setChecked] = useState("");

  async function check() {
    setChecked(t("about.checking"));
    try {
      const status = await invoke("update.check", {});
      if (status?.error) setChecked(t("about.check_failed", { code: status.error.code }));
      else setChecked(status?.available ? t("update.available", { version: status.available.version }) : t("about.up_to_date"));
    } catch (cause) {
      setChecked(t("about.check_failed", { code: errorCode(cause) }));
    }
  }

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    invoke("app.info", {})
      .then((result: InstallInfo) => live && setInfo(result))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [epoch]);

  useEffect(() => {
    if (!open || epoch === 0) return;
    let live = true;
    invoke("app.licenses", { query })
      .then((result) => live && setLicenses(result))
      .catch((cause) => live && setError(t("about.failed", { code: errorCode(cause) })));
    return () => {
      live = false;
    };
  }, [open, query, epoch, t]);

  const components = info?.components ?? [];
  return (
    <section className="settings-group about" aria-label={t("about.heading")}>
      <h2>{t("about.heading")}</h2>
      <p data-app-version>{t("about.version", { version: info?.version ?? "" })}</p>
      {info?.install && !info.install.installed && <p className="muted">{t("about.not_installed")}</p>}
      {updates && (
        <div className="empty-actions">
          <button className="button" onClick={check}>
            {t("about.check")}
          </button>
          {checked && <span role="status">{checked}</span>}
        </div>
      )}
      {components.length > 0 && (
        <ul className="program-list" data-components>
          {components.map((item) => (
            <li key={item.file}>
              <span className="mono">{item.file}</span>
              <span className={item.ok ? "muted" : "inline-error"}>{item.version ?? t("update.no_version")}</span>
            </li>
          ))}
        </ul>
      )}
      <button className="text-button" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
        {t("about.licenses")}
      </button>
      {open && (
        <div className="licenses">
          <input
            className="filter"
            type="search"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t("about.search")}
            aria-label={t("about.search")}
          />
          {error && <p className="inline-error">{error}</p>}
          {licenses && <p className="muted">{t("about.count", { shown: licenses.packages.length, total: licenses.total })}</p>}
          <ul className="program-list license-list">
            {licenses?.packages.map((item) => (
              <li key={`${item.source}-${item.name}-${item.version}`}>
                <span>{`${item.name} ${item.version}`}</span>
                <span className="muted">{item.license}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
    </section>
  );
}
