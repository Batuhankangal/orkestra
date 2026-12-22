import { useCallback, useEffect, useState } from "react";
import { core, CoreCallError, errorCode, invoke } from "../core";
import { useFeatureOn } from "../features";
import { useT, type Translate } from "../i18n";
import {
  buildParams,
  emptyForm,
  formFromJob,
  isScheduleEvent,
  stateKey,
  timeText,
  triggerKey,
  type JobForm,
  type JobKind,
  type ScheduleJob,
  type ScheduleRun,
  type TimeKind,
} from "../schedule";

const clock = (iso: string | null): string => (iso ? iso.replace("T", " ").replace(/\.\d+/, "").slice(0, 19) : "–");

/** One job: name, kind, time, state and its buttons. */
export function JobRow({
  t, job, confirming, busy, onToggle, onRun, onEdit, onHistory, onRemove,
}: {
  t: Translate;
  job: ScheduleJob;
  confirming: boolean;
  busy: boolean;
  onToggle: () => void;
  onRun: () => void;
  onEdit: () => void;
  onHistory: () => void;
  onRemove: () => void;
}) {
  return (
    <li className="local-row" data-job={job.job_id} data-enabled={job.enabled ? "true" : "false"} data-running={job.running ? "true" : "false"}>
      <div className="local-row-head">
        <span className="local-name wrap">{job.name}</span>
        <span className="local-line">{t(job.kind === "agent" ? "schedule.kind.agent" : "schedule.kind.command")}</span>
      </div>
      <p className="local-line">{timeText(t, job.time)}</p>
      <p className="local-line" data-next>
        {job.next_run_local ? t("schedule.next", { time: clock(job.next_run_local) }) : t("schedule.next_none")}
      </p>
      <p className="local-line" data-last>
        {job.running ? t("schedule.running") : job.last_status ? t("schedule.last", { state: t(stateKey(job.last_status)) }) : "–"}
        {" · "}
        {t("schedule.level", { level: job.level })}
        {" · "}
        {t(job.creator_kind === "agent" ? "schedule.by_agent" : "schedule.by_user")}
      </p>
      <div className="local-actions">
        <button className="button" role="switch" aria-checked={job.enabled} data-act="toggle" onClick={onToggle} disabled={busy}>
          {t("schedule.enabled")}: {job.enabled ? "✓" : "–"}
        </button>
        <button className="button" data-act="run" onClick={onRun} disabled={busy}>
          {t("schedule.run_now")}
        </button>
        <button className="button" data-act="edit" onClick={onEdit} disabled={busy}>
          {t("schedule.edit")}
        </button>
        <button className="button" data-act="history" onClick={onHistory} disabled={busy}>
          {t("schedule.history")}
        </button>
        <button className="button" data-act="remove" onClick={onRemove} disabled={busy}>
          {confirming ? t("schedule.remove_confirm") : t("schedule.remove")}
        </button>
      </div>
    </li>
  );
}

/** The add and edit form. Hints under the time field follow the chosen time kind. */
export function JobFormView({
  t, form, error, busy, onChange, onSave, onCancel,
}: {
  t: Translate;
  form: JobForm;
  error: string;
  busy: boolean;
  onChange: (patch: Partial<JobForm>) => void;
  onSave: () => void;
  onCancel: () => void;
}) {
  const text = (id: string, label: string, key: keyof JobForm, wide = false) => (
    <label className={wide ? "schedule-wide" : undefined} htmlFor={id}>
      {label}
      <input id={id} className="text-input" value={String(form[key] ?? "")} onChange={(e) => onChange({ [key]: e.target.value } as Partial<JobForm>)} />
    </label>
  );
  return (
    <form className="local-form" data-schedule-form onSubmit={(e) => { e.preventDefault(); onSave(); }}>
      {text("schedule-name", t("schedule.field.name"), "name", true)}
      <label htmlFor="schedule-kind">
        {t("schedule.field.kind")}
        <select id="schedule-kind" className="text-input" value={form.kind} onChange={(e) => onChange({ kind: e.target.value as JobKind })}>
          <option value="command">{t("schedule.kind.command")}</option>
          <option value="agent">{t("schedule.kind.agent")}</option>
        </select>
      </label>
      {form.kind === "command" ? (
        <>
          {text("schedule-command", t("schedule.field.command"), "command")}
          {text("schedule-params", t("schedule.field.params"), "params", true)}
        </>
      ) : (
        <>
          {text("schedule-program", t("schedule.field.program"), "program")}
          {text("schedule-model", t("schedule.field.model"), "model")}
          {text("schedule-effort", t("schedule.field.effort"), "effort")}
          {text("schedule-project", t("schedule.field.project"), "project_id")}
          {text("schedule-cwd", t("schedule.field.cwd"), "cwd", true)}
          <label className="schedule-wide" htmlFor="schedule-prompt">
            {t("schedule.field.prompt")}
            <textarea id="schedule-prompt" className="text-input" rows={3} value={form.prompt} onChange={(e) => onChange({ prompt: e.target.value })} />
          </label>
        </>
      )}
      <label htmlFor="schedule-time-kind">
        {t("schedule.field.time_kind")}
        <select id="schedule-time-kind" className="text-input" value={form.timeKind} onChange={(e) => onChange({ timeKind: e.target.value as TimeKind })}>
          <option value="every_minutes">{t("schedule.time.hint.every_minutes").split(",")[0]}</option>
          <option value="at">{t("schedule.time.hint.at").split(",")[0]}</option>
          <option value="cron">cron</option>
        </select>
      </label>
      {text("schedule-time-value", t("schedule.field.time_value"), "timeValue")}
      <p className="local-line schedule-wide">{t(`schedule.time.hint.${form.timeKind}` as const)}</p>
      {error && (
        <p className="inline-error schedule-wide" role="alert" data-schedule-error>
          {error}
        </p>
      )}
      <div className="local-actions">
        <button type="submit" className="button primary" data-schedule-save disabled={busy}>
          {t("schedule.save")}
        </button>
        <button type="button" className="button" onClick={onCancel} disabled={busy}>
          {t("schedule.cancel")}
        </button>
      </div>
    </form>
  );
}

/** The run history of one job (newest first): start, end, state, error text. */
export function HistoryView({ t, job, runs, onClose }: { t: Translate; job: ScheduleJob; runs: ScheduleRun[]; onClose: () => void }) {
  return (
    <section className="local-section" data-schedule-history={job.job_id} aria-label={t("schedule.history.heading", { name: job.name })}>
      <h2>{t("schedule.history.heading", { name: job.name })}</h2>
      {runs.length === 0 && <p className="muted">{t("schedule.history.empty")}</p>}
      <ul className="local-list">
        {runs.map((run) => (
          <li key={run.run_id} className="local-row" data-run={run.run_id} data-run-state={run.state}>
            <div className="local-row-head">
              <span className="local-name">{t(stateKey(run.state))}</span>
              <span className="local-line">{t(triggerKey(run.trigger))}</span>
            </div>
            <p className="local-line">{t("schedule.history.started", { time: clock(run.started_at_local) })}</p>
            {run.finished_at_local && <p className="local-line">{t("schedule.history.finished", { time: clock(run.finished_at_local) })}</p>}
            {run.error && <p className="local-line local-warn wrap">{run.error}</p>}
          </li>
        ))}
      </ul>
      <div className="local-actions">
        <button className="button" onClick={onClose}>
          {t("schedule.history.close")}
        </button>
      </div>
    </section>
  );
}

/** The "Scheduled jobs" screen: list, add, edit, run now, history. Driven by core events; it never polls. */
export default function SchedulePage({ epoch }: { epoch: number }) {
  const t = useT();
  const on = useFeatureOn("schedule");
  const [jobs, setJobs] = useState<ScheduleJob[] | null>(null);
  const [form, setForm] = useState<JobForm | null>(null);
  const [formError, setFormError] = useState("");
  const [historyOf, setHistoryOf] = useState<string | null>(null);
  const [runs, setRuns] = useState<ScheduleRun[]>([]);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const loadJobs = useCallback(() => {
    invoke("schedule.list", {})
      .then((result) => setJobs((result?.jobs ?? []) as ScheduleJob[]))
      .catch((cause) => setError(t("schedule.failed", { code: errorCode(cause) })));
  }, [t]);
  const loadRuns = useCallback((jobId: string) => {
    invoke("schedule.history", { job_id: jobId, limit: 50 })
      .then((result) => setRuns((result?.runs ?? []) as ScheduleRun[]))
      .catch((cause) => setError(t("schedule.failed", { code: errorCode(cause) })));
  }, [t]);

  useEffect(() => {
    if (epoch > 0 && on) loadJobs();
  }, [epoch, on, loadJobs]);

  useEffect(() => {
    if (!on) return;
    const client = core();
    if (!client) return;
    return client.onEvent((event) => {
      if (!isScheduleEvent(event.kind)) return;
      loadJobs();
      const id = (event.data ?? {}).job_id;
      if (historyOf && id === historyOf) loadRuns(historyOf);
    });
  }, [on, loadJobs, loadRuns, historyOf]);

  if (!on) return null;

  async function run(task: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    try {
      await task();
    } catch (cause) {
      setError(cause instanceof CoreCallError && cause.message ? cause.message : t("schedule.failed", { code: errorCode(cause) }));
    } finally {
      setBusy(false);
      loadJobs();
      if (historyOf) loadRuns(historyOf);
    }
  }

  function save() {
    if (!form) return;
    const built = buildParams(form);
    if (!built.ok) {
      setFormError(t(built.error));
      return;
    }
    setFormError("");
    const editing = form.job_id;
    setBusy(true);
    setError("");
    (editing ? invoke("schedule.update", { job_id: editing, ...built.params }) : invoke("schedule.add", built.params))
      .then(() => setForm(null))
      .catch((cause) => setFormError(cause instanceof CoreCallError && cause.message ? cause.message : t("schedule.failed", { code: errorCode(cause) })))
      .finally(() => {
        setBusy(false);
        loadJobs();
      });
  }

  const openHistory = (job: ScheduleJob) => {
    setHistoryOf(job.job_id);
    loadRuns(job.job_id);
  };
  const historyJob = historyOf ? jobs?.find((job) => job.job_id === historyOf) : undefined;

  return (
    <div className="local-page" data-schedule-page>
      <div className="local-body">
        <h1>{t("schedule.heading")}</h1>
        {error && (
          <p className="inline-error" role="alert">
            {error}
          </p>
        )}
        {!jobs && !error && <p className="muted">{t("schedule.loading")}</p>}
        <div className="local-actions">
          <button className="button primary" data-schedule-add onClick={() => { setForm(emptyForm()); setFormError(""); }} disabled={busy || form !== null}>
            {t("schedule.add")}
          </button>
        </div>
        {form && (
          <JobFormView t={t} form={form} error={formError} busy={busy} onChange={(patch) => setForm((current) => (current ? { ...current, ...patch } : current))} onSave={save} onCancel={() => setForm(null)} />
        )}
        {jobs && jobs.length === 0 && !form && <p className="muted">{t("schedule.empty")}</p>}
        <ul className="local-list">
          {(jobs ?? []).map((job) => (
            <JobRow
              key={job.job_id}
              t={t}
              job={job}
              confirming={confirming === job.job_id}
              busy={busy}
              onToggle={() => run(() => (job.enabled ? invoke("schedule.disable", { job_id: job.job_id }) : invoke("schedule.enable", { job_id: job.job_id })))}
              onRun={() => run(() => invoke("schedule.run_now", { job_id: job.job_id }))}
              onEdit={() => { setForm(formFromJob(job)); setFormError(""); }}
              onHistory={() => openHistory(job)}
              onRemove={() => {
                if (confirming !== job.job_id) return setConfirming(job.job_id);
                setConfirming(null);
                if (historyOf === job.job_id) setHistoryOf(null);
                run(() => invoke("schedule.remove", { job_id: job.job_id }));
              }}
            />
          ))}
        </ul>
        {historyJob && <HistoryView t={t} job={historyJob} runs={runs} onClose={() => setHistoryOf(null)} />}
      </div>
    </div>
  );
}
