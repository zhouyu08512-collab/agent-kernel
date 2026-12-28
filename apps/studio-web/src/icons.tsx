import React from "react";

const PATHS = {
  activity: ["M3 12h4l3-7 4 14 3-7h4"],
  arrowDown: ["M12 5v14", "M6 13l6 6 6-6"],
  arrowUp: ["M12 19V5", "M6 11l6-6 6 6"],
  arrowLeft: ["M19 12H5", "M11 6l-6 6 6 6"],
  at: ["M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0z", "M16 8v5a2.5 2.5 0 0 0 5 0v-1a9 9 0 1 0-3.5 7.1"],
  back: ["M15 6l-6 6 6 6"],
  bot: ["M6 9h12a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2z", "M12 9V5", "M9 14v1.5", "M15 14v1.5"],
  brain: ["M12 5.5a3 3 0 0 0-5.6 1.2A3.2 3.2 0 0 0 5 12.6a3.4 3.4 0 0 0 3 5.2 2.6 2.6 0 0 0 4 .7", "M12 5.5a3 3 0 0 1 5.6 1.2 3.2 3.2 0 0 1 1.4 5.9 3.4 3.4 0 0 1-3 5.2 2.6 2.6 0 0 1-4 .7", "M12 5.5v13"],
  check: ["M5 12.5l4.5 4.5L19 7.5"],
  checkSquare: ["M5 4h14v16H5z", "M8.5 12.5l2.5 2.5 4.5-5.5"],
  chevronDown: ["M6 9l6 6 6-6"],
  chevronRight: ["M9 6l6 6-6 6"],
  close: ["M6 6l12 12", "M18 6L6 18"],
  code: ["M9 7l-5 5 5 5", "M15 7l5 5-5 5"],
  copy: ["M9 9h10v11H9z", "M5 15V4h10"],
  desktop: ["M4 5h16v11H4z", "M9 20h6", "M12 16v4"],
  edit: ["M4 20h4L19 9l-4-4L4 16z", "M13 7l4 4"],
  external: ["M10 5H5v14h14v-5", "M13 5h6v6", "M19 5l-8 8"],
  file: ["M7 3h7l4 4v14H7z", "M14 3v4h4"],
  fileText: ["M7 3h7l4 4v14H7z", "M14 3v4h4", "M10 12h5", "M10 16h5"],
  folder: ["M3 6h6l2 2.5h10V19H3z"],
  fork: ["M7 4v16", "M7 13c6 0 10-2 10-7", "M14 8l3-3 3 3"],
  gauge: ["M4.5 17a8.5 8.5 0 1 1 15 0", "M12 14l4-5"],
  gear: ["M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0z", "M10.0 5.4L10.2 2.9L13.8 2.9L14.0 5.4L15.2 5.9L17.2 4.3L19.7 6.8L18.1 8.8L18.6 10.0L21.1 10.2L21.1 13.8L18.6 14.0L18.1 15.2L19.7 17.2L17.2 19.7L15.2 18.1L14.0 18.6L13.8 21.1L10.2 21.1L10.0 18.6L8.8 18.1L6.8 19.7L4.3 17.2L5.9 15.2L5.4 14.0L2.9 13.8L2.9 10.2L5.4 10.0L5.9 8.8L4.3 6.8L6.8 4.3L8.8 5.9z"],
  globe: ["M20.5 12a8.5 8.5 0 1 1-17 0 8.5 8.5 0 0 1 17 0z", "M3.5 12h17", "M12 3.5c3 3 3 14 0 17", "M12 3.5c-3 3-3 14 0 17"],
  image: ["M4 5h16v14H4z", "M4 16l5-5 5 5 2-2 4 4", "M15.5 9h.01"],
  keyboard: ["M3 6h18v12H3z", "M7 10h.01", "M11 10h.01", "M15 10h.01", "M8 14h8"],
  layers: ["M12 4l8 4-8 4-8-4z", "M4 12l8 4 8-4", "M4 16l8 4 8-4"],
  messagePlus: ["M4 5h16v11H11l-4 4v-4H4z", "M12 8v5", "M9.5 10.5h5"],
  mic: ["M12 4a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V7a3 3 0 0 1 3-3z", "M6 11.5a6 6 0 0 0 12 0", "M12 17.5V21"],
  micOff: ["M9 9v3a3 3 0 0 0 5.12 2.12", "M15 9.34V7a3 3 0 0 0-5.94-.6", "M17 16.95A6 6 0 0 1 6 11.5", "M12 17.5V21", "M4 4l16 16"],
  more: ["M5.6 12a.6.6 0 1 1-1.2 0 .6.6 0 0 1 1.2 0z", "M12.6 12a.6.6 0 1 1-1.2 0 .6.6 0 0 1 1.2 0z", "M19.6 12a.6.6 0 1 1-1.2 0 .6.6 0 0 1 1.2 0z"],
  note: ["M5 4h14v11l-5 5H5z", "M14 20v-5h5"],
  octagon: ["M8.5 3.5h7l5 5v7l-5 5h-7l-5-5v-7z", "M12 8v5", "M12 16h.01"],
  palette: ["M12 3.5a8.5 8.5 0 1 0 0 17c1.6 0 2-1 1.6-2.2-.5-1.4.3-2.3 1.7-2.3h2a3.2 3.2 0 0 0 3.2-3.3C20.4 7.5 16.7 3.5 12 3.5z", "M8 11h.01", "M11.5 8h.01", "M15.5 10h.01"],
  panelLeft: ["M4 5h16v14H4z", "M9.5 5v14"],
  panelRight: ["M4 5h16v14H4z", "M14.5 5v14"],
  pin: ["M9 4h6l-1 6 3 3H7l3-3z", "M12 13v7"],
  play: ["M8 5l11 7-11 7z"],
  plus: ["M12 5v14", "M5 12h14"],
  power: ["M12 3v9", "M7 6.5a7.5 7.5 0 1 0 10 0"],
  refresh: ["M19 12a7 7 0 1 1-2-5l2 2", "M19 4v5h-5"],
  rotateCcw: ["M5 12a7 7 0 1 0 2-5L5 9", "M5 4v5h5"],
  search: ["M17 11a6 6 0 1 1-12 0 6 6 0 0 1 12 0z", "M15.5 15.5L20 20"],
  settings: ["M5 7h9", "M18 7h1", "M16 5v4", "M5 17h1", "M10 17h9", "M8 15v4", "M5 12h5", "M14 12h5", "M12 10v4"],
  shield: ["M12 3.5l7 2.5v6c0 4-3 7-7 8.5-4-1.5-7-4.5-7-8.5V6z", "M9 12l2.2 2.2L15 10"],
  sparkle: ["M12 4l1.8 5.2L19 11l-5.2 1.8L12 18l-1.8-5.2L5 11l5.2-1.8z", "M18.5 16v4", "M16.5 18h4"],
  stop: ["M7 7h10v10H7z"],
  terminal: ["M4 5h16v14H4z", "M7.5 9.5L10 12l-2.5 2.5", "M12.5 15H16"],
  user: ["M15.5 8a3.5 3.5 0 1 1-7 0 3.5 3.5 0 0 1 7 0z", "M5 20c.6-4 3.3-6 7-6s6.4 2 7 6"],
  trash: ["M5 7h14", "M9 7V4h6v3", "M7 7l1 13h8l1-13"],
  volume: ["M11 5L6 9H3v6h3l5 4V5z", "M15.5 8.5a5 5 0 0 1 0 7", "M18.5 6a8.5 8.5 0 0 1 0 12"],
  volumeOff: ["M11 5L6 9H3v6h3l5 4V5z", "M22 9l-6 6", "M16 9l6 6"],
  wave: ["M4 10v4", "M8 7v10", "M12 4v16", "M16 7v10", "M20 10v4"],
  wrench: ["M14.5 6.5a4 4 0 0 1 5-1l-2.5 2.5 1.5 1.5L21 7a4 4 0 0 1-5.5 5L8 19.5 4.5 16 12 8.5a4 4 0 0 1 2.5-2z"],
  zap: ["M13 3L5 13.5h6L10.5 21 19 10.5h-6z"]
} as const;

export type IconName = keyof typeof PATHS;

export function Icon({ name, size = 16 }: { name: IconName; size?: number }): React.ReactElement {
  return (
    <svg
      className="icon"
      viewBox="0 0 24 24"
      width={size}
      height={size}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.65"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {PATHS[name].map((d) => (
        <path key={d} d={d} />
      ))}
    </svg>
  );
}

export function IconButton({
  icon,
  label,
  onClick,
  pressed,
  expanded,
  disabled,
  danger
}: {
  icon: IconName;
  label: string;
  onClick: () => void;
  pressed?: boolean;
  expanded?: boolean;
  disabled?: boolean;
  danger?: boolean;
}): React.ReactElement {
  return (
    <button
      type="button"
      className={danger ? "icon-btn icon-btn-danger" : "icon-btn"}
      aria-label={label}
      title={label}
      aria-pressed={pressed}
      aria-expanded={expanded}
      disabled={disabled}
      onClick={onClick}
    >
      <Icon name={icon} />
    </button>
  );
}
