import { createElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { FeaturesProvider, type FeatureState } from "./features";
import { TextContext, translator } from "./i18n";
import {
  applyImageDone, applyImageProgress, cancelJob, deletePages, downloadState, editParams, imageModels, jobFromStart, jobPercent,
  maskDataUrl, maskPng, needsPreview, newMask, previewImage, pagesSpec, panelEditDraft, paint, painted, pickDropped, renderPages, rotatePages, startEdit, stroke, type ImageJob,
} from "./media";
import MediaPage, { BeforeAfter, JobBar, ModelList, PdfPages } from "./components/MediaPage";
import Sidebar from "./components/Sidebar";
import type { Feature } from "./types";

const t = translator("tr");
const en = translator("en");

function features(on: boolean): FeatureState {
  const feature = {
    name: "media", title: "Görsel ve PDF", summary: "s", needs: "", enabled: on, switch: "media.enabled", commands: ["image.*", "pdf.*"],
    settings: [], events: [], panels: ["media"], needs_second_program: false, available: true, unavailable_reason: null, enable_command: "orkestra feature enable media",
  } as Feature;
  return { list: [feature], loaded: true };
}

function view(element: ReactElement, state: FeatureState | null = null, lang = t): string {
  const inner = state ? createElement(FeaturesProvider, { value: state }, element) : element;
  return renderToStaticMarkup(createElement(TextContext.Provider, { value: lang }, inner));
}

const sidebarProps = {
  epoch: 0, version: 0, selection: { projectId: null, cwd: null }, onSelect: () => {}, tree: null, treeError: "", now: 0, usageOf: () => undefined,
  quota: null, approvals: [], view: "terminals", onView: () => {}, onPalette: () => {}, onActivate: () => {}, phone: false, activeNodeId: null,
} as never;

const job = (patch: Partial<ImageJob> = {}): ImageJob => ({ job_id: "m-1", state: "running", output: "C:/r/kedi.duzenlendi.png", model: "q", step: null, steps: 40, percent: null, error: null, ...patch });

describe("the media switch", () => {
  it("off: the panel is not in the DOM and the menu entry is absent", () => {
    expect(view(createElement(MediaPage, { epoch: 1 }), features(false))).toBe("");
    expect(view(createElement(MediaPage, { epoch: 1 }))).toBe("");
    expect(view(createElement(Sidebar, sidebarProps), features(false))).not.toContain(t("nav.media"));
  });

  it("on: the panel shows the file, edit, mask and model parts and the menu entry appears", () => {
    const page = view(createElement(MediaPage, { epoch: 1 }), features(true));
    expect(page).toContain("data-media-page");
    for (const key of ["media.heading", "media.file.drop", "media.edit.prompt", "media.before", "media.after", "media.mask.heading", "media.models.heading"] as const) expect(page, key).toContain(t(key));
    expect(page).toContain("<canvas");
    expect(view(createElement(Sidebar, sidebarProps), features(true))).toContain(t("nav.media"));
    expect(view(createElement(MediaPage, { epoch: 1 }), features(true), en)).toContain("Images and PDF");
  });
});

describe("commands the panel sends", () => {
  it("delete pages calls pdf.pages.delete with the range text", async () => {
    const invoke = vi.fn(async () => ({ output: "C:/b/r.duzenlendi.pdf", pages: 10 }));
    const r = await deletePages(invoke, "C:/b/r.pdf", new Set([5, 2]));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("pdf.pages.delete", { input: "C:/b/r.pdf", pages: "2,5" });
    expect(r.pages).toBe(10);
  });

  it("rotate sends degrees and pages; no selection rotates all", async () => {
    const invoke = vi.fn(async () => ({}));
    await rotatePages(invoke, "a.pdf", [1, 2, 3], 90);
    await rotatePages(invoke, "a.pdf", [], 180);
    expect(invoke).toHaveBeenNthCalledWith(1, "pdf.pages.rotate", { input: "a.pdf", degrees: 90, pages: "1-3" });
    expect(invoke).toHaveBeenNthCalledWith(2, "pdf.pages.rotate", { input: "a.pdf", degrees: 180 });
  });

  it("cancel calls image.job.cancel with the job id", async () => {
    const invoke = vi.fn(async () => ({ job_id: "m-1", cancelled: true, state: "cancelled" }));
    await cancelJob(invoke, "m-1");
    expect(invoke).toHaveBeenCalledWith("image.job.cancel", { job_id: "m-1" });
  });

  it("edit goes straight to image.edit (no approval round) with the mask data address", async () => {
    const invoke = vi.fn(async () => ({ job_id: "m-9", output: "C:/x/a.duzenlendi.png", model: "q", state: "running" }));
    const started = await startEdit(invoke, { input: " C:/x/a.png ", prompt: " duvarı maviye boya ", mask: "data:image/png;base64,AAA", model: "q", steps: 4 });
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("image.edit", { input: "C:/x/a.png", prompt: "duvarı maviye boya", mask: "data:image/png;base64,AAA", model: "q", steps: 4 });
    expect(started).toMatchObject({ job_id: "m-9", state: "running", output: "C:/x/a.duzenlendi.png" });
    expect(editParams({ input: "a.png", prompt: "p" })).toEqual({ input: "a.png", prompt: "p" });
    expect(Object.keys(editParams({ input: "a", prompt: "p", mask: null }))).not.toContain("confirm");
  });
});

describe("job progress from events", () => {
  it("progress applies only to the same running job; a download event (bytes, other id) changes nothing", () => {
    const j = job();
    expect(applyImageProgress(j, { job_id: "m-1", kind: "image", percent: 25, step: 10, steps: 40 })).toMatchObject({ percent: 25, step: 10 });
    expect(applyImageProgress(j, { job_id: "m-2", bytes: 5, total: 10 })).toBe(j);
    expect(applyImageProgress(null, { job_id: "m-1" })).toBeNull();
    expect(jobPercent({ percent: null, step: 10, steps: 40 })).toBe(25);
    expect(jobPercent({ percent: 140, step: null, steps: null })).toBe(100);
    expect(jobPercent({ percent: null, step: null, steps: null })).toBeNull();
  });

  it("done sets the state, output and digest; error keeps the message", () => {
    expect(applyImageDone(job(), { job_id: "m-1", state: "done", sha256: "ab".repeat(32) })).toMatchObject({ state: "done", percent: 100, sha256: "ab".repeat(32) });
    expect(applyImageDone(job(), { job_id: "m-1", state: "error", error: "engine_crashed" })).toMatchObject({ state: "error", error: "engine_crashed" });
    expect(jobFromStart({ job_id: "m-3", output: "o.png" })).toMatchObject({ state: "running", output: "o.png" });
  });

  it("the bar shows progress and a cancel button only while running", () => {
    const running = view(createElement(JobBar, { t, job: job({ percent: 40, step: 16 }), onCancel: () => {} }));
    expect(running).toContain('data-act="cancel"');
    expect(running).toContain("İlerleme: %40");
    expect(running).toContain("Adım 16/40");
    const done = view(createElement(JobBar, { t, job: job({ state: "done" }), onCancel: () => {} }));
    expect(done).not.toContain('data-act="cancel"');
    expect(done).toContain(t("media.job.done"));
    expect(view(createElement(JobBar, { t, job: job({ state: "error", error: "does_not_fit" }), onCancel: () => {} }))).toContain("does_not_fit");
  });
});

describe("the mask brush makes a PNG", () => {
  it("a painted circle is 255, the rest 0; the PNG has the image size and decodes to the same pixels", async () => {
    const mask = newMask(20, 10);
    paint(mask, 5, 5, 2);
    stroke(mask, { x: 12, y: 5 }, { x: 16, y: 5 }, 1);
    const n = painted(mask);
    expect(n).toBeGreaterThan(10);
    const png = maskPng(mask);
    expect([...png.subarray(0, 8)]).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const dv = new DataView(png.buffer, png.byteOffset);
    expect(String.fromCharCode(...png.subarray(12, 16))).toBe("IHDR");
    expect(dv.getUint32(16)).toBe(20);
    expect(dv.getUint32(20)).toBe(10);
    expect(png[24]).toBe(8); // 8 bit
    expect(png[25]).toBe(0); // gri ton
    const idatLen = dv.getUint32(33);
    expect(String.fromCharCode(...png.subarray(37, 41))).toBe("IDAT");
    const stream = new Blob([png.slice(41, 41 + idatLen)]).stream().pipeThrough(new DecompressionStream("deflate"));
    const raw = new Uint8Array(await new Response(stream).arrayBuffer());
    expect(raw.length).toBe((20 + 1) * 10);
    let white = 0;
    for (let y = 0; y < 10; y++) {
      expect(raw[y * 21]).toBe(0);
      for (let x = 0; x < 20; x++) {
        const v = raw[y * 21 + 1 + x];
        expect([0, 255]).toContain(v);
        expect(v).toBe(mask.data[y * 20 + x]);
        if (v === 255) white++;
      }
    }
    expect(white).toBe(n);
    expect(raw[5 * 21 + 1 + 5]).toBe(255);
    expect(raw[0 * 21 + 1 + 19]).toBe(0);
  });

  it("the eraser clears; an empty mask is not sent; a painted one is a PNG data address", () => {
    const mask = newMask(8, 8);
    expect(maskDataUrl(mask)).toBeNull();
    paint(mask, 4, 4, 3);
    const url = maskDataUrl(mask);
    expect(url?.startsWith("data:image/png;base64,iVBORw0KGgo")).toBe(true);
    paint(mask, 4, 4, 6, true);
    expect(painted(mask)).toBe(0);
  });
});

describe("pages, files and models", () => {
  it("page ranges join neighbours", () => {
    expect(pagesSpec([2, 4, 5])).toBe("2,4-5");
    expect(pagesSpec([3, 1, 2, 2, 9])).toBe("1-3,9");
    expect(pagesSpec([])).toBe("");
    expect(pickDropped(["C:/a/not.txt", "C:/a/belge.PDF"])).toBe("C:/a/belge.PDF");
    expect(pickDropped(["C:/a/x.exe"])).toBeNull();
  });

  it("the page grid has one tile per page; delete needs a selection and cannot drop every page", () => {
    const base = { t, pages: [], count: 12, busy: false, result: null, onToggle: () => {}, onDelete: () => {}, onRotate: () => {} };
    const none = view(createElement(PdfPages, { ...base, selected: new Set<number>() }));
    expect((none.match(/data-page="/g) ?? []).length).toBe(12);
    expect(none).toMatch(/data-act="delete-pages"[^>]*disabled/);
    const two = view(createElement(PdfPages, { ...base, selected: new Set([3, 7]), result: { path: "C:/b/r.duzenlendi.pdf", pages: 10 } }));
    expect(two).not.toMatch(/data-act="delete-pages"[^>]*disabled/);
    expect(two).toContain("Seçili: 3,7");
    expect(two).toContain("C:/b/r.duzenlendi.pdf (10 sayfa)");
    const thumb = view(createElement(PdfPages, { ...base, selected: new Set<number>(), pages: [{ page: 1, path: "p1.png", width: 30, height: 40, mime: "image/png", dataUrl: "data:image/png;base64,AA", error: null }] }));
    expect(thumb).toContain('src="data:image/png;base64,AA"');
  });

  it("the model list shows size, license, license warning and download state; only edit and generate models", () => {
    const list = {
      models: [
        { id: "qwen", title: "Qwen Edit", kind: "edit", license: "Apache-2.0", bytes: 13 * 1024 ** 3, installed: true, files: [] },
        { id: "kontext", kind: "edit", license: "FLUX.1 [dev] Non-Commercial", license_warning: true, bytes: 0, installed: false, files: [{ installed: true }, { installed: false }] },
        { id: "lama-onnx", kind: "inpaint", installed: false },
      ],
      active: "qwen",
    };
    const models = imageModels(list);
    expect(models.map((m) => m.id)).toEqual(["qwen", "kontext"]);
    expect(downloadState(models[1])).toBe("partial");
    const html = view(createElement(ModelList, { t, models, active: "qwen" }));
    for (const text of ["Qwen Edit", "13.0 GB", "Lisans: Apache-2.0", t("media.models.installed"), t("media.models.partial"), t("media.models.license_warning"), t("media.models.active")]) expect(html).toContain(text);
    expect(html).not.toContain("lama-onnx");
  });
});

describe("previews: before/after and the page strip", () => {
  const PNG = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg";

  it("before and after render two images: the dropped file's address and the job's data_url", () => {
    // Beklenen (koşudan önce): iki <img>; önce = object URL, sonra = data_url; yol satırı da kalır.
    const html = view(createElement(BeforeAfter, { t, preview: "blob:http://127.0.0.1/abc", job: job({ state: "done", dataUrl: PNG, sha256: "cd".repeat(32) }) }));
    expect((html.match(/<img /g) ?? []).length).toBe(2);
    expect(html).toMatch(/data-pane="before"[\s\S]*src="blob:http:\/\/127.0.0.1\/abc"/);
    expect(html).toMatch(/data-pane="after"[\s\S]*src="data:image\/png;base64,iVBORw0KGgo/);
    expect(html).toContain("data-after-path");
    // Çalışırken sonra resmi yok; önizleme gönderilmediyse nedeni yazılır.
    expect((view(createElement(BeforeAfter, { t, preview: null, job: job() })).match(/<img /g) ?? []).length).toBe(0);
    expect(view(createElement(BeforeAfter, { t, preview: null, job: job({ state: "done", inlineSkipped: "too_big" }) }))).toContain("too_big");
  });

  it("the edit asks for the preview; the job status data_url reaches the job, a non-image address does not", () => {
    expect(editParams({ input: "a.png", prompt: "p", inline: true })).toEqual({ input: "a.png", prompt: "p", inline: true, inline_max_edge: 768 });
    expect(applyImageDone(job(), { job_id: "m-1", state: "done", data_url: PNG })?.dataUrl).toBe(PNG);
    expect(applyImageDone(job(), { job_id: "m-1", state: "done", data_url: "javascript:alert(1)" })?.dataUrl).toBeNull();
    expect(applyImageDone(job(), { job_id: "m-1", state: "done", inline_skipped: "not_png" })?.inlineSkipped).toBe("not_png");
  });

  it("the panel's edit asks image.edit for the preview and asks the job status once when the job ends", async () => {
    // Beklenen: panel taslağı image.edit'e inline true ve kenar 768 gönderir; bitmiş, önizlemesiz iş için bir kez sorulur.
    const invoke = vi.fn(async () => ({ job_id: "m-5", state: "running" }));
    await startEdit(invoke, panelEditDraft("C:/x/a.png", "mavi", null, ""));
    expect(invoke).toHaveBeenCalledWith("image.edit", { input: "C:/x/a.png", prompt: "mavi", inline: true, inline_max_edge: 768 });
    expect(needsPreview(job({ state: "done" }), null)).toBe(true);
    expect(needsPreview(job({ state: "done" }), "m-1")).toBe(false);
    expect(needsPreview(job({ state: "running" }), null)).toBe(false);
    expect(needsPreview(job({ state: "done", dataUrl: PNG }), null)).toBe(false);
    expect(needsPreview(job({ state: "done", inlineSkipped: "too_big" }), null)).toBe(false);
    expect(needsPreview(null, null)).toBe(false);
  });

  it("the strip asks pdf.render once for 12 pages with inline and gives one tile with an image per page", async () => {
    // Beklenen: tek çağrı, pages "1-12", dpi 36, inline true, kenar 160; 12 öğe; 12 <img src="data:image/png...">.
    const invoke = vi.fn(async () => ({ dpi: 36, pages: Array.from({ length: 12 }, (_, i) => ({ page: i + 1, image: { path: `s${i + 1}.png`, width: 298, height: 421, mime: "image/png" }, data_url: PNG })) }));
    const pages = await renderPages(invoke, "C:/b/r.pdf", 1, 12);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("pdf.render", { input: "C:/b/r.pdf", pages: "1-12", dpi: 36, format: "png", inline: true, inline_max_edge: 160 });
    expect(pages.map((p) => p.page)).toEqual([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
    const html = view(createElement(PdfPages, { t, pages, count: 12, selected: new Set([3]), busy: false, result: null, onToggle: () => {}, onDelete: () => {}, onRotate: () => {} }));
    expect((html.match(/data-page="/g) ?? []).length).toBe(12);
    expect((html.match(/<img src="data:image\/png;base64,/g) ?? []).length).toBe(12);
    expect(html).toMatch(/class="media-thumb selected" data-page="3"/);
    // Bir sayfa tavanı aştıysa resmi yok, kutusu yine var; çağrı düşerse her sayfa hata koduyla.
    const skipped = await renderPages(vi.fn(async () => ({ pages: [{ page: 1, image: {}, inline_skipped: "too_big" }, { page: 2, image: {}, data_url: PNG }] })), "a.pdf", 1, 2);
    expect(skipped.map((p) => [p.dataUrl !== null, p.error])).toEqual([[false, "too_big"], [true, null]]);
    const down = await renderPages(vi.fn(async () => { throw Object.assign(new Error("x"), { code: "pdfium_missing" }); }), "a.pdf", 13, 14);
    expect(down.map((p) => [p.page, p.error])).toEqual([[13, "pdfium_missing"], [14, "pdfium_missing"]]);
  });
});

describe("önce resmi (image.preview)", () => {
  it("asks for the picture of the typed path and keeps only an image data url, with the real size", async () => {
    const calls: [string, unknown][] = [];
    const answers = [{ width: 640, height: 480, data_url: "data:image/png;base64,AAAA" }, { width: 640, height: 480, data_url: "https://example.org/x.png" }];
    const invoke = async (id: string, params?: unknown) => { calls.push([id, params]); return answers[calls.length - 1]; };
    expect(await previewImage(invoke, " C:/a.png ")).toEqual({ dataUrl: "data:image/png;base64,AAAA", width: 640, height: 480 });
    expect(await previewImage(invoke, "C:/a.png")).toEqual({ dataUrl: null, width: 640, height: 480 });
    expect(calls[0]).toEqual(["image.preview", { input: "C:/a.png", inline_max_edge: 768 }]);
  });
});
