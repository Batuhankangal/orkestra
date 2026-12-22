import { useT } from "../i18n";
import type { Toast } from "../notify";

/** In-app notices from terminal.notify (a bell, OSC 9 or OSC 777 from the program). */
export default function NotifyToasts({ toasts, onDismiss }: { toasts: Toast[]; onDismiss: (id: number) => void }) {
  const t = useT();
  if (toasts.length === 0) return null;
  return (
    <div className="toasts notify-toasts" role="region" aria-label={t("notify.label")}>
      {toasts.map((toast) => (
        <div key={toast.id} className="toast" role="status" data-kind={toast.kind}>
          <span className="toast-title wrap">{toast.title}</span>
          <span className="wrap">{toast.body || (toast.kind === "bell" ? t("notify.bell") : "")}</span>
          <div className="toast-actions">
            <button className="button" onClick={() => onDismiss(toast.id)}>
              {t("notify.dismiss")}
            </button>
          </div>
        </div>
      ))}
    </div>
  );
}
