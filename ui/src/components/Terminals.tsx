import { useCallback, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { core, CoreCallError, errorCode, invoke } from "../core";
import { joinStatus, modelText, usageText } from "../status";
import { isOn, useFeatures } from "../features";
import { useT } from "../i18n";
import { IconClose, IconPlus } from "../Icons";
import type { TerminalLook } from "../terminal-host";
import type { SettingOption } from "../settings-kind";
import type { ProgramInfo, ProgramList, ShellId, TerminalInfo } from "../types";
import { launchParams } from "../launch";
import type { Selection } from "./Sidebar";
import TerminalView from "./TerminalView";
import FirstRunCard from "./FirstRunCard";
import { installTerminalParams, needsFirstRun } from "../install";
import LaunchInfo from "./LaunchInfo";

interface Props {
  epoch: number;
  ready: boolean;
  selection: Selection;
  options: { fontSize: unknown; fontFamily: unknown; scrollback: unknown; cursorBlink: unknown };
  /** Allowed values of setting terminal.default_shell: only shells found on this machine. */
  shells: SettingOption[];
  defaultShell: ShellId | null;
  /** A terminal picked in the agent tree; applied once per nonce when it is in the list. */
  want?: { id: number; nonce: number } | null;
}

const FALLBACK_FONT = '"IBM Plex Mono", ui-monospace, monospace';

function toLook(options: Props["options"]): TerminalLook {
  const family = typeof options.fontFamily === "string" && options.fontFamily.trim() ? options.fontFamily.trim() : "";
  return {
    fontSize: typeof options.fontSize === "number" && options.fontSize > 0 ? options.fontSize : 13,
    fontFamily: family ? `${family}, ${FALLBACK_FONT}` : FALLBACK_FONT,
    scrollback: typeof options.scrollback === "number" && options.scrollback >= 0 ? options.scrollback : 5000,
    cursorBlink: options.cursorBlink === true,
  };
}

function belongs(terminal: TerminalInfo, projectId: string | null): boolean {
  return projectId === null ? !terminal.project_id : terminal.project_id === projectId;
}

/** "Sade aç" and the user's own flags; both apply to the next agent launch. */
export function LaunchOptions(props: { plain: boolean; extraText: string; onPlain: (value: boolean) => void; onExtra: (value: string) => void }) {
  const t = useT();
  return (
    <div className="launch-options" role="group" aria-label={t("launch.options")}>
      <label className="launch-check" title={t("launch.plain_hint")}>
        <input type="checkbox" checked={props.plain} onChange={(event) => props.onPlain(event.target.checked)} />
        <span>{t("launch.plain")}</span>
      </label>
      <label className="launch-extra">
        <span>{t("launch.extra")}</span>
        <input
          className="mono"
          value={props.extraText}
          onChange={(event) => props.onExtra(event.target.value)}
          placeholder={t("launch.extra_placeholder")}
          spellCheck={false}
        />
      </label>
    </div>
  );
}

export default function Terminals({ epoch, ready, selection, options, shells, defaultShell, want = null }: Props) {
  const t = useT();
  const features = useFeatures();
  const { projectId, cwd } = selection;
  const [terminals, setTerminals] = useState<TerminalInfo[]>([]);
  const [programs, setPrograms] = useState<ProgramInfo[]>([]);
  const [plain, setPlain] = useState(false);
  const [extraText, setExtraText] = useState("");
  const [activeId, setActiveId] = useState<number | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [renaming, setRenaming] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const lastActive = useRef(new Map<string, number>());
  const appliedWant = useRef<number | null>(null);
  const wantRef = useRef(want);
  wantRef.current = want;
  const menuRef = useRef<HTMLDivElement>(null);
  const projectKey = projectId ?? "";

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    const params = projectId ? { project_id: projectId } : {};
    invoke("terminal.list", params)
      .then((result) => {
        if (!live) return;
        const list = ((result?.terminals ?? []) as TerminalInfo[]).filter((item) => belongs(item, projectId));
        setTerminals(list);
        setActiveId((current) => {
          const wanted = wantRef.current;
          if (wanted && appliedWant.current !== wanted.nonce && list.some((item) => item.id === wanted.id)) {
            appliedWant.current = wanted.nonce;
            return wanted.id;
          }
          const remembered = lastActive.current.get(projectKey);
          if (current !== null && list.some((item) => item.id === current)) return current;
          if (remembered !== undefined && list.some((item) => item.id === remembered)) return remembered;
          return list[0]?.id ?? null;
        });
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [epoch, projectId, projectKey]);

  // The stored PATH is read again: a program installed after the core started is found.
  const loadPrograms = useCallback(() => {
    invoke("agent.programs", { refresh_path: true })
      .then((result: ProgramList | undefined) => setPrograms(result?.programs ?? []))
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (epoch > 0) loadPrograms();
  }, [epoch, loadPrograms]);

  async function installAgent(program: ProgramInfo) {
    setBusy(true);
    setError("");
    try {
      const result = await invoke("terminal.open", installTerminalParams(program));
      added(result?.terminal);
    } catch (cause) {
      setError(t("terminal.open_failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    if (activeId !== null) lastActive.current.set(projectKey, activeId);
  }, [activeId, projectKey]);

  useEffect(() => {
    const client = core();
    if (!client) return;
    return client.onEvent((event) => {
      const data = event.data ?? {};
      const patch = (id: number, change: Partial<TerminalInfo>) =>
        setTerminals((list) => list.map((item) => (item.id === id ? { ...item, ...change } : item)));
      switch (event.kind) {
        case "terminal.opened": {
          const terminal = data.terminal as TerminalInfo | undefined;
          if (!terminal || !belongs(terminal, projectId)) return;
          setTerminals((list) => (list.some((item) => item.id === terminal.id) ? list : [...list, terminal]));
          break;
        }
        case "terminal.closed":
          setTerminals((list) => list.filter((item) => item.id !== data.terminal_id));
          setActiveId((current) => (current === data.terminal_id ? null : current));
          break;
        case "terminal.exited":
          patch(data.terminal_id, { running: false, exit_code: data.exit_code ?? null });
          break;
        case "terminal.renamed":
          patch(data.terminal_id, { title: data.title });
          break;
        case "agent.status":
          patch(data.terminal_id, { agent_status: data.status ?? null });
          break;
        case "terminal.title":
          patch(data.terminal_id, { osc_title: data.title ?? null });
          break;
      }
    });
  }, [projectId]);

  // A terminal picked in the tree wins once its list is loaded.
  useEffect(() => {
    if (!want || appliedWant.current === want.nonce) return;
    if (!terminals.some((item) => item.id === want.id)) return;
    appliedWant.current = want.nonce;
    setActiveId(want.id);
  }, [want, terminals]);

  // Keep a valid active tab after closes.
  useEffect(() => {
    if (activeId === null && terminals.length > 0) setActiveId(terminals[terminals.length - 1].id);
  }, [activeId, terminals]);

  useEffect(() => {
    if (!menuOpen) return;
    const onDown = (event: MouseEvent) => {
      if (!menuRef.current?.contains(event.target as Node)) setMenuOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [menuOpen]);

  function added(terminal: TerminalInfo | undefined) {
    if (!terminal) return;
    setTerminals((list) => (list.some((item) => item.id === terminal.id) ? list : [...list, terminal]));
    setActiveId(terminal.id);
  }

  async function openShell(shell: ShellId) {
    setMenuOpen(false);
    setBusy(true);
    setError("");
    try {
      const params: Record<string, unknown> = { shell };
      if (cwd) params.cwd = cwd;
      if (projectId) params.project_id = projectId;
      const result = await invoke("terminal.open", params);
      added(result?.terminal);
    } catch (cause) {
      setError(t("terminal.open_failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
    }
  }

  async function launchAgent(agent: ProgramInfo) {
    setMenuOpen(false);
    setBusy(true);
    setError("");
    try {
      const params = launchParams({ program: agent.name, cwd, projectId, plain, extraText });
      const result = await invoke("agent.launch", params);
      added(result?.terminal);
    } catch (cause) {
      // The agent limit is the core's rule; its message names the limit, the setting and the running agents.
      if (cause instanceof CoreCallError && cause.code === "limit_reached") setError(cause.message);
      else setError(t("agent.launch_failed", { name: agent.title, code: errorCode(cause) }));
    } finally {
      setBusy(false);
    }
  }

  async function close(terminal: TerminalInfo) {
    setError("");
    try {
      // terminal.close is destructive: the user clicking close is the confirmation (MIMARI §5).
      await invoke("terminal.close", { terminal_id: terminal.id, confirm: true });
      setTerminals((list) => list.filter((item) => item.id !== terminal.id));
      if (activeId === terminal.id) setActiveId(null);
    } catch (cause) {
      setError(t("terminal.close_failed", { code: errorCode(cause) }));
    }
  }

  async function commitRename(terminal: TerminalInfo) {
    const title = draft.trim();
    setRenaming(null);
    if (!title || title === terminal.title) return;
    try {
      await invoke("terminal.rename", { terminal_id: terminal.id, title });
      setTerminals((list) => list.map((item) => (item.id === terminal.id ? { ...item, title } : item)));
    } catch (cause) {
      setError(t("terminal.rename_failed", { code: errorCode(cause) }));
    }
  }

  function startRename(terminal: TerminalInfo) {
    setDraft(terminal.title);
    setRenaming(terminal.id);
  }

  function onTabKey(event: ReactKeyboardEvent, terminal: TerminalInfo, index: number) {
    if (event.key === "F2") {
      event.preventDefault();
      startRename(terminal);
    } else if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
      const next = terminals[(index + (event.key === "ArrowRight" ? 1 : terminals.length - 1)) % terminals.length];
      if (next) {
        setActiveId(next.id);
        document.getElementById(`tab-${next.id}`)?.focus();
      }
    }
  }

  const active = terminals.find((item) => item.id === activeId) ?? null;
  const look = toLook(options);
  // Only installed programs are offered; "not installed" is told in the agent list (features screen).
  const available = programs.filter((program) => program.installed);

  const newMenu = (
    <div className="menu-anchor" ref={menuRef}>
      <button
        className="icon-button"
        onClick={() => {
          if (!menuOpen) loadPrograms();
          setMenuOpen((open) => !open);
        }}
        disabled={busy || !ready}
        aria-label={t("terminal.new")}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        title={t("terminal.new")}
      >
        <IconPlus />
      </button>
      {menuOpen && (
        <div className="menu" role="menu">
          <div className="menu-group" role="presentation">{t("terminal.menu_shells")}</div>
          {shells.map((shell) => (
            <button key={shell.value} role="menuitem" onClick={() => openShell(shell.value)}>
              {shell.label}
            </button>
          ))}
          <div className="menu-group" role="presentation">{t("terminal.menu_agents")}</div>
          {available.length === 0 && <div className="menu-empty">{t("agent.none")}</div>}
          {available.map((agent) => (
            <button key={agent.name} role="menuitem" onClick={() => launchAgent(agent)}>
              {available.length === 1 ? t("agent.launch", { name: agent.title || agent.name }) : agent.title || agent.name}
            </button>
          ))}
          {available.length > 0 && (
            <LaunchOptions plain={plain} extraText={extraText} onPlain={setPlain} onExtra={setExtraText} />
          )}
        </div>
      )}
    </div>
  );

  return (
    <section className="terminals" aria-label={t("nav.terminals")}>
      <div className="tabbar">
        <div className="tabs" role="tablist" aria-label={t("terminal.tabs")}>
          {terminals.map((terminal, index) => {
            const selected = terminal.id === activeId;
            return (
              <div key={terminal.id} className={`tab${selected ? " selected" : ""}${terminal.running ? "" : " exited"}`}>
                {renaming === terminal.id ? (
                  <input
                    className="tab-rename"
                    value={draft}
                    autoFocus
                    aria-label={t("terminal.rename_label")}
                    onChange={(event) => setDraft(event.target.value)}
                    onBlur={() => commitRename(terminal)}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") commitRename(terminal);
                      if (event.key === "Escape") setRenaming(null);
                    }}
                  />
                ) : (
                  <button
                    id={`tab-${terminal.id}`}
                    role="tab"
                    aria-selected={selected}
                    tabIndex={selected ? 0 : -1}
                    className="tab-main"
                    onClick={() => setActiveId(terminal.id)}
                    onDoubleClick={() => startRename(terminal)}
                    onKeyDown={(event) => onTabKey(event, terminal, index)}
                    title={t("terminal.tab_hint")}
                  >
                    <span className="tab-title">{terminal.title || terminal.program}</span>
                    {terminal.agent_status ? (
                      <span className="tab-status">{terminal.agent_status}</span>
                    ) : !terminal.running ? (
                      <span className="tab-status">{t("terminal.exited", { code: terminal.exit_code ?? t("common.unknown") })}</span>
                    ) : null}
                  </button>
                )}
                <button
                  className="tab-close"
                  onClick={() => close(terminal)}
                  aria-label={t("terminal.close", { title: terminal.title || terminal.program })}
                  title={t("terminal.close", { title: terminal.title || terminal.program })}
                >
                  <IconClose />
                </button>
              </div>
            );
          })}
        </div>
        {newMenu}
      </div>
      {error && (
        <p className="inline-error bar-error" role="alert">
          {error}
        </p>
      )}
      {active ? (
        <>
          <div className="terminal-meta">
            <span className="mono" title={active.cwd}>
              {active.cwd}
            </span>
            <span>
              {joinStatus([
                active.running ? t("terminal.running", { pid: active.pid ?? t("common.unknown") }) : t("terminal.exited", { code: active.exit_code ?? t("common.unknown") }),
                modelText(active),
                active.running && usageText(active.usage),
                active.quiet && isOn(features, "quiet") && t("terminal.quiet", { programs: (active.quiet_because ?? []).join(", ") }),
              ])}
            </span>
          </div>
          <LaunchInfo card={active} />
          <TerminalView
            key={active.id}
            terminalId={active.id}
            label={active.title || active.program}
            epoch={epoch}
            ready={ready}
            look={look}
          />
        </>
      ) : (
        <div className="empty">
          <h1>{t("terminal.empty_title")}</h1>
          <p>{cwd ? t("terminal.empty_body_cwd", { cwd }) : t("terminal.empty_body")}</p>
          <div className="empty-actions">
            <button className="button primary" disabled={busy || !ready || !defaultShell} onClick={() => defaultShell && openShell(defaultShell)}>
              {t("terminal.open_default")}
            </button>
            {available.map((agent) => (
              <button key={agent.name} className="button" disabled={busy || !ready} onClick={() => launchAgent(agent)}>
                {t("agent.launch", { name: agent.title || agent.name })}
              </button>
            ))}
          </div>
          {available.length > 0 && (
            <LaunchOptions plain={plain} extraText={extraText} onPlain={setPlain} onExtra={setExtraText} />
          )}
          {needsFirstRun(programs) && <FirstRunCard programs={programs} busy={busy || !ready} onInstall={installAgent} onCheck={loadPrograms} />}
        </div>
      )}
    </section>
  );
}
