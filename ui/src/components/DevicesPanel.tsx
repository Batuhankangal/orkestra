import { useCallback, useEffect, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import { isOn, useFeatures } from "../features";
import { joinStatus } from "../status";
import type { AutostartStatus, DeviceRecord, DeviceScope, PairStart, RemoteStatus, TelegramStatus } from "../types";

const SCOPES: DeviceScope[] = ["tam", "onayla", "gor"];

function scopeOf(value: unknown): DeviceScope | null {
  return SCOPES.includes(value as DeviceScope) ? (value as DeviceScope) : null;
}

/** Settings section "Telefon ve cihazlar": remote access, pairing, paired devices, start at sign-in, Telegram. */
export default function DevicesPanel({ epoch }: { epoch: number }) {
  const t = useT();
  const features = useFeatures();
  const remoteOn = isOn(features, "remote");
  const autostartOn = isOn(features, "autostart");
  const telegramOn = isOn(features, "telegram");
  const [remote, setRemote] = useState<RemoteStatus | null>(null);
  const [devices, setDevices] = useState<DeviceRecord[]>([]);
  const [caller, setCaller] = useState<string | null>(null);
  const [autostart, setAutostart] = useState<AutostartStatus | null>(null);
  const [telegram, setTelegram] = useState<TelegramStatus | null>(null);
  const [address, setAddress] = useState("");
  const [scope, setScope] = useState<DeviceScope>("tam");
  const [pairing, setPairing] = useState<PairStart | null>(null);
  const [copied, setCopied] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [confirming, setConfirming] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // A command of a feature that is off is not called at all (the core would answer feature_off).
  const load = useCallback(() => {
    if (remoteOn) {
      invoke("remote.status", {})
        .then((result: RemoteStatus) => {
          setRemote(result ?? null);
          const candidates = result?.candidates ?? [];
          setAddress((current) => current || result?.address || candidates[0]?.address || "");
        })
        .catch((cause) => setError(t("devices.failed", { code: errorCode(cause) })));
      invoke("device.list", {})
        .then((result) => {
          setDevices((result?.devices ?? []) as DeviceRecord[]);
          setCaller(result?.caller_device ?? null);
        })
        .catch(() => undefined);
    }
    if (autostartOn) {
      invoke("app.autostart.status", {})
        .then((result) => setAutostart((result ?? null) as AutostartStatus | null))
        .catch(() => undefined);
    }
    if (telegramOn) {
      invoke("telegram.status", {})
        .then((result) => setTelegram((result ?? null) as TelegramStatus | null))
        .catch(() => undefined);
    }
  }, [t, remoteOn, autostartOn, telegramOn]);

  useEffect(() => {
    if (epoch > 0) load();
  }, [epoch, load]);

  async function run(task: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (cause) {
      setError(t("devices.failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
      load();
    }
  }

  const startPairing = () =>
    run(async () => {
      setCopied(false);
      const params: Record<string, unknown> = { scope };
      if (address) params.address = address;
      setPairing((await invoke("device.pair.start", params)) as PairStart);
    });

  const cancelPairing = () =>
    run(async () => {
      await invoke("device.pair.cancel", {});
      setPairing(null);
    });

  const rename = (device: DeviceRecord) =>
    run(async () => {
      const name = draft.trim();
      setRenaming(null);
      if (!name || name === device.name) return;
      await invoke("device.rename", { device_id: device.device_id, name });
    });

  // device.revoke cannot be undone: the second click on the confirmation row is the confirmation.
  const revoke = (device: DeviceRecord) =>
    run(async () => {
      setConfirming(null);
      await invoke("device.revoke", { device_id: device.device_id, confirm: true });
    });

  const toggleAutostart = () =>
    run(async () => {
      if (autostart?.enabled) await invoke("app.autostart.disable", {});
      else await invoke("app.autostart.enable", {});
    });

  const baseUrl = pairing?.url ?? remote?.url ?? null;
  const link = pairing && baseUrl ? `${baseUrl}#pair=${pairing.code}` : null;

  async function copy() {
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  }

  const candidates = remote?.candidates ?? [];
  const waiting = !pairing && remote?.pairing?.active;

  return (
    <section className="settings-group devices" aria-labelledby="devices-heading">
      <div className="devices-head">
        <h2 id="devices-heading">{t("devices.heading")}</h2>
        <button className="text-button" onClick={load} disabled={busy}>
          {t("devices.refresh")}
        </button>
      </div>
      {error && <p className="inline-error" role="alert">{error}</p>}
      {remoteOn && !remote && !error && <p className="muted">{t("devices.loading")}</p>}

      {remoteOn && remote && (
        <div className="devices-block">
          <h3>{t("devices.remote")}</h3>
          <p>{remote.enabled ? t("devices.remote_on") : t("devices.remote_off")}</p>
          {remote.listening && remote.url ? <p className="mono wrap">{t("devices.listening", { url: remote.url })}</p> : remote.enabled && <p>{t("devices.not_listening")}</p>}
          {remote.error && <p className="inline-error">{t("devices.error", { error: remote.error })}</p>}

          <div className="pair-controls">
            <label className="field">
              <span>{t("devices.address")}</span>
              {candidates.length > 0 ? (
                <select value={address} onChange={(event) => setAddress(event.target.value)}>
                  {candidates.map((item) => (
                    <option key={item.address} value={item.address}>
                      {item.name ? `${item.address} (${item.name})` : item.address}
                    </option>
                  ))}
                </select>
              ) : (
                <span className="muted">{t("devices.no_candidates")}</span>
              )}
            </label>
            <label className="field">
              <span>{t("devices.scope")}</span>
              <select value={scope} onChange={(event) => setScope(scopeOf(event.target.value) ?? "tam")}>
                {SCOPES.map((item) => (
                  <option key={item} value={item}>
                    {t(`devices.scope.${item}` as const)}
                  </option>
                ))}
              </select>
            </label>
            <button className="button primary" onClick={startPairing} disabled={busy}>
              {t("devices.pair_start")}
            </button>
          </div>

          {waiting && (
            <div className="pair-result">
              <p>{t("devices.pair_active", { at: remote.pairing?.expires_at_local ?? "–" })}</p>
              <button className="button" onClick={cancelPairing} disabled={busy}>
                {t("devices.pair_cancel")}
              </button>
            </div>
          )}

          {pairing && (
            <div className="pair-result">
              <span className="muted">{t("devices.code")}</span>
              <span className="pair-code mono">{pairing.code}</span>
              <span className="muted">
                {joinStatus([
                  t("devices.expires", { at: pairing.expires_at_local ?? pairing.expires_at }),
                  t("devices.attempts", { count: pairing.attempts_left }),
                  t(`devices.scope.${scopeOf(pairing.scope) ?? "tam"}` as const),
                ])}
              </span>
              {pairing.error && <p className="inline-error">{t("devices.error", { error: pairing.error })}</p>}
              {link && (
                <>
                  <span className="muted">{t("devices.link")}</span>
                  <div className="pair-link">
                    <input className="mono" readOnly value={link} onFocus={(event) => event.target.select()} aria-label={t("devices.link")} />
                    <button className="button" onClick={copy}>
                      {t("devices.copy")}
                    </button>
                  </div>
                  {copied && <span className="muted" role="status">{t("devices.copied")}</span>}
                </>
              )}
              <div>
                <button className="button" onClick={cancelPairing} disabled={busy}>
                  {t("devices.pair_cancel")}
                </button>
              </div>
            </div>
          )}
        </div>
      )}

      {remoteOn && (
      <div className="devices-block">
        <h3>{t("devices.list")}</h3>
        {devices.length === 0 && <p className="muted">{t("devices.none")}</p>}
        <ul className="device-list">
          {devices.map((device) => {
            const deviceScope = scopeOf(device.scope);
            return (
              <li key={device.device_id} className={device.revoked_at ? "revoked" : undefined}>
                <div className="device-line">
                  {renaming === device.device_id ? (
                    <input
                      value={draft}
                      autoFocus
                      aria-label={t("devices.rename_label", { name: device.name })}
                      onChange={(event) => setDraft(event.target.value)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter") rename(device);
                        if (event.key === "Escape") setRenaming(null);
                      }}
                    />
                  ) : (
                    <span className="device-name">{device.name}</span>
                  )}
                  <div className="device-actions">
                    {renaming === device.device_id ? (
                      <button className="button" onClick={() => rename(device)} disabled={busy}>
                        {t("devices.save")}
                      </button>
                    ) : (
                      !device.revoked_at && (
                        <button
                          className="text-button"
                          onClick={() => {
                            setDraft(device.name);
                            setRenaming(device.device_id);
                          }}
                        >
                          {t("devices.rename")}
                        </button>
                      )
                    )}
                    {!device.revoked_at && (
                      <button className="text-button danger-text" onClick={() => setConfirming(confirming === device.device_id ? null : device.device_id)} aria-expanded={confirming === device.device_id}>
                        {t("devices.revoke")}
                      </button>
                    )}
                  </div>
                </div>
                <span className="device-meta">
                  {joinStatus([
                    deviceScope ? t(`devices.scope.${deviceScope}` as const) : device.scope,
                    caller === device.device_id && t("devices.this_device"),
                    t("devices.paired_at", { at: device.created_at_local ?? device.created_at }),
                    device.last_seen_at && t("devices.last_seen", { at: device.last_seen_at }),
                    device.revoked_at && t("devices.revoked_at", { at: device.revoked_at }),
                  ])}
                </span>
                {confirming === device.device_id && (
                  <div className="confirm-row" role="group">
                    <p>{t("devices.revoke_confirm", { name: device.name })}</p>
                    <div className="form-row">
                      <button className="button" onClick={() => setConfirming(null)}>
                        {t("common.cancel")}
                      </button>
                      <button className="button danger" onClick={() => revoke(device)} disabled={busy}>
                        {t("devices.revoke")}
                      </button>
                    </div>
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      </div>
      )}

      {autostartOn && autostart && (
        <div className="devices-block setting-row">
          <div className="setting-text">
            <label htmlFor="autostart-switch">{t("devices.autostart")}</label>
            <p>{t("devices.autostart_desc")}</p>
            {autostart.enabled && !autostart.matches && <p className="inline-error">{t("devices.autostart_mismatch")}</p>}
          </div>
          <div className="setting-control">
            <button id="autostart-switch" role="switch" aria-checked={autostart.enabled} className="switch" onClick={toggleAutostart} disabled={busy}>
              <span className="switch-knob" />
            </button>
          </div>
        </div>
      )}

      {telegramOn && telegram && (
        <div className="devices-block">
          <h3>{t("devices.telegram")}</h3>
          {!telegram.enabled ? (
            <p>{t("devices.tg_off")}</p>
          ) : (
            <>
              <p>{telegram.running ? t("devices.tg_running", { pid: telegram.pid ?? "–" }) : t("devices.tg_stopped")}</p>
              <p>{telegram.chat_registered ? t("devices.tg_chat_yes") : t("devices.tg_chat_no")}</p>
              <p>
                {telegram.forward_to_chef
                  ? t("devices.tg_forward_on", { terminal: telegram.chef_terminal ?? "–" })
                  : t("devices.tg_forward_off")}
              </p>
              {telegram.dropped > 0 && <p>{t("devices.tg_dropped", { count: telegram.dropped })}</p>}
            </>
          )}
          {telegram.last_error && <p className="inline-error">{t("devices.tg_error", { error: telegram.last_error })}</p>}
          {telegram.setup_hint && <p className="muted wrap">{telegram.setup_hint}</p>}
        </div>
      )}
    </section>
  );
}
