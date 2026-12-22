// Clipboard between the program and the computer: OSC 52 writes, paste decisions, uploads.
import { chooseMode, readDevice, type KeyValueStore } from "./core";

/** Same key as core.ts takeToken() uses (TOKEN_KEY is not exported there). */
const TOKEN_KEY = "orkestra.token";

/**
 * True on a paired device (phone, another computer): the page has no desktop token and runs on
 * a stored device key. There the program cannot read this device's clipboard or open its browser.
 */
export function isRemoteDevice(session: Pick<KeyValueStore, "getItem">, local: KeyValueStore): boolean {
  return chooseMode(session.getItem(TOKEN_KEY), readDevice(local)).kind === "device";
}

/** Upper bound for one OSC 52 payload (base64 characters). */
export const OSC52_MAX = 8 * 1024 * 1024;

/**
 * OSC 52 body "Pc;Pd": Pd is base64 text to put on the clipboard. Returns the text, or null for
 * the query form "?" and for anything malformed (xterm 6.0.0 has no OSC 52 handler of its own).
 */
export function decodeOsc52(data: string): string | null {
  const split = data.indexOf(";");
  if (split < 0) return null;
  const payload = data.slice(split + 1).replace(/\s+/g, "");
  if (payload === "?" || payload.length > OSC52_MAX) return null;
  if (payload === "") return "";
  try {
    const binary = atob(payload);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return new TextDecoder("utf-8", { fatal: false }).decode(bytes);
  } catch {
    return null;
  }
}

export interface PasteFacts {
  hasText: boolean;
  /** Files (an image from the clipboard is a file) in the paste event. */
  files: number;
  remote: boolean;
}

/**
 * - `xterm`: text present; xterm's own paste listener sends it (bracketed when the program set mode 2004).
 * - `ctrl-v`: nothing textual on this computer; the program reads the clipboard itself on Ctrl+V.
 * - `upload`: a remote device pasted an image or file; it is uploaded and its path typed.
 * - `ignore`: nothing usable.
 */
export function pasteDecision(facts: PasteFacts): "xterm" | "ctrl-v" | "upload" | "ignore" {
  if (facts.hasText) return "xterm";
  if (!facts.remote) return "ctrl-v";
  return facts.files > 0 ? "upload" : "ignore";
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/**
 * Largest file sent through terminal.upload from the page. The base64 travels in one socket
 * message and the core's socket takes at most 8 MiB per message (daemon server.rs:166), so the
 * file must stay near 6 MB even though the command itself accepts 20 MB.
 */
export const UPLOAD_MAX_BYTES = 6_000_000;

/** Writes text to the system clipboard; falls back to execCommand where the async API is missing (plain http). */
export async function writeClipboard(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // fall through
  }
  try {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  } catch {
    return false;
  }
}
