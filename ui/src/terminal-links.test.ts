import { describe, expect, it } from "vitest";
import { Terminal } from "@xterm/xterm";
import { findUrls, provideUrlLinks, safeUrl } from "./terminal-links";

describe("URL detection", () => {
  it("finds http(s) addresses and trims sentence punctuation", () => {
    const text = "Aç: https://claude.ai/oauth?code=1&x=2. Sonra (http://localhost:3000/a) bak, https://e.com/wiki/A_(b)!";
    expect(findUrls(text).map((f) => f.url)).toEqual([
      "https://claude.ai/oauth?code=1&x=2",
      "http://localhost:3000/a",
      "https://e.com/wiki/A_(b)",
    ]);
    const first = findUrls(text)[0];
    expect(text.slice(first.start, first.end)).toBe(first.url);
  });

  it("refuses other schemes", () => {
    expect(safeUrl("javascript:alert(1)")).toBeNull();
    expect(safeUrl("file:///C:/Windows")).toBeNull();
    expect(safeUrl("data:text/html,x")).toBeNull();
    expect(safeUrl("https://ok.example/")).toBe("https://ok.example/");
    expect(findUrls("javascript:alert(1) ftp://x.y")).toEqual([]);
  });
});

describe("link provider on a real xterm buffer", () => {
  it("returns the whole address when it wraps over rows, and opens only on Ctrl+click", async () => {
    const term = new Terminal({ cols: 20, rows: 6, allowProposedApi: false });
    const url = "https://example.com/very/long/login/path?x=1";
    await new Promise<void>((r) => term.write("go " + url + " end", r));
    const opened: string[] = [];
    for (const row of [1, 2, 3]) {
      const links = provideUrlLinks(term.buffer.active, row, (u) => opened.push(u));
      expect(links.map((l) => l.text)).toEqual([url]);
      expect(links[0].range.start).toEqual({ x: 4, y: 1 });
    }
    const [link] = provideUrlLinks(term.buffer.active, 2, (u) => opened.push(u));
    link.activate({ ctrlKey: false, metaKey: false } as MouseEvent, link.text);
    expect(opened).toEqual([]);
    link.activate({ ctrlKey: true, metaKey: false } as MouseEvent, link.text);
    expect(opened).toEqual([url]);
  });
});
