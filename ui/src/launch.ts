// Agent launch parameters: "Sade aç" (plain) and the user's own flags (extra_args).

/** Splits on spaces; single or double quotes keep spaces inside one argument. */
export function splitArgs(text: string): string[] {
  const out: string[] = [];
  let current = "";
  let quote: string | null = null;
  let started = false;
  for (const ch of text) {
    if (quote) {
      if (ch === quote) quote = null;
      else current += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      started = true;
    } else if (/\s/.test(ch)) {
      if (started || current) out.push(current);
      current = "";
      started = false;
    } else {
      current += ch;
    }
  }
  if (started || current) out.push(current);
  return out;
}

export interface LaunchInput {
  program: string;
  cwd: string | null;
  projectId: string | null;
  plain: boolean;
  extraText: string;
}

/** The agent.launch params; plain and extra_args are sent only when the user chose them. */
export function launchParams(input: LaunchInput): Record<string, unknown> {
  const params: Record<string, unknown> = { program: input.program };
  if (input.cwd) params.cwd = input.cwd;
  if (input.projectId) params.project_id = input.projectId;
  if (input.plain) params.plain = true;
  const extra = splitArgs(input.extraText);
  if (extra.length > 0) params.extra_args = extra;
  return params;
}
