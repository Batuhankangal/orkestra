import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { FeaturesProvider, type FeatureState } from "./features";
import { TextContext, translator } from "./i18n";
import {
  applyDone, applyEngineChange, applyProgress, canRemove, clockText, engineStateKey, formatBytes, formatSpeed, hasPull,
  progressPercent, pullNoteKey, roomOf, visiblePulls, type CatalogItem, type InstalledItem, type PullInfo,
} from "./local-models";
import LocalModelsPage, { CatalogSection, EndpointsSection, EngineSection, InstalledSection, PullList } from "./components/LocalModelsPage";
import Sidebar from "./components/Sidebar";
import type { Feature } from "./types";

const t = translator("tr");
const en = translator("en");

function features(on: boolean): FeatureState {
  const feature = {
    name: "local_models", title: "Yerel modeller", summary: "s", needs: "", enabled: on, switch: "local_models.enabled", commands: ["local.*"],
    settings: [], events: [], panels: ["local_models"], needs_second_program: false, available: true, unavailable_reason: null,
    enable_command: "orkestra feature enable local_models",
  } as Feature;
  return { list: [feature], loaded: true };
}

function view(element: ReactElement, state: FeatureState | null = null): string {
  const inner = state ? createElement(FeaturesProvider, { value: state }, element) : element;
  return renderToStaticMarkup(createElement(TextContext.Provider, { value: t }, inner));
}

const GB = 1024 ** 3;
const MB = 1024 ** 2;

const pull = (patch: Partial<PullInfo> = {}): PullInfo => ({
  pull_id: "p1", kind: "model", target: "model-a.gguf", bytes: 100, total: 1000, speed_bps: 10, state: "running", error: null, path: null, digest_verified: null, ...patch,
});

describe("byte, speed and progress text", () => {
  it("bytes read as GB with one decimal, MB or B; bad input is a dash", () => {
    expect(formatBytes(11 * GB)).toBe("11.0 GB");
    expect(formatBytes(1.5 * GB)).toBe("1.5 GB");
    expect(formatBytes(500 * MB)).toBe("500 MB");
    expect(formatBytes(12)).toBe("12 B");
    expect(formatBytes(-1)).toBe("–");
    expect(formatBytes(null)).toBe("–");
    expect(formatSpeed(0)).toBe("–");
    expect(formatSpeed(20 * MB)).toBe("20 MB/s");
  });

  it("progress percent is a whole number from 0 to 100 and null without a total", () => {
    expect(progressPercent(50, 200)).toBe(25);
    expect(progressPercent(199, 200)).toBe(99);
    expect(progressPercent(300, 200)).toBe(100);
    expect(progressPercent(5, 0)).toBeNull();
    expect(progressPercent(-5, 200)).toBe(0);
  });

  it("room: negative is no fit, zero is a fit with nothing left, missing is unknown", () => {
    expect(roomOf(-1)).toEqual({ kind: "none" });
    expect(roomOf(0)).toEqual({ kind: "left", bytes: 0 });
    expect(roomOf(3 * GB)).toEqual({ kind: "left", bytes: 3 * GB });
    expect(roomOf(null)).toEqual({ kind: "unknown" });
  });

  it("clock text is 24 hour HH:MM for unix seconds, milliseconds and ISO text", () => {
    const at = new Date(2026, 11, 20, 14, 5);
    expect(clockText(at.getTime())).toBe("14:05");
    expect(clockText(Math.floor(at.getTime() / 1000))).toBe("14:05");
    expect(clockText(at.toISOString())).toBe("14:05");
    expect(clockText(null)).toBeNull();
  });

  it("engine state keys cover the four states; an unknown state reads as stopped", () => {
    expect(engineStateKey("running")).toBe("local.engine.state.running");
    expect(engineStateKey("starting")).toBe("local.engine.state.starting");
    expect(engineStateKey("error")).toBe("local.engine.state.error");
    expect(engineStateKey("stopped")).toBe("local.engine.state.stopped");
    expect(engineStateKey("zzz")).toBe("local.engine.state.stopped");
  });
});

describe("events update the state", () => {
  it("a progress event sets the bytes of that download only", () => {
    const list = [pull(), pull({ pull_id: "p2", bytes: 5 })];
    const next = applyProgress(list, { pull_id: "p1", bytes: 999, total: 2000, speed_bps: 77 });
    expect(next[0]).toMatchObject({ bytes: 999, total: 2000, speed_bps: 77, state: "running" });
    expect(next[1]).toBe(list[1]);
    expect(hasPull(list, "p9")).toBe(false);
    expect(applyProgress(list, { pull_id: "p9", bytes: 1 })).toEqual(list);
  });

  it("a done event ends the download; ok:false is an error with its text", () => {
    const ok = applyDone([pull()], { pull_id: "p1", ok: true, path: "C:/m.gguf", digest_verified: false });
    expect(ok[0]).toMatchObject({ state: "done", bytes: 1000, path: "C:/m.gguf", digest_verified: false });
    const bad = applyDone([pull()], { pull_id: "p1", ok: false, error: "ağ koptu" });
    expect(bad[0]).toMatchObject({ state: "error", error: "ağ koptu" });
  });

  it("an engine event merges into the known engine", () => {
    expect(applyEngineChange({ state: "starting", version: "b1" }, { state: "running", port: 8080 })).toEqual({ state: "running", version: "b1", port: 8080 });
    expect(applyEngineChange(null, { state: "error" })).toEqual({ state: "error" });
    expect(applyEngineChange({ state: "running" }, undefined)).toEqual({ state: "running" });
  });

  it("running downloads come first", () => {
    expect(visiblePulls([pull({ pull_id: "a", state: "done" }), pull({ pull_id: "b" })]).map((p) => p.pull_id)).toEqual(["b", "a"]);
  });
});

describe("digest note", () => {
  it("a finished download with digest_verified false gets the unverified key; verified or running does not", () => {
    expect(pullNoteKey({ state: "done", digest_verified: false })).toBe("local.pull.unverified");
    expect(pullNoteKey({ state: "done", digest_verified: true })).toBeNull();
    expect(pullNoteKey({ state: "done", digest_verified: null })).toBeNull();
    expect(pullNoteKey({ state: "running", digest_verified: false })).toBeNull();
  });

  it("the screen shows 'özet doğrulanamadı' in both languages", () => {
    const element = (lang: typeof t) => createElement(PullList, { t: lang, pulls: [pull({ state: "done", digest_verified: false })], onCancel: () => {}, busy: false });
    expect(view(element(t))).toContain("Özet doğrulanamadı.");
    expect(renderToStaticMarkup(element(en))).toContain("Digest could not be verified.");
    expect(view(createElement(PullList, { t, pulls: [pull({ state: "done", digest_verified: true })], onCancel: () => {}, busy: false }))).not.toContain("Özet doğrulanamadı");
  });

  it("a running download shows its bytes, total, speed and a stop button; an error shows its text", () => {
    const html = view(createElement(PullList, { t, pulls: [pull({ bytes: 500 * MB, total: 2 * GB, speed_bps: 20 * MB })], onCancel: () => {}, busy: false }));
    expect(html).toContain("500 MB / 2.0 GB, 20 MB/s");
    expect(html).toContain('aria-valuenow="24"');
    expect(html).toContain(t("local.pull.cancel"));
    const failed = view(createElement(PullList, { t, pulls: [pull({ state: "error", error: "disk dolu" })], onCancel: () => {}, busy: false }));
    expect(failed).toContain("disk dolu");
    expect(failed).not.toContain(t("local.pull.cancel"));
  });
});

describe("delete button", () => {
  const items: InstalledItem[] = [
    { id: "from-orkestra", path: "C:/o/a.gguf", bytes: GB, from: "orkestra" },
    { id: "from-lm", path: "C:/lm/b.gguf", bytes: GB, from: "lmstudio" },
    { id: "from-path", path: "D:/c.gguf", bytes: GB, from: "path" },
  ];
  const props = { t, items, active: null, confirming: null, busy: false, onUse: () => {}, onAskRemove: () => {}, onConfirmRemove: () => {}, onCancelRemove: () => {} };

  it("only an Orkestra file has a delete button; LM Studio and path files have none", () => {
    expect(canRemove({ from: "orkestra" })).toBe(true);
    expect(canRemove({ from: "lmstudio" })).toBe(false);
    expect(canRemove({ from: "path" })).toBe(false);
    const html = view(createElement(InstalledSection, props));
    expect(html.match(/data-remove=/g)?.length).toBe(1);
    expect(html).toContain('data-remove="from-orkestra"');
    expect(html).not.toContain('data-remove="from-lm"');
    expect(html).not.toContain('data-remove="from-path"');
    expect(html.match(new RegExp(`>${t("local.use")}<`, "g"))?.length).toBe(3);
  });

  it("the confirm step names the loss and offers a confirm and a cancel button; it never appears on an LM Studio file", () => {
    const asked = view(createElement(InstalledSection, { ...props, confirming: "from-orkestra" }));
    expect(asked).toContain(t("local.remove.confirm"));
    expect(asked).toContain(t("local.remove.cancel"));
    expect(asked).toContain("Geri alınamaz");
    const wrong = view(createElement(InstalledSection, { ...props, confirming: "from-lm" }));
    expect(wrong).not.toContain(t("local.remove.confirm"));
  });
});

describe("catalog rows", () => {
  const base: CatalogItem = { id: "m1", title: "Model Bir", file: "m1-Q4.gguf", bytes: 11 * GB, license: "apache-2.0", context: 32768, tool_template: true, installed: false, room_bytes: 3 * GB };
  const render = (items: CatalogItem[], active: string | null = null) =>
    view(createElement(CatalogSection, { t, items, active, busy: false, onUse: () => {}, onPull: () => {} }));

  it("a row shows title, file, size in GB, license, context, tool state and the room left", () => {
    const html = render([base]);
    for (const text of ["Model Bir", "m1-Q4.gguf", "Boyut 11.0 GB", "Lisans apache-2.0", "Pencere 32768", "Araç şablonu: var", "Karttaki boşluk: 3.0 GB"]) expect(html).toContain(text);
    expect(html).toContain(t("local.pull"));
    expect(html).not.toContain(`>${t("local.use")}<`);
  });

  it("negative room says it does not fit; unverified fields and the uncensored mark show", () => {
    const html = render([{ ...base, room_bytes: -1, unverified: ["sha256", "context"], uncensored: true }]);
    expect(html).toContain(t("local.catalog.no_room"));
    expect(html).toContain("sha256: doğrulanmadı");
    expect(html).toContain("context: doğrulanmadı");
    expect(html).toContain(t("local.catalog.uncensored"));
    const plain = render([base]);
    expect(plain).not.toContain("doğrulanmadı");
    expect(plain).not.toContain(t("local.catalog.uncensored"));
  });

  it("installed rows offer Use, the chosen one is marked, the order is the order given, and nothing is called best", () => {
    const html = render([{ ...base, id: "z", title: "Zeta", installed: true }, { ...base, id: "a", title: "Alfa" }], "z");
    expect(html.indexOf("Zeta")).toBeLessThan(html.indexOf("Alfa"));
    expect(html).toContain('data-selected="true"');
    expect(html).toContain(t("local.selected"));
    expect(html.match(new RegExp(t("local.selected"), "g"))?.length).toBe(1);
    expect(html.toLowerCase()).not.toMatch(/en iyi|best|önerilen model|recommended model/);
  });
});

describe("engine section and endpoints", () => {
  const engineProps = { t, gpu: null, busy: false, onInstall: () => {}, onStart: () => {}, onStop: () => {}, engineStatus: null };

  it("a missing engine offers install with the recommended package and its reason", () => {
    const html = view(createElement(EngineSection, { ...engineProps, engine: { state: "stopped" }, engineStatus: { installed: [], active: null, recommended: { package: "vulkan", reason: "NVIDIA kartı yok" } } }));
    expect(html).toContain(t("local.engine.install"));
    expect(html).toContain("Önerilen paket: vulkan. Neden: NVIDIA kartı yok");
  });

  it("a running engine shows address, window, chat-only reason and the idle stop time; no install button", () => {
    const stops = new Date(2026, 11, 20, 23, 30).getTime();
    const html = view(createElement(EngineSection, {
      ...engineProps,
      engine: { state: "running", base_url: "http://127.0.0.1:47500/v1", context: 32768, chat_only: true, chat_only_reason: "araç şablonu yok", stops_at: stops, version: "b1", package: "cuda" },
      engineStatus: { installed: [], active: { version: "b1", package: "cuda" } },
      gpu: { name: "RTX", total_mb: 8192, free_mb: 2048 },
    }));
    for (const text of ["Motor çalışıyor.", "http://127.0.0.1:47500/v1", "Pencere: 32768", "Yalnız sohbet: araç şablonu yok", "Boşta kapanma saati: 23:30", "Sürüm b1, paket cuda", "Toplam 8.0 GB, boş 2.0 GB"]) expect(html).toContain(text);
    expect(html).not.toContain(t("local.engine.install"));
  });

  it("the error tail shows only in the error state", () => {
    const withTail = (state: "error" | "stopped") => view(createElement(EngineSection, { ...engineProps, engine: { state, error_tail: "ggml_cuda: out of memory" } }));
    expect(withTail("error")).toContain("ggml_cuda: out of memory");
    expect(withTail("stopped")).not.toContain("ggml_cuda");
  });

  it("endpoints: the list, the form fields and the chosen mark", () => {
    const html = view(createElement(EndpointsSection, { t, items: [{ name: "lmstudio", url: "http://127.0.0.1:1234/v1", model: "gpt-oss", context: 32768, tools: false }], selected: "lmstudio", busy: false, onUse: () => {}, onRemove: () => {}, onAdd: () => {} }));
    for (const text of ["lmstudio", "http://127.0.0.1:1234/v1", "Araç: yok", t("local.selected"), t("local.endpoints.add"), t("local.endpoints.remove"), t("local.endpoints.tools")]) expect(html).toContain(text);
  });
});

describe("the feature switch", () => {
  const sidebarProps = {
    epoch: 0, version: 0, selection: { projectId: null, cwd: null }, onSelect: () => {}, tree: null, treeError: "", now: 0, usageOf: () => undefined,
    quota: null, approvals: [], view: "terminals", onView: () => {}, onPalette: () => {}, onActivate: () => {}, phone: false, activeNodeId: null,
  } as never;

  it("with local_models off the screen renders nothing and the menu entry is absent", () => {
    expect(view(createElement(LocalModelsPage, { epoch: 1 }), features(false))).toBe("");
    expect(view(createElement(LocalModelsPage, { epoch: 1 }))).toBe("");
    expect(view(createElement(Sidebar, sidebarProps), features(false))).not.toContain(t("nav.local"));
  });

  it("with it on the screen shows its sections and the menu entry appears", () => {
    const page = view(createElement(LocalModelsPage, { epoch: 1 }), features(true));
    for (const key of ["local.heading", "local.engine.heading", "local.catalog.heading", "local.installed.heading", "local.endpoints.heading", "local.external.heading"] as const) expect(page).toContain(t(key));
    expect(view(createElement(Sidebar, sidebarProps), features(true))).toContain(t("nav.local"));
  });
});
