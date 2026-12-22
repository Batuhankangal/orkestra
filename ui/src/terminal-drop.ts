// File drag-drop onto the terminal. In the desktop window, Tauri owns the drop (WebView2's own
// handler is replaced, so HTML5 drop events do not fire) and desktop/src/main.rs delivers the real
// paths by calling window.__orkestraDrop(paths, x, y). In a browser the drop has no path; the file
// is uploaded with terminal.upload and the core types the saved path.

const NEEDS_QUOTES = /[\s"'&()[\]{}^=;!+,`~$%@#|<>*?]/;

/** Quotes a path for a shell prompt when it holds spaces or shell characters (Windows style double quotes). */
export function quotePath(path: string): string {
  if (path === "" || NEEDS_QUOTES.test(path)) return `"${path.replace(/"/g, '\\"')}"`;
  return path;
}

/** What is typed for dropped paths: each quoted when needed, separated by one space. */
export function dropText(paths: string[]): string {
  return paths.filter((p) => p !== "").map(quotePath).join(" ");
}

/** Takes the paths if (cssX, cssY) is over it; NaN coordinates mean "you are the only terminal, take them". */
export type DropTarget = (paths: string[], cssX: number, cssY: number) => boolean;

const targets = new Set<DropTarget>();

declare global {
  interface Window {
    __orkestraDrop?: (paths: unknown, x: unknown, y: unknown) => void;
  }
}

/**
 * Entry point the desktop window calls with physical pixel coordinates; the first terminal under
 * the point takes the paths. When no terminal claims the point and exactly one is mounted, that
 * one takes them (the coordinates are not yet checked in a real window: DPI, frame, zoom).
 * Returns false when nothing took them.
 */
export function deliverDrop(paths: unknown, x: unknown, y: unknown, ratio: number): boolean {
  if (!Array.isArray(paths) || typeof x !== "number" || typeof y !== "number") return false;
  const list = paths.filter((p): p is string => typeof p === "string");
  if (list.length === 0) return false;
  const scale = ratio > 0 ? ratio : 1;
  for (const target of targets) {
    if (target(list, x / scale, y / scale)) return true;
  }
  if (targets.size === 1) {
    const [only] = targets;
    return only(list, Number.NaN, Number.NaN);
  }
  return false;
}

/** Registers a terminal as a drop target; the global entry exists while at least one is registered. */
export function addDropTarget(target: DropTarget): () => void {
  targets.add(target);
  if (typeof window !== "undefined") {
    window.__orkestraDrop = (paths, x, y) => {
      deliverDrop(paths, x, y, window.devicePixelRatio || 1);
    };
  }
  return () => {
    targets.delete(target);
    if (targets.size === 0 && typeof window !== "undefined") delete window.__orkestraDrop;
  };
}
