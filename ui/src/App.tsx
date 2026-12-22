import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { core, errorCode, invoke, type CoreEvent, type CoreStatus } from "./core";
import { normalizeLang, TextContext, translator } from "./i18n";
import type { SettingSchema } from "./settings-kind";
import type { AgentTree, Approval, Ask, Feature, HelperCard, QuotaInfo, TerminalInfo, TreeNode } from "./types";
import { decisionVisible, FeaturesProvider, isOn, withEnabled, withSwitchValue, type FeatureState } from "./features";
import { chordOf, inTerminal, parseExceptions, shortcutOwner } from "./shortcuts";
import { handsToast, notifyPlan, pushToast, toastOf, type NotifyEvent, type Toast } from "./notify";
import { findNode } from "./tree";
import Sidebar, { type Selection, type View } from "./components/Sidebar";
import Terminals from "./components/Terminals";
import SettingsPage from "./components/SettingsPage";
import Palette from "./components/Palette";
import Approvals, { ApprovalList } from "./components/Approvals";
import AskCards, { AskList } from "./components/AskCards";
import { addAsk, dropAsk, sortAsks } from "./ask";
import Diff from "./components/Diff";
import NewsLine from "./components/NewsLine";
import UpdateStrip from "./components/UpdateStrip";
import NodeDetail from "./components/NodeDetail";
import DecisionPage from "./components/DecisionPage";
import FeaturesPage from "./components/FeaturesPage";
import LocalModelsPage from "./components/LocalModelsPage";
import SchedulePage from "./components/SchedulePanel";
import MediaPage from "./components/MediaPage";
import NotifyToasts from "./components/NotifyToasts";
import StateMark from "./components/StateMark";
import TerminalRead from "./components/TerminalRead";
import { IconBack } from "./Icons";

// Core events that change a card's state, status text or approval count.
const REFRESH_TERMINALS = new Set([
  "terminal.opened", "terminal.closed", "terminal.exited", "terminal.renamed",
  "agent.status", "approval.requested", "approval.resolved", "ask.requested", "ask.resolved", "task.changed", "project.changed", "helper.changed",
  "agent.context", "notice.created", "notice.closed", "terminal.title",
]);

// Card usage and elapsed time are refreshed at most this often, only while something runs
// and the window is visible (the core measures only when asked).
const CARD_REFRESH_MS = 5000;

// The elapsed text on tree nodes is minute-grained; one clock tick a minute is enough.
const CLOCK_MS = 60000;

const NARROW = "(max-width: 600px)";

type PhoneScreen = "tree" | "node" | "approvals" | "news" | "terminal" | "decision" | "local" | "schedule" | "media" | "features" | "settings";

function useNarrow(): boolean {
  const query = typeof window !== "undefined" && window.matchMedia ? window.matchMedia(NARROW) : null;
  const [narrow, setNarrow] = useState(query?.matches ?? false);
  useEffect(() => {
    if (!query) return;
    const sync = () => setNarrow(query.matches);
    sync();
    query.addEventListener("change", sync);
    return () => query.removeEventListener("change", sync);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return narrow;
}

const THEME_CACHE = "orkestra.theme";
const LANG_CACHE = "orkestra.lang";

function readSetting(settings: SettingSchema[], key: string): unknown {
  return settings.find((item) => item.key === key)?.value;
}

export default function App() {
  const client = core();
  const [status, setStatus] = useState<CoreStatus>(client?.status ?? "connecting");
  const [epoch, setEpoch] = useState(0);
  const [everReady, setEverReady] = useState(false);
  const [settings, setSettings] = useState<SettingSchema[]>([]);
  const [view, setView] = useState<View>("terminals");
  const [selection, setSelection] = useState<Selection>({ projectId: null, cwd: null });
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [focusKey, setFocusKey] = useState<string | null>(null);
  const [approvals, setApprovals] = useState<Approval[]>([]);
  const [asks, setAsks] = useState<Ask[]>([]);
  const [allTerminals, setAllTerminals] = useState<TerminalInfo[]>([]);
  const [helpers, setHelpers] = useState<HelperCard[]>([]);
  const [quota, setQuota] = useState<QuotaInfo | null>(null);
  const [projectsVersion, setProjectsVersion] = useState(0);
  const [historyVersion, setHistoryVersion] = useState(0);
  const [tree, setTree] = useState<AgentTree | null>(null);
  const [treeError, setTreeError] = useState("");
  const [treeVersion, setTreeVersion] = useState(0);
  const [now, setNow] = useState(() => Date.now());
  const [want, setWant] = useState<{ id: number; nonce: number } | null>(null);
  const [activeNodeId, setActiveNodeId] = useState<string | null>(null);
  const [screen, setScreen] = useState<PhoneScreen>("tree");
  const [featureList, setFeatureList] = useState<Feature[]>([]);
  const [featuresLoaded, setFeaturesLoaded] = useState(false);
  const [featuresError, setFeaturesError] = useState("");
  const [toasts, setToasts] = useState<Toast[]>([]);
  const narrow = useNarrow();
  const toastId = useRef(0);

  const lang = normalizeLang(readSetting(settings, "ui.language") ?? localStorage.getItem(LANG_CACHE));
  const themeValue = readSetting(settings, "ui.theme") ?? localStorage.getItem(THEME_CACHE);
  const theme = themeValue === "light" ? "light" : "dark";
  const t = useMemo(() => translator(lang), [lang]);
  const featureState: FeatureState = useMemo(() => ({ list: featureList, loaded: featuresLoaded }), [featureList, featuresLoaded]);

  // The event handlers read the newest values through refs (they are registered once).
  const settingsRef = useRef(settings);
  settingsRef.current = settings;
  const terminalsRef = useRef(allTerminals);
  terminalsRef.current = allTerminals;
  const tRef = useRef(t);
  tRef.current = t;

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem(THEME_CACHE, theme);
  }, [theme]);

  useEffect(() => {
    document.documentElement.lang = lang;
    document.title = t("app.name");
    localStorage.setItem(LANG_CACHE, lang);
  }, [lang, t]);

  useEffect(() => {
    if (!client) return;
    const offStatus = client.onStatus((next) => {
      setStatus(next);
      if (next === "ready") {
        setEverReady(true);
        setEpoch((value) => value + 1);
      }
    });
    if (client.status === "ready") {
      setEverReady(true);
      setEpoch((value) => value + 1);
    }
    return offStatus;
  }, [client]);

  const loadSettings = useCallback(() => {
    invoke("settings.list", {})
      .then((result) => setSettings(result?.settings ?? []))
      .catch(() => undefined);
  }, []);

  const loadFeatures = useCallback((language: string) => {
    invoke("feature.list", { lang: language })
      .then((result) => {
        setFeatureList((result?.features ?? []) as Feature[]);
        setFeaturesLoaded(true);
        setFeaturesError("");
      })
      .catch((cause) => setFeaturesError(errorCode(cause)));
  }, []);

  const loadTerminals = useCallback(() => {
    invoke("terminal.list", {})
      .then((result) => setAllTerminals(result?.terminals ?? []))
      .catch(() => undefined);
    invoke("helper.list", {})
      .then((result) => setHelpers(result?.helpers ?? []))
      .catch(() => undefined);
  }, []);

  const loadQuota = useCallback(() => {
    invoke("usage.read", {})
      .then((result) => setQuota(result ?? null))
      .catch(() => undefined);
  }, []);

  // Several events can arrive together (an exit and a status in one tick); one reload covers them.
  const reloadTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scheduleTerminals = useCallback(() => {
    if (reloadTimer.current) return;
    reloadTimer.current = setTimeout(() => {
      reloadTimer.current = null;
      loadTerminals();
    }, 80);
  }, [loadTerminals]);
  useEffect(
    () => () => {
      if (reloadTimer.current) clearTimeout(reloadTimer.current);
    },
    [],
  );

  // The tree comes only from tree.show: on connect and when the core says it changed.
  const loadTree = useCallback(() => {
    invoke("tree.show", {})
      .then((result) => {
        setTree((result ?? null) as AgentTree | null);
        setTreeError("");
        setTreeVersion((value) => value + 1);
      })
      .catch((cause) => setTreeError(errorCode(cause)));
  }, []);
  const treeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scheduleTree = useCallback(() => {
    if (treeTimer.current) return;
    treeTimer.current = setTimeout(() => {
      treeTimer.current = null;
      loadTree();
    }, 80);
  }, [loadTree]);
  useEffect(
    () => () => {
      if (treeTimer.current) clearTimeout(treeTimer.current);
    },
    [],
  );

  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), CLOCK_MS);
    return () => clearInterval(timer);
  }, []);

  const loadApprovals = useCallback(() => {
    invoke("approval.list", {})
      .then((result) => setApprovals(result?.approvals ?? []))
      .catch(() => undefined);
  }, []);

  // Question cards: with the feature off the core answers feature_off and the list stays empty.
  const loadAsks = useCallback(() => {
    invoke("ask.list", {})
      .then((result) => setAsks(sortAsks((result?.asks ?? []) as Ask[])))
      .catch(() => setAsks([]));
  }, []);

  // Titles and descriptions come from the core in the current language, so reload on language change too.
  useEffect(() => {
    if (epoch > 0) loadSettings();
  }, [epoch, lang, loadSettings]);

  // The feature list carries titles in the current language, so it reloads on a language change too.
  useEffect(() => {
    if (epoch > 0) loadFeatures(lang);
  }, [epoch, lang, loadFeatures]);

  useEffect(() => {
    if (epoch > 0) loadApprovals();
  }, [epoch, loadApprovals]);

  useEffect(() => {
    if (epoch > 0) loadAsks();
  }, [epoch, loadAsks]);

  useEffect(() => {
    if (epoch > 0) loadTerminals();
  }, [epoch, loadTerminals]);

  useEffect(() => {
    if (epoch > 0) loadQuota();
  }, [epoch, loadQuota]);

  useEffect(() => {
    if (epoch > 0) loadTree();
  }, [epoch, loadTree]);

  // Usage on the cards: poll only while a terminal runs and the window is visible.
  const anyRunning = allTerminals.some((terminal) => terminal.running);
  useEffect(() => {
    if (!anyRunning) return;
    let timer: ReturnType<typeof setInterval> | null = null;
    const sync = () => {
      const visible = document.visibilityState === "visible";
      if (visible && !timer) timer = setInterval(loadTerminals, CARD_REFRESH_MS);
      if (!visible && timer) {
        clearInterval(timer);
        timer = null;
      }
    };
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      document.removeEventListener("visibilitychange", sync);
      if (timer) clearInterval(timer);
    };
  }, [anyRunning, loadTerminals]);

  useEffect(() => {
    if (!client) return;
    return client.onEvent((event: CoreEvent) => {
      const data = event.data ?? {};
      if (REFRESH_TERMINALS.has(event.kind)) scheduleTerminals();
      switch (event.kind) {
        case "tree.changed":
          scheduleTree();
          break;
        case "feature.changed":
          setFeatureList((list) => withEnabled(list, data.name, data.enabled === true));
          if (data.name === "agent_tools") {
            if (data.enabled === true) loadAsks();
            else setAsks([]);
          }
          break;
        case "ask.requested":
          setAsks((list) => addAsk(list, data as Ask));
          scheduleTree();
          break;
        case "ask.resolved":
          setAsks((list) => dropAsk(list, data.ask_id));
          scheduleTree();
          break;
        case "task.changed":
          scheduleTree();
          break;
        case "hands.changed":
        case "browser.changed":
        case "browser.action":
          scheduleTree();
          break;
        case "hands.user_took_over":
          setToasts((list) => pushToast(list, handsToast(++toastId.current, data.reason, tRef.current)));
          scheduleTree();
          break;
        case "terminal.notify": {
          const note = data as NotifyEvent;
          const plan = notifyPlan({
            enabled: readSetting(settingsRef.current, "terminal.notifications") === true,
            windowHidden: typeof document !== "undefined" && document.visibilityState === "hidden",
            permission: typeof Notification !== "undefined" ? Notification.permission : "denied",
          });
          const text = tRef.current;
          const known = terminalsRef.current.find((item) => item.id === note.terminal_id);
          const fallback = known?.title || text("notify.title_default", { id: note.terminal_id });
          const toast = toastOf(++toastId.current, note, fallback);
          if (plan.toast) setToasts((list) => pushToast(list, toast));
          if (plan.system) {
            try {
              new Notification(toast.title, { body: toast.body || (note.kind === "bell" ? text("notify.bell") : "") });
            } catch {
              // The browser refused; the in-app toast already shows it.
            }
          }
          break;
        }
        case "settings.changed":
          if (data.scope_id === null || data.scope_id === undefined) {
            setSettings((list) => list.map((item) => (item.key === data.key ? { ...item, value: data.new } : item)));
            setFeatureList((list) => withSwitchValue(list, data.key, data.new));
          }
          setHistoryVersion((value) => value + 1);
          break;
        case "project.changed":
          setProjectsVersion((value) => value + 1);
          break;
        case "usage.reported":
          loadQuota();
          break;
        case "approval.requested":
          setApprovals((list) =>
            list.some((item) => item.approval_id === data.approval_id) ? list : [...list, data as Approval],
          );
          break;
        case "approval.resolved":
          setApprovals((list) => list.filter((item) => item.approval_id !== data.approval_id));
          break;
      }
    });
  }, [client, scheduleTerminals, scheduleTree, loadQuota, loadAsks]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === "k") {
        // Karar 11: inside a terminal the key belongs to the program unless the user listed it.
        const owner = shortcutOwner({
          inTerminal: inTerminal(event.target),
          chord: chordOf(event),
          exceptions: parseExceptions(readSetting(settingsRef.current, "ui.shortcut_exceptions")),
        });
        if (owner === "program") return;
        event.preventDefault();
        event.stopPropagation();
        setPaletteOpen((open) => !open);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  const applyValue = useCallback((key: string, value: unknown) => {
    setSettings((list) => list.map((item) => (item.key === key ? { ...item, value } : item)));
  }, []);

  const openSetting = useCallback((key: string) => {
    setPaletteOpen(false);
    setView("settings");
    setFocusKey(key);
  }, []);

  const terminalOptions = {
    fontSize: readSetting(settings, "terminal.font_size"),
    fontFamily: readSetting(settings, "terminal.font_family"),
    scrollback: readSetting(settings, "terminal.scrollback"),
    cursorBlink: readSetting(settings, "terminal.cursor_blink"),
  };

  const shellSetting = settings.find((item) => item.key === "terminal.default_shell");
  const shellOptions = shellSetting?.allowed ?? [];
  const defaultShell =
    typeof shellSetting?.value === "string" && shellOptions.some((item) => item.value === shellSetting.value)
      ? shellSetting.value
      : shellOptions[0]?.value ?? null;

  const offline = everReady && status !== "ready";

  // The decision page has no entry (and no tab) while debate and review are both off.
  const shownView: View =
    (view === "decision" && featuresLoaded && !decisionVisible(featureState)) || (view === "local" && featuresLoaded && !isOn(featureState, "local_models")) || (view === "schedule" && featuresLoaded && !isOn(featureState, "schedule")) || (view === "media" && featuresLoaded && !isOn(featureState, "media"))
      ? "terminals"
      : view;
  const openFeatures = useCallback(() => {
    setView("features");
    setScreen("features");
  }, []);
  const featuresPage = (
    <FeaturesPage
      features={featureList}
      loaded={featuresLoaded}
      loadError={featuresError}
      settings={settings}
      epoch={epoch}
      onValue={applyValue}
      onChanged={(name, enabled) => setFeatureList((list) => withEnabled(list, name, enabled))}
      onReload={() => loadFeatures(lang)}
    />
  );
  const dismissToast = (id: number) => setToasts((list) => list.filter((item) => item.id !== id));

  // Fresh usage for a node's card from the 5 s card refresh, matched by terminal or helper id.
  const usageOf = useCallback(
    (node: TreeNode) => {
      if (node.helper_id) {
        const helper = helpers.find((item) => item.helper_id === node.helper_id);
        if (helper) return helper.usage;
      }
      if (node.terminal_id !== null) {
        const terminal = allTerminals.find((item) => item.id === node.terminal_id);
        if (terminal) return terminal.usage ?? null;
      }
      return undefined;
    },
    [helpers, allTerminals],
  );

  const projectPath = (projectId: string | null) =>
    projectId ? tree?.projects.find((item) => item.project_id === projectId)?.path ?? null : null;

  const openTerminal = useCallback(
    (node: TreeNode) => {
      if (node.terminal_id === null) return;
      setActiveNodeId(node.id);
      setSelection({ projectId: node.project_id, cwd: projectPath(node.project_id) });
      setWant((current) => ({ id: node.terminal_id as number, nonce: (current?.nonce ?? 0) + 1 }));
      setView("terminals");
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [tree],
  );

  const activate = useCallback(
    (node: TreeNode) => {
      if (narrow) {
        setActiveNodeId(node.id);
        setScreen("node");
      } else openTerminal(node);
    },
    [narrow, openTerminal],
  );

  const doneAsk = (id: string) => setAsks((list) => dropAsk(list, id));
  const dropApproval = (id: string) => setApprovals((list) => list.filter((item) => item.approval_id !== id));
  const activeNode = findNode(tree, activeNodeId);

  const sidebar = (
    <Sidebar
      epoch={epoch}
      version={projectsVersion}
      settingsVersion={historyVersion}
      selection={selection}
      onSelect={(next) => {
        setSelection(next);
        setView("terminals");
      }}
      tree={tree}
      treeError={treeError}
      now={now}
      usageOf={usageOf}
      quota={quota}
      approvals={approvals}
      view={shownView}
      onView={setView}
      onPalette={() => setPaletteOpen(true)}
      onActivate={activate}
      phone={narrow}
      activeNodeId={activeNodeId}
    />
  );

  const settingsPage = (
    <SettingsPage
      settings={settings}
      epoch={epoch}
      historyVersion={historyVersion}
      focusKey={focusKey}
      onFocused={() => setFocusKey(null)}
      onValue={applyValue}
      onOpenFeatures={openFeatures}
    />
  );

  const strips = (
    <>
      <UpdateStrip epoch={epoch} />
      {!everReady && <div className="strip">{t("connection.connecting")}</div>}
      {offline && <div className="strip strip-warn">{t("connection.lost")}</div>}
    </>
  );

  if (narrow) {
    const tabs: { id: PhoneScreen; label: string }[] = [
      { id: "tree", label: t("phone.tree") },
      { id: "approvals", label: approvals.length + asks.length > 0 ? `${t("phone.approvals")} ${approvals.length + asks.length}` : t("phone.approvals") },
      { id: "news", label: t("phone.news") },
      { id: "terminal", label: t("phone.terminal") },
      ...(decisionVisible(featureState) ? [{ id: "decision" as const, label: t("phone.decision") }] : []),
      ...(isOn(featureState, "local_models") ? [{ id: "local" as const, label: t("phone.local") }] : []),
      ...(isOn(featureState, "schedule") ? [{ id: "schedule" as const, label: t("phone.schedule") }] : []),
      ...(isOn(featureState, "media") ? [{ id: "media" as const, label: t("phone.media") }] : []),
      { id: "settings", label: t("phone.settings") },
    ];
    const current = screen === "node" ? "tree" : screen === "features" ? "settings" : screen;
    return (
      <TextContext.Provider value={t}>
        <FeaturesProvider value={featureState}>
        <div className="phone">
          {strips}
          <div className="phone-screen">
            {screen === "tree" && (
              <>
                <AskList asks={asks} onDone={doneAsk} />
                <ApprovalList approvals={approvals} onDone={dropApproval} quiet />
                {sidebar}
              </>
            )}
            {screen === "node" && (
              <section className="node-screen">
                <div className="screen-head">
                  <button className="icon-button" onClick={() => setScreen("tree")} aria-label={t("phone.back_to_tree")} title={t("phone.back_to_tree")}>
                    <IconBack />
                  </button>
                  {activeNode && <StateMark state={activeNode.state} />}
                  <span className="screen-title">{activeNode ? activeNode.name || t("tree.han_default") : t("common.unknown")}</span>
                </div>
                {activeNode && (
                  <NodeDetail
                    node={activeNode}
                    usage={usageOf(activeNode)}
                    onTerminal={() => setScreen("terminal")}
                    terminalLabel={t("tree.read_terminal")}
                  />
                )}
              </section>
            )}
            {screen === "approvals" && (
              <>
                <AskList asks={asks} onDone={doneAsk} />
                <ApprovalList approvals={approvals} onDone={dropApproval} quiet={asks.length > 0} />
              </>
            )}
            {screen === "news" && <NewsLine epoch={epoch} screen />}
            {screen === "terminal" && <TerminalRead node={activeNode} epoch={epoch} treeVersion={treeVersion} />}
            {screen === "decision" && decisionVisible(featureState) && <DecisionPage epoch={epoch} />}
            {screen === "local" && isOn(featureState, "local_models") && <LocalModelsPage epoch={epoch} />}
            {screen === "schedule" && isOn(featureState, "schedule") && <SchedulePage epoch={epoch} />}
            {screen === "media" && isOn(featureState, "media") && <MediaPage epoch={epoch} />}
            {screen === "features" && featuresPage}
            {screen === "settings" && settingsPage}
          </div>
          <nav className="phone-bar" aria-label={t("phone.nav_label")}>
            {tabs.map((tab) => (
              <button
                key={tab.id}
                className={current === tab.id ? "selected" : ""}
                aria-current={current === tab.id ? "page" : undefined}
                onClick={() => setScreen(tab.id)}
              >
                {tab.label}
              </button>
            ))}
          </nav>
        </div>
        {paletteOpen && <Palette onClose={() => setPaletteOpen(false)} onOpenSetting={(key) => {
          openSetting(key);
          setScreen("settings");
        }} />}
        <NotifyToasts toasts={toasts} onDismiss={dismissToast} />
        </FeaturesProvider>
      </TextContext.Provider>
    );
  }

  return (
    <TextContext.Provider value={t}>
      <FeaturesProvider value={featureState}>
      <div className="shell">
        {sidebar}
        <main className="main">
          {strips}
          {shownView === "terminals" ? (
            <Terminals
              epoch={epoch}
              ready={status === "ready"}
              selection={selection}
              options={terminalOptions}
              shells={shellOptions}
              defaultShell={defaultShell}
              want={want}
            />
          ) : shownView === "diff" ? (
            <Diff epoch={epoch} selection={selection} />
          ) : shownView === "decision" ? (
            <DecisionPage epoch={epoch} />
          ) : shownView === "local" ? (
            <LocalModelsPage epoch={epoch} />
          ) : shownView === "schedule" ? (
            <SchedulePage epoch={epoch} />
          ) : shownView === "media" ? (
            <MediaPage epoch={epoch} />
          ) : shownView === "features" ? (
            featuresPage
          ) : (
            settingsPage
          )}
        </main>
      </div>
      {paletteOpen && <Palette onClose={() => setPaletteOpen(false)} onOpenSetting={openSetting} />}
      <AskCards asks={asks} onDone={doneAsk} />
      <Approvals approvals={approvals} onDone={dropApproval} />
      <NotifyToasts toasts={toasts} onDismiss={dismissToast} />
      </FeaturesProvider>
    </TextContext.Provider>
  );
}
