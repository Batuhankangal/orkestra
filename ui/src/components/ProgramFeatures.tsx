import { useEffect, useState } from "react";
import { errorCode, invoke } from "../core";
import { useT, type Translate } from "../i18n";
import { filterRows, openIssueCount, type StatusFilter } from "../programs";
import type { ProgramFeatureTable, ProgramInfo, ProgramList } from "../types";

const FILTERS: StatusFilter[] = ["all", "calisiyor", "calismiyor", "denenmedi"];

/** One program's feature table with the status filter and the counts. */
export function ProgramTable({ t, table, filter }: { t: Translate; table: ProgramFeatureTable; filter: StatusFilter }) {
  const rows = filterRows(table.rows, filter);
  return (
    <div className="program-table-block">
      <h3>{t("programs.table_heading", { title: table.title || table.program })}</h3>
      <p className="muted">
        {t("programs.counts", { ok: table.counts.calisiyor, bad: table.counts.calismiyor, untried: table.counts.denenmedi })}
      </p>
      {rows.length === 0 ? (
        <p className="muted">{t("programs.no_rows")}</p>
      ) : (
        <div className="table-scroll">
          <table className="program-table">
            <thead>
              <tr>
                <th>{t("programs.col_feature")}</th>
                <th>{t("programs.col_status")}</th>
                <th>{t("programs.col_place")}</th>
                <th>{t("programs.col_note")}</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row) => (
                <tr key={row.id} data-status={row.status}>
                  <td className="wrap">{row.feature}</td>
                  <td>{t(`programs.status.${row.status}` as const)}</td>
                  <td className="wrap">{row.orkestra_place ?? ""}</td>
                  <td className="wrap">{row.note ?? ""}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

/** The agent list ("kurulu değil" is told only here) and the feature table of each program. */
export default function ProgramFeatures({ epoch }: { epoch: number }) {
  const t = useT();
  const [programs, setPrograms] = useState<ProgramInfo[]>([]);
  const [tables, setTables] = useState<ProgramFeatureTable[]>([]);
  const [filter, setFilter] = useState<StatusFilter>("all");
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    invoke("agent.programs", { version: true })
      .then((result: ProgramList | undefined) => live && setPrograms(result?.programs ?? []))
      .catch((cause) => live && setError(t("programs.failed", { code: errorCode(cause) })));
    invoke("agent.features", {})
      .then((result) => {
        if (!live) return;
        setTables((result?.programs ?? []) as ProgramFeatureTable[]);
        setLoaded(true);
      })
      .catch((cause) => live && setError(t("programs.failed", { code: errorCode(cause) })));
    return () => {
      live = false;
    };
  }, [epoch, t]);

  const open = openIssueCount(tables);
  return (
    <section className="program-features" aria-label={t("programs.heading")}>
      <h2>{t("programs.heading")}</h2>
      {error && (
        <p className="inline-error" role="alert">
          {error}
        </p>
      )}
      {!loaded && !error && <p className="muted">{t("programs.loading")}</p>}
      <ul className="program-list">
        {programs.map((program) => (
          <li key={program.name}>
            <span className="program-name">{program.title || program.name}</span>
            <span className="muted">
              {program.installed
                ? [t("programs.installed"), program.version ? t("programs.version", { version: program.version }) : null].filter(Boolean).join(" · ")
                : t("programs.not_installed")}
            </span>
            {!program.installed && program.install_url && (
              <a className="text-button" href={program.install_url} target="_blank" rel="noreferrer">
                {t("programs.install")}
              </a>
            )}
          </li>
        ))}
      </ul>
      {tables.length > 0 && (
        <>
          <div className="program-filter" role="group" aria-label={t("programs.filter")}>
            {FILTERS.map((item) => (
              <button
                key={item}
                className={`text-button${filter === item ? " selected" : ""}`}
                aria-pressed={filter === item}
                onClick={() => setFilter(item)}
              >
                {item === "all" ? t("programs.filter_all") : t(`programs.status.${item}` as const)}
              </button>
            ))}
            <span className="muted">{t("programs.open_issues", { count: open })}</span>
          </div>
          {tables.map((table) => (
            <ProgramTable key={table.program} t={t} table={table} filter={filter} />
          ))}
        </>
      )}
    </section>
  );
}
