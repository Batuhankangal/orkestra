import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

vi.mock("./core", () => ({
  invoke: vi.fn(async () => ({})),
  core: () => null,
  CoreCallError: class extends Error {},
  errorCode: (cause: unknown) => String((cause as { code?: string })?.code ?? "unknown"),
}));

import { FeaturesProvider } from "./features";
import { translator } from "./i18n";
import { HistoryView, JobFormView, JobRow } from "./components/SchedulePanel";
import SchedulePage from "./components/SchedulePanel";
import ScheduledMark from "./components/ScheduledMark";
import { buildParams, emptyForm, formFromJob, isScheduleEvent, stateKey, timeText, type JobForm, type ScheduleJob, type ScheduleRun } from "./schedule";
import tr from "./texts/tr.json";
import type { Feature } from "./types";

const t = translator("tr");
const en = translator("en");

const job: ScheduleJob = {
  job_id: "s-1a2b3c4d", name: "Sabah özeti", kind: "command", spec: { command: "app.info", params: { a: 1 } },
  time: { kind: "cron", value: "30 8 * * 1-5" }, enabled: true, next_run: "2026-12-21T05:30:00.000Z", next_run_local: "2026-12-21T08:30:00.000+03:00",
  last_status: "tamam", running: false, created_by: "agent:4", creator_kind: "agent", level: "sorar",
};
const run: ScheduleRun = {
  run_id: "r-1", job_id: job.job_id, job_name: job.name, started_at: "x", started_at_local: "2026-12-21T08:30:00.100+03:00", finished_at: "y", finished_at_local: "2026-12-21T08:30:01.200+03:00",
  state: "atlandı", error: "önceki koşu sürüyor", level: "sorar", terminal_id: null, trigger: "zaman",
};
const noop = () => {};

describe("schedule helpers", () => {
  it("every state code the core writes has its own text and an unknown code has the fallback", () => {
    for (const code of ["koşuyor", "tamam", "hata", "atlandı", "onay-süresi-doldu", "reddedildi", "iptal"]) {
      expect(stateKey(code), code).not.toBe("schedule.state.unknown");
      expect(tr[stateKey(code)], code).toBeTruthy();
    }
    expect(stateKey("başka")).toBe("schedule.state.unknown");
    expect(stateKey(null)).toBe("schedule.state.unknown");
  });

  it("time text names each of the three forms", () => {
    expect(timeText(t, { kind: "every_minutes", value: "10" })).toBe("Her 10 dakikada bir");
    expect(timeText(t, { kind: "at", value: "2026-12-21 09:30" })).toBe("Tek sefer: 2026-12-21 09:30");
    expect(timeText(en, { kind: "cron", value: "30 8 * * 1-5" })).toBe("Cron: 30 8 * * 1-5");
  });

  it("buildParams makes the command a core accepts, one time field only", () => {
    const f: JobForm = { ...emptyForm(), name: " Durum ", command: "app.info", timeKind: "every_minutes", timeValue: "30" };
    expect(buildParams(f)).toEqual({ ok: true, params: { name: "Durum", kind: "command", command: "app.info", params: {}, every_minutes: 30 } });
    expect(buildParams({ ...f, params: '{"key":"a"}', timeKind: "cron", timeValue: "30 8 * * *" })).toEqual({
      ok: true, params: { name: "Durum", kind: "command", command: "app.info", params: { key: "a" }, cron: "30 8 * * *" },
    });
    const agent = buildParams({ ...emptyForm(), name: "Ajan", kind: "agent", prompt: "özetle", program: " claude ", model: "", timeKind: "at", timeValue: "2026-12-21 09:30" });
    expect(agent).toEqual({ ok: true, params: { name: "Ajan", kind: "agent", prompt: "özetle", program: "claude", at: "2026-12-21 09:30" } });
  });

  it("buildParams refuses each bad input with its own message key", () => {
    const f: JobForm = { ...emptyForm(), name: "x", command: "app.info", timeKind: "every_minutes", timeValue: "5" };
    expect(buildParams({ ...f, name: " " })).toEqual({ ok: false, error: "schedule.error.name" });
    expect(buildParams({ ...f, command: "" })).toEqual({ ok: false, error: "schedule.error.command" });
    expect(buildParams({ ...f, params: "{bozuk" })).toEqual({ ok: false, error: "schedule.error.params" });
    expect(buildParams({ ...f, params: "[1]" })).toEqual({ ok: false, error: "schedule.error.params" });
    expect(buildParams({ ...f, kind: "agent", prompt: "" })).toEqual({ ok: false, error: "schedule.error.prompt" });
    expect(buildParams({ ...f, timeValue: "" })).toEqual({ ok: false, error: "schedule.error.time" });
    expect(buildParams({ ...f, timeValue: "0" })).toEqual({ ok: false, error: "schedule.error.every" });
    expect(buildParams({ ...f, timeValue: "1.5" })).toEqual({ ok: false, error: "schedule.error.every" });
  });

  it("editing a job fills the form from its record", () => {
    const f = formFromJob(job);
    expect(f).toMatchObject({ job_id: "s-1a2b3c4d", name: "Sabah özeti", kind: "command", command: "app.info", params: '{"a":1}', timeKind: "cron", timeValue: "30 8 * * 1-5" });
  });

  it("only the four schedule events reload the screen", () => {
    for (const k of ["schedule.changed", "schedule.run_started", "schedule.run_finished", "schedule.deferred"]) expect(isScheduleEvent(k)).toBe(true);
    for (const k of ["settings.changed", "approval.requested", "schedule"]) expect(isScheduleEvent(k)).toBe(false);
  });
});

describe("schedule screen parts", () => {
  const row = (patch: Partial<ScheduleJob> = {}, confirming = false, lang = t) =>
    renderToStaticMarkup(createElement(JobRow, { t: lang, job: { ...job, ...patch }, confirming, busy: false, onToggle: noop, onRun: noop, onEdit: noop, onHistory: noop, onRemove: noop }));

  it("a job row shows name, time, next run, level, creator and the five buttons", () => {
    const html = row();
    expect(html).toContain("Sabah özeti");
    expect(html).toContain("Cron: 30 8 * * 1-5");
    expect(html).toContain("Sonraki koşu: 2026-12-21 08:30:00");
    expect(html).toContain("Son sonuç: tamam");
    expect(html).toContain("Seviye: sorar");
    expect(html).toContain("Ajan kurdu");
    for (const act of ["toggle", "run", "edit", "history", "remove"]) expect(html, act).toContain(`data-act="${act}"`);
    expect(html).toContain('data-enabled="true"');
    expect(html).toContain('aria-checked="true"');
  });

  it("a running job says so, a job with no next run says so, and the remove button asks twice", () => {
    expect(row({ running: true })).toContain("Koşuyor");
    expect(row({ next_run: null, next_run_local: null, enabled: false })).toContain("Sonraki koşu yok");
    expect(row({}, true)).toContain("Silmek için tekrar bas");
    expect(row({}, false)).not.toContain("Silmek için tekrar bas");
    expect(row({}, false, en)).toContain("Next run: 2026-12-21 08:30:00");
  });

  it("the form shows the fields of the chosen kind and the hint of the chosen time kind", () => {
    const view = (form: JobForm, error = "") => renderToStaticMarkup(createElement(JobFormView, { t, form, error, busy: false, onChange: noop, onSave: noop, onCancel: noop }));
    const command = view({ ...emptyForm(), kind: "command" });
    expect(command).toContain('id="schedule-command"');
    expect(command).not.toContain('id="schedule-prompt"');
    expect(command).toContain("Dakika sayısı, örnek: 30");
    const agent = view({ ...emptyForm(), kind: "agent", timeKind: "cron" });
    expect(agent).toContain('id="schedule-prompt"');
    expect(agent).not.toContain('id="schedule-command"');
    expect(agent).toContain("5 alan, örnek: 30 8 * * 1-5");
    expect(view(emptyForm(), "İşe bir ad ver.")).toContain('data-schedule-error');
    expect(view(emptyForm())).not.toContain("data-schedule-error");
  });

  it("history lists every run with its state, trigger and error text; an empty history says so", () => {
    const html = renderToStaticMarkup(createElement(HistoryView, { t, job, runs: [run, { ...run, run_id: "r-2", state: "tamam", error: null, trigger: "elle" }], onClose: noop }));
    expect(html).toContain('data-run-state="atlandı"');
    expect(html).toContain('data-run-state="tamam"');
    expect(html).toContain("önceki koşu sürüyor");
    expect(html).toContain("saati geldi");
    expect(html).toContain("elle");
    expect(renderToStaticMarkup(createElement(HistoryView, { t, job, runs: [], onClose: noop }))).toContain("Bu iş henüz koşmadı.");
  });

  it("the scheduled mark shows only on a node that has the field", () => {
    expect(renderToStaticMarkup(createElement(ScheduledMark, { t, node: { scheduled: { job_id: "s-1", name: "Sabah" } } }))).toContain("Zamanlanmış: Sabah");
    expect(renderToStaticMarkup(createElement(ScheduledMark, { t, node: {} }))).toBe("");
    expect(renderToStaticMarkup(createElement(ScheduledMark, { t, node: { scheduled: null } }))).toBe("");
  });

  it("the screen takes no space while the feature is off and shows while it is on", () => {
    const feature = (enabled: boolean): Feature => ({
      name: "schedule", title: "Zamanlanmış işler", summary: "", needs: "", enabled, switch: "schedule.enabled", commands: ["schedule.*"], settings: [], events: [], panels: ["schedule"],
      needs_second_program: false, available: true, unavailable_reason: null, enable_command: "orkestra feature enable schedule",
    });
    const page = (enabled: boolean) =>
      renderToStaticMarkup(createElement(FeaturesProvider, { value: { list: [feature(enabled)], loaded: true } }, createElement(SchedulePage, { epoch: 1 })));
    expect(page(false)).toBe("");
    expect(page(true)).toContain("data-schedule-page");
  });
});
