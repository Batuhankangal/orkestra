// Authored 16px stroke icons, one weight. Decorative: callers set aria-label on the button.

const base = {
  width: 16,
  height: 16,
  viewBox: "0 0 16 16",
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.5,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  "aria-hidden": true,
};

export const IconPlus = () => (
  <svg {...base}>
    <path d="M8 3v10M3 8h10" />
  </svg>
);
export const IconClose = () => (
  <svg {...base}>
    <path d="M4 4l8 8M12 4l-8 8" />
  </svg>
);
export const IconSearch = () => (
  <svg {...base}>
    <circle cx="7" cy="7" r="4.25" />
    <path d="M10.2 10.2L13.5 13.5" />
  </svg>
);
export const IconSettings = () => (
  <svg {...base}>
    <path d="M2.5 4.5h6M11.5 4.5h2M2.5 11.5h2M7.5 11.5h6" />
    <circle cx="10" cy="4.5" r="1.5" />
    <circle cx="6" cy="11.5" r="1.5" />
  </svg>
);
export const IconTerminal = () => (
  <svg {...base}>
    <rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5" />
    <path d="M4.5 6.5l2 1.75-2 1.75M8.5 10.5h3" />
  </svg>
);
export const IconBranch = () => (
  <svg {...base}>
    <circle cx="4.5" cy="3.75" r="1.5" />
    <circle cx="4.5" cy="12.25" r="1.5" />
    <circle cx="11.5" cy="5.75" r="1.5" />
    <path d="M4.5 5.25v5.5M11.5 7.25c0 2.5-2 3-7 3.5" />
  </svg>
);
export const IconBack = () => (
  <svg {...base}>
    <path d="M9.5 3.5L5 8l4.5 4.5" />
  </svg>
);
export const IconChevron = () => (
  <svg {...base}>
    <path d="M6 4l4 4-4 4" />
  </svg>
);
