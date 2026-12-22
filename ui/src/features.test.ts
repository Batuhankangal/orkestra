import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FeaturesProvider, decisionTabs, featureOfCommand, searchHidden, settingHidden, withSwitchValue, type FeatureState } from "./features";
import { TextContext, translator } from "./i18n";
import CardRows from "./components/CardRows";
import DecisionPage from "./components/DecisionPage";
import DevicesPanel from "./components/DevicesPanel";
import LaunchInfo from "./components/LaunchInfo";
import NodeDetail from "./components/NodeDetail";
import SettingsPage from "./components/SettingsPage";
import Sidebar from "./components/Sidebar";
import { FeatureRow, PresetPreviewView } from "./components/FeaturesPage";
import { ProgramTable } from "./components/ProgramFeatures";
import type { SettingSchema } from "./settings-kind";
import type { Feature, ProgramFeatureTable, TreeNode } from "./types";

const t = translator("tr");
const en = translator("en");

const SPEC: Record<string, Partial<Feature>> = {
  handover: { switch: "handover.enabled", settings: ["handover.chain"], commands: [] },
  debate: { switch: "debate.enabled", settings: ["debate.rounds", "room.inline_limit"], commands: ["room.*", "debate.*"], panels: ["room", "debate"] },
  review: { switch: "review.enabled", settings: ["review.max_parts"], commands: ["review.*"], panels: ["review"] },
  advisor: { switch: "advisor.enabled", settings: ["advisor.max_notes"], commands: ["advisor.*"], panels: ["advisor"] },
  remote: { switch: "remote.enabled", settings: ["remote.port"], commands: ["remote.status"], panels: ["devices"] },
  kit: { switch: "kit.enabled", settings: [], commands: ["kit.*"], panels: ["kit"] },
  usage: { switch: "usage.enabled", settings: ["usage.stop_remaining_percent"], commands: ["usage.*"], panels: ["usage"] },
};

function state(on: string[], loaded = true): FeatureState {
  const list = Object.entries(SPEC).map(
    ([name, spec]) =>
      ({
        name, title: `T-${name}`, summary: `S-${name}`, needs: "", enabled: on.includes(name), switch: `${name}.enabled`, commands: [], settings: [],
        events: [], panels: [], needs_second_program: false, available: true, unavailable_reason: null, enable_command: `orkestra feature enable ${name}`,
        ...spec,
      }) as Feature,
  );
  return { list, loaded };
}

function view(on: string[] | null, element: ReactElement, lang = t): string {
  const inner = on === null ? element : createElement(FeaturesProvider, { value: state(on) }, element);
  return renderToStaticMarkup(createElement(TextContext.Provider, { value: lang }, inner));
}

describe("feature helpers", () => {
  it("until the list is loaded nothing counts as on, and no setting is hidden by feature", () => {
    expect(settingHidden(state([], false), "debate.rounds")).toBe(false);
    expect(decisionTabs(state([], false))).toEqual([]);
  });

  it("a switch key is always hidden from the generic settings; a feature's own setting only while it is off", () => {
    expect(settingHidden(state(["debate"]), "debate.enabled")).toBe(true);
    expect(settingHidden(state(["debate"]), "debate.rounds")).toBe(false);
    expect(settingHidden(state([]), "debate.rounds")).toBe(true);
    expect(settingHidden(state([]), "ui.theme")).toBe(false);
  });

  it("prefix commands match their feature; core commands belong to none", () => {
    const list = state([]).list;
    expect(featureOfCommand(list, "room.post")?.name).toBe("debate");
    expect(featureOfCommand(list, "debate.start")?.name).toBe("debate");
    expect(featureOfCommand(list, "terminal.open")).toBeUndefined();
  });

  it("the palette hides commands and settings of off features and keeps the rest", () => {
    const off = state(["review"]);
    expect(searchHidden(off, { kind: "command", id: "room.open" })).toBe(true);
    expect(searchHidden(off, { kind: "command", id: "review.start" })).toBe(false);
    expect(searchHidden(off, { kind: "command", id: "terminal.list" })).toBe(false);
    expect(searchHidden(off, { kind: "setting", id: "debate.rounds" })).toBe(true);
    expect(searchHidden(off, { kind: "setting", id: "debate.enabled" })).toBe(true);
    expect(searchHidden(off, { kind: "setting", id: "terminal.font_size" })).toBe(false);
  });

  it("a switch setting change flips the feature; other keys change nothing", () => {
    const list = state([]).list;
    expect(withSwitchValue(list, "debate.enabled", true).find((f) => f.name === "debate")?.enabled).toBe(true);
    expect(withSwitchValue(list, "ui.theme", true)).toBe(list);
  });
});

describe("a feature that is off takes no space", () => {
  it("decision page: no tabs and no markup when debate and review are off", () => {
    expect(view([], createElement(DecisionPage, { epoch: 1 }))).toBe("");
  });

  it("decision page: debate on shows rooms and debates tabs, not reviews; review on shows reviews only", () => {
    const debate = view(["debate"], createElement(DecisionPage, { epoch: 1 }));
    expect(debate).toContain(t("decision.rooms"));
    expect(debate).toContain(t("decision.debates"));
    expect(debate).not.toContain(t("decision.reviews"));
    const review = view(["review"], createElement(DecisionPage, { epoch: 1 }));
    expect(review).toContain(t("decision.reviews"));
    expect(review).not.toContain(t("decision.rooms"));
  });

  const node = { id: "n1", kind: "session", name: "s", state: "running", terminal_id: 7, pending_approvals: 0, children: [], card: { target: "yeni-hesap", handover_note: "N.md", quiet: "job", quiet_because: ["x"] } } as unknown as TreeNode;

  it("advisor notes: not rendered with advisor off, rendered with it on", () => {
    const element = createElement(NodeDetail, { node, usage: null });
    expect(view([], element)).not.toContain("advisor-section");
    expect(view(["advisor"], element)).toContain("advisor-section");
  });

  it("handover and quiet lines on a card follow their switches", () => {
    const element = createElement(NodeDetail, { node, usage: null });
    expect(view([], element)).not.toContain("yeni-hesap");
    expect(view(["handover"], element)).toContain("yeni-hesap");
    expect(view([], element)).not.toContain(t("terminal.quiet", { programs: "x" }));
  });

  const rows = { limit: { message: "limit-mesaji" }, kit: { message: "kit-mesaji" }, context: { readable: true, used_percentage: 41.2, reported_at_local: null } } as never;

  it("card rows: usage gates the context percent and the limit warning, kit gates the kit warning", () => {
    const element = createElement(CardRows, { item: rows });
    const none = view([], element);
    expect(none).toBe("");
    const usage = view(["usage"], element);
    expect(usage).toContain("41");
    expect(usage).toContain("limit-mesaji");
    expect(usage).not.toContain("kit-mesaji");
    expect(view(["kit"], element)).toContain("kit-mesaji");
  });

  const sidebarProps = {
    epoch: 0, version: 0, selection: { projectId: null, cwd: null }, onSelect: () => {}, tree: null, treeError: "", now: 0, usageOf: () => undefined,
    quota: { readable: true, reason: null, source: null, stale: false, five_hour: { used_percentage: 33 }, seven_day: null, reported_at_local: null },
    approvals: [], view: "terminals", onView: () => {}, onPalette: () => {}, onActivate: () => {}, phone: false, activeNodeId: null,
  } as never;

  it("sidebar: the quota only with usage on; the decision entry only with debate or review on; Features always", () => {
    const element = createElement(Sidebar, sidebarProps);
    const off = view([], element);
    expect(off).not.toContain('class="quota');
    expect(off).not.toContain(t("nav.decision"));
    expect(off).toContain(t("nav.features"));
    expect(view(["usage"], element)).toContain('class="quota');
    expect(view(["review"], element)).toContain(t("nav.decision"));
  });

  const settings: SettingSchema[] = [
    { key: "debate.enabled", title: "Tartışma anahtarı", description: "d", type: "bool", default: false, value: false, scope: "global" },
    { key: "debate.rounds", title: "Tur sayısı", description: "d", type: "int", default: 1, value: 1, scope: "global" },
    { key: "ui.theme", title: "Tema", description: "d", type: "string", default: "dark", value: "dark", scope: "global" },
  ];
  const page = () => createElement(SettingsPage, { settings, epoch: 0, historyVersion: 0, focusKey: null, onFocused: () => {}, onValue: () => {} });

  it("generic settings: a feature's switch is never listed, its own settings only while it is on", () => {
    const off = view([], page());
    expect(off).not.toContain("Tartışma anahtarı");
    expect(off).not.toContain("Tur sayısı");
    expect(off).toContain("Tema");
    const on = view(["debate"], page());
    expect(on).toContain("Tur sayısı");
    expect(on).not.toContain("Tartışma anahtarı");
  });

  it("devices panel: the pairing and device list belong to remote", () => {
    expect(view([], createElement(DevicesPanel, { epoch: 0 }))).not.toContain(t("devices.list"));
    expect(view(["remote"], createElement(DevicesPanel, { epoch: 0 }))).toContain(t("devices.list"));
  });
});

describe("features page rows", () => {
  const feature = state([]).list.find((item) => item.name === "debate")!;
  const row = (patch: Partial<Feature>, extra: Record<string, unknown> = {}) =>
    renderToStaticMarkup(
      createElement(FeatureRow, {
        t, feature: { ...feature, ...patch }, open: false, error: "", busy: false, settings: [], onToggle: () => {}, onOpen: () => {}, onValue: () => {}, ...extra,
      }),
    );

  it("one row: title, one sentence and a switch that shows on or off", () => {
    const off = row({});
    expect(off).toContain("T-debate");
    expect(off).toContain("S-debate");
    expect(off).toContain('aria-checked="false"');
    expect(row({ enabled: true })).toContain('aria-checked="true"');
  });

  it("a refused enable shows the core's message on the row; an unavailable feature says why", () => {
    expect(row({}, { error: "İkinci bir program kurulu değil" })).toContain("İkinci bir program kurulu değil");
    expect(row({ available: false, unavailable_reason: "tek program" })).toContain(t("features.unavailable", { reason: "tek program" }));
    expect(row({ enabled: true, available: false, unavailable_reason: "tek program" })).not.toContain("tek program");
  });

  it("the settings open from the row only when the row has settings and is opened", () => {
    const schema: SettingSchema = { key: "debate.rounds", title: "Tur sayısı", description: "d", type: "int", default: 1, value: 1, scope: "global" };
    expect(row({}, { settings: [schema] })).not.toContain("Tur sayısı");
    expect(row({}, { settings: [schema] })).toContain(t("features.settings_open"));
    expect(row({}, { settings: [schema], open: true })).toContain("Tur sayısı");
    expect(row({}, { settings: [] })).not.toContain(t("features.settings_open"));
  });

  it("the row texts exist in English too", () => {
    expect(renderToStaticMarkup(createElement(FeatureRow, { t: en, feature, open: false, error: "", busy: false, settings: [], onToggle: () => {}, onOpen: () => {}, onValue: () => {} }))).toContain("Turn T-debate on or off");
  });
});

describe("preset preview", () => {
  it("lists every change with from and to, and the blocked features with their reason", () => {
    const html = renderToStaticMarkup(
      createElement(PresetPreviewView, {
        t,
        preview: {
          name: "sade",
          changes: [{ key: "debate.enabled", from: false, to: true, feature: "debate" }, { key: "ui.theme", from: "dark", to: null, feature: null }],
          blocked: [{ feature: "handover", reason: "tek program kurulu" }],
        },
      }),
    );
    expect(html).toContain("debate.enabled: false → true");
    expect(html).toContain("ui.theme: dark → –");
    expect(html).toContain(t("features.blocked", { feature: "handover", reason: "tek program kurulu" }));
  });

  it("no changes says so", () => {
    expect(renderToStaticMarkup(createElement(PresetPreviewView, { t, preview: { name: "x", changes: [], blocked: [] } }))).toContain(t("features.preview_empty"));
  });
});

describe("program table and launch facts on the card", () => {
  const rows = [
    { id: "a", feature: "hooks", doc: "", needs_from_terminal: null, orkestra_place: "kapı", status: "calisiyor", test: null, tried_at: null, note: null },
    { id: "b", feature: "resume", doc: "", needs_from_terminal: null, orkestra_place: null, status: "calismiyor", test: null, tried_at: null, note: "kırık" },
  ];
  const table = { program: "claude", title: "Claude", rows, counts: { calisiyor: 1, calismiyor: 1, denenmedi: 0 } } as unknown as ProgramFeatureTable;

  it("the table shows the counts and obeys the status filter", () => {
    const all = renderToStaticMarkup(createElement(ProgramTable, { t, table, filter: "all" }));
    expect(all).toContain("1 çalışıyor · 1 çalışmıyor · 0 denenmedi");
    expect(all).toContain("hooks");
    expect(all).toContain("resume");
    const bad = renderToStaticMarkup(createElement(ProgramTable, { t, table, filter: "calismiyor" }));
    expect(bad).toContain("resume");
    expect(bad).not.toContain("hooks");
    expect(renderToStaticMarkup(createElement(ProgramTable, { t, table, filter: "denenmedi" }))).toContain(t("programs.no_rows"));
  });

  it("launch additions list what was added and how to turn each off; plain, not resumable, osc title and status source show", () => {
    const html = view(null, createElement(LaunchInfo, {
      card: {
        launch_additions: [
          { kind: "flag", args: ["--settings", "x.json"], why: "kanca", off: "hooks.enabled" },
          { kind: "env", name: "ORKESTRA_TERMINAL", value: "7", why: "kimlik", off: "agents.env" },
        ],
        resumable: false, osc_title: "çalışıyor: derle", agent_status_source: "osc7501",
      },
    }));
    expect(html).toContain("--settings x.json");
    expect(html).toContain(t("card.addition_off", { off: "hooks.enabled" }));
    expect(html).toContain("ORKESTRA_TERMINAL=7");
    expect(html).toContain(t("card.not_resumable").replace("'", "&#x27;"));
    expect(html).toContain("çalışıyor: derle");
    expect(html).toContain(t("card.status_source.osc7501"));
    const plain = view(null, createElement(LaunchInfo, { card: { plain: true, launch_additions: [] } }));
    expect(plain).toContain(t("card.plain").replace("'", "&#x27;"));
    expect(view(null, createElement(LaunchInfo, { card: { resumable: true, launch_additions: [] } }))).toBe("");
    // A definition without a session id flag, agent door or sub agent hooks: the card says so.
    const codexLike = view(null, createElement(LaunchInfo, { card: { resumable: true, launch_additions: [], not_reported: ["agent_door", "sub_agents", "bilinmeyen"] } }));
    expect(codexLike).toContain(t("card.not_reported", { list: `${t("card.not_reported.agent_door")}, ${t("card.not_reported.sub_agents")}` }));
  });
});
