// Loaded lazily: xterm and its stylesheet stay out of the first bundle.
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { core, inLane, invoke } from "./core";
import { createKeyHandler, trackKittyKeyboard } from "./terminal-keys";
import { provideUrlLinks, safeUrl } from "./terminal-links";
import {
  bytesToBase64, decodeOsc52, isRemoteDevice, pasteDecision, writeClipboard, UPLOAD_MAX_BYTES,
} from "./terminal-clipboard";
import { addDropTarget, dropText } from "./terminal-drop";

export interface TerminalLook {
  fontSize: number;
  fontFamily: string;
  scrollback: number;
  cursorBlink: boolean;
}

export interface MountedTerminal {
  setLook(look: TerminalLook): void;
  focus(): void;
  dispose(): void;
}

const THEME = {
  background: "#171614",
  foreground: "#e8e2d9",
  cursor: "#e8ddca",
  cursorAccent: "#171614",
  selectionBackground: "#5a4c3c",
  black: "#2a2623",
  red: "#e28c81",
  green: "#9fb988",
  yellow: "#ddbd7c",
  blue: "#a9a7d4",
  magenta: "#c6a4c5",
  cyan: "#99bcb8",
  white: "#e7e5e4",
  brightBlack: "#6e655c",
  brightRed: "#eda49a",
  brightGreen: "#b4cc9f",
  brightYellow: "#e9cf98",
  brightBlue: "#c0bee2",
  brightMagenta: "#d6bad5",
  brightCyan: "#b2d0cc",
  brightWhite: "#f7f4f0",
};

/** Opens an http(s) address: on this computer in its default browser through the core, on a device in a new tab. */
function openLink(url: string, remote: boolean): void {
  const safe = safeUrl(url);
  if (!safe) return;
  if (remote) window.open(safe, "_blank", "noopener,noreferrer");
  else invoke("app.open_url", { url: safe }).catch(() => undefined);
}

async function uploadFile(terminalId: number, file: File): Promise<boolean> {
  if (file.size > UPLOAD_MAX_BYTES) return false;
  const data = new Uint8Array(await file.arrayBuffer());
  const name = file.name || (file.type === "image/png" ? "image.png" : "file");
  await invoke("terminal.upload", { terminal_id: terminalId, name, data_base64: bytesToBase64(data), type_path: true });
  return true;
}

function filesOf(data: DataTransfer | null): File[] {
  if (!data) return [];
  const files = Array.from(data.files ?? []);
  if (files.length) return files;
  return Array.from(data.items ?? [])
    .filter((item) => item.kind === "file")
    .map((item) => item.getAsFile())
    .filter((file): file is File => file !== null);
}

/** Terminal fidelity (MIMARI §14.4): keys, paste, copy, OSC 52, links and file drop. */
function installFidelity(term: Terminal, host: HTMLElement, terminalId: number, replaying: () => boolean): () => void {
  const remote = isRemoteDevice(sessionStorage, localStorage);
  const kitty = trackKittyKeyboard(term, replaying);
  // One file after another; the core types each path, a space goes between two paths.
  // A file over the limit or a refused upload is skipped without a message (no UI surface here).
  const uploadAll = async (files: File[]) => {
    let typed = 0;
    for (const file of files) {
      if (typed > 0 && file.size <= UPLOAD_MAX_BYTES) term.input(" ", true);
      if (await uploadFile(terminalId, file).catch(() => false)) typed++;
    }
  };

  term.attachCustomKeyEventHandler(
    createKeyHandler(term, kitty.flags, (text) => void writeClipboard(text).then(() => term.focus())),
  );

  // Capture phase on the host runs before xterm's paste listener on its textarea (CoreBrowserTerminal.ts:342-344).
  const onPaste = (event: ClipboardEvent) => {
    const data = event.clipboardData;
    const files = filesOf(data);
    const decision = pasteDecision({ hasText: !!data?.getData("text/plain"), files: files.length, remote });
    if (decision === "xterm") return;
    // Without this xterm would send an empty bracketed paste.
    event.preventDefault();
    event.stopPropagation();
    if (decision === "ctrl-v") term.input("\x16", true);
    else if (decision === "upload") void uploadAll(files);
  };
  host.addEventListener("paste", onPaste, true);

  // Browser drop (no real path): upload. The desktop window delivers paths through addDropTarget instead.
  const onDragOver = (event: DragEvent) => {
    if (!event.dataTransfer?.types.includes("Files")) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  };
  const onDrop = (event: DragEvent) => {
    const files = filesOf(event.dataTransfer);
    if (!files.length) return;
    event.preventDefault();
    event.stopPropagation();
    void uploadAll(files);
    term.focus();
  };
  host.addEventListener("dragover", onDragOver);
  host.addEventListener("drop", onDrop);
  const removeDrop = addDropTarget((paths, x, y) => {
    if (!Number.isNaN(x)) {
      const hit = document.elementFromPoint(x, y);
      if (!hit || !host.contains(hit)) return false;
    }
    term.paste(dropText(paths));
    term.focus();
    return true;
  });

  const osc52 = term.parser.registerOscHandler(52, (data) => {
    const text = decodeOsc52(data);
    if (text !== null && text !== "") void writeClipboard(text);
    return true;
  });

  term.options.linkHandler = {
    activate: (_event, uri) => openLink(uri, remote),
    allowNonHttpProtocols: false,
  };
  const links = term.registerLinkProvider({
    provideLinks(line, callback) {
      const found = provideUrlLinks(term.buffer.active, line, (url) => openLink(url, remote));
      callback(found.length ? found : undefined);
    },
  });

  return () => {
    kitty.dispose();
    osc52.dispose();
    links.dispose();
    removeDrop();
    host.removeEventListener("paste", onPaste, true);
    host.removeEventListener("dragover", onDragOver);
    host.removeEventListener("drop", onDrop);
  };
}

/**
 * Opens one xterm instance for the active tab, attaches to the core terminal and
 * streams its frames. Teardown order: stop frame handling, detach, dispose.
 */
export function mountTerminal(host: HTMLElement, terminalId: number, look: TerminalLook, attach: boolean): MountedTerminal {
  const client = core();
  const term = new Terminal({
    ...look,
    lineHeight: 1.2,
    allowProposedApi: false,
    theme: THEME,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(host);
  // The first frame after attach is the core's replay of old output (pty snapshot).
  let replaying = false;
  let replaySeen = false;
  const removeFidelity = installFidelity(term, host, terminalId, () => replaying);

  let attached = false;
  let attachRequested = false;
  let attachGeneration = -1;
  let disposed = false;
  let sentCols = 0;
  let sentRows = 0;

  const sendSize = () => {
    if (disposed) return;
    try {
      fit.fit();
    } catch {
      return;
    }
    if (!attached || (term.cols === sentCols && term.rows === sentRows)) return;
    sentCols = term.cols;
    sentRows = term.rows;
    invoke("terminal.resize", { terminal_id: terminalId, cols: term.cols, rows: term.rows }).catch(() => undefined);
  };

  let frame = 0;
  const observer = new ResizeObserver(() => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(sendSize);
  });
  observer.observe(host);

  const offFrame = client?.onFrame(terminalId, (data) => {
    if (attachRequested && !replaySeen) {
      replaySeen = true;
      replaying = true;
      term.write(data, () => {
        replaying = false;
      });
    } else {
      term.write(data);
    }
  });
  const input = term.onData((data) => client?.sendInput(terminalId, data));
  const binary = term.onBinary((data) => client?.sendBinaryString(terminalId, data));

  if (attach && client) {
    inLane(() => {
      if (disposed) return Promise.resolve(null);
      attachRequested = true;
      attachGeneration = client.generation;
      return invoke("terminal.attach", { terminal_id: terminalId });
    })
      .then(() => {
        if (disposed) return;
        attached = true;
        sendSize();
        term.focus();
      })
      .catch(() => undefined);
  }
  sendSize();
  document.fonts?.ready.then(() => {
    if (!disposed) term.clearTextureAtlas?.();
    sendSize();
  });

  return {
    setLook(next) {
      term.options.fontSize = next.fontSize;
      term.options.fontFamily = next.fontFamily;
      term.options.scrollback = next.scrollback;
      term.options.cursorBlink = next.cursorBlink;
      sendSize();
    },
    focus() {
      term.focus();
    },
    dispose() {
      disposed = true;
      cancelAnimationFrame(frame);
      observer.disconnect();
      offFrame?.();
      removeFidelity();
      input.dispose();
      binary.dispose();
      if (attachRequested && client && client.status === "ready" && client.generation === attachGeneration) {
        inLane(() => invoke("terminal.detach", { terminal_id: terminalId })).catch(() => undefined);
      }
      term.dispose();
    },
  };
}
