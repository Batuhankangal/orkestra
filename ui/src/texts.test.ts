import { describe, expect, it } from "vitest";
import tr from "./texts/tr.json";
import en from "./texts/en.json";

describe("text tables", () => {
  it("tr and en have exactly the same keys", () => {
    const trKeys = Object.keys(tr).sort();
    const enKeys = Object.keys(en).sort();
    expect(trKeys.filter((key) => !enKeys.includes(key))).toEqual([]);
    expect(enKeys.filter((key) => !trKeys.includes(key))).toEqual([]);
    expect(trKeys.length).toBeGreaterThan(50);
  });

  it("no value is empty and placeholders match between languages", () => {
    const vars = (text: string) => (text.match(/\{[a-z_]+\}/g) ?? []).sort();
    for (const key of Object.keys(tr) as (keyof typeof tr)[]) {
      expect(tr[key].trim(), key).not.toBe("");
      expect(en[key].trim(), key).not.toBe("");
      expect(vars(en[key]), key).toEqual(vars(tr[key]));
    }
  });

  it("every text key used in the source exists in the tables", () => {
    const sources = import.meta.glob("/src/**/*.tsx", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    const used = new Set<string>();
    for (const text of Object.values(sources)) {
      for (const match of text.matchAll(/\bt\("([a-z_]+\.[a-z_.]+)"/g)) used.add(match[1]);
    }
    expect(used.size).toBeGreaterThan(40);
    expect([...used].filter((key) => !(key in tr))).toEqual([]);
  });
});
