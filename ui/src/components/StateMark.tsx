import type { ReactElement } from "react";
import { useT } from "../i18n";
import { nodeState, stateClass, stateKey } from "../tree";

// One 12 px stroke shape per state, so the state reads without colour too.
const SHAPES: Record<string, ReactElement> = {
  running: <path d="M4 2.5l5.5 3.5L4 9.5z" fill="currentColor" stroke="none" />,
  waiting: <path d="M6 2v5M6 9.2v.6" />,
  asking: <path d="M2.5 3h7v5h-4l-2 1.75V8h-1z" />,
  idle: <circle cx="6" cy="6" r="3.25" />,
  done: <path d="M2.5 6.25l2.25 2.25L9.5 3.5" />,
  error: <path d="M3 3l6 6M9 3l-6 6" />,
  closed: <path d="M2.75 6h6.5" />,
  unknown: <path d="M4.25 4.5a1.75 1.75 0 1 1 2.5 1.6c-.5.25-.75.6-.75 1.15M6 9.3v.4" />,
};

/** State mark of a tree node; the label is read by screen readers and shown as a tooltip. */
export default function StateMark({ state }: { state: unknown }) {
  const t = useT();
  const label = t(stateKey(state));
  return (
    <span className={`mark ${stateClass(state)}`} title={label}>
      <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
        {SHAPES[nodeState(state)]}
      </svg>
      <span className="sr-only">{label}</span>
    </span>
  );
}
