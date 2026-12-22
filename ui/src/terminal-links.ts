// Links in the terminal: OSC 8 hyperlinks (xterm linkHandler) and plain http(s) addresses.
// xterm 6.0.0 already drops non-http(s) OSC 8 links unless allowNonHttpProtocols is set
// (browser/OscLinkProvider.ts:72-80); without a linkHandler it calls confirm() and window.open()
// (OscLinkProvider.ts:115-117). Links activate on mouseup without a modifier (Linkifier.ts:219-232).

/** Only http and https addresses are opened. */
export function safeUrl(text: string): string | null {
  try {
    const url = new URL(text);
    return url.protocol === "http:" || url.protocol === "https:" ? url.href : null;
  } catch {
    return null;
  }
}

export interface FoundUrl {
  /** Index of the first character in the text. */
  start: number;
  /** Index after the last character. */
  end: number;
  url: string;
}

const URL_PATTERN = /https?:\/\/[^\s"'<>`\u0000-\u001f]+/gi;
const TRAILING = /[.,;:!?'"]+$/;

/** Trims sentence punctuation and an unbalanced closing bracket from the end of a match. */
function trimUrl(raw: string): string {
  let url = raw;
  for (;;) {
    const before = url;
    url = url.replace(TRAILING, "");
    for (const [open, close] of [["(", ")"], ["[", "]"], ["{", "}"]]) {
      if (url.endsWith(close) && url.split(open).length < url.split(close).length) url = url.slice(0, -1);
    }
    if (url === before) return url;
  }
}

/** Plain http(s) addresses in one logical line. */
export function findUrls(text: string): FoundUrl[] {
  const found: FoundUrl[] = [];
  for (const match of text.matchAll(URL_PATTERN)) {
    const url = trimUrl(match[0]);
    if (!safeUrl(url) || url.length <= "https://".length) continue;
    const start = match.index ?? 0;
    found.push({ start, end: start + url.length, url });
  }
  return found;
}

/** The parts of an xterm buffer the link provider reads. */
export interface LinkCell {
  getChars(): string;
  getWidth(): number;
}
export interface LinkLine {
  readonly isWrapped: boolean;
  readonly length: number;
  getCell(x: number): LinkCell | undefined;
}
export interface LinkBuffer {
  getLine(y: number): LinkLine | undefined;
}

/** Text of the logical line around row y (0-based) and the cell (1-based x, 1-based y) of every character. */
export function logicalLine(buffer: LinkBuffer, y: number): { text: string; cells: { x: number; y: number }[] } {
  let top = y;
  while (top > 0 && buffer.getLine(top)?.isWrapped) top--;
  let text = "";
  const cells: { x: number; y: number }[] = [];
  for (let row = top; ; row++) {
    const line = buffer.getLine(row);
    if (!line || (row > top && !line.isWrapped)) break;
    for (let x = 0; x < line.length; x++) {
      const cell = line.getCell(x);
      if (!cell || cell.getWidth() === 0) continue;
      const chars = cell.getChars() || " ";
      for (let i = 0; i < chars.length; i++) cells.push({ x: x + 1, y: row + 1 });
      text += chars;
    }
  }
  return { text, cells };
}

export interface ProvidedLink {
  range: { start: { x: number; y: number }; end: { x: number; y: number } };
  text: string;
  activate(event: MouseEvent, text: string): void;
}

/**
 * Plain addresses on buffer row `bufferLineNumber` (1-based), including addresses that wrap onto
 * the next rows. They open on Ctrl+click (Cmd+click), so a plain click still selects text.
 */
export function provideUrlLinks(buffer: LinkBuffer, bufferLineNumber: number, open: (url: string) => void): ProvidedLink[] {
  const { text, cells } = logicalLine(buffer, bufferLineNumber - 1);
  const links: ProvidedLink[] = [];
  for (const found of findUrls(text)) {
    const start = cells[found.start];
    const end = cells[found.end - 1];
    if (!start || !end || bufferLineNumber < start.y || bufferLineNumber > end.y) continue;
    links.push({
      range: { start, end },
      text: found.url,
      activate(event, url) {
        if (event.ctrlKey || event.metaKey) open(url);
      },
    });
  }
  return links;
}
