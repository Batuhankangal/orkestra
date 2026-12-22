import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

vi.mock("./core", () => ({
  invoke: vi.fn(async () => ({})),
  errorCode: (cause: unknown) => String((cause as { code?: string })?.code ?? "unknown"),
}));

import { settingsInline } from "./features";
import { translator } from "./i18n";
import { FeatureRow } from "./components/FeaturesPage";
import { BrowserMarkView } from "./components/BrowserMark";
import type { SettingSchema } from "./settings-kind";
import type { Feature } from "./types";

const t = translator("tr");
const en = translator("en");

const keys = ["browser.program", "browser.profile", "browser.headless", "browser.download_dir", "browser.payment_pattern"];
const browser: Feature = {
  name: "browser", title: "Tarayıcı: web sitelerini kullanma", summary: "S-browser", needs: "", enabled: false, switch: "browser.enabled", commands: ["browser.*"],
  settings: [...keys, "browser.idle_minutes", "browser.image_long_edge", "browser.image_keep_s"],
  events: ["browser.changed", "browser.action"], panels: ["browser"], needs_second_program: false, available: true, unavailable_reason: null, enable_command: "orkestra feature enable browser",
};
const schemas: SettingSchema[] = [
  { key: "browser.program", title: "Program", description: "d", type: "string", default: "auto", value: "auto", scope: "global" },
  {
    key: "browser.profile", title: "Profil", description: "d", type: "enum", default: "orkestra", value: "orkestra", scope: "global",
    allowed: [{ value: "orkestra", label: "Orkestra profili" }, { value: "kullanici", label: "Kendi tarayıcım" }],
  },
  { key: "browser.headless", title: "Başsız", description: "d", type: "bool", default: false, value: false, scope: "global" },
  { key: "browser.download_dir", title: "İndirme klasörü", description: "d", type: "string", default: "", value: "", scope: "global" },
  { key: "browser.payment_pattern", title: "Ödeme deseni", description: "d", type: "string", default: "", value: "", scope: "global" },
  { key: "browser.idle_minutes", title: "Boşta süre", description: "d", type: "int", default: 10, value: 10, scope: "global" },
];
const row = (patch: Partial<Feature>, lang = t) =>
  renderToStaticMarkup(
    createElement(FeatureRow, { t: lang, feature: { ...browser, ...patch }, open: false, error: "", busy: false, settings: schemas, onToggle: () => {}, onOpen: () => {}, onValue: () => {} }),
  );

describe("browser row on the features screen", () => {
  it("the row shows its title, summary and one switch", () => {
    const html = row({});
    expect(html).toContain("Tarayıcı: web sitelerini kullanma");
    expect(html).toContain("S-browser");
    expect((html.match(/role="switch"/g) ?? []).length).toBe(1);
  });

  it("on: the five settings show under the row, without a Settings button", () => {
    const html = row({ enabled: true });
    for (const key of keys) expect(html, key).toContain(`id="setting-${key}"`);
    expect(html).toContain("Tarayıcı ayarları");
    expect(html).not.toContain(t("features.settings_open"));
  });

  it("off: no setting field shows", () => {
    const html = row({ enabled: false });
    expect(html).not.toContain("setting-browser.");
    expect(html).not.toContain("Tarayıcı ayarları");
    expect(settingsInline({ name: "browser", enabled: false })).toBe(false);
    expect(settingsInline({ name: "browser", enabled: true })).toBe(true);
  });

  it("the heading exists in English", () => {
    expect(row({ enabled: true }, en)).toContain("Browser settings");
  });
});

describe("browser mark in the agent tree", () => {
  const html = (mode: "using" | null | undefined, last?: string | null, lang = t) => renderToStaticMarkup(BrowserMarkView({ t: lang, mode, last }) as ReactElement);

  it("using shows the mark and no button", () => {
    const out = html("using");
    expect(out).toContain("Tarayıcıyı kullanıyor");
    expect(out).not.toContain("<button");
  });

  it("no field shows nothing", () => {
    expect(BrowserMarkView({ t, mode: undefined, last: undefined })).toBeNull();
    expect(BrowserMarkView({ t, mode: null, last: "  " })).toBeNull();
  });

  it("the last action shows as its own line", () => {
    const out = html("using", "browser.click Giriş düğmesi");
    expect(out).toContain("Son eylem: browser.click Giriş düğmesi");
    expect(html(undefined, "browser.goto example.com")).not.toContain("Tarayıcıyı kullanıyor");
    expect(html(undefined, "browser.goto example.com")).toContain("Son eylem: browser.goto example.com");
  });

  it("English texts exist", () => {
    expect(html("using", "x", en)).toContain("Using the browser");
    expect(html("using", "x", en)).toContain("Last action: x");
  });
});
