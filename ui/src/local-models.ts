// Local models screen (Adım 5b): types of the local.* answers and the pure helpers the screen uses
// (byte text, room text, progress percent, state keys, event updates). No core calls in here.

export type EngineState = "stopped" | "starting" | "running" | "error";
export type PullState = "running" | "done" | "error" | "cancelled";
export type ModelSource = "orkestra" | "lmstudio" | "path";

export interface EngineInfo {
  state: EngineState;
  pid?: number | null;
  port?: number | null;
  base_url?: string | null;
  model_path?: string | null;
  context?: number | null;
  tools?: boolean | null;
  chat_only?: boolean | null;
  chat_only_reason?: string | null;
  started_at?: string | number | null;
  last_used_at?: string | number | null;
  stops_at?: string | number | null;
  restarts?: number | null;
  error_tail?: string | null;
  version?: string | null;
  package?: string | null;
}

export interface GpuInfo {
  vendor?: string | null;
  name?: string | null;
  total_mb?: number | null;
  free_mb?: number | null;
  source?: string | null;
}

export interface PullInfo {
  pull_id: string;
  kind: "model" | "engine";
  target: string;
  bytes: number;
  total: number;
  speed_bps: number;
  state: PullState;
  error?: string | null;
  path?: string | null;
  digest_verified?: boolean | null;
}

export interface LocalStatus {
  model: string | null;
  endpoint: string | null;
  engine: EngineInfo | null;
  gpu: GpuInfo | null;
  pulls: PullInfo[];
}

export interface CatalogItem {
  id: string;
  title: string;
  repo?: string;
  file: string;
  bytes: number;
  license?: string | null;
  context?: number | null;
  tool_template?: string | boolean | null;
  edit_format?: string | null;
  uncensored?: boolean;
  source?: string | null;
  unverified?: string[];
  installed: boolean;
  path?: string | null;
  from?: ModelSource | null;
  room_bytes?: number | null;
}

export interface InstalledItem {
  id: string;
  path: string;
  bytes: number;
  from: ModelSource;
  catalog_id?: string | null;
  /** Companion files of the same folder (vision projector); shown beside the model, never chosen as a model. */
  attachments?: { file: string; bytes: number; kind: string; label: string }[];
}

export interface EndpointItem {
  name: string;
  url: string;
  model?: string | null;
  context?: number | null;
  tools?: boolean | null;
}

export interface LocalList {
  catalog: CatalogItem[];
  installed: InstalledItem[];
  endpoints: EndpointItem[];
  active: string | null;
  models_dir?: string | null;
  lmstudio_dir?: string | null;
}

export interface EngineStatus {
  installed: { version: string; package: string; path?: string }[];
  active: { version: string; package: string } | null;
  catalog_version?: string | null;
  recommended?: { package: string; reason: string } | null;
}

export interface PullProgressEvent {
  pull_id: string;
  bytes: number;
  total?: number;
  speed_bps?: number;
}

export interface PullDoneEvent {
  pull_id: string;
  ok: boolean;
  path?: string | null;
  digest_verified?: boolean | null;
  error?: string | null;
}

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;
const KIB = 1024;

/** Byte count as text: GB with one decimal from 1 GB, else MB or KB, else bytes. */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes < 0) return "–";
  if (bytes >= GIB) return `${(bytes / GIB).toFixed(1)} GB`;
  if (bytes >= MIB) return `${Math.round(bytes / MIB)} MB`;
  if (bytes >= KIB) return `${Math.round(bytes / KIB)} KB`;
  return `${Math.round(bytes)} B`;
}

/** Download speed as text ("12 MB/s"); zero or unknown is a dash. */
export function formatSpeed(bps: number | null | undefined): string {
  if (!bps || bps <= 0) return "–";
  return `${formatBytes(bps)}/s`;
}

/** Card memory in MB as text. */
export function formatMb(mb: number | null | undefined): string {
  if (mb === null || mb === undefined || !Number.isFinite(mb) || mb < 0) return "–";
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.round(mb)} MB`;
}

export type Room = { kind: "unknown" } | { kind: "none" } | { kind: "left"; bytes: number };

/** What the catalog row says about the memory the model leaves free: unknown, does not fit, or the bytes left. */
export function roomOf(roomBytes: number | null | undefined): Room {
  if (roomBytes === null || roomBytes === undefined || !Number.isFinite(roomBytes)) return { kind: "unknown" };
  return roomBytes < 0 ? { kind: "none" } : { kind: "left", bytes: roomBytes };
}

/** Download percent 0 to 100, whole number; null while the total is unknown. */
export function progressPercent(bytes: number, total: number): number | null {
  if (!Number.isFinite(total) || total <= 0) return null;
  return Math.max(0, Math.min(100, Math.floor((bytes / total) * 100)));
}

export function engineStateKey(state: string | undefined | null) {
  switch (state) {
    case "starting":
      return "local.engine.state.starting" as const;
    case "running":
      return "local.engine.state.running" as const;
    case "error":
      return "local.engine.state.error" as const;
    default:
      return "local.engine.state.stopped" as const;
  }
}

/** The note under a finished download: unverified digest, the error, or nothing. */
export function pullNoteKey(pull: Pick<PullInfo, "state" | "digest_verified">): "local.pull.unverified" | "local.pull.cancelled" | null {
  if (pull.state === "done" && pull.digest_verified === false) return "local.pull.unverified";
  if (pull.state === "cancelled") return "local.pull.cancelled";
  return null;
}

/** Progress event: the matching download gets the new byte count (and total and speed when given). */
export function applyProgress(pulls: PullInfo[], event: PullProgressEvent): PullInfo[] {
  return pulls.map((pull) =>
    pull.pull_id === event.pull_id
      ? { ...pull, state: "running" as const, bytes: event.bytes, total: event.total ?? pull.total, speed_bps: event.speed_bps ?? pull.speed_bps }
      : pull,
  );
}

/** Done event: the matching download ends as done or error. */
export function applyDone(pulls: PullInfo[], event: PullDoneEvent): PullInfo[] {
  return pulls.map((pull) =>
    pull.pull_id === event.pull_id
      ? {
          ...pull,
          state: event.ok ? ("done" as const) : ("error" as const),
          bytes: event.ok && pull.total > 0 ? pull.total : pull.bytes,
          speed_bps: 0,
          path: event.path ?? pull.path ?? null,
          digest_verified: event.digest_verified ?? pull.digest_verified ?? null,
          error: event.ok ? null : event.error ?? pull.error ?? "",
        }
      : pull,
  );
}

export function hasPull(pulls: PullInfo[], pullId: string): boolean {
  return pulls.some((pull) => pull.pull_id === pullId);
}

/** Only a file Orkestra downloaded can be deleted here; LM Studio and path files belong to the user. */
export function canRemove(item: Pick<InstalledItem, "from">): boolean {
  return item.from === "orkestra";
}

/** Fields of a catalog row that the catalog marks as not verified. */
export function unverifiedFields(item: Pick<CatalogItem, "unverified">): string[] {
  return Array.isArray(item.unverified) ? item.unverified : [];
}

/** Clock time (24 hours, HH:MM) of a core time value: ISO text, unix seconds or unix milliseconds. */
export function clockText(value: string | number | null | undefined): string | null {
  if (value === null || value === undefined || value === "") return null;
  const date = typeof value === "number" ? new Date(value < 1e12 ? value * 1000 : value) : new Date(value);
  if (Number.isNaN(date.getTime())) return typeof value === "string" ? value : null;
  const two = (n: number) => String(n).padStart(2, "0");
  return `${two(date.getHours())}:${two(date.getMinutes())}`;
}

export function sourceKey(from: string | null | undefined) {
  return from === "lmstudio" ? ("local.source.lmstudio" as const) : from === "path" ? ("local.source.path" as const) : ("local.source.orkestra" as const);
}

/** Engine event: merges the new state into the known engine info. */
export function applyEngineChange(engine: EngineInfo | null, data: Partial<EngineInfo> | undefined): EngineInfo | null {
  if (!data || typeof data.state !== "string") return engine;
  return { ...(engine ?? { state: data.state }), ...data };
}

/** Running downloads first, so a started download is visible at the top. */
export function visiblePulls(pulls: PullInfo[]): PullInfo[] {
  return [...pulls].sort((a, b) => Number(b.state === "running") - Number(a.state === "running"));
}
