import { describe, expect, it } from "vitest";
import { Terminal } from "@xterm/xterm";
import { bytesToBase64, decodeOsc52, isRemoteDevice, pasteDecision } from "./terminal-clipboard";
import { DEVICE_KEY } from "./core";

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

const utf8Base64 = (text: string) => bytesToBase64(new TextEncoder().encode(text));

describe("OSC 52", () => {
  it("decodes UTF-8 text (Turkish letters survive)", () => {
    expect(decodeOsc52("c;" + utf8Base64("ğüşİ çöı"))).toBe("ğüşİ çöı");
    expect(decodeOsc52(";" + utf8Base64("x"))).toBe("x");
  });

  it("ignores the query form and malformed bodies", () => {
    expect(decodeOsc52("c;?")).toBeNull();
    expect(decodeOsc52("no-separator")).toBeNull();
    expect(decodeOsc52("c;***")).toBeNull();
  });

  it("reaches a handler registered on a real xterm terminal", async () => {
    const term = new Terminal({ allowProposedApi: false });
    const written: string[] = [];
    term.parser.registerOscHandler(52, (data) => {
      const text = decodeOsc52(data);
      if (text) written.push(text);
      return true;
    });
    await new Promise<void>((r) => term.write(`\x1b]52;c;${utf8Base64("kopya ğ")}\x07\x1b]52;c;?\x1b\\`, r));
    expect(written).toEqual(["kopya ğ"]);
  });
});

describe("bracketed paste (real xterm.js paste path, Clipboard.ts:51-55)", () => {
  it("wraps only after the program sets mode 2004 and turns newlines into CR", async () => {
    const term = new Terminal({ allowProposedApi: false });
    (term as any)._core.textarea = { value: "" };
    const sent: string[] = [];
    term.onData((d) => sent.push(d));
    term.paste("a\nb");
    await new Promise<void>((r) => term.write("\x1b[?2004h", r));
    term.paste("a\r\nb");
    await new Promise<void>((r) => term.write("\x1b[?2004l", r));
    term.paste("c");
    expect(sent).toEqual(["a\rb", "\x1b[200~a\rb\x1b[201~", "c"]);
  });
});

describe("paste decision", () => {
  it("text → xterm; no text here → Ctrl+V to the program; remote image → upload", () => {
    expect(pasteDecision({ hasText: true, files: 1, remote: true })).toBe("xterm");
    expect(pasteDecision({ hasText: false, files: 1, remote: false })).toBe("ctrl-v");
    expect(pasteDecision({ hasText: false, files: 0, remote: false })).toBe("ctrl-v");
    expect(pasteDecision({ hasText: false, files: 2, remote: true })).toBe("upload");
    expect(pasteDecision({ hasText: false, files: 0, remote: true })).toBe("ignore");
  });
});

describe("remote device detection", () => {
  const device = JSON.stringify({ device_id: "d", name: "Telefon", scope: "tam", key: "k" });

  it("desktop token wins; a stored device without token is remote", () => {
    const session = new MemoryStore();
    const local = new MemoryStore();
    expect(isRemoteDevice(session, local)).toBe(false);
    local.setItem(DEVICE_KEY, device);
    expect(isRemoteDevice(session, local)).toBe(true);
    session.setItem("orkestra.token", "t");
    expect(isRemoteDevice(session, local)).toBe(false);
  });
});

describe("base64", () => {
  it("encodes large buffers in chunks", () => {
    const bytes = new Uint8Array(100_000).map((_, i) => i % 256);
    const back = Uint8Array.from(atob(bytesToBase64(bytes)), (c) => c.charCodeAt(0));
    expect(back).toEqual(bytes);
  });
});
