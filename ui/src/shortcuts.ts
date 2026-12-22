// Karar 11: while the focus is inside a terminal, Orkestra's own shortcuts do nothing and the key
// goes to the program, except the chords the user listed in `ui.shortcut_exceptions`.

export interface KeyLike {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

/** "Ctrl+K", "Ctrl+Shift+K", "Alt+X": modifiers in a fixed order, the Meta key counts as Ctrl. */
export function chordOf(event: KeyLike): string {
  const parts: string[] = [];
  if (event.ctrlKey || event.metaKey) parts.push("Ctrl");
  if (event.altKey) parts.push("Alt");
  if (event.shiftKey) parts.push("Shift");
  const key = event.key.length === 1 ? event.key.toUpperCase() : event.key;
  parts.push(key);
  return parts.join("+");
}

/** Normalises one listed chord ("ctrl + k", "Control+K") to the form chordOf gives. */
export function normalizeChord(text: string): string {
  const pieces = text.split("+").map((piece) => piece.trim()).filter(Boolean);
  if (pieces.length === 0) return "";
  const key = pieces[pieces.length - 1];
  const mods = new Set(pieces.slice(0, -1).map((piece) => piece.toLowerCase()));
  const out: string[] = [];
  if (mods.has("ctrl") || mods.has("control") || mods.has("cmd") || mods.has("meta")) out.push("Ctrl");
  if (mods.has("alt") || mods.has("option")) out.push("Alt");
  if (mods.has("shift")) out.push("Shift");
  out.push(key.length === 1 ? key.toUpperCase() : key);
  return out.join("+");
}

/** The setting is a comma list; blanks and non-text values give no exceptions. */
export function parseExceptions(value: unknown): string[] {
  if (typeof value !== "string") return [];
  return value.split(",").map(normalizeChord).filter(Boolean);
}

/** True when the event target sits inside a terminal (an element inside `.xterm`). */
export function inTerminal(target: unknown): boolean {
  const element = target as { closest?: (selector: string) => unknown } | null;
  return !!element && typeof element.closest === "function" && !!element.closest(".xterm");
}

/** Who gets the key: "program" inside a terminal unless the chord is a listed exception. */
export function shortcutOwner(input: { inTerminal: boolean; chord: string; exceptions: string[] }): "orkestra" | "program" {
  if (!input.inTerminal) return "orkestra";
  return input.exceptions.includes(input.chord) ? "orkestra" : "program";
}
