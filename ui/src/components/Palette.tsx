import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { errorCode, invoke } from "../core";
import { searchHidden, useFeatures } from "../features";
import { useT } from "../i18n";
import { IconBack, IconSearch } from "../Icons";
import type { SearchResult } from "../types";

interface Props {
  onClose: () => void;
  onOpenSetting: (key: string) => void;
}

interface CommandRecord {
  id: string;
  title: string;
  summary: string;
  when_to_use?: string;
  params?: { properties?: Record<string, { type?: string | string[]; description?: string }>; required?: string[] };
  returns?: unknown;
  settings?: string[];
  examples?: unknown[];
  permission?: "read" | "write" | "destructive";
  undo?: string;
  since?: string;
}

// Read commands the palette may run without arguments. Each call is written with its literal id
// so the registry check can see it; a command outside this table only shows its card.
const RUNNABLE: Record<string, () => Promise<unknown>> = {
  "app.info": () => invoke("app.info", {}),
  "project.list": () => invoke("project.list", {}),
  "terminal.list": () => invoke("terminal.list", {}),
  "agent.list": () => invoke("agent.list", {}),
  "approval.list": () => invoke("approval.list", {}),
  "settings.list": () => invoke("settings.list", {}),
  "settings.history": () => invoke("settings.history", {}),
  "events.list": () => invoke("events.list", {}),
  "guide.render": () => invoke("guide.render", {}),
};

function canRun(record: CommandRecord): boolean {
  return record.permission === "read" && (record.params?.required ?? []).length === 0 && record.id in RUNNABLE;
}

function show(value: unknown): string {
  if (typeof value === "string") return value;
  return JSON.stringify(value, null, 2);
}

function guideText(value: unknown): string | null {
  return value && typeof value === "object" && typeof (value as { markdown?: unknown }).markdown === "string"
    ? (value as { markdown: string }).markdown
    : null;
}

export default function Palette({ onClose, onOpenSetting }: Props) {
  const t = useT();
  const features = useFeatures();
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<SearchResult[]>([]);
  const [index, setIndex] = useState(0);
  const [record, setRecord] = useState<CommandRecord | null>(null);
  const [output, setOutput] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [running, setRunning] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const seq = useRef(0);
  const previousFocus = useRef<Element | null>(document.activeElement);

  useEffect(() => {
    const before = previousFocus.current;
    return () => {
      if (before instanceof HTMLElement) before.focus();
    };
  }, []);

  useEffect(() => {
    if (record) return;
    const mine = ++seq.current;
    const timer = setTimeout(() => {
      invoke("command.search", { query, limit: 20, kind: "all" })
        .then((result) => {
          if (mine !== seq.current) return;
          // A command or setting of a feature that is off is not offered.
          setResults(((result?.results ?? []) as SearchResult[]).filter((item) => !searchHidden(features, item)));
          setIndex(0);
          setError("");
        })
        .catch((cause) => {
          if (mine === seq.current) setError(t("palette.search_failed", { code: errorCode(cause) }));
        });
    }, query ? 70 : 0);
    return () => clearTimeout(timer);
  }, [query, record, t, features]);

  async function choose(item: SearchResult | undefined) {
    if (!item) return;
    if (item.kind === "setting") {
      onOpenSetting(item.id);
      return;
    }
    setError("");
    setOutput(null);
    try {
      const described = await invoke("command.describe", { id: item.id });
      setRecord(described as CommandRecord);
      requestAnimationFrame(() => dialog.current?.focus());
    } catch (cause) {
      setError(t("palette.describe_failed", { code: errorCode(cause) }));
    }
  }

  async function run(target: CommandRecord) {
    const runner = RUNNABLE[target.id];
    if (!runner) return;
    setRunning(true);
    setError("");
    try {
      setOutput(show(await runner()));
    } catch (cause) {
      setError(t("palette.run_failed", { code: errorCode(cause) }));
    } finally {
      setRunning(false);
    }
  }

  function back() {
    setRecord(null);
    setOutput(null);
    setError("");
    requestAnimationFrame(() => input.current?.focus());
  }

  function onKey(event: ReactKeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      if (record) back();
      else onClose();
      return;
    }
    if (record) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setIndex((value) => Math.min(value + 1, results.length - 1));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setIndex((value) => Math.max(value - 1, 0));
    } else if (event.key === "Enter") {
      event.preventDefault();
      void choose(results[index]);
    }
  }

  useEffect(() => {
    document.getElementById(`palette-item-${index}`)?.scrollIntoView({ block: "nearest" });
  }, [index]);

  const params = record?.params?.properties ? Object.entries(record.params.properties) : [];
  const required = new Set(record?.params?.required ?? []);
  const guide = guideText(output === null ? null : safeParse(output));

  return (
    <div className="overlay" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div
        className="palette"
        role="dialog"
        aria-modal="true"
        aria-label={t("palette.label")}
        onKeyDown={onKey}
        ref={dialog}
        tabIndex={-1}
      >
        {!record ? (
          <>
            <div className="palette-input">
              <IconSearch />
              <input
                ref={input}
                autoFocus
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder={t("palette.placeholder")}
                aria-label={t("palette.placeholder")}
                role="combobox"
                aria-expanded={results.length > 0}
                aria-controls="palette-list"
                aria-activedescendant={results.length ? `palette-item-${index}` : undefined}
                spellCheck={false}
              />
            </div>
            {error && <p className="inline-error">{error}</p>}
            <ul className="palette-list" id="palette-list" role="listbox" aria-label={t("palette.results")}>
              {results.map((item, position) => (
                <li
                  key={`${item.kind}:${item.id}`}
                  id={`palette-item-${position}`}
                  role="option"
                  aria-selected={position === index}
                  className={position === index ? "active" : ""}
                  onMouseMove={() => setIndex(position)}
                  onClick={() => choose(item)}
                >
                  <span className="result-kind">{t(item.kind === "setting" ? "palette.kind_setting" : "palette.kind_command")}</span>
                  <span className="result-text">
                    <span className="result-title">{item.title}</span>
                    <span className="result-summary">{item.summary}</span>
                  </span>
                  <span className="result-id mono">{item.id}</span>
                </li>
              ))}
            </ul>
            {results.length === 0 && !error && <p className="palette-empty">{t("palette.no_results")}</p>}
          </>
        ) : (
          <div className="card">
            <div className="card-head">
              <button className="icon-button" onClick={back} aria-label={t("common.back")} title={t("common.back")}>
                <IconBack />
              </button>
              <div className="card-title">
                <h2>{record.title}</h2>
                <span className="mono">{record.id}</span>
              </div>
              {canRun(record) && (
                <button className="button primary" onClick={() => run(record)} disabled={running}>
                  {running ? t("palette.running") : t("palette.run")}
                </button>
              )}
            </div>
            <div className="card-body">
              <p>{record.summary}</p>
              {record.when_to_use && (
                <section>
                  <h3>{t("command.when_to_use")}</h3>
                  <p>{record.when_to_use}</p>
                </section>
              )}
              <section>
                <h3>{t("command.params")}</h3>
                {params.length === 0 ? (
                  <p className="muted">{t("command.no_params")}</p>
                ) : (
                  <dl className="param-list">
                    {params.map(([name, schema]) => (
                      <div key={name}>
                        <dt>
                          <span className="mono">{name}</span>
                          {!required.has(name) && <span className="optional">{t("command.optional")}</span>}
                        </dt>
                        <dd>
                          <span className="mono muted">{Array.isArray(schema.type) ? schema.type.join(" | ") : schema.type}</span>
                          {schema.description ? ` ${schema.description}` : ""}
                        </dd>
                      </div>
                    ))}
                  </dl>
                )}
              </section>
              {record.examples && record.examples.length > 0 && (
                <section>
                  <h3>{t("command.example")}</h3>
                  <pre className="code">{show(record.examples[0])}</pre>
                </section>
              )}
              <dl className="facts">
                <div>
                  <dt>{t("command.permission")}</dt>
                  <dd>{record.permission ? t(`permission.${record.permission}` as const) : t("common.unknown")}</dd>
                </div>
                <div>
                  <dt>{t("command.undo")}</dt>
                  <dd className="mono">{record.undo ?? t("common.unknown")}</dd>
                </div>
                {record.since && (
                  <div>
                    <dt>{t("command.since")}</dt>
                    <dd className="mono">{record.since}</dd>
                  </div>
                )}
              </dl>
              {error && <p className="inline-error">{error}</p>}
              {output !== null && (
                <section>
                  <h3>{t("command.result")}</h3>
                  <pre className="code result">{guide ?? output}</pre>
                </section>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function safeParse(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}
