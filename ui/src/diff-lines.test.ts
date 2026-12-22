import { describe, expect, it } from "vitest";
import { classifyLine, parsePatch } from "./diff-lines";

describe("classifyLine", () => {
  it("classifies each line type", () => {
    expect(classifyLine("+let a = 1;")).toBe("added");
    expect(classifyLine("-let a = 0;")).toBe("removed");
    expect(classifyLine("@@ -1,2 +1,3 @@ fn x")).toBe("hunk");
    expect(classifyLine("+++ b/src/a.rs")).toBe("meta");
    expect(classifyLine("--- a/src/a.rs")).toBe("meta");
    expect(classifyLine("diff --git a/x b/x")).toBe("meta");
    expect(classifyLine(" unchanged")).toBe("context");
    expect(classifyLine("")).toBe("context");
  });
  it("parses a patch and drops the trailing empty line", () => {
    const lines = parsePatch("@@ -1 +1 @@\n-a\n+b\n c\n");
    expect(lines.map((line) => line.kind)).toEqual(["hunk", "removed", "added", "context"]);
    expect(parsePatch("")).toEqual([]);
  });
});
