import { createElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

const calls: { id: string; params: any }[] = [];
vi.mock("./core", () => ({
  invoke: vi.fn(async (id: string, params: any = {}) => {
    calls.push({ id, params });
    return {};
  }),
  errorCode: (cause: unknown) => String((cause as { code?: string })?.code ?? "unknown"),
}));

import { FeaturesProvider, settingsInline, type FeatureState } from "./features";
import { TextContext, translator } from "./i18n";
import { handsToast } from "./notify";
import Sidebar from "./components/Sidebar";
import NotifyToasts from "./components/NotifyToasts";
import { FeatureRow } from "./components/FeaturesPage";
import { HandsControlView, callHands } from "./components/HandsControl";
import type { SettingSchema } from "./settings-kind";
import type { AgentTree, Feature, TreeNode } from "./types";

const t = translator("tr");
const en = translator("en");

function find(node: ReactNode, test: (element: ReactElement<any>) => boolean, found: ReactElement<any>[] = []): ReactElement<any>[] {
  if (Array.isArray(node)) node.forEach((child) => find(child, test, found));
  else if (node && typeof node === "object" && "props" in node) {
    const element = node as ReactElement<any>;
    if (test(element)) found.push(element);
    find(element.props.children, test, found);
  }
  return found;
}

beforeEach(() => {
  calls.length = 0;
});

// --- Features screen: hands row and its settings -------------------------------------------------

const hands: Feature = {
  name: "hands", title: "Eller: bilgisayar kontrolü", summary: "S-hands", needs: "", enabled: false, switch: "hands.enabled", commands: ["pc.*"],
  settings: ["hands.stop_key", "hands.indicator", "hands.takeover", "hands.image_long_edge", "hands.idle_minutes"],
  events: [], panels: ["hands"], needs_second_program: false, available: true, unavailable_reason: null, enable_command: "orkestra feature enable hands",
};
const schemas: SettingSchema[] = [
  { key: "hands.stop_key", title: "Durdurma tuşu", description: "d", type: "string", default: "Pause", value: "Pause", scope: "global" },
  { key: "hands.indicator", title: "Gösterge", description: "d", type: "bool", default: true, value: true, scope: "global" },
  {
    key: "hands.takeover", title: "Ön plana düşme", description: "d", type: "enum", default: "fallback", value: "fallback", scope: "global",
    allowed: [
      { value: "fallback", label: "Önce arka plan, olmazsa ön plan" },
      { value: "foreground", label: "Hep ön plan" },
      { value: "refuse", label: "Yalnız arka plan" },
    ],
  },
  { key: "hands.image_long_edge", title: "Görüntü kenarı", description: "d", type: "int", default: 1568, value: 1568, scope: "global" },
  { key: "hands.idle_minutes", title: "Boşta süre", description: "d", type: "int", default: 10, value: 10, scope: "global" },
];
const row = (patch: Partial<Feature>, lang = t) =>
  renderToStaticMarkup(
    createElement(FeatureRow, { t: lang, feature: { ...hands, ...patch }, open: false, error: "", busy: false, settings: schemas, onToggle: () => {}, onOpen: () => {}, onValue: () => {} }),
  );

describe("hands row on the features screen", () => {
  it("on: every setting field shows under the row, without a Settings button", () => {
    const html = row({ enabled: true });
    for (const key of ["hands.stop_key", "hands.indicator", "hands.takeover", "hands.image_long_edge", "hands.idle_minutes"]) expect(html, key).toContain(`id="setting-${key}"`);
    expect(html).toContain("Bilgisayar kontrolü ayarları");
    expect(html).not.toContain(t("features.settings_open"));
  });

  it("on: the takeover field offers the three options with their Turkish labels", () => {
    const html = row({ enabled: true });
    expect(html).toContain("Önce arka plan, olmazsa ön plan");
    expect(html).toContain("Hep ön plan");
    expect(html).toContain("Yalnız arka plan");
    expect((html.match(/<option /g) ?? []).length).toBe(3);
  });

  it("off: no setting field and no settings button show", () => {
    const html = row({ enabled: false });
    expect(html).not.toContain("setting-hands.");
    expect(html).not.toContain("Bilgisayar kontrolü ayarları");
    expect(html).not.toContain(t("features.settings_open"));
    expect(html).toContain('data-enabled="false"');
  });

  it("other features keep the Settings button and stay closed until opened", () => {
    const other = { name: "debate", settings: ["hands.stop_key"] } as Partial<Feature>;
    const html = row({ ...other, enabled: true });
    expect(html).toContain(t("features.settings_open"));
    expect(html).not.toContain("setting-hands.stop_key");
    expect(settingsInline({ name: "debate", enabled: true })).toBe(false);
    expect(settingsInline({ name: "hands", enabled: false })).toBe(false);
    expect(settingsInline({ name: "hands", enabled: true })).toBe(true);
  });

  it("the heading exists in English", () => {
    expect(row({ enabled: true }, en)).toContain("Computer control settings");
  });
});

// --- Agent tree mark and buttons --------------------------------------------------------------------

describe("hands mark and buttons", () => {
  const view = (mode: TreeNode["hands"], extra: Partial<{ busy: boolean; error: string }> = {}, onAction: (a: any) => void = () => {}) =>
    HandsControlView({ t, mode, name: "ajan-1", busy: false, error: "", onAction, ...extra });
  const html = (mode: TreeNode["hands"]) => renderToStaticMarkup(HandsControlView({ t, mode, name: "ajan-1", busy: false, error: "", onAction: () => {} }) as ReactElement);

  it("using: the mark text and a Stop button, no Give back button", () => {
    const out = html("using");
    expect(out).toContain("Bilgisayarı kullanıyor");
    expect(out).toContain("Durdur");
    expect(out).toContain("data-hands-stop");
    expect(out).not.toContain("Ajana geri ver");
  });

  it("user: the mark text and a Give back button, no Stop button", () => {
    const out = html("user");
    expect(out).toContain("Kontrol sende");
    expect(out).toContain("Ajana geri ver");
    expect(out).toContain("data-hands-resume");
    expect(out).not.toContain("data-hands-stop");
  });

  it("no field (absent, null, other value): nothing shows", () => {
    expect(view(undefined)).toBeNull();
    expect(view(null)).toBeNull();
    expect(view("x" as never)).toBeNull();
  });

  it("the buttons hand the right action to the handler", () => {
    const seen: string[] = [];
    const stop = find(view("using", {}, (a) => seen.push(a)), (el) => "data-hands-stop" in el.props)[0];
    stop.props.onClick();
    const back = find(view("user", {}, (a) => seen.push(a)), (el) => "data-hands-resume" in el.props)[0];
    back.props.onClick();
    expect(seen).toEqual(["stop", "resume"]);
  });

  it("Stop calls pc.release without parameters", async () => {
    await callHands("stop");
    expect(calls).toEqual([{ id: "pc.release", params: {} }]);
  });

  it("Give back calls pc.status with resume: true", async () => {
    await callHands("resume");
    expect(calls).toEqual([{ id: "pc.status", params: { resume: true } }]);
  });

  it("a failed command shows its code on the node", () => {
    expect(renderToStaticMarkup(view("using", { error: t("hands.failed", { code: "hands_busy" }) }) as ReactElement)).toContain("hands_busy");
  });

  it("English texts exist", () => {
    const out = renderToStaticMarkup(HandsControlView({ t: en, mode: "user", name: "a", busy: false, error: "", onAction: () => {} }) as ReactElement);
    expect(out).toContain("You have control");
    expect(out).toContain("Give back to the agent");
  });
});

describe("hands marks in the real tree (desktop and phone use the same row)", () => {
  const node = (id: string, extra: Partial<TreeNode>): TreeNode =>
    ({
      id, kind: "session", name: `ajan-${id}`, program: "claude", model: null, effort: null, state: "running", doing: null, started_at: null, started_at_local: null,
      opened_by: null, terminal_id: 7, helper_id: null, project_id: null, pending_approvals: 0, children: [], subagents_reported: false, card: null, ...extra,
    }) as TreeNode;
  const tree = {
    han: node("han", { kind: "han", name: "Han", terminal_id: null }),
    projects: [],
    unassigned: [node("a", { hands: "using" }), node("b", { hands: "user" }), node("c", {})],
    counts: { running: 3, waiting: 0, total: 4 },
  } as AgentTree;
  const props = (phone: boolean) =>
    ({
      epoch: 0, version: 0, settingsVersion: 0, selection: { projectId: null, cwd: null }, onSelect: () => {}, tree, treeError: "", now: 0, usageOf: () => undefined,
      quota: null, approvals: [], view: "terminals", onView: () => {}, onPalette: () => {}, onActivate: () => {}, phone, activeNodeId: null,
    }) as never;
  const state: FeatureState = { list: [], loaded: true };
  const render = (phone: boolean) =>
    renderToStaticMarkup(createElement(TextContext.Provider, { value: t }, createElement(FeaturesProvider, { value: state }, createElement(Sidebar, props(phone)))));

  for (const phone of [false, true]) {
    it(`${phone ? "phone" : "desktop"}: one Stop button, one Give back button, one mark per marked node`, () => {
      const out = render(phone);
      expect((out.match(/data-hands-stop/g) ?? []).length).toBe(1);
      expect((out.match(/data-hands-resume/g) ?? []).length).toBe(1);
      expect((out.match(/class="hands-control"/g) ?? []).length).toBe(2);
      expect(out).toContain("Bilgisayarı kullanıyor");
      expect(out).toContain("Kontrol sende");
    });
  }
});

// --- Event strip --------------------------------------------------------------------------------------

describe("hands.user_took_over notice", () => {
  it("the notice reads \"Kontrol sende: <reason>\"", () => {
    const toast = handsToast(5, "fare oynadı", t);
    expect(toast).toMatchObject({ id: 5, kind: "hands", title: "Kontrol sende: fare oynadı" });
    const out = renderToStaticMarkup(createElement(TextContext.Provider, { value: t }, createElement(NotifyToasts, { toasts: [toast], onDismiss: () => {} })));
    expect(out).toContain("Kontrol sende: fare oynadı");
    expect(out).toContain('data-kind="hands"');
    expect(out).toContain("Ajan durdu.");
  });

  it("without a reason the title is plain, and the English text exists", () => {
    expect(handsToast(1, undefined, t).title).toBe("Kontrol sende");
    expect(handsToast(1, "  ", t).title).toBe("Kontrol sende");
    expect(handsToast(1, "pointer moved", en).title).toBe("You have control: pointer moved");
  });
});

// --- Narrow screen -------------------------------------------------------------------------------------------

const fsName = "node:" + "fs";
const { readFileSync } = await import(/* @vite-ignore */ fsName);
const css: string = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

describe("hands buttons on a narrow screen", () => {
  function block(source: string, query: string): string {
    const start = source.indexOf(query);
    let depth = 0;
    for (let i = source.indexOf("{", start); i < source.length; i++) {
      if (source[i] === "{") depth++;
      else if (source[i] === "}" && --depth === 0) return source.slice(start, i + 1);
    }
    return "";
  }
  const narrow = block(css, "@media (max-width: 600px)");
  const rule = (source: string, sel: string) => new RegExp(`${sel.replace(/[.]/g, "\\.")}\\s*\\{([^}]*)\\}`).exec(source)?.[1] ?? "";

  it("the button is at least 44 px high and wide in it", () => {
    expect(narrow.length).toBeGreaterThan(100);
    expect(rule(narrow, ".hands-button")).toMatch(/min-height:\s*44px/);
    expect(rule(narrow, ".hands-button")).toMatch(/min-width:\s*44px/);
  });

  it("the row wraps so the button never leaves the screen", () => {
    expect(rule(css.replace(narrow, ""), ".hands-control")).toMatch(/flex-wrap:\s*wrap/);
  });
});
