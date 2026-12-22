import { useCallback, useEffect, useRef, useState, type DragEvent, type PointerEvent } from "react";
import { core, CoreCallError, errorCode, invoke } from "../core";
import { useFeatureOn } from "../features";
import { useT, type Translate } from "../i18n";
import { formatBytes } from "../local-models";
import { addDropTarget } from "../terminal-drop";
import {
  applyImageDone,
  applyImageProgress,
  cancelJob,
  deletePages,
  downloadState,
  imageModels,
  isImage,
  isPdf,
  jobPercent,
  jobStatus,
  maskDataUrl,
  needsPreview,
  panelEditDraft,
  newMask,
  pagesSpec,
  painted,
  pdfPageCount,
  pickDropped,
  previewImage,
  THUMB_BATCH,
  renderPages,
  rotatePages,
  startEdit,
  stroke,
  type ImageJob,
  type Invoke,
  type Mask,
  type MediaModel,
  type MediaModels,
  type RenderedPage,
} from "../media";

const call: Invoke = invoke;

function failText(t: Translate, cause: unknown): string {
  return cause instanceof CoreCallError && cause.message ? cause.message : t("media.failed", { code: errorCode(cause) });
}

/** İlerleme çubuğu, durum yazısı ve iptal düğmesi. */
export function JobBar({ t, job, onCancel }: { t: Translate; job: ImageJob; onCancel: () => void }) {
  const percent = jobPercent(job);
  return (
    <div className="media-job" data-job-state={job.state} data-job-id={job.job_id}>
      {job.state === "running" && (
        <>
          <progress className="media-progress" max={100} value={percent ?? undefined} aria-label={t("media.job.progress", { percent: percent ?? 0 })} />
          <p className="local-line">
            {percent !== null ? t("media.job.progress", { percent }) : t("media.job.running")}
            {job.step !== null && job.steps ? ` · ${t("media.job.step", { step: job.step, steps: job.steps })}` : ""}
          </p>
          <div className="local-actions">
            <button className="button" data-act="cancel" onClick={onCancel}>
              {t("media.job.cancel")}
            </button>
          </div>
        </>
      )}
      {job.state === "done" && <p className="local-line">{t("media.job.done")}</p>}
      {job.state === "cancelled" && <p className="local-line">{t("media.job.cancelled")}</p>}
      {job.state === "error" && (
        <p className="inline-error" role="alert">
          {t("media.job.error", { error: job.error ?? "–" })}
        </p>
      )}
    </div>
  );
}

/** Önce/sonra yan yana. Önce: yolla seçilen görselde `image.preview`, tarayıcıya bırakılan dosyada object URL. Sonra: işin `data_url`'ü
 *  (`inline: true` ile başlatılan iş bitince `image.job.status {job_id}` verir); yoksa sonucun yolu. */
export function BeforeAfter({ t, preview, job }: { t: Translate; preview: string | null; job: ImageJob | null }) {
  const done = job?.state === "done";
  return (
    <div className="media-compare" data-compare>
      <figure className="media-pane" data-pane="before">
        <figcaption>{t("media.before")}</figcaption>
        {preview ? <img src={preview} alt={t("media.before")} data-before-img /> : <p className="local-line">{t("media.preview_none")}</p>}
      </figure>
      <figure className="media-pane" data-pane="after">
        <figcaption>{t("media.after")}</figcaption>
        {done && job?.dataUrl && <img src={job.dataUrl} alt={t("media.after")} data-after-img />}
        {done && !job?.dataUrl && job?.inlineSkipped && <p className="local-line">{t("media.after_skipped", { why: job.inlineSkipped })}</p>}
        {job?.output && done ? (
          <p className="local-line mono" data-after-path>
            {t("media.after_path", { path: job.output })}
            {job.sha256 ? ` · sha256 ${job.sha256.slice(0, 12)}` : ""}
          </p>
        ) : (
          <p className="local-line">{t("media.after_wait")}</p>
        )}
      </figure>
    </div>
  );
}

/** Maske fırçası: görsel boyutunda tuval; izler ikili ızgaraya yazılır. */
export function MaskBrush({ t, mask, onMask, background }: { t: Translate; mask: Mask; onMask: (mask: Mask) => void; background: string | null }) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const last = useRef<{ x: number; y: number } | null>(null);
  const [size, setSize] = useState(24);
  const [erase, setErase] = useState(false);
  const [count, setCount] = useState(painted(mask));

  const redraw = useCallback(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const img = ctx.createImageData(mask.width, mask.height);
    for (let i = 0; i < mask.data.length; i++) {
      const on = mask.data[i] > 0;
      img.data[i * 4] = 255;
      img.data[i * 4 + 1] = 255;
      img.data[i * 4 + 2] = 255;
      img.data[i * 4 + 3] = on ? 170 : 0;
    }
    ctx.putImageData(img, 0, 0);
    setCount(painted(mask));
  }, [mask]);

  useEffect(redraw, [redraw]);

  const at = (event: PointerEvent<HTMLCanvasElement>) => {
    const box = event.currentTarget.getBoundingClientRect();
    return { x: ((event.clientX - box.left) / Math.max(1, box.width)) * mask.width, y: ((event.clientY - box.top) / Math.max(1, box.height)) * mask.height };
  };
  const draw = (event: PointerEvent<HTMLCanvasElement>) => {
    const point = at(event);
    stroke(mask, last.current ?? point, point, size / 2, erase);
    last.current = point;
    redraw();
  };

  return (
    <section className="local-section" aria-labelledby="media-mask-heading" data-mask>
      <h2 id="media-mask-heading">{t("media.mask.heading")}</h2>
      <p className="local-line">{t("media.mask.help")}</p>
      <div className="media-mask-stage" style={background ? { backgroundImage: `url(${background})` } : undefined}>
        <canvas
          ref={canvasRef}
          width={mask.width}
          height={mask.height}
          className="media-mask-canvas"
          onPointerDown={(event) => {
            event.currentTarget.setPointerCapture?.(event.pointerId);
            last.current = null;
            draw(event);
          }}
          onPointerMove={(event) => {
            if (event.buttons & 1) draw(event);
          }}
          onPointerUp={() => {
            last.current = null;
            onMask(mask);
          }}
        />
      </div>
      <div className="local-actions">
        <button className={erase ? "button" : "button primary"} onClick={() => setErase(false)}>
          {t("media.mask.brush")}
        </button>
        <button className={erase ? "button primary" : "button"} onClick={() => setErase(true)}>
          {t("media.mask.erase")}
        </button>
        <button
          className="button"
          onClick={() => {
            mask.data.fill(0);
            redraw();
            onMask(mask);
          }}
        >
          {t("media.mask.clear")}
        </button>
        <label className="field media-inline">
          <span>{t("media.mask.size")}</span>
          <input type="range" min={2} max={200} value={size} onChange={(event) => setSize(Number(event.target.value))} />
        </label>
      </div>
      <p className="local-line" data-mask-count={count}>
        {t("media.mask.painted", { count })}
      </p>
    </section>
  );
}

/** Model listesi: ad, boyut, lisans ve lisans uyarısı, indirme durumu. */
export function ModelList({ t, models, active }: { t: Translate; models: MediaModel[]; active: string | null }) {
  return (
    <section className="local-section" aria-labelledby="media-models-heading" data-media-models>
      <h2 id="media-models-heading">{t("media.models.heading")}</h2>
      {models.length === 0 && <p className="muted">{t("media.models.none")}</p>}
      {models.map((model) => {
        const state = downloadState(model);
        return (
          <div className="local-block" key={model.id} data-model={model.id} data-download={state}>
            <p>
              {model.title || model.id}
              {(model.active || model.id === active) && <span className="media-tag"> · {t("media.models.active")}</span>}
            </p>
            <p className="local-line">
              {formatBytes(model.bytes ?? null)} · {t(`media.models.${state}`)}
              {model.license ? ` · ${t("media.models.license", { license: model.license })}` : ""}
            </p>
            {model.license_warning && <p className="local-line media-warn">{t("media.models.license_warning")}</p>}
          </div>
        );
      })}
    </section>
  );
}

interface PdfProps {
  t: Translate;
  pages: RenderedPage[];
  count: number;
  selected: Set<number>;
  busy: boolean;
  result: { path: string; pages: number } | null;
  onToggle: (page: number) => void;
  onDelete: () => void;
  onRotate: () => void;
}

/** PDF sayfaları: küçük resim şeridi (`pdf.render {pages, inline}`); küçük resme tıklamak sayfayı seçer,
 *  silme ve döndürme seçili sayfalara gider. */
export function PdfPages({ t, pages, count, selected, busy, result, onToggle, onDelete, onRotate }: PdfProps) {
  const spec = pagesSpec(selected);
  return (
    <section className="local-section" aria-labelledby="media-pdf-heading" data-pdf-pages={count}>
      <h2 id="media-pdf-heading">{t("media.pdf.heading")}</h2>
      <p className="local-line">{t("media.pdf.pages", { count })}</p>
      <div className="media-thumbs">
        {Array.from({ length: count }, (_, i) => i + 1).map((page) => {
          const r = pages.find((item) => item.page === page);
          const on = selected.has(page);
          return (
            <label key={page} className={on ? "media-thumb selected" : "media-thumb"} data-page={page} title={r?.path ?? undefined}>
              {r?.dataUrl ? <img src={r.dataUrl} alt={t("media.pdf.page", { page })} /> : <span className="media-thumb-empty">{r?.error ?? (r ? t("media.pdf.thumb_none") : "…")}</span>}
              <span>
                <input type="checkbox" checked={on} onChange={() => onToggle(page)} aria-label={`${t("media.pdf.select")} ${t("media.pdf.page", { page })}`} />
                {t("media.pdf.page", { page })}
              </span>
            </label>
          );
        })}
      </div>
      {spec && <p className="local-line">{t("media.pdf.selected", { pages: spec })}</p>}
      <div className="local-actions">
        <button className="button primary" data-act="delete-pages" disabled={busy || selected.size === 0 || selected.size >= count} onClick={onDelete}>
          {t("media.pdf.delete")}
        </button>
        <button className="button" data-act="rotate-pages" disabled={busy || selected.size === 0} onClick={onRotate}>
          {t("media.pdf.rotate")}
        </button>
      </div>
      {result && (
        <p className="local-line mono" data-pdf-result data-result-pages={result.pages}>
          {t("media.pdf.result", { path: result.path, count: result.pages })}
        </p>
      )}
    </section>
  );
}

/** "Görsel ve PDF" ekranı: yalnız `media` açıkken vardır; olayla sürülür. */
export default function MediaPage({ epoch }: { epoch: number }) {
  const t = useT();
  const on = useFeatureOn("media");
  const [path, setPath] = useState("");
  const [preview, setPreview] = useState<string | null>(null);
  const [note, setNote] = useState("");
  const [prompt, setPrompt] = useState("");
  const [model, setModel] = useState("");
  const [models, setModels] = useState<MediaModels | null>(null);
  const [mask, setMask] = useState<Mask>(() => newMask(512, 512));
  const [job, setJob] = useState<ImageJob | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [pdfCount, setPdfCount] = useState(0);
  const [pdfPages, setPdfPages] = useState<RenderedPage[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [pdfResult, setPdfResult] = useState<{ path: string; pages: number } | null>(null);
  const dropRef = useRef<HTMLDivElement | null>(null);
  const jobRef = useRef<ImageJob | null>(null);
  jobRef.current = job;
  const previewAsked = useRef<string | null>(null);
  // "Önce" resmi hangi yol için okundu: aynı yolda yeniden okunmaz (çizilen maske silinmesin), geç gelen cevap atılır.
  const beforeFor = useRef("");

  const loadModels = useCallback(() => {
    call("image.models.list", {})
      .then((r) => setModels((r ?? null) as MediaModels | null))
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    if (epoch > 0 && on) loadModels();
  }, [epoch, on, loadModels]);

  // İlerleme ve bitiş olayları; indirme işleri de aynı olayla gelir, iş kimliğiyle süzülür.
  useEffect(() => {
    if (!on) return;
    const client = core();
    if (!client) return;
    return client.onEvent((event) => {
      const data = event.data ?? {};
      if (event.kind === "media.job.progress" || event.kind === "image.job.progress") setJob((current) => applyImageProgress(current, data));
      else if (event.kind === "media.job.done") {
        setJob((current) => applyImageDone(current, data));
        if (data.kind === "pull") loadModels();
      } else if (event.kind === "media.changed" && data.cause === "models") loadModels();
    });
  }, [on, loadModels]);

  // Bitiş olayı önizlemeyi taşımaz (olay hafif kalır): kendi işimiz bitince durum bir kez sorulur.
  useEffect(() => {
    if (!job || !needsPreview(job, previewAsked.current)) return;
    previewAsked.current = job.job_id;
    jobStatus(call, job.job_id)
      .then((now) => setJob((current) => applyImageDone(current, now)))
      .catch(() => undefined);
  }, [job]);

  const openPdf = useCallback(async (input: string) => {
    setPdfCount(0);
    setPdfPages([]);
    setSelected(new Set());
    setPdfResult(null);
    try {
      const count = await pdfPageCount(call, input);
      setPdfCount(count);
      for (let from = 1; from <= count; from += THUMB_BATCH) {
        const got = await renderPages(call, input, from, Math.min(count, from + THUMB_BATCH - 1));
        setPdfPages((list) => [...list.filter((item) => !got.some((g) => g.page === item.page)), ...got]);
      }
    } catch (cause) {
      setError(failText(t, cause));
    }
  }, [t]);

  const openImage = useCallback(async (input: string) => {
    if (beforeFor.current === input) return;
    beforeFor.current = input;
    setPreview(null);
    try {
      const got = await previewImage(call, input);
      if (beforeFor.current !== input) return;
      setPreview(got.dataUrl);
      setNote("");
      if (got.width > 0 && got.height > 0) setMask(newMask(got.width, got.height));
    } catch (cause) {
      if (beforeFor.current !== input) return;
      beforeFor.current = "";
      setError(failText(t, cause));
    }
  }, [t]);

  const choose = useCallback(
    (next: string) => {
      const value = next.trim();
      setPath(value);
      setError("");
      setJob(null);
      if (isPdf(value)) void openPdf(value);
      else {
        setPdfCount(0);
        setPdfPages([]);
      }
      if (isImage(value)) void openImage(value);
      else if (beforeFor.current) {
        beforeFor.current = "";
        setPreview(null);
      }
    },
    [openPdf, openImage],
  );

  // Masaüstü penceresinin sürükleme girişi: gerçek yollar gelir.
  useEffect(() => {
    if (!on) return;
    return addDropTarget((paths, x, y) => {
      const box = dropRef.current?.getBoundingClientRect();
      const inside = box ? Number.isNaN(x) || (x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) : false;
      const picked = pickDropped(paths);
      if (!inside || !picked) return false;
      setPreview(null);
      setNote("");
      choose(picked);
      return true;
    });
  }, [on, choose]);

  if (!on) return null;

  // Tarayıcı sürüklemesi: yol gelmez; görselin önizlemesi ve boyutu alınır.
  const browserDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    const file = event.dataTransfer?.files?.[0];
    if (!file) return;
    if (!/^image\//.test(file.type) && !/\.pdf$/i.test(file.name)) {
      setNote(t("media.file.unknown"));
      return;
    }
    setNote(t("media.file.no_path"));
    if (/^image\//.test(file.type)) {
      const url = URL.createObjectURL(file);
      beforeFor.current = "";
      setPreview(url);
      const img = new Image();
      img.onload = () => setMask(newMask(img.naturalWidth, img.naturalHeight));
      img.src = url;
    }
  };

  async function run(task: () => Promise<void>) {
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (cause) {
      setError(failText(t, cause));
    } finally {
      setBusy(false);
    }
  }

  const imageList = imageModels(models);
  const active = models?.active || null;
  const kind = isPdf(path) ? "pdf" : isImage(path) ? "image" : path ? "other" : "none";

  return (
    <div className="local-page" data-media-page>
      <div className="local-body">
        <h1>{t("media.heading")}</h1>
        {error && (
          <p className="inline-error" role="alert" data-media-error>
            {error}
          </p>
        )}
        <section className="local-section" aria-labelledby="media-file-heading">
          <h2 id="media-file-heading">{t("media.file.heading")}</h2>
          <div ref={dropRef} className="media-drop" data-media-drop onDragOver={(event) => event.preventDefault()} onDrop={browserDrop}>
            <p className="local-line">{t("media.file.drop")}</p>
            <label className="field">
              <span>{t("media.file.path")}</span>
              <input
                id="media-path"
                className="text-input mono"
                value={path}
                placeholder="C:/Users/.../resim.png"
                onChange={(event) => setPath(event.target.value)}
                onBlur={(event) => choose(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") choose((event.target as HTMLInputElement).value);
                }}
              />
            </label>
            {note && <p className="local-line">{note}</p>}
            {kind === "other" && <p className="local-line">{t("media.file.unknown")}</p>}
          </div>
        </section>

        {kind !== "pdf" && (
          <>
            <section className="local-section" aria-labelledby="media-edit-heading">
              <h2 id="media-edit-heading">{t("media.edit.heading")}</h2>
              <p className="local-line">{t("media.edit.local")}</p>
              <label className="field">
                <span>{t("media.edit.prompt")}</span>
                <textarea id="media-prompt" className="text-input" rows={3} value={prompt} onChange={(event) => setPrompt(event.target.value)} />
              </label>
              <label className="field">
                <span>{t("media.edit.model")}</span>
                <select className="text-input" value={model} onChange={(event) => setModel(event.target.value)}>
                  <option value="">{t("media.edit.model_active", { model: active ?? "–" })}</option>
                  {imageList.map((item) => (
                    <option key={item.id} value={item.id}>
                      {item.title || item.id}
                    </option>
                  ))}
                </select>
              </label>
              <div className="local-actions">
                <button
                  className="button primary"
                  data-act="edit"
                  disabled={busy || kind !== "image" || prompt.trim() === "" || job?.state === "running"}
                  onClick={() =>
                    run(async () => {
                      const started = await startEdit(call, panelEditDraft(path, prompt, maskDataUrl(mask), model));
                      setJob(started);
                      // Olay kaçmış olabilir (çok kısa iş): durum bir kez sorulur.
                      const now = await jobStatus(call, started.job_id).catch(() => null);
                      if (now) setJob((current) => applyImageDone(current, now));
                    })
                  }
                >
                  {t("media.edit.start")}
                </button>
              </div>
              {job && <JobBar t={t} job={job} onCancel={() => run(async () => {
                const r = await cancelJob(call, job.job_id);
                setJob((current) => applyImageDone(current, { job_id: job.job_id, state: r?.state ?? "cancelled" }));
              })} />}
              <BeforeAfter t={t} preview={preview} job={job} />
            </section>
            <MaskBrush t={t} mask={mask} onMask={(next) => setMask(next)} background={preview} />
            <div className="local-actions">
              <label className="field media-inline">
                <span>{t("media.mask.width")}</span>
                <input type="number" className="text-input" min={1} max={8192} value={mask.width} onChange={(event) => setMask(newMask(Number(event.target.value) || 1, mask.height))} />
              </label>
              <label className="field media-inline">
                <span>{t("media.mask.height")}</span>
                <input type="number" className="text-input" min={1} max={8192} value={mask.height} onChange={(event) => setMask(newMask(mask.width, Number(event.target.value) || 1))} />
              </label>
            </div>
          </>
        )}

        {kind === "pdf" && (
          pdfCount > 0 ? (
            <PdfPages
              t={t}
              pages={pdfPages}
              count={pdfCount}
              selected={selected}
              busy={busy}
              result={pdfResult}
              onToggle={(page) =>
                setSelected((current) => {
                  const next = new Set(current);
                  if (next.has(page)) next.delete(page);
                  else next.add(page);
                  return next;
                })
              }
              onDelete={() =>
                run(async () => {
                  const r = await deletePages(call, path, selected);
                  setPdfResult({ path: String(r?.output ?? ""), pages: Number(r?.pages ?? 0) });
                })
              }
              onRotate={() =>
                run(async () => {
                  const r = await rotatePages(call, path, selected, 90);
                  setPdfResult({ path: String(r?.output ?? ""), pages: Number(r?.pages ?? 0) });
                })
              }
            />
          ) : (
            <p className="muted">{t("media.pdf.loading")}</p>
          )
        )}

        <ModelList t={t} models={imageList} active={active} />
      </div>
    </div>
  );
}
