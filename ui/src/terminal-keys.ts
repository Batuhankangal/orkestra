// Keys the program must receive that xterm.js 6.0.0 does not send by itself.
// xterm 6.0.0 has no kitty keyboard protocol and no win32-input-mode (9001); it sends "\r" for
// Enter, Shift+Enter and Ctrl+Enter alike (common/input/Keyboard.ts:100-103) and "\x16" for
// Ctrl+V with preventDefault (Keyboard.ts:308-310, CoreBrowserTerminal.ts:1095), so the browser
// paste event never fires. Alt+letter → ESC+letter is native (Keyboard.ts:325-335).

/** The parts of a KeyboardEvent the mapping reads. */
export interface KeyLike {
  type: string;
  key: string;
  keyCode?: number;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  isComposing?: boolean;
  getModifierState?(key: string): boolean;
}

export interface KeyContext {
  /** Current kitty keyboard flags (0 = legacy encoding). */
  kittyFlags: number;
  hasSelection: boolean;
}

/**
 * What the custom key handler does with one event.
 * - `xterm`: xterm handles it as usual.
 * - `send`: the bytes go to the program; the event is cancelled.
 * - `browser-paste`: xterm skips it and the browser default runs, so a `paste` event fires.
 * - `browser-copy`: xterm skips it and the browser default runs, so a `copy` event fires
 *   (xterm's own copy listener writes the selection, CoreBrowserTerminal.ts:334-340).
 * - `copy`: copy the selection ourselves; the event is cancelled (Ctrl+Shift+C opens devtools otherwise).
 */
export type KeyAction =
  | { kind: "xterm" }
  | { kind: "send"; data: string }
  | { kind: "browser-paste" }
  | { kind: "browser-copy" }
  | { kind: "copy" };

/** Kitty flag bit 1: disambiguate escape codes (Enter variants are sent as CSI 13 ; mod u). */
export const KITTY_DISAMBIGUATE = 1;

/** Shift+Enter: kitty CSI u when the program asked for it, else ESC CR (Meta+Enter, a newline in Claude Code). */
export function shiftEnterSequence(kittyFlags: number): string {
  return kittyFlags & KITTY_DISAMBIGUATE ? "\x1b[13;2u" : "\x1b\r";
}

function lower(ev: KeyLike): string {
  return ev.key.length === 1 ? ev.key.toLowerCase() : ev.key;
}

export function keyAction(ev: KeyLike, ctx: KeyContext): KeyAction {
  // AltGr (Ctrl+Alt on Windows) and IME input stay with xterm: its third-level-shift and
  // composition handling (CoreBrowserTerminal.ts:1030-1041, 1105-1117) need to see them.
  if (ev.isComposing || ev.keyCode === 229) return { kind: "xterm" };
  if (ev.getModifierState?.("AltGraph") || (ev.ctrlKey && ev.altKey)) return { kind: "xterm" };
  if (ev.metaKey) return { kind: "xterm" };

  const key = lower(ev);
  const kitty = (ctx.kittyFlags & KITTY_DISAMBIGUATE) !== 0;

  if (key === "Enter" && !ev.altKey) {
    if (ev.shiftKey && !ev.ctrlKey) return { kind: "send", data: shiftEnterSequence(ctx.kittyFlags) };
    if (kitty && ev.ctrlKey) return { kind: "send", data: ev.shiftKey ? "\x1b[13;6u" : "\x1b[13;5u" };
    return { kind: "xterm" };
  }

  if (ev.ctrlKey && !ev.altKey) {
    if (key === "c" && !ev.shiftKey) return ctx.hasSelection ? { kind: "browser-copy" } : { kind: "xterm" };
    if (key === "c" && ev.shiftKey) return { kind: "copy" };
    if (key === "v") return { kind: "browser-paste" };
  }
  return { kind: "xterm" };
}

export interface KeyHandlerHost {
  hasSelection(): boolean;
  getSelection(): string;
  input(data: string, wasUserInput?: boolean): void;
}

export type HandledKey = KeyLike & { preventDefault(): void; stopPropagation(): void };

/**
 * The function given to term.attachCustomKeyEventHandler. xterm calls it for keydown, keyup and
 * keypress (CoreBrowserTerminal.ts:1025, 1122, 1149): a combo it takes over returns false for all
 * three, and acts once, on keydown. Returning true leaves the event to xterm.
 */
export function createKeyHandler(
  term: KeyHandlerHost,
  kittyFlags: () => number,
  copy: (text: string) => void,
): (event: HandledKey) => boolean {
  return (event) => {
    const action = keyAction(event, { kittyFlags: kittyFlags(), hasSelection: term.hasSelection() });
    if (action.kind === "xterm") return true;
    if (event.type === "keydown") {
      if (action.kind === "send") {
        event.preventDefault();
        event.stopPropagation();
        term.input(action.data, true);
      } else if (action.kind === "copy") {
        event.preventDefault();
        event.stopPropagation();
        const text = term.getSelection();
        if (text) copy(text);
      }
      // browser-paste / browser-copy: no preventDefault, so the browser fires paste / copy.
    }
    return false;
  };
}

/**
 * Kitty keyboard protocol state: one flag stack per screen (kitty spec "Progressive enhancement").
 * Only flag 1 (disambiguate) is supported, so only that bit is stored and reported; under it only
 * the Enter variants are encoded as CSI u, other keys keep their legacy bytes.
 */
export class KittyKeyboard {
  static readonly MAX_DEPTH = 16;
  static readonly SUPPORTED = KITTY_DISAMBIGUATE;
  private stacks: Record<"normal" | "alternate", number[]> = { normal: [], alternate: [] };

  flags(screen: "normal" | "alternate"): number {
    const stack = this.stacks[screen];
    return stack.length ? stack[stack.length - 1] : 0;
  }

  /** CSI > flags u */
  push(flags: number, screen: "normal" | "alternate"): void {
    const stack = this.stacks[screen];
    stack.push(flags & KittyKeyboard.SUPPORTED);
    if (stack.length > KittyKeyboard.MAX_DEPTH) stack.shift();
  }

  /** CSI < count u (count defaults to 1; popping past the bottom empties the stack). */
  pop(count: number, screen: "normal" | "alternate"): void {
    const stack = this.stacks[screen];
    stack.splice(Math.max(0, stack.length - Math.max(1, count)));
  }

  /** CSI = flags ; mode u — 1 set, 2 add bits, 3 remove bits; changes the current entry. */
  set(flags: number, mode: number, screen: "normal" | "alternate"): void {
    const stack = this.stacks[screen];
    const current = this.flags(screen);
    const value = mode === 2 ? current | flags : mode === 3 ? current & ~flags : flags;
    if (stack.length) stack[stack.length - 1] = value & KittyKeyboard.SUPPORTED;
    else stack.push(value & KittyKeyboard.SUPPORTED);
  }

  /** Answer to CSI ? u */
  reply(screen: "normal" | "alternate"): string {
    return `\x1b[?${this.flags(screen)}u`;
  }

  reset(): void {
    this.stacks = { normal: [], alternate: [] };
  }
}

type Params = (number | number[])[];
const first = (params: Params, fallback: number): number => {
  const value = params[0];
  const n = Array.isArray(value) ? value[0] : value;
  return n === undefined || n === 0 ? fallback : n;
};

/** The parts of an xterm Terminal the kitty tracker uses. */
export interface KittyHost {
  parser: {
    registerCsiHandler(id: { prefix?: string; final: string }, cb: (params: Params) => boolean): { dispose(): void };
    registerEscHandler(id: { final: string }, cb: () => boolean): { dispose(): void };
  };
  buffer: { active: { type: "normal" | "alternate" } };
  input(data: string, wasUserInput?: boolean): void;
}

/**
 * Tracks the program's kitty keyboard requests in the output stream and answers its query.
 * `replaying` is true while the core's attach replay (old bytes) is parsed: the state is rebuilt
 * from it, but a query in it was already answered once and is not answered again.
 */
export function trackKittyKeyboard(term: KittyHost, replaying: () => boolean = () => false): { flags(): number; dispose(): void } {
  const state = new KittyKeyboard();
  const screen = () => term.buffer.active.type;
  const handlers = [
    term.parser.registerCsiHandler({ prefix: ">", final: "u" }, (p) => (state.push(first(p, 0), screen()), true)),
    term.parser.registerCsiHandler({ prefix: "<", final: "u" }, (p) => (state.pop(first(p, 1), screen()), true)),
    term.parser.registerCsiHandler({ prefix: "=", final: "u" }, (p) => {
      const flags = first(p, 0);
      const mode = p.length > 1 ? first(p.slice(1), 1) : 1;
      state.set(flags, mode, screen());
      return true;
    }),
    // The answer goes to the program as terminal output, not as user input.
    term.parser.registerCsiHandler({ prefix: "?", final: "u" }, () => {
      if (!replaying()) term.input(state.reply(screen()), false);
      return true;
    }),
    // Full reset (RIS, ESC c) clears the stacks; false lets xterm's own reset run too. Without this
    // a program that exits in kitty mode would leave the shell receiving CSI 13;2u.
    term.parser.registerEscHandler({ final: "c" }, () => (state.reset(), false)),
  ];
  return {
    flags: () => state.flags(screen()),
    dispose: () => handlers.forEach((h) => h.dispose()),
  };
}
