import { describe, expect, it } from "vitest";
import { Terminal } from "@xterm/xterm";
import { createKeyHandler, keyAction, KittyKeyboard, shiftEnterSequence, trackKittyKeyboard, type KeyLike } from "./terminal-keys";

type FakeKey = KeyLike & { prevented: boolean; preventDefault(): void; stopPropagation(): void; code: string };

function key(o: Partial<KeyLike> & { key: string; keyCode: number }, type = "keydown"): FakeKey {
  return {
    type, code: "", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false,
    prevented: false,
    preventDefault() { this.prevented = true; },
    stopPropagation() {},
    getModifierState: () => false,
    ...o,
  };
}
const ENTER = { key: "Enter", keyCode: 13 };
const ctx = { kittyFlags: 0, hasSelection: false };

/**
 * A real xterm.js 6.0.0 Terminal driven without a DOM: the composition helper, textarea and
 * element are stubbed so the private keydown/keypress paths (CoreBrowserTerminal.ts:1021, 1140)
 * run exactly as in the window. Pinned to xterm 6.0.0 internals.
 */
function xterm() {
  const term = new Terminal({ allowProposedApi: false });
  const core = (term as any)._core;
  core._compositionHelper = { keydown: () => true, isComposing: false };
  core.textarea = { value: "", focus() {} };
  core.element = { classList: { add() {}, remove() {}, toggle() {} } };
  const sent: string[] = [];
  term.onData((d) => sent.push(d));
  const write = (data: string) => new Promise<void>((resolve) => term.write(data, resolve));
  /** keydown, then keypress unless the keydown was cancelled (as the browser does). */
  const press = (o: Partial<KeyLike> & { key: string; keyCode: number }) => {
    const down = key(o, "keydown");
    core._keyDown(down);
    if (!down.prevented) core._keyPress(key({ ...o, keyCode: o.keyCode }, "keypress"));
    core._keyUp(key(o, "keyup"));
    return down;
  };
  return { term, core, sent, write, press };
}

function withFidelity() {
  const x = xterm();
  const kitty = trackKittyKeyboard(x.term as any);
  const copied: string[] = [];
  x.term.attachCustomKeyEventHandler(createKeyHandler(x.term, kitty.flags, (t) => copied.push(t)) as any);
  return { ...x, kitty, copied };
}

describe("Shift+Enter mapping", () => {
  it("differs from Enter in legacy mode and in kitty mode", () => {
    for (const flags of [0, 1]) {
      const shift = keyAction(key({ ...ENTER, shiftKey: true }), { ...ctx, kittyFlags: flags });
      expect(shift.kind).toBe("send");
      expect(shift.kind === "send" && shift.data).not.toBe("\r");
      expect(keyAction(key(ENTER), { ...ctx, kittyFlags: flags })).toEqual({ kind: "xterm" });
    }
    expect(shiftEnterSequence(0)).toBe("\x1b\r");
    expect(shiftEnterSequence(1)).toBe("\x1b[13;2u");
  });

  it("Ctrl+Enter is CSI 13;5u only in kitty mode", () => {
    expect(keyAction(key({ ...ENTER, ctrlKey: true }), { ...ctx, kittyFlags: 1 })).toEqual({ kind: "send", data: "\x1b[13;5u" });
    expect(keyAction(key({ ...ENTER, ctrlKey: true }), ctx)).toEqual({ kind: "xterm" });
  });

  it("leaves AltGr, IME and Alt+Enter to xterm", () => {
    expect(keyAction(key({ key: "@", keyCode: 81, ctrlKey: true, altKey: true }), ctx).kind).toBe("xterm");
    expect(keyAction(key({ key: "@", keyCode: 81, getModifierState: (m) => m === "AltGraph" }), ctx).kind).toBe("xterm");
    expect(keyAction(key({ ...ENTER, shiftKey: true, isComposing: true }), ctx).kind).toBe("xterm");
    expect(keyAction(key({ ...ENTER, altKey: true }), ctx).kind).toBe("xterm");
  });
});

describe("keys through a real xterm.js terminal", () => {
  it("without the handler xterm sends \\r for Shift+Enter (the reason for this module)", () => {
    const x = xterm();
    x.press({ ...ENTER, shiftKey: true });
    expect(x.sent).toEqual(["\r"]);
  });

  it("Shift+Enter sends exactly one ESC CR; Enter still sends CR", () => {
    const x = withFidelity();
    const down = x.press({ ...ENTER, shiftKey: true });
    expect(down.prevented).toBe(true);
    expect(x.sent).toEqual(["\x1b\r"]);
    x.sent.length = 0;
    x.press(ENTER);
    expect(x.sent).toEqual(["\r"]);
  });

  it("kitty push → CSI 13;2u, query answered, pop → back to ESC CR", async () => {
    const x = withFidelity();
    await x.write("\x1b[>1u");
    x.press({ ...ENTER, shiftKey: true });
    x.press({ ...ENTER, ctrlKey: true });
    expect(x.sent).toEqual(["\x1b[13;2u", "\x1b[13;5u"]);
    x.sent.length = 0;
    await x.write("\x1b[?u");
    expect(x.sent).toEqual(["\x1b[?1u"]);
    x.sent.length = 0;
    await x.write("\x1b[<u");
    x.press({ ...ENTER, shiftKey: true });
    expect(x.sent).toEqual(["\x1b\r"]);
  });

  it("Alt+V reaches the program as ESC v (xterm native, not swallowed by the handler)", () => {
    const x = withFidelity();
    const down = x.press({ key: "v", keyCode: 86, altKey: true });
    expect(x.sent).toEqual(["\x1bv"]);
    expect(down.prevented).toBe(true);
  });

  it("Ctrl+V sends nothing itself and keeps the browser default so a paste event fires", () => {
    const x = withFidelity();
    const down = x.press({ key: "v", keyCode: 86, ctrlKey: true });
    expect(x.sent).toEqual([]);
    expect(down.prevented).toBe(false);
  });

  it("Ctrl+C sends ^C without a selection and copies (browser copy) with one", () => {
    const x = withFidelity();
    x.press({ key: "c", keyCode: 67, ctrlKey: true });
    expect(x.sent).toEqual(["\x03"]);
    x.sent.length = 0;
    (x.term as any).hasSelection = () => true;
    const down = x.press({ key: "c", keyCode: 67, ctrlKey: true });
    expect(x.sent).toEqual([]);
    expect(down.prevented).toBe(false);
  });

  it("Ctrl+Shift+C copies the selection itself and cancels the event", () => {
    const x = withFidelity();
    (x.term as any).getSelection = () => "seçili";
    const down = x.press({ key: "C", keyCode: 67, ctrlKey: true, shiftKey: true });
    expect(down.prevented).toBe(true);
    expect(x.copied).toEqual(["seçili"]);
    expect(x.sent).toEqual([]);
  });

  it("Ctrl+X chord letters go through as control bytes", () => {
    const x = withFidelity();
    x.press({ key: "x", keyCode: 88, ctrlKey: true });
    x.press({ key: "e", keyCode: 69, ctrlKey: true });
    expect(x.sent).toEqual(["\x18", "\x05"]);
  });
});

describe("kitty keyboard state", () => {
  it("push, set modes, pop with count, per screen, query reply (only flag 1 is kept)", () => {
    const k = new KittyKeyboard();
    expect(k.flags("normal")).toBe(0);
    k.push(1, "normal");
    k.push(31, "normal");
    expect(k.flags("normal")).toBe(1);
    expect(k.flags("alternate")).toBe(0);
    k.set(1, 3, "normal");
    expect(k.flags("normal")).toBe(0);
    k.set(5, 2, "normal");
    expect(k.flags("normal")).toBe(1);
    k.set(2, 1, "normal");
    expect(k.reply("normal")).toBe("\x1b[?0u");
    k.pop(1, "normal");
    expect(k.flags("normal")).toBe(1);
    k.pop(5, "normal");
    expect(k.flags("normal")).toBe(0);
    for (let i = 0; i < 40; i++) k.push(1, "alternate");
    k.pop(KittyKeyboard.MAX_DEPTH, "alternate");
    expect(k.flags("alternate")).toBe(0);
  });

  it("full reset (ESC c) clears the flags; xterm's own reset still runs", async () => {
    const x = withFidelity();
    await x.write("\x1b[>1uabc\x1bc");
    expect(x.kitty.flags()).toBe(0);
    expect(x.term.buffer.active.getLine(0)?.translateToString(true)).toBe("");
  });

  it("a query inside the attach replay rebuilds state but is not answered again", async () => {
    const x = xterm();
    let replaying = true;
    const kitty = trackKittyKeyboard(x.term as any, () => replaying);
    await x.write("\x1b[>1u\x1b[?u");
    expect(kitty.flags()).toBe(1);
    expect(x.sent).toEqual([]);
    replaying = false;
    await x.write("\x1b[?u");
    expect(x.sent).toEqual(["\x1b[?1u"]);
  });

  it("alternate screen has its own stack in a real terminal", async () => {
    const x = withFidelity();
    await x.write("\x1b[>1u");
    expect(x.kitty.flags()).toBe(1);
    await x.write("\x1b[?1049h");
    expect(x.kitty.flags()).toBe(0);
    await x.write("\x1b[=1;1u");
    expect(x.kitty.flags()).toBe(1);
    await x.write("\x1b[<u\x1b[?1049l");
    expect(x.kitty.flags()).toBe(1);
  });
});
