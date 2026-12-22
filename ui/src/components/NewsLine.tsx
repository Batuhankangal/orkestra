import { useEffect, useState } from "react";
import { core, errorCode, invoke } from "../core";
import { addNotice, dropNotices, noticeSummary, sortNotices } from "../cardinfo";
import { useT } from "../i18n";
import { IconClose } from "../Icons";
import type { Notice } from "../types";

/**
 * News line: open count and newest title; expands to the list with close buttons.
 * `screen` (phone): the list is always open and an empty list says so.
 */
export default function NewsLine({ epoch, screen = false }: { epoch: number; screen?: boolean }) {
  const t = useT();
  const [notices, setNotices] = useState<Notice[]>([]);
  const [toggled, setOpen] = useState(false);
  const open = screen || toggled;
  const [error, setError] = useState("");

  useEffect(() => {
    if (epoch === 0) return;
    let live = true;
    invoke("notice.list", {})
      .then((result) => {
        if (live) setNotices((result?.notices ?? []) as Notice[]);
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [epoch]);

  useEffect(() => {
    const client = core();
    if (!client) return;
    return client.onEvent((event) => {
      const data = event.data ?? {};
      if (event.kind === "notice.created" && data.notice) setNotices((list) => addNotice(list, data.notice as Notice));
      else if (event.kind === "notice.closed" && Array.isArray(data.notice_ids)) {
        setNotices((list) => dropNotices(list, data.notice_ids as string[]));
      }
    });
  }, []);

  const shown = sortNotices(notices).filter((notice) => notice.closed_at === null);
  const summary = noticeSummary(shown);

  async function closeOne(notice: Notice) {
    setError("");
    try {
      await invoke("notice.close", { notice_id: notice.notice_id });
      setNotices((list) => dropNotices(list, [notice.notice_id]));
    } catch (cause) {
      setError(t("news.close_failed", { code: errorCode(cause) }));
    }
  }

  async function closeAll() {
    setError("");
    try {
      await invoke("notice.close", { all: true });
      setNotices([]);
    } catch (cause) {
      setError(t("news.close_failed", { code: errorCode(cause) }));
    }
  }

  if (summary.open === 0) return screen ? <p className="screen-empty">{t("news.none")}</p> : null;
  return (
    <div className={`news${screen ? " news-screen" : ""}`} role="region" aria-label={t("news.label")}>
      {!screen && <button className="news-line" onClick={() => setOpen((value) => !value)} aria-expanded={open} aria-label={t("news.toggle")} title={summary.newest ?? ""}>
        <span className="news-count">{t("news.count", { count: summary.open })}</span>
        <span className="news-title">{summary.newest}</span>
      </button>}
      {open && (
        <>
          <ul className="news-list" aria-label={t("news.list_label")}>
            {shown.map((notice) => {
              const label = t("news.close", { title: notice.title });
              return (
                <li key={notice.notice_id} title={notice.body}>
                  <span className="news-item">
                    {notice.title}
                    {screen && notice.body && <span className="news-body">{notice.body}</span>}
                  </span>
                  <button className="icon-button small" onClick={() => closeOne(notice)} aria-label={label} title={label}>
                    <IconClose />
                  </button>
                </li>
              );
            })}
          </ul>
          <button className="text-button" onClick={closeAll}>{t("news.close_all")}</button>
          {error && <p className="inline-error" role="alert">{error}</p>}
        </>
      )}
    </div>
  );
}
