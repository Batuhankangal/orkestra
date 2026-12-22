import { describe, expect, it } from "vitest";
// Vitest turns CSS imports into empty modules, so the file is read from disk (no Node types in this project).
const fsName = "node:" + "fs";
const { readFileSync } = await import(/* @vite-ignore */ fsName);
const css: string = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

// Static check of the phone layout rules: the narrow media query exists and gives the approve
// and deny buttons a touch size of at least 44 px.

function block(source: string, query: string): string {
  const start = source.indexOf(query);
  if (start < 0) return "";
  let depth = 0;
  for (let i = source.indexOf("{", start); i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}" && --depth === 0) return source.slice(start, i + 1);
  }
  return "";
}

function rule(source: string, selectorPart: string): string {
  const match = new RegExp(`[^{}]*${selectorPart.replace(/[[\]]/g, "\\$&")}[^{}]*\\{([^}]*)\\}`).exec(source);
  return match ? match[1] : "";
}

// The rule whose whole selector is exactly this one (no longer selector that merely contains it).
function exact(source: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`(?:^|[};/])\\s*${escaped}\\s*\\{([^}]*)\\}`, "m").exec(source);
  return match ? match[1] : "";
}

describe("narrow layout CSS", () => {
  it("the phone shell is a flex column, so the bottom bar stays at the bottom whatever renders above it", () => {
    const phone = rule(css, ".phone ");
    expect(phone).toMatch(/display:\s*flex/);
    expect(phone).toMatch(/flex-direction:\s*column/);
    expect(rule(css, ".phone-screen ")).toMatch(/flex:\s*1/);
    expect(rule(css, ".phone-bar ")).toMatch(/flex-shrink:\s*0/);
  });

  const narrow = block(css, "@media (max-width: 600px)");

  it("has the narrow media query", () => {
    expect(narrow.length).toBeGreaterThan(100);
  });

  it("approve and deny buttons are at least 44 px high and wide in it", () => {
    for (const attr of ["[data-approve]", "[data-deny]"]) {
      const body = rule(narrow, attr);
      expect(body, attr).toMatch(/min-height:\s*44px/);
      expect(body, attr).toMatch(/min-width:\s*44px/);
    }
  });

  // Rooms, debates, reviews and advisors (adım 5a): the two-column and wide-grid classes collapse
  // to one column at phone width, and the touch targets reach 44 px.
  it("the decision screens collapse to one column in it", () => {
    expect(rule(narrow, ".decision-columns")).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)/);
    expect(rule(narrow, ".opinion-fields")).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)/);
    expect(rule(narrow, ".form-row")).toMatch(/flex-direction:\s*column/);
    expect(rule(narrow, ".inline-form")).toMatch(/flex-wrap:\s*wrap/);
    expect(rule(narrow, ".decision-tabs")).toMatch(/overflow-x:\s*auto/);
  });

  it("the decision classes that have a fixed or multi-column base need that narrow rule", () => {
    expect(rule(css, ".decision-columns ")).toMatch(/260px/);
    expect(rule(css, ".opinion-fields ")).toMatch(/120px/);
  });

  it("long text in the decision screens wraps instead of widening the phone screen", () => {
    for (const selector of [".room-text", ".room-title", ".debate-member-name", ".decision li", ".advisor-note", ".review-file", ".debate-question"]) {
      expect(exact(css, selector), selector).toMatch(/overflow-wrap:\s*anywhere/);
    }
    expect(exact(css, ".opinion-fields dd")).toMatch(/overflow-wrap:\s*anywhere/);
  });

  it("decision buttons are at least 44 px high in the phone shell", () => {
    expect(rule(narrow, ".phone .decision-tabs button")).toMatch(/min-height:\s*44px/);
    expect(rule(narrow, ".phone .review-group .button")).toMatch(/min-height:\s*44px/);
  });

  // Features screen, program table, launch options and card launch facts (INT-006): no horizontal
  // overflow at 390 px. Rows go to one column, long text wraps, the table cannot widen its page.
  it("the features screen has no horizontal overflow at phone width", () => {
    expect(rule(narrow, ".feature-row .setting-row")).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)/);
    expect(rule(narrow, ".preset-line")).toMatch(/flex-direction:\s*column/);
    expect(rule(narrow, ".features-body")).toMatch(/max-width:\s*100%/);
    expect(exact(narrow, ".program-table")).toMatch(/table-layout:\s*fixed/);
    expect(rule(narrow, ".feature-settings ")).toMatch(/padding-left:\s*0/);
    expect(rule(narrow, ".notify-toasts")).toMatch(/left:\s*8px/);
  });

  it("the base rules of the new parts let long text wrap and keep the columns shrinkable", () => {
    expect(exact(css, ".feature-row")).toMatch(/min-width:\s*0/);
    expect(exact(css, ".feature-settings")).toMatch(/min-width:\s*0/);
    expect(exact(css, ".program-table td")).toMatch(/overflow-wrap:\s*anywhere/);
    expect(exact(css, ".program-list li")).toMatch(/overflow-wrap:\s*anywhere/);
    expect(exact(css, ".table-scroll")).toMatch(/overflow-x:\s*auto/);
    expect(rule(narrow, ".launch-info .card-meta")).toMatch(/white-space:\s*normal/);
    expect(rule(narrow, ".launch-info .card-meta")).toMatch(/overflow-wrap:\s*anywhere/);
  });

  it("the phone preset controls are touch sized", () => {
    expect(rule(narrow, ".phone .preset-bar .button")).toMatch(/min-height:\s*44px/);
  });

  // Local models screen (adım 5b): one column form, 44 px controls, long text wraps, the error tail scrolls.
  it("the local models screen has no horizontal overflow and touch sized controls at phone width", () => {
    expect(rule(narrow, ".local-form")).toMatch(/grid-template-columns:\s*minmax\(0,\s*1fr\)/);
    expect(rule(narrow, ".local-body")).toMatch(/max-width:\s*100%/);
    expect(rule(narrow, ".local-page .button")).toMatch(/min-height:\s*44px/);
    expect(rule(narrow, ".local-check")).toMatch(/min-height:\s*44px/);
  });

  it("the base rules of the local models screen keep columns shrinkable and long text wrapping", () => {
    const base = css.replace(narrow, "");
    for (const selector of [".local-section", ".local-row", ".local-body", ".local-page"]) expect(exact(base, selector), selector).toMatch(/min-width:\s*0/);
    for (const selector of [".local-line", ".local-name"]) expect(exact(base, selector), selector).toMatch(/overflow-wrap:\s*anywhere/);
    expect(exact(base, ".local-tail")).toMatch(/overflow:\s*auto/);
    expect(exact(base, ".local-tail")).toMatch(/max-width:\s*100%/);
    expect(exact(base, ".local-tail")).toMatch(/overflow-wrap:\s*anywhere/);
    expect(exact(base, ".local-form .text-input")).toMatch(/max-width:\s*100%/);
  });

  it("the check can fail: a query without the sizes is caught", () => {
    const fake = "@media (max-width: 600px) { .x [data-approve] { color: red; } }";
    expect(rule(block(fake, "@media (max-width: 600px)"), "[data-approve]")).not.toMatch(/min-height:\s*44px/);
    expect(block(".a{}", "@media (max-width: 600px)")).toBe("");
  });
});
