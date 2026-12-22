import { describe, expect, it } from "vitest";
import tr from "./texts/tr.json";
import en from "./texts/en.json";

const LEVELS = ["program", "sorar", "kritik", "tam"];

describe("control level texts", () => {
  it("every level has a short name in both languages", () => {
    for (const level of LEVELS) {
      expect(tr[`control.l.${level}` as keyof typeof tr], level).toBeTruthy();
      expect(en[`control.l.${level}` as keyof typeof en], level).toBeTruthy();
    }
  });

  it("the switch component offers exactly the four levels, in the order of the core", () => {
    const sources = import.meta.glob("/src/components/ControlLevel.tsx", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    const text = Object.values(sources)[0];
    expect(text).toContain('const ORDER = ["program", "sorar", "kritik", "tam"]');
  });

  it("the approval card names command and rule", () => {
    const sources = import.meta.glob("/src/components/Approvals.tsx", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    const text = Object.values(sources)[0];
    for (const needle of ["data-approval-command", "data-approval-rule", "approval.command", "approval.rule"]) expect(text).toContain(needle);
  });
});
