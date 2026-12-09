import type { ReactNode, SVGProps } from "react";

export type IconName =
  | "record"
  | "stop"
  | "monitor"
  | "window"
  | "library"
  | "editor"
  | "settings"
  | "play"
  | "pause"
  | "cursor"
  | "zoom"
  | "folder"
  | "trash"
  | "close"
  | "minimize"
  | "maximize"
  | "spark"
  | "check"
  | "back"
  | "film"
  | "audio"
  | "speaker"
  | "alert"
  | "refresh"
  | "chevron"
  | "sun"
  | "moon"
  | "export"
  | "trim"
  | "camera"
  | "timer";

const paths: Record<IconName, ReactNode> = {
  record: <circle cx="12" cy="12" r="6.5" fill="currentColor" stroke="none" />,
  stop: <rect x="6.5" y="6.5" width="11" height="11" rx="2.5" fill="currentColor" stroke="none" />,
  monitor: (
    <>
      <rect x="3" y="4.5" width="18" height="12" rx="2.5" />
      <path d="M9 20h6M12 16.5V20" />
    </>
  ),
  window: (
    <>
      <rect x="3" y="4.5" width="18" height="15" rx="2.5" />
      <path d="M3 9h18M7 6.8h.01M9.5 6.8h.01" />
    </>
  ),
  library: (
    <>
      <rect x="3.5" y="4" width="6.5" height="16" rx="1.6" />
      <rect x="13" y="4" width="7.5" height="7" rx="1.6" />
      <rect x="13" y="13.5" width="7.5" height="6.5" rx="1.6" />
    </>
  ),
  editor: (
    <>
      <path d="M4 6.5h16M4 11h10M4 15.5h16M4 20h7" />
      <circle cx="18" cy="11" r="2.2" />
    </>
  ),
  settings: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .34 1.87l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06A1.7 1.7 0 0 0 15 19.36a1.7 1.7 0 0 0-1 1.55V21a2 2 0 1 1-4 0v-.09A1.7 1.7 0 0 0 9 19.36a1.7 1.7 0 0 0-1.87.34l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.7 1.7 0 0 0 4.64 15a1.7 1.7 0 0 0-1.55-1H3a2 2 0 1 1 0-4h.09A1.7 1.7 0 0 0 4.64 9a1.7 1.7 0 0 0-.34-1.87l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.7 1.7 0 0 0 9 4.64a1.7 1.7 0 0 0 1-1.55V3a2 2 0 1 1 4 0v.09A1.7 1.7 0 0 0 15 4.64a1.7 1.7 0 0 0 1.87-.34l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.7 1.7 0 0 0 19.36 9a1.7 1.7 0 0 0 1.55 1H21a2 2 0 1 1 0 4h-.09a1.7 1.7 0 0 0-1.51 1z" />
    </>
  ),
  play: <path d="M8 5.8v12.4l10-6.2z" fill="currentColor" stroke="none" />,
  pause: <path d="M7.5 5.8h3v12.4h-3zM13.5 5.8h3v12.4h-3z" fill="currentColor" stroke="none" />,
  cursor: (
    <>
      <path d="M5.5 3.8l12.2 5.5-5.2 1.7-1.7 5.2z" />
      <path d="M12.8 13.2l4.7 6" />
    </>
  ),
  zoom: (
    <>
      <circle cx="10.5" cy="10.5" r="6" />
      <path d="M15.2 15.2L20 20M8 10.5h5M10.5 8v5" />
    </>
  ),
  folder: <path d="M3.5 7.2A2.2 2.2 0 0 1 5.7 5h4l2 2.2h6.6a2.2 2.2 0 0 1 2.2 2.2v7.4a2.2 2.2 0 0 1-2.2 2.2H5.7a2.2 2.2 0 0 1-2.2-2.2z" />,
  trash: (
    <>
      <path d="M4.5 7h15M9 7V5.2A1.2 1.2 0 0 1 10.2 4h3.6A1.2 1.2 0 0 1 15 5.2V7M6.5 7l.8 12a1.6 1.6 0 0 0 1.6 1.5h6.2a1.6 1.6 0 0 0 1.6-1.5L18.5 7" />
      <path d="M10 11v5M14 11v5" />
    </>
  ),
  close: <path d="M6 6l12 12M18 6L6 18" />,
  minimize: <path d="M5 12h14" />,
  maximize: <rect x="5.5" y="5.5" width="13" height="13" rx="1.6" />,
  spark: <path d="M12 3l1.7 5.2L19 10l-5.3 1.8L12 17l-1.7-5.2L5 10l5.3-1.8zM18.5 16l.7 2.1 2.1.7-2.1.7-.7 2.1-.7-2.1-2.1-.7 2.1-.7z" />,
  check: <path d="M5 12.5l4.2 4.2L19 6.8" />,
  back: <path d="M14.5 5.5L8 12l6.5 6.5" />,
  film: (
    <>
      <rect x="3" y="4.5" width="18" height="15" rx="2.4" />
      <path d="M7.5 4.5v15M16.5 4.5v15M3 9.5h4.5M16.5 9.5H21M3 14.5h4.5M16.5 14.5H21" />
    </>
  ),
  audio: (
    <>
      <path d="M4 9.5v5M8 7v10M12 4.5v15M16 8v8M20 10v4" />
    </>
  ),
  speaker: (
    <>
      <path d="M4 9.5h3.5L12 5.5v13L7.5 14.5H4z" />
      <path d="M15.5 9a4 4 0 0 1 0 6M18 6.5a7.5 7.5 0 0 1 0 11" />
    </>
  ),
  alert: (
    <>
      <path d="M12 4l8.5 15H3.5z" />
      <path d="M12 9.5v4.5M12 16.8h.01" />
    </>
  ),
  refresh: <path d="M19 12a7 7 0 1 1-2.1-5M19 4v4h-4" />,
  chevron: <path d="M9 6l6 6-6 6" />,
  sun: (
    <>
      <circle cx="12" cy="12" r="4" />
      <path d="M12 2v2.5M12 19.5V22M2 12h2.5M19.5 12H22M4.9 4.9l1.8 1.8M17.3 17.3l1.8 1.8M19.1 4.9l-1.8 1.8M6.7 17.3l-1.8 1.8" />
    </>
  ),
  moon: <path d="M20 14.5A8 8 0 0 1 9.5 4a8.2 8.2 0 1 0 10.5 10.5z" />,
  export: (
    <>
      <path d="M12 3v11M7.5 9.5L12 14l4.5-4.5" />
      <path d="M4 16.5v2A2.5 2.5 0 0 0 6.5 21h11a2.5 2.5 0 0 0 2.5-2.5v-2" />
    </>
  ),
  trim: (
    <>
      <circle cx="6.5" cy="6.5" r="2.2" />
      <circle cx="17.5" cy="17.5" r="2.2" />
      <path d="M8.2 8.2L18.5 18.5M15.8 8.2L5.5 18.5" />
    </>
  ),
  camera: (
    <>
      <rect x="3" y="6.5" width="18" height="13" rx="2.5" />
      <circle cx="12" cy="13" r="3.5" />
      <path d="M8.5 6.5L9.7 4.2h4.6l1.2 2.3" />
    </>
  ),
  timer: (
    <>
      <circle cx="12" cy="13" r="7.5" />
      <path d="M12 9.5V13l2.6 1.8M9 3h6" />
    </>
  ),
};

export function Icon({ name, size = 18, ...props }: { name: IconName; size?: number } & SVGProps<SVGSVGElement>) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      {...props}
    >
      {paths[name]}
    </svg>
  );
}
