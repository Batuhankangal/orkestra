// Pure patch text handling for the read-only diff view.

export type LineKind = "added" | "removed" | "hunk" | "meta" | "context";

export function classifyLine(line: string): LineKind {
  if (line.startsWith("@@")) return "hunk";
  if (line.startsWith("+++") || line.startsWith("---")) return "meta";
  if (line.startsWith("diff ") || line.startsWith("index ") || line.startsWith("new file") || line.startsWith("deleted file") || line.startsWith("similarity ") || line.startsWith("rename ") || line.startsWith("Binary files")) return "meta";
  if (line.startsWith("+")) return "added";
  if (line.startsWith("-")) return "removed";
  return "context";
}

export interface PatchLine {
  kind: LineKind;
  text: string;
}

export function parsePatch(patch: string): PatchLine[] {
  if (!patch) return [];
  const lines = patch.split(/\r?\n/);
  if (lines[lines.length - 1] === "") lines.pop();
  return lines.map((text) => ({ kind: classifyLine(text), text }));
}
