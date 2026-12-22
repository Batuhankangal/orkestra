import { useEffect, useMemo, useRef, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import { anyOn, settingHidden, useFeatures } from "../features";
import { fieldKind, parseFieldValue, type SettingSchema } from "../settings-kind";
import type { SettingChange } from "../types";
import DevicesPanel from "./DevicesPanel";
import About from "./About";

interface Props {
  settings: SettingSchema[];
  epoch: number;
  historyVersion: number;
  focusKey: string | null;
  onFocused: () => void;
  onValue: (key: string, value: unknown) => void;
  /** Opens the Features screen (the switches live there, not in this list). */
  onOpenFeatures?: () => void;
}

function same(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function brief(value: unknown): string {
  if (value === null || value === undefined) return "";
  return typeof value === "string" ? value : JSON.stringify(value);
}

export function Field({ schema, onValue }: { schema: SettingSchema; onValue: (key: string, value: unknown) => void }) {
  const t = useT();
  const kind = fieldKind(schema);
  const [draft, setDraft] = useState(brief(schema.value));
  const [error, setError] = useState("");
  const id = `setting-${schema.key}`;

  useEffect(() => setDraft(brief(schema.value)), [schema.value]);

  async function save(value: unknown) {
    setError("");
    try {
      const result = await invoke("settings.set", { key: schema.key, value });
      onValue(schema.key, result && "new" in result ? result.new : value);
    } catch (cause) {
      setError(t("settings.save_failed", { code: errorCode(cause) }));
      setDraft(brief(schema.value));
    }
  }

  function commitText() {
    if (draft === brief(schema.value)) return;
    const value = parseFieldValue(schema, draft);
    if (value === null) {
      setError(
        schema.min !== undefined || schema.max !== undefined
          ? t("settings.range", { min: schema.min ?? "", max: schema.max ?? "" })
          : t("settings.invalid"),
      );
      return;
    }
    void save(value);
  }

  async function reset() {
    setError("");
    try {
      await invoke("settings.reset", { key: schema.key });
      onValue(schema.key, schema.default);
    } catch (cause) {
      setError(t("settings.save_failed", { code: errorCode(cause) }));
    }
  }

  let control;
  if (kind === "switch") {
    const on = schema.value === true;
    control = (
      <button id={id} role="switch" aria-checked={on} className="switch" onClick={() => save(!on)}>
        <span className="switch-knob" />
      </button>
    );
  } else if (kind === "select") {
    control = (
      <select id={id} value={brief(schema.value)} onChange={(event) => save(event.target.value)}>
        {(schema.allowed ?? []).map((option) => (
          <option key={option.value} value={option.value}>
            {option.label}
          </option>
        ))}
      </select>
    );
  } else {
    control = (
      <input
        id={id}
        type={kind === "number" ? "number" : "text"}
        inputMode={kind === "number" ? "numeric" : undefined}
        min={schema.min}
        max={schema.max}
        className={kind === "number" ? "number-input" : "text-input"}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commitText}
        onKeyDown={(event) => {
          if (event.key === "Enter") commitText();
          if (event.key === "Escape") setDraft(brief(schema.value));
        }}
        spellCheck={false}
        aria-invalid={error ? true : undefined}
        aria-describedby={`${id}-desc`}
      />
    );
  }

  const changed = !same(schema.value, schema.default);
  return (
    <div className="setting-row" id={`row-${schema.key}`}>
      <div className="setting-text">
        <label htmlFor={id}>{schema.title}</label>
        <p id={`${id}-desc`}>{schema.description}</p>
        <span className="setting-key">
          <span className="mono">{schema.key}</span>
          {schema.scope !== "global" && <span className="scope">{t(`scope.${schema.scope}` as const)}</span>}
        </span>
        {error && (
          <p className="inline-error" role="alert">
            {error}
          </p>
        )}
      </div>
      <div className="setting-control">
        {control}
        <button
          className="text-button"
          onClick={reset}
          disabled={!changed}
          title={t("settings.default_is", { value: brief(schema.default) })}
        >
          {t("settings.reset")}
        </button>
      </div>
    </div>
  );
}

export default function SettingsPage({ settings, epoch, historyVersion, focusKey, onFocused, onValue, onOpenFeatures }: Props) {
  const t = useT();
  const features = useFeatures();
  const [filter, setFilter] = useState("");
  const [history, setHistory] = useState<SettingChange[]>([]);
  const [historyError, setHistoryError] = useState("");
  const [flash, setFlash] = useState<string | null>(null);
  const flashTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    invoke("settings.history", { limit: 30 })
      .then((result) => live && setHistory(result?.changes ?? []))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [epoch, historyVersion]);

  useEffect(() => {
    if (!focusKey) return;
    setFilter("");
    requestAnimationFrame(() => {
      const row = document.getElementById(`row-${focusKey}`);
      row?.scrollIntoView({ block: "center" });
      (document.getElementById(`setting-${focusKey}`) as HTMLElement | null)?.focus();
      setFlash(focusKey);
      if (flashTimer.current) clearTimeout(flashTimer.current);
      flashTimer.current = setTimeout(() => setFlash(null), 1600);
      onFocused();
    });
  }, [focusKey, onFocused]);

  const groups = useMemo(() => {
    const needle = filter.trim().toLocaleLowerCase();
    const map = new Map<string, SettingSchema[]>();
    for (const item of settings) {
      // Feature switches live on the Features screen; a feature that is off hides its own settings.
      if (settingHidden(features, item.key)) continue;
      if (needle && !`${item.key} ${item.title} ${item.description}`.toLocaleLowerCase().includes(needle)) continue;
      const group = item.key.split(".")[0];
      map.set(group, [...(map.get(group) ?? []), item]);
    }
    return [...map.entries()];
  }, [settings, filter, features]);

  async function undo(changeId?: string) {
    setHistoryError("");
    try {
      await invoke("settings.undo", changeId ? { change_id: changeId } : {});
    } catch (cause) {
      setHistoryError(t("settings.undo_failed", { code: errorCode(cause) }));
    }
  }

  const titleOf = (key: string) => settings.find((item) => item.key === key)?.title ?? key;

  return (
    <div className="settings">
      <div className="page-head">
        <h1>{t("settings.heading")}</h1>
        {onOpenFeatures && (
          <button className="button" onClick={onOpenFeatures}>
            {t("settings.open_features")}
          </button>
        )}
        <input
          className="filter"
          type="search"
          value={filter}
          onChange={(event) => setFilter(event.target.value)}
          placeholder={t("settings.filter")}
          aria-label={t("settings.filter")}
        />
      </div>
      <div className="settings-columns">
        <div className="settings-list">
          {!filter.trim() && anyOn(features, ["remote", "autostart", "telegram"]) && <DevicesPanel epoch={epoch} />}
          {settings.length === 0 && <p className="muted">{t("settings.loading")}</p>}
          {settings.length > 0 && groups.length === 0 && <p className="muted">{t("settings.no_match")}</p>}
          {groups.map(([group, items]) => (
            <section key={group} className="settings-group" aria-label={group}>
              <h2 className="mono">{group}</h2>
              {items.map((item) => (
                <div key={item.key} className={flash === item.key ? "flash" : undefined}>
                  <Field schema={item} onValue={onValue} />
                </div>
              ))}
            </section>
          ))}
          {!filter.trim() && <About epoch={epoch} />}
        </div>
        <aside className="history" aria-label={t("history.heading")}>
          <div className="history-head">
            <h2>{t("history.heading")}</h2>
            <button
              className="button"
              onClick={() => undo()}
              disabled={!history.some((change) => !change.undone)}
            >
              {t("history.undo_last")}
            </button>
          </div>
          {historyError && (
            <p className="inline-error" role="alert">
              {historyError}
            </p>
          )}
          {history.length === 0 && <p className="muted">{t("history.empty")}</p>}
          <ol className="history-list">
            {history.map((change) => (
              <li key={change.change_id} className={change.undone ? "undone" : undefined}>
                <div className="history-line">
                  <span className="history-title">{titleOf(change.key)}</span>
                  {!change.undone && (
                    <button className="text-button" onClick={() => undo(change.change_id)}>
                      {t("history.undo")}
                    </button>
                  )}
                  {change.undone && <span className="muted">{t("history.undone")}</span>}
                </div>
                <div className="history-values mono">
                  {t("history.change", {
                    from: brief(change.old) || t("history.empty_value"),
                    to: brief(change.new) || t("history.empty_value"),
                  })}
                </div>
                <div className="history-meta">
                  {t("history.meta", { actor: change.actor, at: formatTime(change.at) })}
                </div>
              </li>
            ))}
          </ol>
        </aside>
      </div>
    </div>
  );
}

function formatTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(date.getDate())}.${pad(date.getMonth() + 1)} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}
