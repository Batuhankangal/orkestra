import { describe, expect, it } from "vitest";
import { fieldKind, parseFieldValue } from "./settings-kind";

describe("setting field kind from schema", () => {
  it("maps each schema type to one control", () => {
    expect(fieldKind({ type: "bool" })).toBe("switch");
    expect(fieldKind({ type: "enum", allowed: [{ value: "dark", label: "Koyu" }] })).toBe("select");
    expect(fieldKind({ type: "int" })).toBe("number");
    expect(fieldKind({ type: "string" })).toBe("text");
  });

  it("a string with allowed values becomes a select", () => {
    expect(fieldKind({ type: "string", allowed: [{ value: "a", label: "A" }] })).toBe("select");
    expect(fieldKind({ type: "string", allowed: [] })).toBe("text");
  });

  it("parses ints within min and max only", () => {
    const schema = { type: "int" as const, min: 8, max: 32 };
    expect(parseFieldValue(schema, "14")).toBe(14);
    expect(parseFieldValue(schema, " 8 ")).toBe(8);
    expect(parseFieldValue(schema, "7")).toBeNull();
    expect(parseFieldValue(schema, "33")).toBeNull();
    expect(parseFieldValue(schema, "1.5")).toBeNull();
    expect(parseFieldValue(schema, "abc")).toBeNull();
    expect(parseFieldValue({ type: "string" }, "Cascadia Mono")).toBe("Cascadia Mono");
  });
});
