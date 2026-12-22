import { afterEach, describe, expect, it } from "vitest";
import { CoreCallError, core, inLane, invoke, startCore, stopCore, type CoreEvent } from "./core";

class FakeSocket {
  static sockets: FakeSocket[] = [];
  binaryType = "blob";
  sent: (string | Uint8Array)[] = [];
  closed = false;
  onopen: (() => void) | null = null;
  onmessage: ((message: { data: unknown }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(readonly url: string) {
    FakeSocket.sockets.push(this);
  }
  send(data: string | Uint8Array) {
    this.sent.push(data);
  }
  close() {
    if (this.closed) return;
    this.closed = true;
    this.onclose?.();
  }
  // Test side: act as the core.
  open() {
    this.onopen?.();
  }
  texts(): any[] {
    return this.sent.filter((item): item is string => typeof item === "string").map((item) => JSON.parse(item));
  }
  reply(req: number, result: unknown) {
    this.onmessage?.({ data: JSON.stringify({ type: "result", req, ok: true, result }) });
  }
  fail(req: number, code: string, message: string) {
    this.onmessage?.({ data: JSON.stringify({ type: "result", req, ok: false, error: { code, message } }) });
  }
  push(bytes: number[]) {
    this.onmessage?.({ data: new Uint8Array(bytes).buffer });
  }
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

async function connected(): Promise<FakeSocket> {
  startCore({ url: "ws://core/v1/ws?token=t&actor=user:desktop", WebSocketImpl: FakeSocket as unknown as typeof WebSocket, baseDelayMs: 5 });
  const socket = FakeSocket.sockets.at(-1)!;
  socket.open();
  await tick();
  const [info] = socket.texts();
  socket.reply(info.req, { name: "orkestra", version: "0.1.0" });
  await tick();
  const [, subscribe] = socket.texts();
  socket.reply(subscribe.req, {});
  await tick();
  return socket;
}

afterEach(() => {
  stopCore();
  FakeSocket.sockets = [];
});

describe("core client over a fake WebSocket", () => {
  it("handshake: app.info first, then events.subscribe, then queued calls", async () => {
    startCore({ url: "ws://core/v1/ws", WebSocketImpl: FakeSocket as unknown as typeof WebSocket });
    const socket = FakeSocket.sockets[0];
    expect(socket.binaryType).toBe("arraybuffer");
    const early = invoke("project.list", {});
    expect(socket.sent).toEqual([]);
    socket.open();
    await tick();
    expect(socket.texts().map((m) => m.id)).toEqual(["app.info"]);
    expect(socket.texts()[0]).toEqual({ type: "invoke", req: socket.texts()[0].req, id: "app.info", params: {} });
    socket.reply(socket.texts()[0].req, { name: "orkestra" });
    await tick();
    expect(socket.texts().map((m) => m.id)).toEqual(["app.info", "events.subscribe"]);
    socket.reply(socket.texts()[1].req, {});
    await tick();
    expect(socket.texts().map((m) => m.id)).toEqual(["app.info", "events.subscribe", "project.list"]);
    expect(core()?.status).toBe("ready");
    expect(core()?.appInfo).toEqual({ name: "orkestra" });
    socket.reply(socket.texts()[2].req, { projects: [] });
    await expect(early).resolves.toEqual({ projects: [] });
  });

  it("matches results to requests by req id, out of order", async () => {
    const socket = await connected();
    const a = invoke("terminal.list", {});
    const b = invoke("agent.list", {});
    const [reqA, reqB] = socket.texts().slice(-2).map((m) => m.req);
    expect(reqA).not.toBe(reqB);
    socket.reply(reqB, { agents: [{ name: "claude" }] });
    socket.reply(reqA, { terminals: [] });
    await expect(a).resolves.toEqual({ terminals: [] });
    await expect(b).resolves.toEqual({ agents: [{ name: "claude" }] });
  });

  it("rejects with the core error code", async () => {
    const socket = await connected();
    const call = invoke("command.describe", { id: "missing.command" });
    socket.fail(socket.texts().at(-1).req, "not_found", "no such command");
    const error = await call.catch((cause) => cause);
    expect(error).toBeInstanceOf(CoreCallError);
    expect(error.code).toBe("not_found");
  });

  it("delivers events and routes binary frames by terminal id", async () => {
    const socket = await connected();
    const events: CoreEvent[] = [];
    core()!.onEvent((event) => events.push(event));
    socket.onmessage?.({ data: JSON.stringify({ type: "event", event: { kind: "project.changed", at: "x", data: {} } }) });
    expect(events.map((e) => e.kind)).toEqual(["project.changed"]);

    const got: number[][] = [];
    const off = core()!.onFrame(3, (data) => got.push([...data]));
    socket.push([3, 0, 0, 0, 104, 105]);
    socket.push([4, 0, 0, 0, 120]);
    off();
    socket.push([3, 0, 0, 0, 33]);
    expect(got).toEqual([[104, 105]]);

    core()!.sendInput(3, "a");
    expect([...(socket.sent.at(-1) as Uint8Array)]).toEqual([3, 0, 0, 0, 97]);
  });

  it("rejects pending calls on close and reconnects with a fresh handshake", async () => {
    const socket = await connected();
    const pending = invoke("project.list", {});
    socket.close();
    const error = await pending.catch((cause) => cause);
    expect(error.code).toBe("disconnected");
    expect(core()?.status).toBe("closed");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(FakeSocket.sockets.length).toBe(2);
    const next = FakeSocket.sockets[1];
    next.open();
    await tick();
    expect(next.texts().map((m) => m.id)).toEqual(["app.info"]);
  });

  it("lane: attach waits until the previous detach has its result", async () => {
    const socket = await connected();
    const detach = inLane(() => invoke("terminal.detach", { terminal_id: 1 }));
    const attach = inLane(() => invoke("terminal.attach", { terminal_id: 2 }));
    await tick();
    expect(socket.texts().slice(2).map((m) => m.id)).toEqual(["terminal.detach"]);
    socket.reply(socket.texts().at(-1).req, null);
    await detach;
    await tick();
    expect(socket.texts().slice(2).map((m) => m.id)).toEqual(["terminal.detach", "terminal.attach"]);
    socket.reply(socket.texts().at(-1).req, null);
    await expect(attach).resolves.toBeNull();
  });
});
