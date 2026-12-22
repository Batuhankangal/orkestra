// Zamanlanmış işler ekranı (INT-008): schedule.* cevaplarının türleri ve ekranın saf yardımcıları
// (durum anahtarı, zaman metni, form → komut parametresi). Bu dosyada çekirdek çağrısı yoktur.

import type { TextKey } from "./i18n";

export type JobKind = "agent" | "command";
export type TimeKind = "at" | "every_minutes" | "cron";

export interface ScheduleJob {
  job_id: string;
  name: string;
  kind: JobKind;
  spec: Record<string, unknown>;
  time: { kind: TimeKind; value: string };
  enabled: boolean;
  next_run: string | null;
  next_run_local: string | null;
  last_status: string | null;
  running: boolean;
  created_by: string;
  creator_kind: "user" | "agent";
  level: string;
}

export interface ScheduleRun {
  run_id: string;
  job_id: string;
  job_name: string;
  started_at: string | null;
  started_at_local: string | null;
  finished_at: string | null;
  finished_at_local: string | null;
  state: string;
  error: string | null;
  level: string;
  terminal_id: number | null;
  trigger: string;
}

/** Çekirdeğin koşu durum kodları (Türkçe, defter metninde de böyle yazılı) → metin anahtarı. */
const STATE_KEYS: Record<string, TextKey> = {
  "koşuyor": "schedule.state.running",
  "tamam": "schedule.state.done",
  "hata": "schedule.state.error",
  "atlandı": "schedule.state.skipped",
  "onay-süresi-doldu": "schedule.state.approval_timeout",
  "reddedildi": "schedule.state.denied",
  "iptal": "schedule.state.cancelled",
};

export function stateKey(state: string | null | undefined): TextKey {
  return (state && STATE_KEYS[state]) || "schedule.state.unknown";
}

const TRIGGER_KEYS: Record<string, TextKey> = {
  zaman: "schedule.trigger.time",
  elle: "schedule.trigger.manual",
  "kaçan": "schedule.trigger.missed",
};

export function triggerKey(trigger: string): TextKey {
  return TRIGGER_KEYS[trigger] ?? "schedule.trigger.time";
}

export function timeKindKey(kind: TimeKind): TextKey {
  return kind === "at" ? "schedule.time.at" : kind === "every_minutes" ? "schedule.time.every" : "schedule.time.cron";
}

/** Bir işin zamanı, tek satır metin: "her 10 dakikada", "2026-12-21 09:30", "cron 30 8 * * 1-5". */
export function timeText(t: (key: TextKey, vars?: Record<string, string | number>) => string, time: ScheduleJob["time"]): string {
  return t(timeKindKey(time.kind), { value: time.value });
}

/** Ekleme ve düzenleme formunun alanları (hepsi metin; boş alan gönderilmez). */
export interface JobForm {
  job_id: string | null;
  name: string;
  kind: JobKind;
  command: string;
  params: string;
  program: string;
  model: string;
  effort: string;
  project_id: string;
  cwd: string;
  prompt: string;
  timeKind: TimeKind;
  timeValue: string;
}

export function emptyForm(): JobForm {
  return { job_id: null, name: "", kind: "command", command: "", params: "", program: "", model: "", effort: "", project_id: "", cwd: "", prompt: "", timeKind: "every_minutes", timeValue: "" };
}

const str = (v: unknown): string => (typeof v === "string" ? v : "");

export function formFromJob(job: ScheduleJob): JobForm {
  const s = job.spec ?? {};
  const params = s.params && typeof s.params === "object" ? JSON.stringify(s.params) : "";
  return {
    job_id: job.job_id,
    name: job.name,
    kind: job.kind,
    command: str(s.command),
    params,
    program: str(s.program),
    model: str(s.model),
    effort: str(s.effort),
    project_id: str(s.project_id),
    cwd: str(s.cwd),
    prompt: str(s.prompt),
    timeKind: job.time.kind,
    timeValue: job.time.value,
  };
}

export type BuildResult = { ok: true; params: Record<string, unknown> } | { ok: false; error: TextKey };

/** Formdan `schedule.add` / `schedule.update` parametresi. Hata anahtarı kullanıcıya gösterilir. */
export function buildParams(form: JobForm): BuildResult {
  const name = form.name.trim();
  if (!name) return { ok: false, error: "schedule.error.name" };
  const params: Record<string, unknown> = { name, kind: form.kind };
  if (form.kind === "command") {
    const command = form.command.trim();
    if (!command) return { ok: false, error: "schedule.error.command" };
    params.command = command;
    const raw = form.params.trim();
    if (raw) {
      try {
        const parsed = JSON.parse(raw);
        if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) return { ok: false, error: "schedule.error.params" };
        params.params = parsed;
      } catch {
        return { ok: false, error: "schedule.error.params" };
      }
    } else {
      params.params = {};
    }
  } else {
    if (!form.prompt.trim()) return { ok: false, error: "schedule.error.prompt" };
    params.prompt = form.prompt;
    for (const key of ["program", "model", "effort", "project_id", "cwd"] as const) {
      if (form[key].trim()) params[key] = form[key].trim();
    }
  }
  const value = form.timeValue.trim();
  if (!value) return { ok: false, error: "schedule.error.time" };
  if (form.timeKind === "every_minutes") {
    if (!/^\d+$/.test(value) || Number(value) < 1) return { ok: false, error: "schedule.error.every" };
    params.every_minutes = Number(value);
  } else if (form.timeKind === "at") {
    params.at = value;
  } else {
    params.cron = value;
  }
  return { ok: true, params };
}

/** Çekirdek olayı bir işin ya da koşunun değiştiğini söylüyor mu (ekran yeniden yükler). */
export function isScheduleEvent(kind: string): boolean {
  return kind === "schedule.changed" || kind === "schedule.run_started" || kind === "schedule.run_finished" || kind === "schedule.deferred";
}
