import { useState, type FormEvent } from "react";
import { claimPairing, type StoredDevice } from "../core";
import { useT } from "../i18n";

interface Props {
  initialCode: string | null;
  /** Shown above the form, e.g. after the core refused the stored key. */
  note: string | null;
  onPaired: (device: StoredDevice) => void;
}

/** First screen of a new phone: pairing code and device name; claims the code over HTTP. */
export default function Pairing({ initialCode, note, onPaired }: Props) {
  const t = useT();
  const [code, setCode] = useState(initialCode ?? "");
  const [name, setName] = useState(t("pair.name_default"));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  async function submit(event: FormEvent) {
    event.preventDefault();
    const cleanCode = code.trim();
    const cleanName = name.trim();
    if (!cleanCode || !cleanName) return;
    setBusy(true);
    setError("");
    const result = await claimPairing(cleanCode, cleanName);
    if (result.ok) {
      onPaired(result.device);
      return;
    }
    setBusy(false);
    setError(result.code === "network" ? t("pair.network") : t("pair.failed", { message: result.message || result.code }));
  }

  return (
    <div className="gate pairing">
      <h1>{t("pair.title")}</h1>
      {note && <p className="pair-note" role="status">{note}</p>}
      <p>{t("pair.body")}</p>
      {/^(127\.0\.0\.1|localhost|\[::1\])$/.test(location.hostname) && <p className="muted">{t("token.missing_body")}</p>}
      <form className="pair-form" onSubmit={submit}>
        <label htmlFor="pair-code">{t("pair.code")}</label>
        <input
          id="pair-code"
          className="mono pair-code-input"
          value={code}
          onChange={(event) => setCode(event.target.value)}
          autoComplete="one-time-code"
          autoCapitalize="characters"
          spellCheck={false}
          autoFocus={!initialCode}
        />
        <label htmlFor="pair-name">{t("pair.name")}</label>
        <input id="pair-name" value={name} onChange={(event) => setName(event.target.value)} maxLength={60} />
        {error && <p className="inline-error" role="alert">{error}</p>}
        <button type="submit" className="button primary" disabled={busy || !code.trim() || !name.trim()}>
          {busy ? t("pair.busy") : t("pair.submit")}
        </button>
      </form>
    </div>
  );
}
