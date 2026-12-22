import { afterEach, describe, expect, it } from "vitest";
import {
  chooseMode, claimPairing, clearDevice, deviceProtocols, deviceSocketUrl, readDevice, readPairCode, saveDevice,
  socketUrl, startCore, stopCore, keyRefused, DEVICE_KEY, type StoredDevice,
} from "./core";

class MemoryStore {
  data = new Map<string, string>();
  getItem(key: string) {
    return this.data.get(key) ?? null;
  }
  setItem(key: string, value: string) {
    this.data.set(key, value);
  }
  removeItem(key: string) {
    this.data.delete(key);
  }
}

const KEY = "gizli-anahtar-123";
const phone: StoredDevice = { device_id: "dev-1", name: "Telefon", scope: "tam", key: KEY };

class FakeSocket {
  static sockets: FakeSocket[] = [];
  binaryType = "blob";
  closed = false;
  onopen: (() => void) | null = null;
  onmessage: ((message: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(readonly url: string, readonly protocols?: string[]) {
    FakeSocket.sockets.push(this);
  }
  send() {}
  close() {
    if (this.closed) return;
    this.closed = true;
    this.onclose?.();
  }
  open() {
    this.onopen?.();
  }
}

const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

afterEach(() => {
  stopCore();
  FakeSocket.sockets = [];
});

describe("device storage", () => {
  it("saves, reads back and clears the device in its own key", () => {
    const store = new MemoryStore();
    expect(readDevice(store)).toBeNull();
    saveDevice(store, { ...phone, extra: "x" } as StoredDevice);
    expect(JSON.parse(store.getItem(DEVICE_KEY)!)).toEqual(phone);
    expect(readDevice(store)).toEqual(phone);
    clearDevice(store);
    expect(readDevice(store)).toBeNull();
  });

  it("broken or keyless records read as no device", () => {
    const store = new MemoryStore();
    store.setItem(DEVICE_KEY, "{bozuk");
    expect(readDevice(store)).toBeNull();
    store.setItem(DEVICE_KEY, JSON.stringify({ ...phone, key: "" }));
    expect(readDevice(store)).toBeNull();
  });
});

describe("mode choice", () => {
  it("token wins, then a stored device, else pairing", () => {
    expect(chooseMode("tok", phone)).toEqual({ kind: "desktop", token: "tok" });
    expect(chooseMode(null, phone)).toEqual({ kind: "device", device: phone });
    expect(chooseMode(null, null)).toEqual({ kind: "pair" });
  });
});

describe("device socket address", () => {
  it("has no token, no actor and no key; the key is only in the protocol list", () => {
    const url = deviceSocketUrl({ protocol: "http:", host: "192.168.1.20:47317" });
    expect(url).toBe("ws://192.168.1.20:47317/v1/ws");
    expect(deviceSocketUrl({ protocol: "https:", host: "pc.ts.net" })).toBe("wss://pc.ts.net/v1/ws");
    expect(url).not.toContain(KEY);
    expect(url).not.toContain("token=");
    expect(url).not.toContain("actor=");
    expect(deviceProtocols(KEY)).toEqual(["orkestra.v1", "orkestra.device." + KEY]);
  });

  it("the client hands the protocol list to the socket and keeps the URL clean", () => {
    startCore({
      url: deviceSocketUrl({ protocol: "http:", host: "pc:47317" }),
      protocols: deviceProtocols(KEY),
      WebSocketImpl: FakeSocket as unknown as typeof WebSocket,
    });
    const socket = FakeSocket.sockets[0];
    expect(socket.url).toBe("ws://pc:47317/v1/ws");
    expect(socket.protocols).toEqual(["orkestra.v1", "orkestra.device." + KEY]);
  });

  it("desktop mode is unchanged: token in the URL, no protocol list", () => {
    globalThis.location ??= { protocol: "http:", host: "127.0.0.1:47317" } as Location;
    expect(socketUrl("abc")).toBe("ws://127.0.0.1:47317/v1/ws?token=abc&actor=user:desktop");
    startCore({ url: socketUrl("abc"), WebSocketImpl: FakeSocket as unknown as typeof WebSocket });
    expect(FakeSocket.sockets[0].protocols).toBeUndefined();
  });
});

describe("refused device socket", () => {
  it("two closes before opening call onRefused once; the socket keeps retrying until the owner stops it", async () => {
    let refused = 0;
    startCore({
      url: "ws://pc/v1/ws", protocols: deviceProtocols(KEY), baseDelayMs: 2,
      WebSocketImpl: FakeSocket as unknown as typeof WebSocket, onRefused: () => refused++,
    });
    FakeSocket.sockets[0].close();
    expect(refused).toBe(0);
    await wait(15);
    expect(FakeSocket.sockets.length).toBe(2);
    FakeSocket.sockets[1].close();
    expect(refused).toBe(1);
    await wait(30);
    // An unreachable computer is not a revoked key: the phone tries again (İ4-47).
    expect(FakeSocket.sockets.length).toBeGreaterThanOrEqual(3);
    stopCore();
  });

  it("only the core's 401 answer counts as a refused key; a network failure does not", async () => {
    const answer = (status: number) => (async () => ({ status }) as Response) as unknown as typeof fetch;
    const offline = (async () => {
      throw new TypeError("Failed to fetch");
    }) as unknown as typeof fetch;
    expect(await keyRefused(KEY, answer(401))).toBe(true);
    expect(await keyRefused(KEY, answer(200))).toBe(false);
    expect(await keyRefused(KEY, offline)).toBe(false);
  });

  it("a close after the socket opened is not a refusal", async () => {
    let refused = 0;
    startCore({
      url: "ws://pc/v1/ws", protocols: deviceProtocols(KEY), baseDelayMs: 2,
      WebSocketImpl: FakeSocket as unknown as typeof WebSocket, onRefused: () => refused++,
    });
    FakeSocket.sockets[0].close();
    await wait(15);
    FakeSocket.sockets[1].open();
    FakeSocket.sockets[1].close();
    await wait(15);
    FakeSocket.sockets[2].close();
    expect(refused).toBe(0);
  });
});

describe("pairing", () => {
  it("reads the code from the hash", () => {
    expect(readPairCode("#pair=AB12CD")).toBe("AB12CD");
    expect(readPairCode("#x=1&pair=7%2096")).toBe("7 96");
    expect(readPairCode("#pair=")).toBeNull();
    expect(readPairCode("#token=abc")).toBeNull();
    expect(readPairCode("")).toBeNull();
  });

  it("claim posts device.pair.claim and returns the device", async () => {
    const calls: { url: string; init: RequestInit }[] = [];
    const fakeFetch = (async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return { json: async () => ({ ok: true, result: phone }) };
    }) as unknown as typeof fetch;
    const result = await claimPairing("AB12", "Telefon", fakeFetch);
    expect(result).toEqual({ ok: true, device: phone });
    expect(calls[0].url).toBe("/v1/invoke");
    expect(calls[0].init.method).toBe("POST");
    expect(JSON.parse(calls[0].init.body as string)).toEqual({ id: "device.pair.claim", params: { code: "AB12", name: "Telefon" } });
  });

  it("claim error returns the core's code and message", async () => {
    const fakeFetch = (async () => ({
      json: async () => ({ ok: false, error: { code: "invalid_code", message: "Kod yanlış; 4 deneme kaldı." } }),
    })) as unknown as typeof fetch;
    expect(await claimPairing("X", "Telefon", fakeFetch)).toEqual({ ok: false, code: "invalid_code", message: "Kod yanlış; 4 deneme kaldı." });
    const down = (async () => {
      throw new Error("ağ yok");
    }) as unknown as typeof fetch;
    expect(await claimPairing("X", "Telefon", down)).toEqual({ ok: false, code: "network", message: "ağ yok" });
  });
});
