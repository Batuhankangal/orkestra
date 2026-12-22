// INT-008 (web özelliği): Özellikler ekranında `web` satırı — tek satır, tek anahtar; açıkken kendi ayarları satırın altında, kapalıyken hiçbiri yok.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

vi.mock("./core", () => ({
  invoke: vi.fn(async () => ({})),
  errorCode: (cause: unknown) => String((cause as { code?: string })?.code ?? "unknown"),
}));

import { settingsInline, featureOfCommand, searchHidden, NO_FEATURES } from "./features";
import { translator } from "./i18n";
import { FeatureRow } from "./components/FeaturesPage";
import type { SettingSchema } from "./settings-kind";
import type { Feature } from "./types";

const t = translator("tr");
const en = translator("en");

const web: Feature = {
  name: "web", title: "Web: sayfa çekme ve arama", summary: "S-web", needs: "", enabled: false, switch: "web.enabled", commands: ["web.*"],
  settings: ["web.search_provider", "web.search_url", "web.searxng_url", "web.max_chars", "web.timeout_s", "web.download_dir"],
  events: [], panels: [], needs_second_program: false, available: true, unavailable_reason: null, enable_command: "orkestra feature enable web",
};
const schemas: SettingSchema[] = [
  {
    key: "web.search_provider", title: "Arama hizmeti", description: "d", type: "enum", default: "sablon", value: "sablon", scope: "global",
    allowed: [
      { value: "sablon", label: "Adres şablonu (anahtarsız)" },
      { value: "searxng", label: "SearXNG (kendi adresiniz)" },
      { value: "tarayici", label: "Tarayıcı kolu" },
    ],
  },
  { key: "web.search_url", title: "Arama adresi şablonu", description: "d", type: "string", default: "https://html.duckduckgo.com/html/?q={query}", value: "https://html.duckduckgo.com/html/?q={query}", scope: "global" },
  { key: "web.searxng_url", title: "SearXNG adresi", description: "d", type: "string", default: "", value: "", scope: "global" },
  { key: "web.max_chars", title: "Karakter sınırı", description: "d", type: "int", default: 20000, value: 20000, scope: "global" },
  { key: "web.timeout_s", title: "Süre", description: "d", type: "int", default: 30, value: 30, scope: "global" },
  { key: "web.download_dir", title: "İndirme klasörü", description: "d", type: "string", default: "", value: "", scope: "global" },
];
const row = (patch: Partial<Feature>, lang = t) =>
  renderToStaticMarkup(createElement(FeatureRow, { t: lang, feature: { ...web, ...patch }, open: false, error: "", busy: false, settings: schemas, onToggle: () => {}, onOpen: () => {}, onValue: () => {} }));

describe("web row on the features screen", () => {
  it("is one row with one switch, off by default", () => {
    const html = row({});
    expect(html).toContain("Web: sayfa çekme ve arama");
    expect(html).toContain('data-enabled="false"');
    expect((html.match(/role="switch"/g) ?? []).length).toBe(1);
  });

  it("off: none of its settings show", () => {
    const html = row({ enabled: false });
    for (const s of schemas) expect(html, s.key).not.toContain(`id="setting-${s.key}"`);
    expect(html).not.toContain("Web ayarları");
  });

  it("on: all six settings show under the row, the provider offers its three choices", () => {
    const html = row({ enabled: true });
    for (const s of schemas) expect(html, s.key).toContain(`id="setting-${s.key}"`);
    expect(html).toContain("Web ayarları");
    expect(html).toContain("Adres şablonu (anahtarsız)");
    expect(html).toContain("SearXNG (kendi adresiniz)");
    expect(html).toContain("Tarayıcı kolu");
    expect(settingsInline({ name: "web", enabled: true })).toBe(true);
    expect(settingsInline({ name: "web", enabled: false })).toBe(false);
    expect(row({ enabled: true }, en)).toContain("Web settings");
  });

  it("commands of an off web feature are hidden from search; a loaded list owns web.*", () => {
    const state = { list: [web], loaded: true };
    expect(featureOfCommand(state.list, "web.fetch")?.name).toBe("web");
    expect(searchHidden(state, { kind: "command", id: "web.fetch" })).toBe(true);
    expect(searchHidden({ list: [{ ...web, enabled: true }], loaded: true }, { kind: "command", id: "web.fetch" })).toBe(false);
    expect(searchHidden(NO_FEATURES, { kind: "command", id: "web.fetch" })).toBe(false);
  });
});
