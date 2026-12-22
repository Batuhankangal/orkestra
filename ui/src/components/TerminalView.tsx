import { useEffect, useRef, useState } from "react";
import { useT } from "../i18n";
import type { MountedTerminal, TerminalLook } from "../terminal-host";

interface Props {
  terminalId: number;
  label: string;
  epoch: number;
  ready: boolean;
  look: TerminalLook;
}

/** Hosts the one live xterm instance; remounts per active tab and per reconnect so the replay redraws it. */
export default function TerminalView({ terminalId, label, epoch, ready, look }: Props) {
  const t = useT();
  const host = useRef<HTMLDivElement>(null);
  const mounted = useRef<MountedTerminal | null>(null);
  const lookRef = useRef(look);
  lookRef.current = look;
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    let instance: MountedTerminal | null = null;
    setFailed(false);
    import("../terminal-host")
      .then(({ mountTerminal }) => {
        if (cancelled || !host.current) return;
        instance = mountTerminal(host.current, terminalId, lookRef.current, ready);
        mounted.current = instance;
      })
      .catch(() => {
        if (!cancelled) setFailed(true);
      });
    return () => {
      cancelled = true;
      instance?.dispose();
      if (mounted.current === instance) mounted.current = null;
    };
    // ready is read at mount; a reconnect bumps epoch and remounts.
  }, [terminalId, epoch]);

  useEffect(() => {
    mounted.current?.setLook(look);
  }, [look.fontSize, look.fontFamily, look.scrollback, look.cursorBlink]);

  return (
    <div className="terminal-frame">
      {failed && (
        <p className="inline-error" role="alert">
          {t("terminal.load_failed")}
        </p>
      )}
      <div ref={host} className="terminal-host" role="region" aria-label={t("terminal.region", { title: label })} />
    </div>
  );
}
