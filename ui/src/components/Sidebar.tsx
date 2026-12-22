import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { errorCode, invoke } from "../core";
import { useT } from "../i18n";
import { decisionVisible, isOn, useFeatures } from "../features";
import { IconBranch, IconChevron, IconClose, IconPlus, IconSearch, IconSettings, IconTerminal } from "../Icons";
import type { Translate } from "../i18n";
import ControlLevel from "./ControlLevel";
import HandsControl from "./HandsControl";
import BrowserMark from "./BrowserMark";
import TaskLine from "./TaskLine";
import ScheduledMark from "./ScheduledMark";
import NewsLine from "./NewsLine";
import NodeDetail from "./NodeDetail";
import StateMark from "./StateMark";
import { joinStatus, quotaPercent } from "../status";
import { countNodes, elapsedText, isOpen, nodeState, programText, readCollapsed, statusNotReported, toggleGroup, type GroupCounts } from "../tree";
import type { AgentTree, Approval, Project, QuotaInfo, TreeNode, TreeUsage, Worktree } from "../types";

export interface Selection {
  projectId: string | null;
  cwd: string | null;
}

export type View = "terminals" | "diff" | "decision" | "local" | "schedule" | "media" | "features" | "settings";

interface Props {
  epoch: number;
  version: number;
  /** Moves when any setting changed (the control level switch reloads). */
  settingsVersion: number;
  selection: Selection;
  onSelect: (selection: Selection) => void;
  tree: AgentTree | null;
  /** Error code of the last tree.show call, empty when it worked. */
  treeError: string;
  /** Clock for the elapsed text; App moves it once a minute. */
  now: number;
  usageOf: (node: TreeNode) => TreeUsage | null | undefined;
  quota: QuotaInfo | null;
  approvals: Approval[];
  view: View;
  onView: (view: View) => void;
  onPalette: () => void;
  /** Desktop: opens the node's terminal. Phone: opens the node's detail screen. */
  onActivate: (node: TreeNode) => void;
  /** Phone: the details live on their own screen, the bottom bar replaces the page links. */
  phone: boolean;
  activeNodeId: string | null;
}

const UNASSIGNED = "";

function baseName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

function summaryLine(t: Translate, sum: GroupCounts): string {
  return joinStatus([
    sum.running > 0 && t("status.count_running", { count: sum.running }),
    sum.waiting > 0 && t("status.count_waiting", { count: sum.waiting }),
    sum.done > 0 && t("status.count_done", { count: sum.done }),
    sum.pending > 0 && t("status.approvals", { count: sum.pending }),
  ]);
}

function Quota({ quota }: { quota: QuotaInfo | null }) {
  const t = useT();
  if (!quota) return null;
  const percent = quotaPercent(quota);
  if (percent === null) {
    return (
      <span className="quota unreadable" role="status" title={quota.reason ?? ""}>
        {t("quota.unreadable")}
      </span>
    );
  }
  const part = (w: QuotaInfo["five_hour"]) => (w ? `%${w.used_percentage}` : "–");
  const detail = t("quota.detail", { five: part(quota.five_hour), seven: part(quota.seven_day), at: quota.reported_at_local ?? "–" });
  const shown = Math.round(percent);
  return (
    <span className={`quota${quota.stale ? " stale" : ""}${percent >= 80 ? " high" : ""}`} role="status" title={detail}>
      {quota.stale ? t("quota.stale", { percent: shown }) : t("quota.value", { percent: shown })}
    </span>
  );
}

interface NodeProps {
  node: TreeNode;
  depth: number;
  now: number;
  phone: boolean;
  activeNodeId: string | null;
  openDetails: Set<string>;
  onToggleDetail: (id: string) => void;
  onActivate: (node: TreeNode) => void;
  usageOf: (node: TreeNode) => TreeUsage | null | undefined;
  extra?: ReactNode;
}

function NodeRow({ node, depth, now, phone, activeNodeId, openDetails, onToggleDetail, onActivate, usageOf, extra }: NodeProps) {
  const t = useT();
  const name = node.name || (node.kind === "han" ? t("tree.han_default") : node.program ?? "–");
  const detailOpen = !phone && openDetails.has(node.id);
  const pending = node.pending_approvals > 0;
  const sub = joinStatus([programText(node), pending && t("status.approvals", { count: node.pending_approvals })]);
  const elapsed = elapsedText(t, node.started_at, now);
  function activate() {
    if (phone || node.terminal_id !== null) onActivate(node);
    else onToggleDetail(node.id);
  }
  return (
    <li className="node-item">
      <div
        className={`node-row state-${nodeState(node.state)}${pending ? " has-pending" : ""}${activeNodeId === node.id ? " selected" : ""}`}
        style={{ paddingLeft: depth * 12 }}
      >
        <button className="node-main" onClick={activate} aria-current={activeNodeId === node.id ? "true" : undefined}>
          <span className="node-line">
            <StateMark state={node.state} />
            <span className="node-name">{name}</span>
            {elapsed && <span className="node-elapsed">{elapsed}</span>}
          </span>
          {sub && <span className={`node-sub${pending ? " pending" : ""}`}>{sub}</span>}
          {node.control_level && node.terminal_id !== null && (
            <span className="node-sub node-level" data-node-level={node.control_level}>
              {t("control.node", { level: t(`control.l.${node.control_level}` as never) })}
            </span>
          )}
          {node.doing && <span className="node-doing" title={node.doing}>{node.doing}</span>}
          <TaskLine t={t} node={node} />
          {statusNotReported(node) && <span className="node-sub">{t("tree.status_not_reported")}</span>}
        </button>
        {!phone && (
          <button
            className={`icon-button node-toggle${detailOpen ? " open" : ""}`}
            onClick={() => onToggleDetail(node.id)}
            aria-expanded={detailOpen}
            aria-label={t("tree.details", { name })}
            title={t("tree.details", { name })}
          >
            <IconChevron />
          </button>
        )}
      </div>
      <HandsControl t={t} node={node} name={name} />
      <BrowserMark t={t} node={node} />
      <ScheduledMark t={t} node={node} />
      {extra}
      {detailOpen && (
        <div style={{ paddingLeft: depth * 12 + 20 }}>
          <NodeDetail node={node} usage={usageOf(node)} onTerminal={onActivate} />
        </div>
      )}
      {node.children?.length > 0 && (
        <ul className="node-children">
          {node.children.map((child) => (
            <NodeRow
              key={child.id}
              node={child}
              depth={depth + 1}
              now={now}
              phone={phone}
              activeNodeId={activeNodeId}
              openDetails={openDetails}
              onToggleDetail={onToggleDetail}
              onActivate={onActivate}
              usageOf={usageOf}
            />
          ))}
        </ul>
      )}
    </li>
  );
}

export default function Sidebar(props: Props) {
  const { epoch, version, settingsVersion, selection, onSelect, tree, treeError, now, usageOf, quota, approvals, view, onView, onPalette, onActivate, phone, activeNodeId } = props;
  const t = useT();
  const features = useFeatures();
  const [projects, setProjects] = useState<Project[]>([]);
  const [worktrees, setWorktrees] = useState<Record<string, Worktree[]>>({});
  const [adding, setAdding] = useState(false);
  const [path, setPath] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState<Set<string>>(() => readCollapsed(globalThis.localStorage));
  const [openDetails, setOpenDetails] = useState<Set<string>>(new Set());
  const [hanBusy, setHanBusy] = useState(false);

  // project.list gives is_git (for worktrees) and the projects the tree may not list yet.
  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    invoke("project.list", {})
      .then(async (result) => {
        const list: Project[] = result?.projects ?? [];
        if (!live) return;
        setProjects(list);
        const entries = await Promise.all(
          list
            .filter((project) => project.is_git)
            .map((project) =>
              invoke("worktree.list", { project_id: project.id })
                .then((r) => [project.id, (r?.worktrees ?? []) as Worktree[]] as const)
                .catch(() => [project.id, [] as Worktree[]] as const),
            ),
        );
        if (live) setWorktrees(Object.fromEntries(entries));
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [epoch, version]);

  function toggle(groupId: string) {
    setCollapsed((current) => toggleGroup(globalThis.localStorage, current, groupId));
  }

  function toggleDetail(id: string) {
    setOpenDetails((current) => {
      const next = new Set(current);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  async function add(event: FormEvent) {
    event.preventDefault();
    const value = path.trim();
    if (!value) return;
    setBusy(true);
    setError("");
    try {
      const result = await invoke("project.add", { path: value });
      setPath("");
      setAdding(false);
      if (result?.project) onSelect({ projectId: result.project.id, cwd: result.project.path });
    } catch (cause) {
      setError(t("project.add_failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
    }
  }

  async function remove(project: { id: string; name: string }) {
    setConfirming(null);
    try {
      await invoke("project.remove", { project_id: project.id });
      if (selection.projectId === project.id) onSelect({ projectId: null, cwd: null });
    } catch (cause) {
      setError(t("project.remove_failed", { code: errorCode(cause) }));
    }
  }

  async function openHan() {
    setHanBusy(true);
    setError("");
    try {
      await invoke("han.open", {});
    } catch (cause) {
      setError(t("tree.han_open_failed", { code: errorCode(cause) }));
    } finally {
      setHanBusy(false);
    }
  }

  // Projects in tree order, then registered projects the tree does not list yet.
  const groups = (tree?.projects ?? []).map((item) => ({ id: item.project_id, name: item.name, path: item.path, sessions: item.sessions ?? [] }));
  for (const project of projects) {
    if (!groups.some((group) => group.id === project.id)) groups.push({ id: project.id, name: project.name, path: project.path, sessions: [] });
  }
  const unassigned = tree?.unassigned ?? [];
  const han = tree?.han ?? null;
  const hanName = han?.name || t("tree.han_default");
  const hanClosed = han ? nodeState(han.state) === "closed" : false;

  const rowProps = { now, phone, activeNodeId, openDetails, onToggleDetail: toggleDetail, onActivate, usageOf };

  function groupBody(id: string, nodes: TreeNode[]) {
    if (!isOpen(collapsed, id)) return null;
    if (nodes.length === 0) return <p className="tree-empty">{t("tree.empty_group")}</p>;
    return (
      <ul className="node-list">
        {nodes.map((node) => (
          <NodeRow key={node.id} node={node} depth={0} {...rowProps} />
        ))}
      </ul>
    );
  }

  return (
    <nav className="sidebar" aria-label={t("sidebar.label")}>
      <div className="sidebar-top">
        <div className="brand-row">
          <span className="brand">{t("app.name")}</span>
          {isOn(features, "usage") && <Quota quota={quota} />}
          {approvals.length > 0 && (
            <span className="badge" role="status" title={t("status.pending_badge", { count: approvals.length })} aria-label={t("status.pending_badge", { count: approvals.length })}>
              {approvals.length}
            </span>
          )}
        </div>
        <ControlLevel version={epoch + settingsVersion} compact />
        {!phone && <NewsLine epoch={epoch} />}
        <button className="search-trigger" onClick={onPalette} aria-label={t("palette.open")}>
          <IconSearch />
          <span>{t("palette.trigger")}</span>
          <kbd>{t("palette.shortcut")}</kbd>
        </button>
      </div>

      <div className="sidebar-section tree" data-tree="" aria-label={t("tree.label")}>
        {tree && (
          <p className="tree-counts">{t("tree.counts", { running: tree.counts?.running ?? 0, waiting: tree.counts?.waiting ?? 0, total: tree.counts?.total ?? 0 })}</p>
        )}
        {!tree && !treeError && <p className="tree-empty">{t("tree.loading")}</p>}
        {treeError && <p className="inline-error" role="alert">{t("tree.load_failed", { code: treeError })}</p>}

        {han && (
          <ul className="node-list han">
            <NodeRow
              node={{ ...han, name: hanName }}
              depth={0}
              {...rowProps}
              extra={
                hanClosed ? (
                  <div className="han-open">
                    <button className="button primary" onClick={openHan} disabled={hanBusy}>
                      {t("tree.han_open")}
                    </button>
                  </div>
                ) : null
              }
            />
          </ul>
        )}

        <div className="section-row">
          <h2>{t("project.heading")}</h2>
          <button
            className="icon-button"
            onClick={() => {
              setAdding((open) => !open);
              setError("");
            }}
            aria-label={t("project.add")}
            aria-expanded={adding}
            title={t("project.add")}
          >
            <IconPlus />
          </button>
        </div>
        {adding && (
          <form className="add-form" onSubmit={add}>
            <label htmlFor="project-path">{t("project.path_label")}</label>
            <input
              id="project-path"
              className="mono"
              value={path}
              onChange={(event) => setPath(event.target.value)}
              placeholder={t("project.path_placeholder")}
              autoFocus
              spellCheck={false}
            />
            <div className="form-row">
              <button type="button" className="button" onClick={() => setAdding(false)}>
                {t("common.cancel")}
              </button>
              <button type="submit" className="button primary" disabled={busy || !path.trim()}>
                {t("project.add_submit")}
              </button>
            </div>
          </form>
        )}
        {error && <p className="inline-error" role="alert">{error}</p>}

        <ul className="project-list">
          {groups.map((project) => {
            const selected = selection.projectId === project.id;
            const open = isOpen(collapsed, project.id);
            const trees = (worktrees[project.id] ?? []).filter((item) => !item.is_main);
            const summary = summaryLine(t, countNodes(project.sessions));
            return (
              <li key={project.id}>
                <div className={`project-row${selected && selection.cwd === project.path ? " selected" : ""}`}>
                  <button
                    className={`icon-button group-toggle${open ? " open" : ""}`}
                    onClick={() => toggle(project.id)}
                    aria-expanded={open}
                    aria-label={t("tree.toggle", { name: project.name })}
                    title={t("tree.toggle", { name: project.name })}
                  >
                    <IconChevron />
                  </button>
                  <button className="project-button" onClick={() => onSelect({ projectId: project.id, cwd: project.path })} title={project.path}>
                    <span className="project-name">{project.name}</span>
                    <span className="project-path mono">{project.path}</span>
                    {summary && <span className="card-status">{summary}</span>}
                  </button>
                  <button
                    className="icon-button row-action"
                    onClick={() => setConfirming(confirming === project.id ? null : project.id)}
                    aria-expanded={confirming === project.id}
                    aria-label={t("project.remove", { name: project.name })}
                    title={t("project.remove", { name: project.name })}
                  >
                    <IconClose />
                  </button>
                </div>
                {confirming === project.id && (
                  <div className="confirm-row" role="group" aria-label={t("project.remove", { name: project.name })}>
                    <p>{t("project.remove_confirm", { name: project.name })}</p>
                    <div className="form-row">
                      <button className="button" onClick={() => setConfirming(null)}>
                        {t("common.cancel")}
                      </button>
                      <button className="button primary" onClick={() => remove(project)}>
                        {t("project.remove_submit")}
                      </button>
                    </div>
                  </div>
                )}
                {groupBody(project.id, project.sessions)}
                {open && trees.length > 0 && (
                  <ul className="worktree-list" aria-label={t("worktree.label", { name: project.name })}>
                    {trees.map((item) => (
                      <li key={item.path}>
                        <button
                          className={`worktree-button${selected && selection.cwd === item.path ? " selected" : ""}`}
                          onClick={() => onSelect({ projectId: project.id, cwd: item.path })}
                          title={item.path}
                        >
                          <IconBranch />
                          <span>{item.branch || baseName(item.path)}</span>
                        </button>
                      </li>
                    ))}
                  </ul>
                )}
              </li>
            );
          })}
          <li>
            <div className={`project-row${selection.projectId === null ? " selected" : ""}`}>
              <button
                className={`icon-button group-toggle${isOpen(collapsed, UNASSIGNED) ? " open" : ""}`}
                onClick={() => toggle(UNASSIGNED)}
                aria-expanded={isOpen(collapsed, UNASSIGNED)}
                aria-label={t("tree.toggle", { name: t("tree.no_project") })}
                title={t("tree.toggle", { name: t("tree.no_project") })}
              >
                <IconChevron />
              </button>
              <button className="project-button" onClick={() => onSelect({ projectId: null, cwd: null })}>
                <span className="project-name">{t("tree.no_project")}</span>
                {unassigned.length > 0 && <span className="card-status">{summaryLine(t, countNodes(unassigned))}</span>}
              </button>
            </div>
            {groupBody(UNASSIGNED, unassigned)}
          </li>
        </ul>
        {groups.length === 0 && !adding && <p className="sidebar-empty">{t("project.empty")}</p>}
      </div>

      {!phone && (
        <div className="sidebar-nav">
          <button className={view === "terminals" ? "selected" : ""} onClick={() => onView("terminals")}>
            <IconTerminal />
            {t("nav.terminals")}
          </button>
          <button className={view === "diff" ? "selected" : ""} onClick={() => onView("diff")}>
            <IconBranch />
            {t("nav.diff")}
          </button>
          {decisionVisible(features) && (
            <button className={view === "decision" ? "selected" : ""} onClick={() => onView("decision")}>
              <IconBranch />
              {t("nav.decision")}
            </button>
          )}
          {isOn(features, "local_models") && (
            <button className={view === "local" ? "selected" : ""} onClick={() => onView("local")}>
              <IconBranch />
              {t("nav.local")}
            </button>
          )}
          {isOn(features, "schedule") && (
            <button className={view === "schedule" ? "selected" : ""} onClick={() => onView("schedule")}>
              <IconBranch />
              {t("nav.schedule")}
            </button>
          )}
          {isOn(features, "media") && (
            <button className={view === "media" ? "selected" : ""} onClick={() => onView("media")}>
              <IconBranch />
              {t("nav.media")}
            </button>
          )}
          <button className={view === "features" ? "selected" : ""} onClick={() => onView("features")}>
            <IconSettings />
            {t("nav.features")}
          </button>
          <button className={view === "settings" ? "selected" : ""} onClick={() => onView("settings")}>
            <IconSettings />
            {t("nav.settings")}
          </button>
        </div>
      )}
    </nav>
  );
}
