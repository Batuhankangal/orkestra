import { describe, expect, it } from "vitest";

// Mirrors the Rust registry check (PROTOKOL §5): every core call in ui/src names a known command
// as a plain string literal. The definition line of the entry point is skipped.
const KNOWN_COMMANDS = new Set([
  "app.info", "app.licenses", "update.check", "update.status", "update.install", "command.search", "command.describe", "guide.render",
  "settings.list", "settings.get", "settings.set", "settings.reset", "settings.history", "settings.undo",
  "terminal.open", "terminal.list", "terminal.write", "terminal.resize", "terminal.read", "terminal.close",
  "terminal.rename", "terminal.attach", "terminal.detach",
  "events.subscribe", "events.list",
  "project.add", "project.list", "project.remove", "project.open",
  "worktree.create", "worktree.list", "worktree.remove", "worktree.status", "worktree.diff",
  "agent.list", "agent.launch", "agent.status.set",
  "approval.list", "approval.respond",
  "helper.start", "helper.list", "helper.stop", "helper.result", "helper.remove",
  "usage.read", "usage.report",
  "notice.list", "notice.close",
  "tree.show", "han.show", "han.open",
  "remote.status", "device.pair.start", "device.pair.cancel", "device.list", "device.rename", "device.revoke",
  "app.autostart.status", "app.autostart.enable", "app.autostart.disable", "telegram.status",
  "room.open", "room.list", "room.show", "room.post", "room.read", "room.close",
  "debate.start", "debate.opinion", "debate.rebuttal", "debate.decide", "debate.show", "debate.list", "debate.stop",
  "review.start", "review.finding", "review.show", "review.list", "review.stop",
  "feature.list", "feature.enable", "feature.disable",
  "preset.list", "preset.show", "preset.apply", "preset.undo", "preset.save",
  "agent.programs", "agent.features", "terminal.upload", "app.open_url",
  "local.status", "local.list", "local.pull", "local.pull.cancel", "local.remove", "local.use", "local.start", "local.stop",
  "local.endpoints", "local.engine.status", "local.engine.update",
  "control.level.get", "control.level.set", "agent.relaunch",
  "schedule.list", "schedule.add", "schedule.update", "schedule.remove", "schedule.enable", "schedule.disable", "schedule.run_now", "schedule.history",
  "pc.release", "pc.status", "advisor.attach", "advisor.detach", "advisor.list", "advisor.note", "agent.turn.report", "agent.tool.check",
  "ask.list", "ask.answer",
  "image.edit", "image.job.cancel", "image.job.status", "image.models.list", "image.preview", "pdf.info", "pdf.render", "pdf.pages.delete", "pdf.pages.rotate",
]);

// The call token is assembled so this file holds no call itself and the Rust scan stays green on it.
const TOKEN = "invoke" + "(";
const CALL = new RegExp("\\b" + "invoke" + "\\(", "g");
const LITERAL = new RegExp("^" + "invoke" + "\\(\\s*([\"'])([^\"'`]+)\\1");

function scan(sources: Record<string, string>): { ids: Set<string>; problems: string[] } {
  const ids = new Set<string>();
  const problems: string[] = [];
  for (const [file, text] of Object.entries(sources)) {
    text.split("\n").forEach((line, index) => {
      if (line.includes("function " + TOKEN)) return;
      for (const match of line.matchAll(CALL)) {
        const rest = line.slice(match.index);
        const literal = LITERAL.exec(rest);
        if (!literal) problems.push(`${file}:${index + 1} non-literal id`);
        else if (!KNOWN_COMMANDS.has(literal[2])) problems.push(`${file}:${index + 1} unknown id ${literal[2]}`);
        else ids.add(literal[2]);
      }
    });
  }
  return { ids, problems };
}

describe("registry call scan", () => {
  it("every core call in ui/src uses a known literal id", () => {
    const sources = import.meta.glob("/src/**/*.{ts,tsx}", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    const { ids, problems } = scan(sources);
    expect(problems).toEqual([]);
    expect(ids.size).toBeGreaterThan(20);
  });

  it("flags a dynamic id and an unknown id", () => {
    const bad = scan({ "x.ts": `const id = 'app.info';\nawait ${TOKEN}id, {});\nawait ${TOKEN}"made.up", {});\n` });
    expect(bad.problems).toEqual(["x.ts:2 non-literal id", "x.ts:3 unknown id made.up"]);
  });
});
