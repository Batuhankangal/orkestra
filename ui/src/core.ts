// WebSocket client for the Orkestra core (docs/PROTOKOL.md §3).
// Every call site in ui/src uses the single exported entry point with a literal command id;
// a Rust test scans for that form, so ids are never built at runtime.

import { binaryStringToBytes, decodeFrame, encodeFrame } from "./frame";

export interface CoreEvent {
  kind: string;
  at: string;
  data: any;
}

export type CoreStatus = "connecting" | "ready" | "closed" | "no-token";

export class CoreCallError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

interface Pending {
  resolve: (value: any) => void;
  reject: (reason: CoreCallError) => void;
}

type FrameHandler = (data: Uint8Array) => void;

export interface CoreOptions {
  url: string;
  WebSocketImpl?: typeof WebSocket;
  /** First reconnect delay in ms; doubles up to maxDelayMs. */
  baseDelayMs?: number;
  maxDelayMs?: number;
  /** WebSocket subprotocols; device mode carries its key here, never in the URL. */
  protocols?: string[];
  /** Called once when the socket closed before opening this many times in a row (default 2); the client stops. */
  onRefused?: () => void;
  refusedLimit?: number;
}

interface CallOptions {
  /** Sent as soon as the socket is open, before the handshake finishes. */
  early?: boolean;
}

class CoreClient {
  private ws: WebSocket | null = null;
  private nextReq = 1;
  private pending = new Map<number, Pending>();
  private queue: string[] = [];
  private socketOpen = false;
  private ready = false;
  private stopped = false;
  private delay: number;
  private timer: ReturnType<typeof setTimeout> | null = null;
  /** Closes in a row that came before the socket ever opened. */
  private refused = 0;
  private eventHandlers = new Set<(event: CoreEvent) => void>();
  private statusHandlers = new Set<(status: CoreStatus) => void>();
  private frameHandlers = new Map<number, FrameHandler>();
  private readonly encoder = new TextEncoder();
  status: CoreStatus = "connecting";
  appInfo: any = null;
  /** Increments on every new socket; a terminal attached under an older one is no longer attached. */
  generation = 0;

  constructor(private readonly options: CoreOptions, private readonly handshake: () => Promise<void>) {
    this.delay = options.baseDelayMs ?? 500;
  }

  connect(): void {
    if (this.stopped) return;
    const Impl = this.options.WebSocketImpl ?? globalThis.WebSocket;
    this.setStatus("connecting");
    const ws = this.options.protocols ? new Impl(this.options.url, this.options.protocols) : new Impl(this.options.url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;
    let opened = false;
    ws.onopen = () => {
      if (this.ws !== ws) return;
      opened = true;
      this.refused = 0;
      this.socketOpen = true;
      this.generation++;
      this.delay = this.options.baseDelayMs ?? 500;
      this.handshake().then(
        () => {
          if (this.ws !== ws) return;
          this.ready = true;
          const queued = this.queue;
          this.queue = [];
          for (const text of queued) ws.send(text);
          this.setStatus("ready");
        },
        () => ws.close(),
      );
    };
    ws.onmessage = (message: MessageEvent) => {
      if (this.ws !== ws) return;
      if (typeof message.data === "string") this.handleText(message.data);
      else if (message.data instanceof ArrayBuffer) this.handleBinary(message.data);
    };
    ws.onclose = () => {
      if (this.ws !== ws) return;
      this.dropConnection();
      if (!opened && this.options.onRefused) {
        this.refused += 1;
        if (this.refused >= (this.options.refusedLimit ?? 2)) {
          // The owner decides (device mode asks the core whether the key is refused and stops
          // only then); until it stops the core, the socket keeps retrying.
          this.refused = 0;
          this.options.onRefused();
        }
      }
      this.scheduleReconnect();
    };
    ws.onerror = () => {
      // onclose follows and handles reconnect.
    };
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    const ws = this.ws;
    this.dropConnection();
    this.ws = null;
    ws?.close();
  }

  request(id: string, params: Record<string, unknown>, options: CallOptions = {}): Promise<any> {
    return new Promise((resolve, reject) => {
      if (this.stopped) {
        reject(new CoreCallError("disconnected", "core client stopped"));
        return;
      }
      const req = this.nextReq++;
      const text = JSON.stringify({ type: "invoke", req, id, params });
      this.pending.set(req, { resolve, reject });
      const canSend = this.socketOpen && (this.ready || options.early);
      if (canSend && this.ws) this.ws.send(text);
      else this.queue.push(text);
    });
  }

  sendInput(terminalId: number, data: string | Uint8Array): void {
    if (!this.ready || !this.ws) return;
    const bytes = typeof data === "string" ? this.encoder.encode(data) : data;
    this.ws.send(encodeFrame(terminalId, bytes));
  }

  sendBinaryString(terminalId: number, data: string): void {
    this.sendInput(terminalId, binaryStringToBytes(data));
  }

  onFrame(terminalId: number, handler: FrameHandler): () => void {
    this.frameHandlers.set(terminalId, handler);
    return () => {
      if (this.frameHandlers.get(terminalId) === handler) this.frameHandlers.delete(terminalId);
    };
  }

  onEvent(handler: (event: CoreEvent) => void): () => void {
    this.eventHandlers.add(handler);
    return () => this.eventHandlers.delete(handler);
  }

  onStatus(handler: (status: CoreStatus) => void): () => void {
    this.statusHandlers.add(handler);
    return () => this.statusHandlers.delete(handler);
  }

  setStatus(status: CoreStatus): void {
    if (this.status === status) return;
    this.status = status;
    for (const handler of this.statusHandlers) handler(status);
  }

  private dropConnection(): void {
    this.socketOpen = false;
    this.ready = false;
    this.queue = [];
    const pending = this.pending;
    this.pending = new Map();
    for (const entry of pending.values()) entry.reject(new CoreCallError("disconnected", "connection closed"));
    this.setStatus("closed");
  }

  private scheduleReconnect(): void {
    if (this.stopped) return;
    const wait = this.delay;
    this.delay = Math.min(this.delay * 2, this.options.maxDelayMs ?? 8000);
    this.timer = setTimeout(() => {
      this.timer = null;
      this.connect();
    }, wait);
  }

  private handleText(text: string): void {
    let message: any;
    try {
      message = JSON.parse(text);
    } catch {
      return;
    }
    if (message?.type === "result" && typeof message.req === "number") {
      const entry = this.pending.get(message.req);
      if (!entry) return;
      this.pending.delete(message.req);
      if (message.ok) entry.resolve(message.result);
      else entry.reject(new CoreCallError(message.error?.code ?? "internal", message.error?.message ?? ""));
    } else if (message?.type === "event" && message.event) {
      for (const handler of this.eventHandlers) handler(message.event as CoreEvent);
    }
  }

  private handleBinary(buffer: ArrayBuffer): void {
    const frame = decodeFrame(buffer);
    if (!frame) return;
    this.frameHandlers.get(frame.terminalId)?.(frame.data);
  }
}

let client: CoreClient | null = null;
let lane: Promise<unknown> = Promise.resolve();

/**
 * Runs tasks one after another. Terminal attach and detach go through it so a tab switch
 * never lets the new attach reach the core before the old detach has finished.
 */
export function inLane<T>(task: () => Promise<T>): Promise<T> {
  const run = lane.then(task);
  lane = run.catch(() => undefined);
  return run;
}

/** The one way to call the core. */
export function invoke(id: string, params: Record<string, unknown> = {}, options?: CallOptions): Promise<any> {
  if (!client) return Promise.reject(new CoreCallError("disconnected", "core not started"));
  return client.request(id, params, options);
}

export function startCore(options: CoreOptions): CoreClient {
  client?.stop();
  const created = new CoreClient(options, async () => {
    created.appInfo = await invoke("app.info", {}, { early: true });
    await invoke("events.subscribe", {}, { early: true });
  });
  client = created;
  created.connect();
  return created;
}

export function stopCore(): void {
  client?.stop();
  client = null;
}

export function core(): CoreClient | null {
  return client;
}

const TOKEN_KEY = "orkestra.token";

/** Reads #token=... once, keeps it in sessionStorage and removes it from the address bar (PROTOKOL §6). */
export function takeToken(): string | null {
  const match = /(?:^#|&)token=([^&]+)/.exec(location.hash);
  if (match) {
    const token = decodeURIComponent(match[1]);
    sessionStorage.setItem(TOKEN_KEY, token);
    history.replaceState(null, "", location.pathname + location.search);
    return token;
  }
  return sessionStorage.getItem(TOKEN_KEY);
}

export function socketUrl(token: string): string {
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${location.host}/v1/ws?token=${encodeURIComponent(token)}&actor=user:desktop`;
}

// Device mode (a paired phone). The key lives in localStorage so it survives reopening from the
// home screen; it travels only in the WebSocket subprotocol list and is never logged.

export const DEVICE_KEY = "orkestra.device";

export interface StoredDevice {
  device_id: string;
  name: string;
  scope: string;
  key: string;
}

export interface KeyValueStore {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function isDevice(value: any): value is StoredDevice {
  return (
    value !== null && typeof value === "object" &&
    typeof value.device_id === "string" && typeof value.key === "string" && value.key !== "" &&
    typeof value.name === "string" && typeof value.scope === "string"
  );
}

export function readDevice(store: KeyValueStore): StoredDevice | null {
  try {
    const raw = store.getItem(DEVICE_KEY);
    const value = raw ? JSON.parse(raw) : null;
    return isDevice(value) ? value : null;
  } catch {
    return null;
  }
}

export function saveDevice(store: KeyValueStore, device: StoredDevice): void {
  const { device_id, name, scope, key } = device;
  store.setItem(DEVICE_KEY, JSON.stringify({ device_id, name, scope, key }));
}

export function clearDevice(store: KeyValueStore): void {
  store.removeItem(DEVICE_KEY);
}

/** Socket address of device mode: no token, no actor, no key. */
export function deviceSocketUrl(where: { protocol: string; host: string }): string {
  const scheme = where.protocol === "https:" ? "wss" : "ws";
  return `${scheme}://${where.host}/v1/ws`;
}

/** True only when the core itself refuses the key (HTTP 401); false on any network failure. */
export async function keyRefused(key: string, fetcher: typeof fetch = fetch): Promise<boolean> {
  try {
    const r = await fetcher("/v1/invoke", {
      method: "POST",
      headers: { "Content-Type": "application/json", Authorization: "Device " + key },
      body: JSON.stringify({ id: "remote.status", params: {} }),
    });
    return r.status === 401;
  } catch {
    return false;
  }
}

/** The server answers "orkestra.v1"; the second entry carries the device key. */
export function deviceProtocols(key: string): string[] {
  return ["orkestra.v1", "orkestra.device." + key];
}

/** The pairing code from "#pair=CODE" (also inside a longer hash), or null. */
export function readPairCode(hash: string): string | null {
  const match = /(?:^#|&)pair=([^&]*)/.exec(hash);
  if (!match) return null;
  const code = decodeURIComponent(match[1]).trim();
  return code === "" ? null : code;
}

/** Reads #pair=CODE once and removes the hash from the address bar. */
export function takePairCode(): string | null {
  const code = readPairCode(location.hash);
  if (/(?:^#|&)pair=/.test(location.hash)) history.replaceState(null, "", location.pathname + location.search);
  return code;
}

export type StartMode =
  | { kind: "desktop"; token: string }
  | { kind: "device"; device: StoredDevice }
  | { kind: "pair" };

/** Token (hash or session) → desktop; stored device → device; else the pairing screen. */
export function chooseMode(token: string | null, device: StoredDevice | null): StartMode {
  if (token) return { kind: "desktop", token };
  if (device) return { kind: "device", device };
  return { kind: "pair" };
}

export type ClaimResult = { ok: true; device: StoredDevice } | { ok: false; code: string; message: string };

/**
 * The one core call that is not made over the socket: a new device has no key yet, so it claims
 * its pairing code over HTTP. The command id is the literal "device.pair.claim".
 */
export async function claimPairing(code: string, name: string, fetchImpl: typeof fetch = fetch): Promise<ClaimResult> {
  let answer: any;
  try {
    const response = await fetchImpl("/v1/invoke", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ id: "device.pair.claim", params: { code, name } }),
    });
    answer = await response.json();
  } catch (cause) {
    return { ok: false, code: "network", message: cause instanceof Error ? cause.message : "" };
  }
  if (answer?.ok === true && isDevice(answer.result)) return { ok: true, device: answer.result };
  return { ok: false, code: answer?.error?.code ?? "internal", message: answer?.error?.message ?? "" };
}

export function errorCode(error: unknown): string {
  return error instanceof CoreCallError ? error.code : "internal";
}
