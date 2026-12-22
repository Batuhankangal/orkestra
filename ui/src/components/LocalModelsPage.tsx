import { useCallback, useEffect, useRef, useState } from "react";
import { core, CoreCallError, errorCode, invoke } from "../core";
import { useFeatureOn } from "../features";
import { useT, type Translate } from "../i18n";
import {
  applyDone,
  applyEngineChange,
  applyProgress,
  canRemove,
  clockText,
  engineStateKey,
  formatBytes,
  formatMb,
  formatSpeed,
  hasPull,
  progressPercent,
  pullNoteKey,
  roomOf,
  sourceKey,
  unverifiedFields,
  visiblePulls,
  type CatalogItem,
  type EndpointItem,
  type EngineInfo,
  type EngineStatus,
  type GpuInfo,
  type InstalledItem,
  type LocalList,
  type LocalStatus,
  type PullInfo,
} from "../local-models";

interface EngineProps {
  t: Translate;
  engine: EngineInfo | null;
  engineStatus: EngineStatus | null;
  gpu: GpuInfo | null;
  busy: boolean;
  onInstall: () => void;
  onStart: () => void;
  onStop: () => void;
}

/** Engine: state, version and package, install when missing, start and stop, the error tail. */
export function EngineSection({ t, engine, engineStatus, gpu, busy, onInstall, onStart, onStop }: EngineProps) {
  const state = engine?.state ?? "stopped";
  const active = engineStatus?.active ?? null;
  const missing = engineStatus !== null && active === null;
  const version = engine?.version ?? active?.version ?? null;
  const pack = engine?.package ?? active?.package ?? null;
  const stops = clockText(engine?.stops_at);
  const live = state === "running" || state === "starting";
  return (
    <section className="local-section" aria-labelledby="local-engine-heading">
      <h2 id="local-engine-heading">{t("local.engine.heading")}</h2>
      <p data-engine-state={state}>{t(engineStateKey(state))}</p>
      {version && <p className="local-line">{t("local.engine.version", { version, package: pack ?? "–" })}</p>}
      {missing && (
        <div className="local-block">
          <p>{t("local.engine.missing")}</p>
          {engineStatus?.recommended && (
            <p className="local-line">{t("local.engine.recommended", { package: engineStatus.recommended.package, reason: engineStatus.recommended.reason })}</p>
          )}
          <div className="local-actions">
            <button className="button primary" onClick={onInstall} disabled={busy}>
              {t("local.engine.install")}
            </button>
          </div>
        </div>
      )}
      {state === "running" && (
        <div className="local-block">
          {engine?.base_url && <p className="local-line mono">{t("local.engine.address", { address: engine.base_url })}</p>}
          {engine?.context ? <p className="local-line">{t("local.engine.context", { context: engine.context })}</p> : null}
          {engine?.chat_only && <p className="local-line">{t("local.engine.chat_only", { reason: engine.chat_only_reason || "–" })}</p>}
          {stops && <p className="local-line">{t("local.engine.stops_at", { time: stops })}</p>}
        </div>
      )}
      {gpu && (gpu.total_mb || gpu.name) && (
        <p className="local-line">
          {t("local.gpu", { name: gpu.name || "–", total: formatMb(gpu.total_mb), free: formatMb(gpu.free_mb) })}
        </p>
      )}
      {state === "error" && engine?.error_tail && (
        <pre className="local-tail mono" tabIndex={0} aria-label={t("local.engine.error_tail")}>
          {engine.error_tail}
        </pre>
      )}
      <div className="local-actions">
        <button className="button" onClick={onStart} disabled={busy || live || missing}>
          {t("local.engine.start")}
        </button>
        <button className="button" onClick={onStop} disabled={busy || !live}>
          {t("local.engine.stop")}
        </button>
      </div>
    </section>
  );
}

/** Downloads: a bar with bytes and speed for each running one; the end state of the others. */
export function PullList({ t, pulls, onCancel, busy }: { t: Translate; pulls: PullInfo[]; onCancel: (pull: PullInfo) => void; busy: boolean }) {
  if (pulls.length === 0) return null;
  return (
    <section className="local-section" aria-labelledby="local-pulls-heading">
      <h2 id="local-pulls-heading">{t("local.pulls.heading")}</h2>
      <ul className="local-list">
        {visiblePulls(pulls).map((pull) => {
          const percent = progressPercent(pull.bytes, pull.total);
          const note = pullNoteKey(pull);
          return (
            <li key={pull.pull_id} className="local-row" data-pull={pull.pull_id} data-state={pull.state}>
              <div className="local-row-head">
                <span className="local-name wrap">{pull.target}</span>
                <span className="local-line">{t(`local.pull.state.${pull.state}` as const)}</span>
              </div>
              {pull.state === "running" && (
                <>
                  <div className="local-bar" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent ?? undefined}>
                    <div className="local-bar-fill" style={{ width: `${percent ?? 0}%` }} />
                  </div>
                  <p className="local-line" data-bytes={pull.bytes}>
                    {t("local.pull.amount", { bytes: formatBytes(pull.bytes), total: formatBytes(pull.total), speed: formatSpeed(pull.speed_bps) })}
                  </p>
                  <div className="local-actions">
                    <button className="button" onClick={() => onCancel(pull)} disabled={busy}>
                      {t("local.pull.cancel")}
                    </button>
                  </div>
                </>
              )}
              {note && <p className="local-line">{t(note)}</p>}
              {pull.state === "error" && pull.error && (
                <p className="inline-error" role="alert">
                  {pull.error}
                </p>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

interface CatalogProps {
  t: Translate;
  items: CatalogItem[];
  active: string | null;
  busy: boolean;
  onUse: (item: CatalogItem) => void;
  onPull: (item: CatalogItem) => void;
}

function toolsText(t: Translate, value: CatalogItem["tool_template"]): string {
  if (value === null || value === undefined) return t("local.catalog.tools_unknown");
  return value === false || value === "" ? t("local.catalog.tools_no") : t("local.catalog.tools_yes");
}

/** Catalog: the order the core gave; no "best" mark. */
export function CatalogSection({ t, items, active, busy, onUse, onPull }: CatalogProps) {
  return (
    <section className="local-section" aria-labelledby="local-catalog-heading">
      <h2 id="local-catalog-heading">{t("local.catalog.heading")}</h2>
      {items.length === 0 && <p className="muted">{t("local.catalog.empty")}</p>}
      <ul className="local-list">
        {items.map((item) => {
          const room = roomOf(item.room_bytes);
          const selected = active !== null && active === item.id;
          return (
            <li key={item.id} className="local-row" data-model={item.id} data-selected={selected}>
              <div className="local-row-head">
                <span className="local-name wrap">{item.title}</span>
                {selected && <span className="local-line">{t("local.selected")}</span>}
              </div>
              <p className="local-line mono wrap">{item.file}</p>
              <p className="local-line">
                {[
                  t("local.catalog.size", { size: formatBytes(item.bytes) }),
                  t("local.catalog.license", { license: item.license || "–" }),
                  t("local.catalog.context", { context: item.context ?? "–" }),
                  t("local.catalog.tools", { state: toolsText(t, item.tool_template) }),
                ].join(" · ")}
              </p>
              {room.kind === "none" && <p className="local-line local-warn">{t("local.catalog.no_room")}</p>}
              {room.kind === "left" && <p className="local-line">{t("local.catalog.room", { room: formatBytes(room.bytes) })}</p>}
              {item.uncensored && <p className="local-line">{t("local.catalog.uncensored")}</p>}
              {unverifiedFields(item).map((field) => (
                <p key={field} className="local-line" data-unverified={field}>
                  {t("local.catalog.unverified", { field })}
                </p>
              ))}
              <div className="local-actions">
                {item.installed ? (
                  <button className="button" onClick={() => onUse(item)} disabled={busy || selected}>
                    {t("local.use")}
                  </button>
                ) : (
                  <button className="button primary" onClick={() => onPull(item)} disabled={busy}>
                    {t("local.pull")}
                  </button>
                )}
              </div>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

interface InstalledProps {
  t: Translate;
  items: InstalledItem[];
  active: string | null;
  confirming: string | null;
  busy: boolean;
  onUse: (item: InstalledItem) => void;
  onAskRemove: (item: InstalledItem) => void;
  onConfirmRemove: (item: InstalledItem) => void;
  onCancelRemove: () => void;
}

/** Installed files: source and size; delete only for files Orkestra downloaded, after a second click. */
export function InstalledSection({ t, items, active, confirming, busy, onUse, onAskRemove, onConfirmRemove, onCancelRemove }: InstalledProps) {
  return (
    <section className="local-section" aria-labelledby="local-installed-heading">
      <h2 id="local-installed-heading">{t("local.installed.heading")}</h2>
      {items.length === 0 && <p className="muted">{t("local.installed.empty")}</p>}
      <ul className="local-list">
        {items.map((item) => {
          const selected = active !== null && active === item.id;
          return (
            <li key={item.id} className="local-row" data-installed={item.id} data-from={item.from}>
              <div className="local-row-head">
                <span className="local-name wrap">{item.id}</span>
                {selected && <span className="local-line">{t("local.selected")}</span>}
              </div>
              <p className="local-line">{t("local.installed.line", { source: t(sourceKey(item.from)), size: formatBytes(item.bytes) })}</p>
              <p className="local-line mono wrap">{item.path}</p>
              {(item.attachments ?? []).map((a) => (
                <p key={a.file} className="local-line" data-attachment={a.kind}>
                  {a.label}: {a.file} · {formatBytes(a.bytes)}
                </p>
              ))}
              {confirming === item.id && canRemove(item) && <p className="inline-error">{t("local.remove.warning", { size: formatBytes(item.bytes) })}</p>}
              <div className="local-actions">
                <button className="button" onClick={() => onUse(item)} disabled={busy || selected}>
                  {t("local.use")}
                </button>
                {canRemove(item) &&
                  (confirming === item.id ? (
                    <>
                      <button className="button danger" onClick={() => onConfirmRemove(item)} disabled={busy}>
                        {t("local.remove.confirm")}
                      </button>
                      <button className="button" onClick={onCancelRemove}>
                        {t("local.remove.cancel")}
                      </button>
                    </>
                  ) : (
                    <button className="button" data-remove={item.id} onClick={() => onAskRemove(item)} disabled={busy}>
                      {t("local.remove")}
                    </button>
                  ))}
              </div>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

interface EndpointProps {
  t: Translate;
  items: EndpointItem[];
  selected: string | null;
  busy: boolean;
  onUse: (item: EndpointItem) => void;
  onRemove: (item: EndpointItem) => void;
  onAdd: (draft: { name: string; url: string; model: string; context: string; tools: boolean }) => void;
}

/** Endpoints of servers the user runs: list, remove, use, and an add form. */
export function EndpointsSection({ t, items, selected, busy, onUse, onRemove, onAdd }: EndpointProps) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [model, setModel] = useState("");
  const [context, setContext] = useState("");
  const [tools, setTools] = useState(true);
  const ready = name.trim() !== "" && url.trim() !== "" && model.trim() !== "";
  return (
    <section className="local-section" aria-labelledby="local-endpoints-heading">
      <h2 id="local-endpoints-heading">{t("local.endpoints.heading")}</h2>
      {items.length === 0 && <p className="muted">{t("local.endpoints.empty")}</p>}
      <ul className="local-list">
        {items.map((item) => (
          <li key={item.name} className="local-row" data-endpoint={item.name}>
            <div className="local-row-head">
              <span className="local-name wrap">{item.name}</span>
              {selected === item.name && <span className="local-line">{t("local.selected")}</span>}
            </div>
            <p className="local-line mono wrap">{item.url}</p>
            <p className="local-line">
              {t("local.endpoints.line", {
                model: item.model || "–",
                context: item.context ?? "–",
                tools: item.tools === false ? t("local.catalog.tools_no") : t("local.catalog.tools_yes"),
              })}
            </p>
            <div className="local-actions">
              <button className="button" onClick={() => onUse(item)} disabled={busy || selected === item.name}>
                {t("local.use")}
              </button>
              <button className="button" onClick={() => onRemove(item)} disabled={busy}>
                {t("local.endpoints.remove")}
              </button>
            </div>
          </li>
        ))}
      </ul>
      <form
        className="local-form"
        onSubmit={(event) => {
          event.preventDefault();
          if (!ready) return;
          onAdd({ name: name.trim(), url: url.trim(), model: model.trim(), context: context.trim(), tools });
          setName("");
          setUrl("");
          setModel("");
          setContext("");
        }}
      >
        <label className="field">
          <span>{t("local.endpoints.name")}</span>
          <input className="text-input" value={name} onChange={(event) => setName(event.target.value)} />
        </label>
        <label className="field">
          <span>{t("local.endpoints.url")}</span>
          <input className="text-input" value={url} onChange={(event) => setUrl(event.target.value)} placeholder="http://127.0.0.1:1234/v1" />
        </label>
        <label className="field">
          <span>{t("local.endpoints.model")}</span>
          <input className="text-input" value={model} onChange={(event) => setModel(event.target.value)} />
        </label>
        <label className="field">
          <span>{t("local.endpoints.context")}</span>
          <input className="text-input" value={context} inputMode="numeric" onChange={(event) => setContext(event.target.value.replace(/[^0-9]/g, ""))} />
        </label>
        <label className="local-check">
          <input type="checkbox" checked={tools} onChange={(event) => setTools(event.target.checked)} />
          <span>{t("local.endpoints.tools")}</span>
        </label>
        <div className="local-actions">
          <button className="button primary" type="submit" disabled={busy || !ready}>
            {t("local.endpoints.add")}
          </button>
        </div>
      </form>
    </section>
  );
}

/** A model outside the catalog: Hugging Face repository and file name. */
export function ExternalPull({ t, busy, onPull }: { t: Translate; busy: boolean; onPull: (repo: string, file: string) => void }) {
  const [repo, setRepo] = useState("");
  const [file, setFile] = useState("");
  const ready = repo.trim() !== "" && file.trim() !== "";
  return (
    <section className="local-section" aria-labelledby="local-external-heading">
      <h2 id="local-external-heading">{t("local.external.heading")}</h2>
      <form
        className="local-form"
        onSubmit={(event) => {
          event.preventDefault();
          if (!ready) return;
          onPull(repo.trim(), file.trim());
          setFile("");
        }}
      >
        <label className="field">
          <span>{t("local.external.repo")}</span>
          <input className="text-input" value={repo} onChange={(event) => setRepo(event.target.value)} placeholder="owner/name" />
        </label>
        <label className="field">
          <span>{t("local.external.file")}</span>
          <input className="text-input" value={file} onChange={(event) => setFile(event.target.value)} placeholder="model-Q4_K_M.gguf" />
        </label>
        <div className="local-actions">
          <button className="button primary" type="submit" disabled={busy || !ready}>
            {t("local.pull")}
          </button>
        </div>
      </form>
    </section>
  );
}

/** The local models screen. Shown only while the local_models feature is on; driven by events. */
export default function LocalModelsPage({ epoch }: { epoch: number }) {
  const t = useT();
  const on = useFeatureOn("local_models");
  const [status, setStatus] = useState<LocalStatus | null>(null);
  const [list, setList] = useState<LocalList | null>(null);
  const [engineStatus, setEngineStatus] = useState<EngineStatus | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const pullsRef = useRef<PullInfo[]>([]);
  pullsRef.current = status?.pulls ?? [];

  const loadStatus = useCallback(() => {
    invoke("local.status", {})
      .then((result) => setStatus((result ?? null) as LocalStatus | null))
      .catch((cause) => setError(t("local.failed", { code: errorCode(cause) })));
  }, [t]);
  const loadList = useCallback(() => {
    invoke("local.list", {})
      .then((result) => setList((result ?? null) as LocalList | null))
      .catch((cause) => setError(t("local.failed", { code: errorCode(cause) })));
  }, [t]);
  const loadEngine = useCallback(() => {
    invoke("local.engine.status", {})
      .then((result) => setEngineStatus((result ?? null) as EngineStatus | null))
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (epoch > 0 && on) {
      loadStatus();
      loadList();
      loadEngine();
    }
  }, [epoch, on, loadStatus, loadList, loadEngine]);

  useEffect(() => {
    if (!on) return;
    const client = core();
    if (!client) return;
    return client.onEvent((event) => {
      const data = event.data ?? {};
      if (event.kind === "local.pull.progress") {
        // A download this screen has not seen yet (started elsewhere): ask the core once.
        if (!hasPull(pullsRef.current, data.pull_id)) loadStatus();
        else setStatus((current) => (current ? { ...current, pulls: applyProgress(current.pulls, data) } : current));
      } else if (event.kind === "local.pull.done") {
        setStatus((current) => (current ? { ...current, pulls: applyDone(current.pulls, data) } : current));
        loadList();
        loadEngine();
      } else if (event.kind === "local.engine.changed") {
        setStatus((current) => (current ? { ...current, engine: applyEngineChange(current.engine, data) } : current));
        loadStatus();
        loadEngine();
      }
    });
  }, [on, loadStatus, loadList, loadEngine]);

  if (!on) return null;

  async function run(task: () => Promise<unknown>, reload: () => void) {
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (cause) {
      setError(cause instanceof CoreCallError && cause.message ? cause.message : t("local.failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
      reload();
    }
  }
  const reloadChoice = () => {
    loadStatus();
    loadList();
  };

  const pulls = status?.pulls ?? [];
  const active = list?.active ?? status?.model ?? null;

  return (
    <div className="local-page">
      <div className="local-body">
        <h1>{t("local.heading")}</h1>
        {error && (
          <p className="inline-error" role="alert">
            {error}
          </p>
        )}
        {!status && !list && !error && <p className="muted">{t("local.loading")}</p>}
        <EngineSection
          t={t}
          engine={status?.engine ?? null}
          engineStatus={engineStatus}
          gpu={status?.gpu ?? null}
          busy={busy}
          onInstall={() => run(() => invoke("local.engine.update", {}), () => { loadStatus(); loadEngine(); })}
          onStart={() => run(() => invoke("local.start", {}), loadStatus)}
          onStop={() => run(() => invoke("local.stop", {}), loadStatus)}
        />
        <PullList
          t={t}
          pulls={pulls}
          busy={busy}
          onCancel={(pull) => run(() => invoke("local.pull.cancel", { pull_id: pull.pull_id }), loadStatus)}
        />
        <CatalogSection
          t={t}
          items={list?.catalog ?? []}
          active={active}
          busy={busy}
          onUse={(item) => run(() => invoke("local.use", { model: item.id }), reloadChoice)}
          onPull={(item) => run(() => invoke("local.pull", { model: item.id }), loadStatus)}
        />
        <InstalledSection
          t={t}
          items={list?.installed ?? []}
          active={active}
          confirming={confirming}
          busy={busy}
          onUse={(item) => run(() => invoke("local.use", { model: item.id }), reloadChoice)}
          onAskRemove={(item) => setConfirming(item.id)}
          onCancelRemove={() => setConfirming(null)}
          onConfirmRemove={(item) => {
            setConfirming(null);
            return run(() => invoke("local.remove", { model: item.id, confirm: true }), loadList);
          }}
        />
        <EndpointsSection
          t={t}
          items={list?.endpoints ?? []}
          selected={status?.endpoint ?? null}
          busy={busy}
          onUse={(item) => run(() => invoke("local.use", { endpoint: item.name }), reloadChoice)}
          onRemove={(item) => run(() => invoke("local.endpoints", { action: "remove", name: item.name }), loadList)}
          onAdd={(draft) => {
            const params: Record<string, unknown> = { action: "add", name: draft.name, url: draft.url, model: draft.model, tools: draft.tools };
            if (draft.context) params.context = Number(draft.context);
            return run(() => invoke("local.endpoints", params), loadList);
          }}
        />
        <ExternalPull t={t} busy={busy} onPull={(repo, file) => run(() => invoke("local.pull", { repo, file }), loadStatus)} />
      </div>
    </div>
  );
}
