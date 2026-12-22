import { useCallback, useEffect, useState } from "react";
import { core, errorCode, invoke } from "../core";
import { isOn, useFeatures } from "../features";
import { useT } from "../i18n";
import { showUpdate, type InstallInfo, type UpdateStatus } from "../install";

// Events after which the number of running agents or the offered version may differ.
const REFRESH = new Set(["update.available", "update.changed", "terminal.opened", "terminal.closed", "terminal.exited"]);

/** "Güncelleme var" (Kur, Sonra) and the warning when an installed program has another version. */
export default function UpdateStrip({ epoch }: { epoch: number }) {
  const t = useT();
  const on = isOn(useFeatures(), "update");
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  const [info, setInfo] = useState<InstallInfo | null>(null);
  const [postponed, setPostponed] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const load = useCallback(() => {
    if (!on) {
      setStatus(null);
      return;
    }
    invoke("update.status", {})
      .then((result) => setStatus(result as UpdateStatus))
      .catch(() => undefined);
  }, [on]);

  useEffect(() => {
    if (epoch === 0) return;
    load();
    const client = core();
    if (!client) return;
    return client.onEvent((event) => {
      if (on && REFRESH.has(event.kind)) load();
    });
  }, [epoch, load, on]);

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    // The versions are read in the background after the core starts: ask again a few times.
    const read = (left: number) => {
      invoke("app.info", {})
        .then((result: InstallInfo) => {
          if (!live) return;
          setInfo(result);
          if (result.components_pending && left > 0) timer = setTimeout(() => read(left - 1), 1000);
        })
        .catch(() => undefined);
    };
    read(10);
    return () => {
      live = false;
      if (timer) clearTimeout(timer);
    };
  }, [epoch]);

  async function install() {
    setBusy(true);
    setError("");
    try {
      await invoke("update.install", { confirm: true });
    } catch (cause) {
      setError(t("update.failed", { code: errorCode(cause), message: cause instanceof Error ? cause.message : "" }));
      setBusy(false);
    }
  }

  const wrong = info?.version_errors ?? [];
  const offer = on && showUpdate(status, postponed);
  if (!offer && wrong.length === 0) return null;
  return (
    <>
      {wrong.length > 0 && (
        <div className="strip version-strip" role="alert" data-version-errors>
          {t("update.version_mismatch", {
            version: info?.version ?? "",
            files: wrong.map((item) => `${item.file} (${item.version ?? t("update.no_version")})`).join(", "),
          })}
        </div>
      )}
      {offer && status?.available && (
        <div className="strip update-strip" role="status" data-update={status.available.version}>
          <span>
            {t("update.available", { version: status.available.version })} {t("update.agents", { count: status.agents_running })}
            {!status.installed && ` ${t("update.not_installed")}`}
          </span>
          {error && <span className="inline-error">{error}</span>}
          <button className="button primary" disabled={busy || status.installing || !status.installed} onClick={install}>
            {busy || status.installing ? t("update.installing") : t("update.install")}
          </button>
          <button className="text-button" disabled={busy} onClick={() => setPostponed(status.available!.version)}>
            {t("update.later")}
          </button>
        </div>
      )}
    </>
  );
}
