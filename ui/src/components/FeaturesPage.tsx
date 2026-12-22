import { useCallback, useEffect, useState } from "react";
import { CoreCallError, errorCode, invoke } from "../core";
import { useT, type Translate } from "../i18n";
import type { SettingSchema } from "../settings-kind";
import type { Feature, PresetChange, PresetInfo, PresetPreview } from "../types";
import { Field } from "./SettingsPage";
import ProgramFeatures from "./ProgramFeatures";
import { INLINE_SETTINGS, settingsInline } from "../features";

interface Props {
  features: Feature[];
  loaded: boolean;
  loadError: string;
  settings: SettingSchema[];
  epoch: number;
  onValue: (key: string, value: unknown) => void;
  /** The core confirmed a switch; the shared feature state follows. */
  onChanged: (name: string, enabled: boolean) => void;
  /** Reload the feature list (after a preset). */
  onReload: () => void;
}

function show(value: unknown): string {
  if (value === null || value === undefined) return "–";
  return typeof value === "string" ? value : JSON.stringify(value);
}

/** What a preset would change, and which features it cannot turn on. */
export function PresetPreviewView({ t, preview }: { t: Translate; preview: PresetPreview }) {
  return (
    <div className="preset-preview">
      <p>{t("features.preview_heading")}</p>
      {preview.changes.length === 0 && <p className="muted">{t("features.preview_empty")}</p>}
      <ul className="preset-changes">
        {preview.changes.map((change: PresetChange) => (
          <li key={change.key} className="mono wrap">
            {t("features.change", { key: change.key, from: show(change.from), to: show(change.to) })}
          </li>
        ))}
      </ul>
      {preview.blocked.map((item) => (
        <p key={item.feature} className="inline-error">
          {t("features.blocked", { feature: item.feature, reason: item.reason })}
        </p>
      ))}
    </div>
  );
}

const INLINE = (feature: Feature) => INLINE_SETTINGS.includes(feature.name);

interface RowProps {
  t: Translate;
  feature: Feature;
  open: boolean;
  error: string;
  busy: boolean;
  settings: SettingSchema[];
  onToggle: () => void;
  onOpen: () => void;
  onValue: (key: string, value: unknown) => void;
}

/** One feature: title, one sentence, switch; the settings open from the row. */
export function FeatureRow({ t, feature, open, error, busy, settings, onToggle, onOpen, onValue }: RowProps) {
  const id = `feature-${feature.name}`;
  const own = feature.settings.map((key) => settings.find((item) => item.key === key)).filter((item): item is SettingSchema => !!item);
  return (
    <li className="feature-row" id={`row-${id}`} data-feature={feature.name} data-enabled={feature.enabled}>
      <div className="setting-row">
        <div className="setting-text">
          <label htmlFor={id}>{feature.title}</label>
          <p>{feature.summary}</p>
          {feature.needs && <p className="feature-needs">{t("features.needs", { needs: feature.needs })}</p>}
          {!feature.enabled && !feature.available && feature.unavailable_reason && (
            <p className="feature-needs">{t("features.unavailable", { reason: feature.unavailable_reason })}</p>
          )}
          {error && (
            <p className="inline-error" role="alert">
              {error}
            </p>
          )}
        </div>
        <div className="setting-control">
          <button
            id={id}
            role="switch"
            aria-checked={feature.enabled}
            aria-label={t("features.switch", { title: feature.title })}
            className="switch"
            disabled={busy}
            onClick={onToggle}
          >
            <span className="switch-knob" />
          </button>
          {own.length > 0 && !INLINE(feature) && (
            <button className="text-button" onClick={onOpen} aria-expanded={open}>
              {open ? t("features.settings_close") : t("features.settings_open")}
            </button>
          )}
        </div>
      </div>
      {(open && !INLINE(feature) || settingsInline(feature)) && own.length > 0 && (
        <div className="feature-settings" data-inline-settings={settingsInline(feature) ? "" : undefined}>
          {settingsInline(feature) && <p className="feature-settings-title">{t(feature.name === "web" ? "features.web_settings" : feature.name === "browser" ? "features.browser_settings" : "features.hands_settings")}</p>}
          {own.map((schema) => (
            <Field key={schema.key} schema={schema} onValue={onValue} />
          ))}
        </div>
      )}
    </li>
  );
}

function PresetBar({ epoch, onReload }: { epoch: number; onReload: () => void }) {
  const t = useT();
  const [presets, setPresets] = useState<PresetInfo[]>([]);
  const [lastUndo, setLastUndo] = useState<unknown>(null);
  const [chosen, setChosen] = useState("");
  const [preview, setPreview] = useState<PresetPreview | null>(null);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [saveName, setSaveName] = useState("");
  const [busy, setBusy] = useState(false);

  const load = useCallback(() => {
    invoke("preset.list", {})
      .then((result) => {
        setPresets((result?.presets ?? []) as PresetInfo[]);
        setLastUndo(result?.last_undo ?? null);
      })
      .catch((cause) => setError(t("features.failed", { code: errorCode(cause) })));
  }, [t]);

  useEffect(() => {
    if (epoch > 0) load();
  }, [epoch, load]);

  async function choose(name: string) {
    setChosen(name);
    setPreview(null);
    setMessage("");
    setError("");
    if (!name) return;
    try {
      setPreview((await invoke("preset.show", { name })) as PresetPreview);
    } catch (cause) {
      setError(t("features.failed", { code: errorCode(cause) }));
    }
  }

  async function run(task: () => Promise<void>) {
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (cause) {
      setError(cause instanceof CoreCallError && cause.message ? cause.message : t("features.failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
      load();
      onReload();
    }
  }

  const apply = () =>
    run(async () => {
      const result = await invoke("preset.apply", { name: chosen });
      setMessage(t("features.applied", { count: result?.changes?.length ?? 0, skipped: result?.skipped?.length ?? 0 }));
      setPreview(null);
      setChosen("");
    });

  const undo = () =>
    run(async () => {
      await invoke("preset.undo", {});
      setMessage(t("features.undone"));
    });

  const save = () =>
    run(async () => {
      const name = saveName.trim();
      if (!name) return;
      await invoke("preset.save", { name });
      setMessage(t("features.saved", { name }));
      setSaving(false);
      setSaveName("");
    });

  return (
    <section className="preset-bar" aria-label={t("features.preset_label")}>
      <div className="preset-line">
        <label htmlFor="preset-select">{t("features.preset_label")}</label>
        <select id="preset-select" value={chosen} onChange={(event) => choose(event.target.value)} disabled={busy}>
          <option value="">{t("features.preset_choose")}</option>
          {presets.map((preset) => (
            <option key={preset.name} value={preset.name}>
              {preset.title || preset.name}
            </option>
          ))}
        </select>
        <button className="button primary" onClick={apply} disabled={busy || !chosen || !preview}>
          {t("features.apply")}
        </button>
        {lastUndo ? (
          <button className="button" onClick={undo} disabled={busy}>
            {t("features.undo")}
          </button>
        ) : null}
      </div>
      {chosen && presets.find((preset) => preset.name === chosen)?.summary && (
        <p className="muted">{presets.find((preset) => preset.name === chosen)?.summary}</p>
      )}
      {preview && <PresetPreviewView t={t} preview={preview} />}
      {message && <p role="status">{message}</p>}
      {error && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
      {saving ? (
        <div className="inline-form">
          <input value={saveName} onChange={(event) => setSaveName(event.target.value)} placeholder={t("features.save_name")} aria-label={t("features.save_name")} />
          <button className="button" onClick={save} disabled={busy || !saveName.trim()}>
            {t("features.save_submit")}
          </button>
          <button className="button" onClick={() => setSaving(false)}>
            {t("common.cancel")}
          </button>
        </div>
      ) : (
        <button className="text-button" onClick={() => setSaving(true)}>
          {t("features.save_open")}
        </button>
      )}
    </section>
  );
}

export default function FeaturesPage({ features, loaded, loadError, settings, epoch, onValue, onChanged, onReload }: Props) {
  const t = useT();
  const [openRow, setOpenRow] = useState<string | null>(null);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState<string | null>(null);

  async function toggle(feature: Feature) {
    setBusy(feature.name);
    setErrors((current) => ({ ...current, [feature.name]: "" }));
    try {
      if (feature.enabled) await invoke("feature.disable", { name: feature.name });
      else await invoke("feature.enable", { name: feature.name });
      onChanged(feature.name, !feature.enabled);
    } catch (cause) {
      // A refused enable carries the reason in its message (for example a second program is missing).
      const message = cause instanceof CoreCallError && cause.message ? cause.message : t("features.failed", { code: errorCode(cause) });
      setErrors((current) => ({ ...current, [feature.name]: message }));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="settings features-page">
      <div className="page-head">
        <h1>{t("features.heading")}</h1>
      </div>
      <div className="features-body">
        <PresetBar epoch={epoch} onReload={onReload} />
        {!loaded && !loadError && <p className="muted">{t("features.loading")}</p>}
        {loadError && (
          <p className="inline-error" role="alert">
            {t("features.load_failed", { code: loadError })}
          </p>
        )}
        <ul className="feature-list">
          {features.map((feature) => (
            <FeatureRow
              key={feature.name}
              t={t}
              feature={feature}
              open={openRow === feature.name}
              error={errors[feature.name] ?? ""}
              busy={busy === feature.name}
              settings={settings}
              onToggle={() => toggle(feature)}
              onOpen={() => setOpenRow((current) => (current === feature.name ? null : feature.name))}
              onValue={onValue}
            />
          ))}
        </ul>
        <ProgramFeatures epoch={epoch} />
      </div>
    </div>
  );
}
