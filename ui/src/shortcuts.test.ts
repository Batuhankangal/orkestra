import { describe, expect, it } from "vitest";
import { chordOf, inTerminal, normalizeChord, parseExceptions, shortcutOwner } from "./shortcuts";

const key = (patch: Partial<Parameters<typeof chordOf>[0]>) => ({ key: "k", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...patch });

describe("shortcut decision (karar 11)", () => {
  it("outside a terminal Orkestra owns every shortcut", () => {
    expect(shortcutOwner({ inTerminal: false, chord: "Ctrl+K", exceptions: [] })).toBe("orkestra");
  });

  it("inside a terminal the program owns the key", () => {
    expect(shortcutOwner({ inTerminal: true, chord: "Ctrl+K", exceptions: [] })).toBe("program");
  });

  it("inside a terminal a listed exception stays Orkestra's, an unlisted chord does not", () => {
    const exceptions = parseExceptions("Ctrl+K, alt+x");
    expect(shortcutOwner({ inTerminal: true, chord: "Ctrl+K", exceptions })).toBe("orkestra");
    expect(shortcutOwner({ inTerminal: true, chord: "Alt+X", exceptions })).toBe("orkestra");
    expect(shortcutOwner({ inTerminal: true, chord: "Ctrl+P", exceptions })).toBe("program");
  });

  it("the chord is read from the event: Meta counts as Ctrl, letters are upper case, modifiers have a fixed order", () => {
    expect(chordOf(key({ ctrlKey: true }))).toBe("Ctrl+K");
    expect(chordOf(key({ metaKey: true }))).toBe("Ctrl+K");
    expect(chordOf(key({ ctrlKey: true, shiftKey: true, altKey: true }))).toBe("Ctrl+Alt+Shift+K");
    expect(chordOf(key({ key: "Enter", ctrlKey: true }))).toBe("Ctrl+Enter");
  });

  it("the setting text is normalised: spaces, case, Control, blanks, non-text", () => {
    expect(normalizeChord(" control + k ")).toBe("Ctrl+K");
    expect(parseExceptions("")).toEqual([]);
    expect(parseExceptions(null)).toEqual([]);
    expect(parseExceptions("Ctrl+K,,Shift+Ctrl+p")).toEqual(["Ctrl+K", "Ctrl+Shift+P"]);
  });

  it("a target inside .xterm is a terminal, anything else is not", () => {
    const inside = { closest: (selector: string) => (selector === ".xterm" ? {} : null) };
    const outside = { closest: () => null };
    expect(inTerminal(inside)).toBe(true);
    expect(inTerminal(outside)).toBe(false);
    expect(inTerminal(null)).toBe(false);
    expect(inTerminal({})).toBe(false);
  });
});
