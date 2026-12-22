// "Görsel ve PDF" ekranının saf yardımcıları (adım 6, MIMARI §16.2; özellik `media`).
// Komut çağrıları bir `invoke` işlevi alır: sınama gerçek çekirdek olmadan çağrının adını ve
// parametrelerini görür. Ekran olayla sürülür (`image.job.progress`, `media.job.done`); yoklama yok.

export type Invoke = (id: string, params?: Record<string, unknown>) => Promise<any>;

export type JobState = "running" | "done" | "error" | "cancelled";

/** Bir görsel işinin ekrandaki hâli (image.edit cevabı + image.job.status + olaylar). */
export interface ImageJob {
  job_id: string;
  state: JobState;
  output: string | null;
  model: string | null;
  step: number | null;
  steps: number | null;
  percent: number | null;
  error: string | null;
  sha256?: string | null;
  /** Sonucun önizlemesi (`inline: true` ile başlatılan iş bitince `image.job.status {job_id}` verir). */
  dataUrl?: string | null;
  /** Önizleme verilmediyse nedeni: "too_big", "not_png". */
  inlineSkipped?: string | null;
}

export interface MediaModelFile {
  role?: string;
  name?: string;
  bytes?: number;
  installed?: boolean;
}

export interface MediaModel {
  id: string;
  title?: string;
  kind: string;
  license?: string;
  license_warning?: boolean;
  bytes?: number;
  installed?: boolean;
  active?: boolean;
  files?: MediaModelFile[];
}

export interface MediaModels {
  models: MediaModel[];
  active?: string;
  models_dir?: string;
}

/** pdf.render cevabındaki görüntü. `inline: true` ile cevap `data_url` (küçültülmüş PNG) taşır. */
export interface RenderedPage {
  page: number;
  path: string | null;
  width: number | null;
  height: number | null;
  mime: string | null;
  dataUrl: string | null;
  error: string | null;
}

const IMAGE_EXT = /\.(png|jpe?g|webp|bmp|gif|tiff?)$/i;

export function isPdf(path: string): boolean {
  return /\.pdf$/i.test(path.trim());
}

export function isImage(path: string): boolean {
  return IMAGE_EXT.test(path.trim());
}

/** Bir sürükleme listesinden panelin aldığı ilk yol (PDF ya da görsel); yoksa null. */
export function pickDropped(paths: string[]): string | null {
  return paths.map((p) => p.trim()).find((p) => isPdf(p) || isImage(p)) ?? null;
}

/** Seçili sayfa numaralarını komutun beklediği aralık yazısına çevirir: [2,4,5] → "2,4-5". */
export function pagesSpec(pages: Iterable<number>): string {
  const list = [...new Set([...pages].filter((n) => Number.isInteger(n) && n > 0))].sort((a, b) => a - b);
  const parts: string[] = [];
  let i = 0;
  while (i < list.length) {
    let j = i;
    while (j + 1 < list.length && list[j + 1] === list[j] + 1) j++;
    parts.push(j > i ? `${list[i]}-${list[j]}` : String(list[i]));
    i = j + 1;
  }
  return parts.join(",");
}

/** 0-100 tam sayı; bilinmiyorsa null. Olaydaki `percent` önce gelir, yoksa adım/toplam. */
export function jobPercent(job: Pick<ImageJob, "percent" | "step" | "steps">): number | null {
  if (typeof job.percent === "number" && Number.isFinite(job.percent)) return Math.max(0, Math.min(100, Math.round(job.percent)));
  if (typeof job.step === "number" && typeof job.steps === "number" && job.steps > 0) return Math.max(0, Math.min(100, Math.floor((job.step / job.steps) * 100)));
  return null;
}

function num(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

function str(v: unknown): string | null {
  return typeof v === "string" && v !== "" ? v : null;
}

function state(v: unknown, fallback: JobState): JobState {
  return v === "running" || v === "done" || v === "error" || v === "cancelled" ? v : fallback;
}

/** image.edit / image.generate cevabından iş. */
export function jobFromStart(result: any): ImageJob {
  return {
    job_id: String(result?.job_id ?? ""),
    state: state(result?.state, "running"),
    output: str(result?.output),
    model: str(result?.model),
    step: null,
    steps: num(result?.steps),
    percent: null,
    error: null,
  };
}

/** `image.job.progress` olayı: yalnız aynı işin adım ve yüzdesi değişir. */
export function applyImageProgress(job: ImageJob | null, data: any): ImageJob | null {
  if (!job || data?.job_id !== job.job_id || job.state !== "running") return job;
  return { ...job, step: num(data.step) ?? job.step, steps: num(data.steps) ?? job.steps, percent: num(data.percent) ?? job.percent };
}

/** `media.job.done` olayı ya da image.job.status cevabı: durum, sonuç, hata. */
export function applyImageDone(job: ImageJob | null, data: any): ImageJob | null {
  if (!job || data?.job_id !== job.job_id) return job;
  const next = state(data.state, job.state);
  return {
    ...job,
    state: next,
    output: str(data.output) ?? job.output,
    error: str(data.error) ?? (next === "error" ? job.error : null),
    step: num(data.step) ?? job.step,
    steps: num(data.steps) ?? job.steps,
    percent: next === "done" ? 100 : num(data.percent) ?? job.percent,
    sha256: str(data.sha256) ?? job.sha256 ?? null,
    dataUrl: dataUrlOf(data.data_url) ?? job.dataUrl ?? null,
    inlineSkipped: str(data.inline_skipped) ?? job.inlineSkipped ?? null,
  };
}

/** Yalnız `data:image/...;base64,` biçimindeki yazı kabul edilir (başka adres `<img>`e girmez). */
export function dataUrlOf(v: unknown): string | null {
  return typeof v === "string" && /^data:image\/(png|jpeg|webp);base64,/.test(v) ? v : null;
}

/** Düzenleme ve üretimde seçilebilen modeller (katalogdaki OCR, silme, Pdfium satırları değil). */
export function imageModels(list: MediaModels | null): MediaModel[] {
  return (list?.models ?? []).filter((m) => m.kind === "edit" || m.kind === "generate");
}

/** Bir modelin indirme durumu: tam kurulu, yarım (bazı dosyalar) ya da yok. */
export function downloadState(model: MediaModel): "installed" | "partial" | "missing" {
  if (model.installed) return "installed";
  return (model.files ?? []).some((f) => f.installed) ? "partial" : "missing";
}

// ---------------------------------------------------------------------------------------------
// Komutlar (görsel için onay turu açılmaz: çağrı doğrudan gider)
// ---------------------------------------------------------------------------------------------

export interface EditDraft {
  input: string;
  prompt: string;
  mask?: string | null;
  model?: string | null;
  steps?: number | null;
  seed?: number | null;
  /** true ise iş bitince sonucun önizlemesi istenir (`inline`, uzun kenar `PREVIEW_EDGE`). */
  inline?: boolean;
}

/** Önce/sonra görünümündeki sonucun uzun kenarı (piksel; defter sınırı 16..1600). */
export const PREVIEW_EDGE = 768;

/** "Önce" resmi ve görselin gerçek boyu (`image.preview`; dosya yolla seçildiğinde). */
export async function previewImage(invoke: Invoke, input: string): Promise<{ dataUrl: string | null; width: number; height: number }> {
  const r = await invoke("image.preview", { input: input.trim(), inline_max_edge: PREVIEW_EDGE });
  return { dataUrl: dataUrlOf(r?.data_url), width: Number(r?.width) || 0, height: Number(r?.height) || 0 };
}

export function editParams(draft: EditDraft): Record<string, unknown> {
  const params: Record<string, unknown> = { input: draft.input.trim(), prompt: draft.prompt.trim() };
  if (draft.mask) params.mask = draft.mask;
  if (draft.model) params.model = draft.model;
  if (typeof draft.steps === "number" && draft.steps > 0) params.steps = Math.round(draft.steps);
  if (typeof draft.seed === "number" && draft.seed >= 0) params.seed = Math.round(draft.seed);
  if (draft.inline) {
    params.inline = true;
    params.inline_max_edge = PREVIEW_EDGE;
  }
  return params;
}

/** Panelin düzenleme taslağı: önce/sonra görünümü için sonucun önizlemesi her zaman istenir. */
export function panelEditDraft(input: string, prompt: string, mask: string | null, model: string): EditDraft {
  return { input, prompt, mask, model: model || null, inline: true };
}

/** Bitmiş işin önizlemesi için `image.job.status {job_id}` sorulmalı mı (her iş için bir kez). */
export function needsPreview(job: ImageJob | null, askedId: string | null): boolean {
  return !!job && job.state === "done" && !job.dataUrl && !job.inlineSkipped && askedId !== job.job_id;
}

export async function startEdit(invoke: Invoke, draft: EditDraft): Promise<ImageJob> {
  return jobFromStart(await invoke("image.edit", editParams(draft)));
}

export function cancelJob(invoke: Invoke, jobId: string): Promise<any> {
  return invoke("image.job.cancel", { job_id: jobId });
}

export function jobStatus(invoke: Invoke, jobId: string): Promise<any> {
  return invoke("image.job.status", { job_id: jobId });
}

export function deletePages(invoke: Invoke, input: string, pages: Iterable<number>): Promise<any> {
  return invoke("pdf.pages.delete", { input, pages: pagesSpec(pages) });
}

export function rotatePages(invoke: Invoke, input: string, pages: Iterable<number>, degrees: 90 | 180 | 270): Promise<any> {
  const spec = pagesSpec(pages);
  return invoke("pdf.pages.rotate", spec ? { input, degrees, pages: spec } : { input, degrees });
}

export async function pdfPageCount(invoke: Invoke, input: string): Promise<number> {
  const info = await invoke("pdf.info", { input });
  const n = Number(info?.pages);
  return Number.isInteger(n) && n > 0 ? n : 0;
}

/** Küçük resim için düşük çözünürlük (defterin alt sınırı 36) ve önizlemenin uzun kenarı. */
export const THUMB_DPI = 36;
export const THUMB_EDGE = 160;
/** Bir `pdf.render` çağrısındaki sayfa sayısı: şerit parça parça dolar. */
export const THUMB_BATCH = 12;

function rendered(page: number, item: any): RenderedPage {
  const img = item?.image ?? {};
  const skipped = str(item?.inline_skipped);
  return { page, path: str(img.path), width: num(img.width), height: num(img.height), mime: str(img.mime), dataUrl: dataUrlOf(item?.data_url), error: skipped };
}

function failed(page: number, cause: unknown): RenderedPage {
  const code = (cause as { code?: string })?.code ?? "unknown";
  return { page, path: null, width: null, height: null, mime: null, dataUrl: null, error: String(code) };
}

export async function renderPage(invoke: Invoke, input: string, page: number): Promise<RenderedPage> {
  try {
    return rendered(page, await invoke("pdf.render", { input, page, dpi: THUMB_DPI, format: "png", inline: true, inline_max_edge: THUMB_EDGE }));
  } catch (cause) {
    return failed(page, cause);
  }
}

/** `from`..`to` sayfalarının küçük resimleri tek `pdf.render` çağrısıyla (`pages` aralığı, `inline`). */
export async function renderPages(invoke: Invoke, input: string, from: number, to: number): Promise<RenderedPage[]> {
  const want = Array.from({ length: Math.max(0, to - from + 1) }, (_, i) => from + i);
  try {
    const r = await invoke("pdf.render", { input, pages: from === to ? String(from) : `${from}-${to}`, dpi: THUMB_DPI, format: "png", inline: true, inline_max_edge: THUMB_EDGE });
    const list: any[] = Array.isArray(r?.pages) ? r.pages : [];
    return want.map((page) => {
      const item = list.find((x) => Number(x?.page) === page);
      return item ? rendered(page, item) : failed(page, { code: "missing" });
    });
  } catch (cause) {
    return want.map((page) => failed(page, cause));
  }
}

// ---------------------------------------------------------------------------------------------
// Maske: fırça izleri girdi boyutunda ikili bir ızgaraya yazılır, gri tonlu PNG olur
// (255 = beyaz = değişir, 0 = siyah = korunur). Tuvalin kendi toDataURL'si kenar yumuşatma
// yaptığı için kullanılmaz; kodlayıcı saf olduğu için sınamada tuval gerekmez.
// ---------------------------------------------------------------------------------------------

export interface Mask {
  width: number;
  height: number;
  /** Satır satır, piksel başına 0 ya da 255. */
  data: Uint8Array;
}

export function newMask(width: number, height: number): Mask {
  const w = Math.max(1, Math.min(8192, Math.round(width)));
  const h = Math.max(1, Math.min(8192, Math.round(height)));
  return { width: w, height: h, data: new Uint8Array(w * h) };
}

/** (x, y) merkezli, `radius` yarıçaplı daireyi boyar (`erase` ise siler). Görsel piksel biriminde. */
export function paint(mask: Mask, x: number, y: number, radius: number, erase = false): void {
  const r = Math.max(0.5, radius);
  const v = erase ? 0 : 255;
  const x0 = Math.max(0, Math.floor(x - r));
  const x1 = Math.min(mask.width - 1, Math.ceil(x + r));
  const y0 = Math.max(0, Math.floor(y - r));
  const y1 = Math.min(mask.height - 1, Math.ceil(y + r));
  for (let py = y0; py <= y1; py++) {
    for (let px = x0; px <= x1; px++) {
      const dx = px + 0.5 - x;
      const dy = py + 0.5 - y;
      if (dx * dx + dy * dy <= r * r) mask.data[py * mask.width + px] = v;
    }
  }
}

/** İki nokta arasını fırçayla doldurur (fare hızlı gidince boşluk kalmasın). */
export function stroke(mask: Mask, from: { x: number; y: number }, to: { x: number; y: number }, radius: number, erase = false): void {
  const dist = Math.hypot(to.x - from.x, to.y - from.y);
  const n = Math.max(1, Math.ceil(dist / Math.max(1, radius / 2)));
  for (let i = 0; i <= n; i++) paint(mask, from.x + ((to.x - from.x) * i) / n, from.y + ((to.y - from.y) * i) / n, radius, erase);
}

export function painted(mask: Mask): number {
  let n = 0;
  for (const v of mask.data) if (v) n++;
  return n;
}

const CRC_TABLE = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (const b of bytes) c = CRC_TABLE[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function adler32(bytes: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (const x of bytes) {
    a = (a + x) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}

function u32(n: number): number[] {
  return [(n >>> 24) & 0xff, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff];
}

function chunk(type: string, body: Uint8Array): Uint8Array {
  const head = new Uint8Array([...u32(body.length), ...[...type].map((c) => c.charCodeAt(0))]);
  const crcInput = new Uint8Array(4 + body.length);
  crcInput.set(head.subarray(4));
  crcInput.set(body, 4);
  const out = new Uint8Array(12 + body.length);
  out.set(head);
  out.set(body, 8);
  out.set(u32(crc32(crcInput)), 8 + body.length);
  return out;
}

/** Saklı (sıkıştırmasız) deflate blokları içinde zlib akışı. */
function zlibStored(raw: Uint8Array): Uint8Array {
  const parts: number[] = [0x78, 0x01];
  const MAX = 65535;
  let i = 0;
  do {
    const len = Math.min(MAX, raw.length - i);
    const last = i + len >= raw.length ? 1 : 0;
    parts.push(last, len & 0xff, len >>> 8, ~len & 0xff, (~len >>> 8) & 0xff);
    for (let k = 0; k < len; k++) parts.push(raw[i + k]);
    i += len;
  } while (i < raw.length);
  parts.push(...u32(adler32(raw)));
  return new Uint8Array(parts);
}

/** Maskeyi 8 bit gri tonlu PNG baytlarına çevirir. */
export function maskPng(mask: Mask): Uint8Array {
  const raw = new Uint8Array((mask.width + 1) * mask.height);
  for (let y = 0; y < mask.height; y++) {
    raw[y * (mask.width + 1)] = 0; // süzgeç yok
    raw.set(mask.data.subarray(y * mask.width, (y + 1) * mask.width), y * (mask.width + 1) + 1);
  }
  const ihdr = new Uint8Array([...u32(mask.width), ...u32(mask.height), 8, 0, 0, 0, 0]);
  const parts = [new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), chunk("IHDR", ihdr), chunk("IDAT", zlibStored(raw)), chunk("IEND", new Uint8Array())];
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}

/** image.edit `mask` alanına giden veri adresi. Boş maske gönderilmez (null). */
export function maskDataUrl(mask: Mask | null): string | null {
  if (!mask || painted(mask) === 0) return null;
  return `data:image/png;base64,${bytesToBase64(maskPng(mask))}`;
}
