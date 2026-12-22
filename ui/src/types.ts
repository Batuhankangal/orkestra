export interface Project {
  id: string;
  name: string;
  path: string;
  is_git: boolean;
}

export interface Worktree {
  path: string;
  branch: string;
  head: string;
  is_main: boolean;
}

export interface TerminalInfo {
  id: number;
  title: string;
  program: string;
  cwd: string;
  project_id: string | null;
  pid: number | null;
  cols: number;
  rows: number;
  running: boolean;
  exit_code: number | null;
  agent: string | null;
  agent_status: string | null;
  session_id?: string | null;
  /** Added by the core; derived in status.ts when absent. */
  state?: "running" | "waiting" | "done";
  pending_approvals?: number;
  created_at_ms: number;
  /** Model and effort the process really got (empty when the program chose itself). */
  model?: string | null;
  effort?: string | null;
  tier?: string | null;
  /** Set when this terminal is a helper session (helper.list has its card). */
  helper_id?: string | null;
  /** How quiet mode was applied ("job" / "process") and which listed programs caused it. */
  quiet?: string | null;
  quiet_because?: string[];
  usage?: TreeUsage | null;
  /** Agent terminals only: remaining-usage warning, shared-kit warning, context percent. */
  limit?: CardLimit | null;
  kit?: CardKit | null;
  context?: ContextInfo | null;
  launch_additions?: LaunchAddition[] | null;
  /** Capabilities the program definition does not give Orkestra (the card says "not reported"). */
  not_reported?: string[] | null;
  plain?: boolean | null;
  resumable?: boolean | null;
  osc_title?: string | null;
  agent_status_source?: StatusSource | null;
}

/** The agent's program is at the remaining-usage threshold (the agent keeps running). */
export interface CardLimit {
  window: string;
  used_percentage: number;
  remaining_percentage: number;
  threshold: number;
  resets_at: string | null;
  resets_at_local: string | null;
  source: "status_line" | "marker";
  marker: string | null;
  message: string;
}

/** The shared kit (skills, hooks, rules) of the agent's program is not equal. */
export interface CardKit {
  state: "different";
  different: number;
  missing: number;
  source_missing: number;
  items: { id: string; state: string }[];
  checked_at: string;
  message: string;
}

export type ContextInfo =
  | { readable: true; used_percentage: number; reported_at: string; reported_at_local: string | null; source: "status_line" }
  | { readable: false; reason: string };

export interface HandoverRef {
  helper_id: string;
  name: string;
}

export type NoticeKind = "threshold" | "handover" | "handover_failed" | "kit_drift" | "revert";

/** A news record (notice.list). */
export interface Notice {
  notice_id: string;
  kind: NoticeKind;
  program: string | null;
  account: string | null;
  title: string;
  body: string;
  data: any;
  created_at: string;
  created_at_local: string | null;
  closed_at: string | null;
  closed_by: string | null;
}

/** Memory and processor use of a terminal's process tree (measured at most every 5 s). */
export interface TreeUsage {
  processes: number;
  memory_mb: number;
  cpu_percent: number | null;
}

/** done_no_result: exit code 0 but the helper wrote no result file (Han kararı 6). */
export type HelperState = "running" | "waiting" | "done" | "done_no_result" | "error" | "stopped" | "handed_over";

/** A helper session card (helper.list). */
export interface HelperCard {
  helper_id: string;
  name: string;
  terminal_id: number;
  parent_terminal_id: number | null;
  parent_state: "running" | "exited" | "closed" | null;
  parent_note: string | null;
  program: string;
  model: string | null;
  effort: string | null;
  tier: string | null;
  /** Permission mode the helper got (permissions.mode), null when its program has no table. */
  permission_mode?: string | null;
  state: HelperState;
  /** agent: the helper wrote its result file; terminal: the core wrote the last screen text. */
  result_source?: "agent" | "terminal" | "none" | null;
  exit_code: number | null;
  elapsed_s: number;
  eta_min: number | null;
  brief: string;
  result: string;
  project_id: string | null;
  agent_status: string | null;
  pending_approvals: number;
  usage: TreeUsage | null;
  account?: string | null;
  /** Where the work went / where it came from after a handover. */
  handed_over_to?: HandoverRef | null;
  handed_over_from?: HandoverRef | null;
  /** E.g. "codex/model@account". */
  target?: string | null;
  /** Path of the handover note. */
  handover_note?: string | null;
  limit?: CardLimit | null;
  kit?: CardKit | null;
  context?: ContextInfo | null;
}

export interface QuotaWindow {
  used_percentage: number;
  resets_at_local?: string | null;
}

/** usage.read: the last value the program's status line reported, or why there is none. */
export interface QuotaInfo {
  readable: boolean;
  reason: string | null;
  source: string | null;
  stale?: boolean;
  reported_at_local?: string | null;
  five_hour?: QuotaWindow | null;
  seven_day?: QuotaWindow | null;
}

export interface AgentProgram {
  name: string;
  title: string;
  available: boolean;
}

export interface Approval {
  approval_id: string;
  command_id: string;
  actor: string;
  params: unknown;
  title?: string;
  at?: string;
}

/** Answer of control.level.get. */
export interface ControlLevelInfo {
  level: string;
  source: string;
  description: string;
  levels: { value: string; label: string; description: string }[];
  launched_level?: string | null;
  relaunch_needed?: boolean;
}

export interface SearchResult {
  kind: "command" | "setting";
  id: string;
  title: string;
  summary: string;
  score: number;
}

export interface SettingChange {
  change_id: string;
  key: string;
  scope_id: string | null;
  old: unknown;
  new: unknown;
  actor: string;
  at: string;
  undone: boolean;
}

/** Shell ids come from the allowed values of setting terminal.default_shell. */
export type ShellId = string;

export interface DiffFile {
  path: string;
  status: string;
  added: number;
  removed: number;
  binary: boolean;
}

export interface DiffResult {
  files: DiffFile[];
  added: number;
  removed: number;
  patch?: string;
  truncated?: boolean;
}

/** A question card an agent opened (ask.user, ask.list, the ask.requested event). */
export interface Ask {
  ask_id: string;
  question: string;
  options: string[];
  multi: boolean;
  terminal_id: number | null;
  session: string;
  actor: string;
  at: string;
  at_ms: number;
  expires_ms: number;
}

/** Agent tree (tree.show, INT-004). */
export type NodeKind = "han" | "session" | "helper" | "subagent" | "advisor";
export type NodeState = "running" | "waiting" | "asking" | "idle" | "done" | "error" | "closed" | "unknown";

/** Card fields of a node: the same fields as today's terminal and helper cards; every field may be absent. */
export interface NodeCard {
  usage?: TreeUsage | null;
  limit?: CardLimit | null;
  kit?: CardKit | null;
  context?: ContextInfo | null;
  handed_over_to?: HandoverRef | null;
  handed_over_from?: HandoverRef | null;
  result_source?: "agent" | "terminal" | "none" | null;
  eta_min?: number | null;
  account?: string | null;
  tier?: string | null;
  quiet?: string | null;
  quiet_because?: string[] | null;
  agent_status?: string | null;
  /** Helper cards only. */
  state?: HelperState | string | null;
  helper_id?: string | null;
  brief?: string | null;
  result?: string | null;
  parent_note?: string | null;
  target?: string | null;
  handover_note?: string | null;
  permission_mode?: string | null;
  exit_code?: number | null;
  elapsed_s?: number | null;
  launch_additions?: LaunchAddition[] | null;
  /** Capabilities the program definition does not give Orkestra (the card says "not reported"). */
  not_reported?: string[] | null;
  plain?: boolean | null;
  resumable?: boolean | null;
  osc_title?: string | null;
  agent_status_source?: StatusSource | null;
}

export interface TreeNode {
  id: string;
  kind: NodeKind;
  name: string;
  program: string | null;
  model: string | null;
  effort: string | null;
  state: NodeState;
  doing: string | null;
  started_at: string | null;
  started_at_local: string | null;
  opened_by: string | null;
  terminal_id: number | null;
  helper_id: string | null;
  project_id: string | null;
  pending_approvals: number;
  children: TreeNode[];
  subagents_reported: boolean;
  /** Effective control level of an agent node (permissions.mode: program, sorar, kritik, tam). */
  control_level?: string | null;
  /** Hands: "using" = the session uses the computer now, "user" = the user took control. Absent otherwise. */
  hands?: "using" | "user" | null;
  /** Browser: "using" = the session drives the browser now. Absent otherwise. */
  browser?: "using" | null;
  /** Last browser action of the session, "<command> <short summary>". Absent otherwise. */
  browser_last?: string | null;
  /** Task list of the session (agent_tools): done and total count, and the text of the running task. Absent without a list. */
  tasks?: { done: number; total: number; current: string | null } | null;
  /** Question card the session waits on (agent_tools): the oldest one and how many. Absent otherwise. */
  ask?: { ask_id: string; question: string; count: number } | null;
  /** Scheduled job that opened this session (INT-008). Absent otherwise and while the feature is off. */
  scheduled?: { job_id: string; name: string } | null;
  card: NodeCard | null;
}

export interface TreeProject {
  project_id: string;
  name: string;
  path: string;
  sessions: TreeNode[];
}

export interface AgentTree {
  han: TreeNode;
  projects: TreeProject[];
  unassigned: TreeNode[];
  counts: { running: number; waiting: number; total: number };
}

/** Remote access and paired devices (device.toml). */
export type DeviceScope = "tam" | "onayla" | "gor";

export interface RemoteStatus {
  enabled: boolean;
  address: string | null;
  port: number | null;
  listening: boolean;
  error: string | null;
  url: string | null;
  candidates: { address: string; name: string }[];
  devices: number;
  pairing: { active: boolean; expires_at_local: string | null } | null;
}

export interface PairStart {
  code: string;
  expires_at: string;
  expires_at_local: string | null;
  attempts_left: number;
  scope: DeviceScope;
  listening: boolean;
  address: string | null;
  port: number | null;
  url: string | null;
  error: string | null;
}

export interface DeviceRecord {
  device_id: string;
  name: string;
  scope: DeviceScope;
  created_at: string;
  created_at_local: string | null;
  created_by: string | null;
  last_seen_at: string | null;
  revoked_at: string | null;
}

export interface AutostartStatus {
  enabled: boolean;
  command: string | null;
  expected: string | null;
  matches: boolean;
  key: string;
  value_name: string;
}

export interface TelegramStatus {
  enabled: boolean;
  running: boolean;
  pid: number | null;
  chat_registered: boolean;
  forward_to_chef: boolean;
  chef_terminal: number | null;
  dropped: number;
  last_error: string | null;
  updated_at: string | null;
  setup_hint: string | null;
}

/** Rooms, debates, reviews and advisors (adım 5a; contract in MIMARI §13). */
export interface RoomMember {
  member: string;
  terminal_id: number | null;
  program: string | null;
  role: string | null;
}

export interface Room {
  room_id: string;
  title: string;
  kind: "free" | "debate" | "review";
  state: "open" | "closed";
  members: RoomMember[];
  created_at: string;
  created_by: string;
  debate_id: string | null;
  review_id: string | null;
  folder?: string | null;
}

export interface RoomMessage {
  seq: number;
  room_id: string;
  from: string;
  from_terminal: number | null;
  to: string[];
  text: string;
  /** Path of the full text when the message was too long to carry inline. */
  file: string | null;
  at: string;
}

export type DebatePhase = "opinion" | "rebuttal" | "decision" | "done" | "stopped";

export interface DebateMember {
  name: string;
  program: string;
  model: string | null;
  effort: string | null;
  terminal_id: number | null;
  started_at: string | null;
  state: string;
  opinion: "given" | "none" | "pending";
}

export interface DebateOpinion {
  member: string;
  proposal?: string;
  rationale?: string;
  simplest_path?: string;
  risk?: string;
  at?: string;
  missing?: boolean;
}

export interface DebateRebuttal {
  member: string;
  round: number;
  responses: { member: string; stance: "agree" | "object"; reason: string }[];
  own: "keep" | "change";
  change_note?: string | null;
  at?: string;
}

export interface DebateDivergent {
  item: string;
  positions: { member: string; says: string }[];
}

export interface DebateDecision {
  decision: string;
  rationale: string;
  agreed: string[];
  divergent: DebateDivergent[];
  rejected: { member: string; reason: string }[];
  decided_by: string;
  at: string;
}

export interface Debate {
  debate_id: string;
  room_id: string;
  question: string;
  phase: DebatePhase;
  round: number;
  rounds: number;
  decider: "han" | "user";
  deadline_at: string | null;
  timeout_minutes: number;
  started_at: string;
  folder?: string | null;
  members: DebateMember[];
  opinions: DebateOpinion[];
  rebuttals: DebateRebuttal[];
  objections: number;
  decision: DebateDecision | null;
  decision_file: string | null;
}

export type Severity = "P0" | "P1" | "P2" | "P3";
export type ReviewerState = "running" | "found" | "no_findings" | "no_answer";

export interface ReviewFinding {
  reviewer: string;
  severity: Severity;
  line: number | null;
  finding: string;
  evidence: string | null;
  verdict: "issue" | "ok" | null;
}

export interface ReviewGroup {
  group_id: string;
  file: string;
  line_from: number | null;
  line_to: number | null;
  severity: Severity;
  divergent: boolean;
  findings: ReviewFinding[];
}

export interface Reviewer {
  name: string;
  terminal_id: number | null;
  program: string;
  state: ReviewerState;
  parts: number[];
}

export interface Review {
  review_id: string;
  state?: string;
  [key: string]: unknown;
}

export interface ReviewShow {
  review: Review;
  counts: Record<Severity, number>;
  groups: ReviewGroup[];
  divergent: string[];
  reviewers: Reviewer[];
  parts: { part: number; files: string[] }[];
  debate_prefill: Record<string, Record<string, unknown>>;
}

export type AdvisorSeverity = "nit" | "concern" | "blocker";

export interface AdvisorNote {
  severity: AdvisorSeverity;
  note: string;
  delivered: "terminal" | "card" | "none";
  reason: string | null;
  at: string;
}

export interface Advisor {
  advisor_id: string;
  watched_terminal_id: number;
  advisor_terminal_id: number | null;
  program: string;
  model: string | null;
  effort: string | null;
  state: "running" | "stopped";
  looks: number;
  turns: number;
  held_turns: number;
  immune_left: number;
  notes: Record<AdvisorSeverity, number>;
  last_notes: AdvisorNote[];
  attached_at: string;
}

// ---- INT-006: feature switches, presets, agent programs (MIMARI §14) ----

export interface Feature {
  name: string;
  title: string;
  summary: string;
  needs: string;
  enabled: boolean;
  /** The setting key that holds the on/off value (for example "debate.enabled"). */
  switch: string;
  commands: string[];
  settings: string[];
  events: string[];
  panels: string[];
  needs_second_program: boolean;
  available: boolean;
  unavailable_reason: string | null;
  enable_command: string;
}

export interface PresetInfo {
  name: string;
  title: string;
  summary: string;
  builtin: boolean;
  features: string[];
  settings: Record<string, unknown>;
}

export interface PresetChange {
  key: string;
  from: unknown;
  to: unknown;
  feature: string | null;
}

export interface PresetPreview {
  name: string;
  changes: PresetChange[];
  blocked: { feature: string; reason: string }[];
}

export interface ProgramInfo {
  name: string;
  title: string;
  installed: boolean;
  path: string | null;
  version: string | null;
  install_url: string | null;
  /** Official install command line (first run card). */
  install_command: string | null;
  error: string | null;
}

export interface ProgramList {
  programs: ProgramInfo[];
  default_program: string | null;
  han_program: string | null;
  installed_count: number;
}

export type FeatureStatus = "calisiyor" | "calismiyor" | "denenmedi";

export interface ProgramFeatureRow {
  id: string;
  feature: string;
  doc: string;
  needs_from_terminal: string | null;
  orkestra_place: string | null;
  status: FeatureStatus;
  test: string | null;
  /** Repository path of the evidence file of a hand trial with the real program (gerçek-1). */
  trial?: string | null;
  tried_at: string | null;
  note: string | null;
}

export interface ProgramFeatureTable {
  program: string;
  title: string;
  rows: ProgramFeatureRow[];
  counts: Record<FeatureStatus, number>;
}

/** What Orkestra added to a program launch (agent.launch result and terminal card). */
export interface LaunchAddition {
  kind: "flag" | "file" | "env";
  args?: string[];
  name?: string;
  value?: string;
  why: string;
  /** How the user turns this addition off (a setting or an option). */
  off: string;
}

export type StatusSource = "osc7501" | "agent" | "screen";

export interface CardLaunch {
  launch_additions?: LaunchAddition[] | null;
  /** Capabilities the program definition does not give Orkestra (the card says "not reported"). */
  not_reported?: string[] | null;
  plain?: boolean | null;
  resumable?: boolean | null;
  osc_title?: string | null;
  agent_status_source?: StatusSource | null;
}
