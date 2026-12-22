import { describe, expect, it } from "vitest";
import { launchParams, splitArgs } from "./launch";

describe("extra flags", () => {
  it("split on spaces, quotes keep spaces", () => {
    expect(splitArgs("--model opus  --verbose")).toEqual(["--model", "opus", "--verbose"]);
    expect(splitArgs('--append "two words" \'x y\' z')).toEqual(["--append", "two words", "x y", "z"]);
    expect(splitArgs('--name=""')).toEqual(["--name="]);
    expect(splitArgs('""')).toEqual([""]);
    expect(splitArgs("   ")).toEqual([]);
    expect(splitArgs('open "unterminated rest')).toEqual(["open", "unterminated rest"]);
  });
});

describe("agent.launch params", () => {
  const base = { program: "claude", cwd: "C:/p", projectId: "p1", plain: false, extraText: "" };

  it("a normal launch sends neither plain nor extra_args", () => {
    expect(launchParams(base)).toEqual({ program: "claude", cwd: "C:/p", project_id: "p1" });
  });

  it("plain and extra_args are sent when chosen", () => {
    expect(launchParams({ ...base, plain: true, extraText: '--model opus --note "a b"' })).toEqual({
      program: "claude", cwd: "C:/p", project_id: "p1", plain: true, extra_args: ["--model", "opus", "--note", "a b"],
    });
  });

  it("no cwd and no project leave those params out", () => {
    expect(launchParams({ ...base, cwd: null, projectId: null })).toEqual({ program: "claude" });
  });
});
