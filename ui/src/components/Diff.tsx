import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import { errorCode, invoke } from "../core";
import { parsePatch } from "../diff-lines";
import { useT } from "../i18n";
import type { DiffResult } from "../types";
import type { Selection } from "./Sidebar";

interface Props {
  epoch: number;
  selection: Selection;
}

export default function Diff({ epoch, selection }: Props) {
  const t = useT();
  const { projectId, cwd } = selection;
  const [baseDraft, setBaseDraft] = useState("");
  const [base, setBase] = useState("");
  const [result, setResult] = useState<DiffResult | null>(null);
  const [file, setFile] = useState<string | null>(null);
  const [patch, setPatch] = useState<DiffResult | null>(null);
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [reload, setReload] = useState(0);

  const params = useCallback(
    (extra: Record<string, unknown>) => {
      const value: Record<string, unknown> = { project_id: projectId, ...extra };
      if (cwd) value.path = cwd;
      if (base) value.base = base;
      return value;
    },
    [projectId, cwd, base],
  );

  useEffect(() => {
    setFile(null);
    setPatch(null);
  }, [projectId, cwd, base]);

  useEffect(() => {
    if (epoch === 0 || !projectId) {
      setResult(null);
      return;
    }
    let live = true;
    setLoading(true);
    setError("");
    invoke("worktree.diff", params({}))
      .then((value) => live && setResult(value as DiffResult))
      .catch((cause) => {
        if (!live) return;
        setResult(null);
        setError(t("diff.failed", { code: errorCode(cause) }));
      })
      .finally(() => live && setLoading(false));
    return () => {
      live = false;
    };
  }, [epoch, projectId, params, reload, t]);

  useEffect(() => {
    if (!file || !projectId) return;
    let live = true;
    setError("");
    invoke("worktree.diff", params({ file }))
      .then((value) => live && setPatch(value as DiffResult))
      .catch((cause) => {
        if (!live) return;
        setPatch(null);
        setError(t("diff.failed", { code: errorCode(cause) }));
      });
    return () => {
      live = false;
    };
  }, [file, projectId, params, reload, t]);

  const lines = useMemo(() => parsePatch(patch?.patch ?? ""), [patch]);

  function submit(event: FormEvent) {
    event.preventDefault();
    setBase(baseDraft.trim());
  }

  if (!projectId) {
    return (
      <section className="diff" aria-label={t("nav.diff")}>
        <div className="empty">
          <h1>{t("diff.title")}</h1>
          <p>{t("diff.no_project")}</p>
        </div>
      </section>
    );
  }

  return (
    <section className="diff" aria-label={t("nav.diff")}>
      <form className="diff-bar" onSubmit={submit}>
        <label htmlFor="diff-base">{t("diff.base_label")}</label>
        <input
          id="diff-base"
          className="mono"
          value={baseDraft}
          onChange={(event) => setBaseDraft(event.target.value)}
          placeholder={t("diff.base_placeholder")}
          spellCheck={false}
        />
        <button type="submit" className="button">{t("diff.compare")}</button>
        <button type="button" className="button" onClick={() => setReload((value) => value + 1)}>
          {t("diff.refresh")}
        </button>
        {result && (
          <span className="diff-totals mono">
            <span className="diff-add">+{result.added}</span> <span className="diff-del">−{result.removed}</span>
          </span>
        )}
      </form>
      {error && <p className="inline-error bar-error" role="alert">{error}</p>}
      <div className="diff-body">
        <ul className="diff-files" aria-label={t("diff.files")}>
          {loading && !result && <li className="diff-note">{t("diff.loading")}</li>}
          {result && result.files.length === 0 && <li className="diff-note">{t("diff.clean")}</li>}
          {result?.files.map((item) => (
            <li key={item.path}>
              <button
                className={`diff-file${file === item.path ? " selected" : ""}`}
                onClick={() => setFile(item.path)}
                title={item.path}
              >
                <span className="diff-status mono">{item.status}</span>
                <span className="diff-path mono">{item.path}</span>
                {item.binary ? (
                  <span className="diff-count">{t("diff.binary")}</span>
                ) : (
                  <span className="diff-count mono">
                    <span className="diff-add">+{item.added}</span> <span className="diff-del">−{item.removed}</span>
                  </span>
                )}
              </button>
            </li>
          ))}
        </ul>
        <div className="diff-patch">
          {!file && <p className="diff-note">{t("diff.pick_file")}</p>}
          {file && patch && (
            <>
              {patch.truncated && <p className="diff-note diff-truncated">{t("diff.truncated")}</p>}
              {lines.length === 0 && <p className="diff-note">{t("diff.no_patch")}</p>}
              <pre className="diff-lines mono">
                {lines.map((line, index) => (
                  <span key={index} className={`dl dl-${line.kind}`}>
                    {line.text}
                    {"\n"}
                  </span>
                ))}
              </pre>
            </>
          )}
        </div>
      </div>
    </section>
  );
}
