import { useId } from "react";

type AvatarSize = "xs" | "sm" | "md" | "lg";

const SIZE_PX: Record<AvatarSize, number> = {
  xs: 20,
  sm: 24,
  md: 30,
  lg: 40,
};

const CUSTOM_PALETTES: Array<[string, string, string]> = [
  ["#e0f2fe", "#bae6fd", "#0284c7"], // Sky Mochi
  ["#fce7f3", "#fbcfe8", "#db2777"], // Berry Mochi
  ["#ede9fe", "#ddd6fe", "#7c3aed"], // Lavender Mochi
  ["#dcfce7", "#bbf7d0", "#059669"], // Mint Mochi
  ["#fef3c7", "#fde68a", "#d97706"], // Honey Mochi
];

function hashBotId(id: string): number {
  let h = 0;
  for (let i = 0; i < id.length; i++) {
    h = (h * 31 + id.charCodeAt(i)) >>> 0;
  }
  return h;
}

/** Cute star-cloud clubhouse mascot for # 项目总群 */
export function TeamRoomAvatar({
  size = "md",
  className = "",
}: {
  size?: AvatarSize;
  className?: string;
}) {
  const uid = useId().replace(/:/g, "");
  const px = SIZE_PX[size];
  return (
    <span
      style={{ width: px, height: px }}
      className={`inline-flex shrink-0 select-none items-center justify-center overflow-hidden rounded-full ring-1 ring-black/5 dark:ring-white/10 ${className}`}
    >
      <svg width={px} height={px} viewBox="0 0 36 36" aria-hidden="true">
        <defs>
          <linearGradient id={`${uid}-team`} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#dbeafe" />
            <stop offset="100%" stopColor="#fce7f3" />
          </linearGradient>
        </defs>
        <circle cx="18" cy="18" r="18" fill={`url(#${uid}-team)`} />
        {/* Cute fluffy cloud mascot */}
        <path
          d="M11 24.5h14a4.2 4.2 0 0 0 .8-8.3 5.5 5.5 0 0 0-10.6-1.4 4.5 4.5 0 0 0-4.2 9.7Z"
          fill="#ffffff"
          stroke="#475569"
          strokeWidth="1.4"
          strokeLinejoin="round"
        />
        {/* Sparkling eyes + rosy cheeks */}
        <circle cx="15" cy="19.3" r="1.3" fill="#1e293b" />
        <circle cx="21" cy="19.3" r="1.3" fill="#1e293b" />
        <circle cx="14.6" cy="18.9" r="0.45" fill="#ffffff" />
        <circle cx="20.6" cy="18.9" r="0.45" fill="#ffffff" />
        <ellipse cx="12.7" cy="21" rx="1.6" ry="0.9" fill="#ff9eb5" opacity="0.85" />
        <ellipse cx="23.3" cy="21" rx="1.6" ry="0.9" fill="#ff9eb5" opacity="0.85" />
        <path
          d="M16.5 21.2q1.5 1.4 3 0"
          fill="none"
          stroke="#1e293b"
          strokeWidth="1.3"
          strokeLinecap="round"
        />
        {/* Tiny golden star on top */}
        <path
          d="M27.5 8.5l.8 1.6 1.7.3-1.2 1.2.3 1.7-1.6-.8-1.6.8.3-1.7-1.2-1.2 1.7-.3Z"
          fill="#fbbf24"
        />
      </svg>
    </span>
  );
}

/**
 * Kawaii pastel SVG mascots inspired by OpenMausBot / Muse / Grok Bot.
 * Distinct, adorable silhouettes for each coordinator role + deterministic pastel mochi for custom bots.
 */
export function BotAvatar({
  botId,
  avatar,
  size = "md",
  className = "",
}: {
  botId: string;
  avatar?: string;
  size?: AvatarSize;
  className?: string;
}) {
  const uid = useId().replace(/:/g, "");
  const px = SIZE_PX[size];

  const wrap = (svg: React.ReactNode) => (
    <span
      style={{ width: px, height: px }}
      title={avatar || botId}
      className={`inline-flex shrink-0 select-none items-center justify-center overflow-hidden rounded-full ring-1 ring-black/5 dark:ring-white/10 ${className}`}
    >
      <svg width={px} height={px} viewBox="0 0 36 36" aria-hidden="true">
        {svg}
      </svg>
    </span>
  );

  // 1. Researcher (调研官) — Sky-blue pastel Detective Owl-Fox with round glasses
  if (botId === "researcher") {
    return wrap(
      <>
        <defs>
          <linearGradient id={`${uid}-res`} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#e0f2fe" />
            <stop offset="100%" stopColor="#bae6fd" />
          </linearGradient>
        </defs>
        <circle cx="18" cy="18" r="18" fill={`url(#${uid}-res)`} />
        {/* Cute owl/fox ear tufts */}
        <path d="M9.5 14.5 11 8l5 4Z" fill="#7dd3fc" stroke="#1e293b" strokeWidth="1.3" strokeLinejoin="round" />
        <path d="M26.5 14.5 25 8l-5 4Z" fill="#7dd3fc" stroke="#1e293b" strokeWidth="1.3" strokeLinejoin="round" />
        {/* Chubby head */}
        <ellipse cx="18" cy="20" rx="9.5" ry="8.2" fill="#ffffff" stroke="#1e293b" strokeWidth="1.4" />
        {/* Round detective glasses */}
        <circle cx="14.2" cy="19" r="3.1" fill="#f0f9ff" stroke="#0284c7" strokeWidth="1.4" />
        <circle cx="21.8" cy="19" r="3.1" fill="#f0f9ff" stroke="#0284c7" strokeWidth="1.4" />
        <line x1="17.3" y1="19" x2="18.7" y2="19" stroke="#0284c7" strokeWidth="1.4" />
        {/* Sparkling eyes */}
        <circle cx="14.2" cy="19" r="1.3" fill="#0f172a" />
        <circle cx="21.8" cy="19" r="1.3" fill="#0f172a" />
        <circle cx="13.7" cy="18.5" r="0.45" fill="#ffffff" />
        <circle cx="21.3" cy="18.5" r="0.45" fill="#ffffff" />
        {/* Blushes + cute beak/smile */}
        <ellipse cx="11.2" cy="22.2" rx="1.5" ry="0.9" fill="#ff9eb5" />
        <ellipse cx="24.8" cy="22.2" rx="1.5" ry="0.9" fill="#ff9eb5" />
        <path d="M17 21.8l1 1.4 1-1.4Z" fill="#fbbf24" stroke="#1e293b" strokeWidth="0.9" strokeLinejoin="round" />
      </>,
    );
  }

  // 2. Architect (架构师) — Lavender pastel Builder Bear with tiny crown/star badge
  if (botId === "architect") {
    return wrap(
      <>
        <defs>
          <linearGradient id={`${uid}-arch`} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#ede9fe" />
            <stop offset="100%" stopColor="#c7d2fe" />
          </linearGradient>
        </defs>
        <circle cx="18" cy="18" r="18" fill={`url(#${uid}-arch)`} />
        {/* Round bear ears */}
        <circle cx="10.8" cy="12" r="3.3" fill="#a5b4fc" stroke="#1e293b" strokeWidth="1.3" />
        <circle cx="25.2" cy="12" r="3.3" fill="#a5b4fc" stroke="#1e293b" strokeWidth="1.3" />
        <circle cx="10.8" cy="12" r="1.5" fill="#fce7f3" />
        <circle cx="25.2" cy="12" r="1.5" fill="#fce7f3" />
        {/* Head */}
        <ellipse cx="18" cy="20.2" rx="9.4" ry="8.4" fill="#ffffff" stroke="#1e293b" strokeWidth="1.4" />
        {/* Eyes + rosy cheeks + snout */}
        <circle cx="14.5" cy="19" r="1.35" fill="#1e293b" />
        <circle cx="21.5" cy="19" r="1.35" fill="#1e293b" />
        <circle cx="14.1" cy="18.5" r="0.45" fill="#ffffff" />
        <circle cx="21.1" cy="18.5" r="0.45" fill="#ffffff" />
        <ellipse cx="11.4" cy="21.4" rx="1.6" ry="0.9" fill="#ff9eb5" />
        <ellipse cx="24.6" cy="21.4" rx="1.6" ry="0.9" fill="#ff9eb5" />
        <ellipse cx="18" cy="22" rx="3.2" ry="2.2" fill="#eef2ff" />
        <ellipse cx="18" cy="21.2" rx="1.1" ry="0.75" fill="#4f46e5" />
        <path d="M16.7 22.8q1.3 1 2.6 0" fill="none" stroke="#1e293b" strokeWidth="1.2" strokeLinecap="round" />
        {/* Golden compass star on forehead */}
        <path d="M18 13.3l.7 1.3 1.4.2-1 1 .2 1.4-1.3-.7-1.3.7.2-1.4-1-1 1.4-.2Z" fill="#fbbf24" />
      </>,
    );
  }

  // 3. Designer (设计师) — Peach-pink pastel Artist Kitten with cute tilted beret
  if (botId === "designer") {
    return wrap(
      <>
        <defs>
          <linearGradient id={`${uid}-des`} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#ffe4e6" />
            <stop offset="100%" stopColor="#fecdd3" />
          </linearGradient>
        </defs>
        <circle cx="18" cy="18" r="18" fill={`url(#${uid}-des)`} />
        {/* Kitten ears */}
        <path d="M9.8 16.5 11.4 9.5l5 4.2Z" fill="#fda4af" stroke="#1e293b" strokeWidth="1.3" strokeLinejoin="round" />
        <path d="M26.2 16.5 24.6 9.5l-5 4.2Z" fill="#fda4af" stroke="#1e293b" strokeWidth="1.3" strokeLinejoin="round" />
        {/* Kitten face */}
        <ellipse cx="18" cy="20.6" rx="9.2" ry="8" fill="#ffffff" stroke="#1e293b" strokeWidth="1.4" />
        {/* Cute tilted raspberry beret */}
        <ellipse cx="19.8" cy="12" rx="6.6" ry="3.1" transform="rotate(10 19.8 12)" fill="#fb7185" stroke="#1e293b" strokeWidth="1.2" />
        <line x1="20.5" y1="8.8" x2="21.2" y2="7.2" stroke="#1e293b" strokeWidth="1.3" strokeLinecap="round" />
        {/* Happy curved eyes + blushes + cat mouth */}
        <circle cx="14.5" cy="19.8" r="1.35" fill="#1e293b" />
        <circle cx="21.5" cy="19.8" r="1.35" fill="#1e293b" />
        <circle cx="14.1" cy="19.3" r="0.45" fill="#ffffff" />
        <circle cx="21.1" cy="19.3" r="0.45" fill="#ffffff" />
        <ellipse cx="11.3" cy="22" rx="1.6" ry="0.95" fill="#ff8fab" />
        <ellipse cx="24.7" cy="22" rx="1.6" ry="0.95" fill="#ff8fab" />
        <path d="M16 22.3q1 .9 2 0q1 .9 2 0" fill="none" stroke="#1e293b" strokeWidth="1.2" strokeLinecap="round" />
      </>,
    );
  }

  // 4. Engineer (工程师) — Mint-emerald pastel Chibi Coder Bot with leaf sprout antenna
  if (botId === "engineer") {
    return wrap(
      <>
        <defs>
          <linearGradient id={`${uid}-eng`} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#d1fae5" />
            <stop offset="100%" stopColor="#a7f3d0" />
          </linearGradient>
        </defs>
        <circle cx="18" cy="18" r="18" fill={`url(#${uid}-eng)`} />
        {/* Cute leaf sprout antenna */}
        <line x1="18" y1="12.5" x2="18" y2="9" stroke="#1e293b" strokeWidth="1.3" strokeLinecap="round" />
        <path d="M18 9.2c-2.2-1.8-4-.5-3.4 1.1c.5 1.3 2.6 1 3.4-.3" fill="#34d399" stroke="#1e293b" strokeWidth="1.1" />
        <path d="M18 9.2c2.2-1.8 4-.5 3.4 1.1c-.5 1.3-2.6 1-3.4-.3" fill="#6ee7b7" stroke="#1e293b" strokeWidth="1.1" />
        {/* Side headphones/ears */}
        <rect x="6.5" y="17.5" width="3" height="5.5" rx="1.5" fill="#10b981" stroke="#1e293b" strokeWidth="1.2" />
        <rect x="26.5" y="17.5" width="3" height="5.5" rx="1.5" fill="#10b981" stroke="#1e293b" strokeWidth="1.2" />
        {/* Rounded bot shell + dark visor screen */}
        <rect x="8.8" y="12.6" width="18.4" height="15" rx="7.2" fill="#ffffff" stroke="#1e293b" strokeWidth="1.4" />
        <rect x="11.2" y="15.2" width="13.6" height="8.6" rx="4.2" fill="#0f172a" />
        {/* Glowing cyan cute eyes & smile inside screen */}
        <circle cx="15" cy="19" r="1.4" fill="#5eead4" />
        <circle cx="21" cy="19" r="1.4" fill="#5eead4" />
        <circle cx="14.6" cy="18.6" r="0.45" fill="#ffffff" />
        <circle cx="20.6" cy="18.6" r="0.45" fill="#ffffff" />
        <path d="M16.4 21.2q1.6 1.2 3.2 0" fill="none" stroke="#5eead4" strokeWidth="1.2" strokeLinecap="round" />
        {/* Rosy cheeks on visor edge */}
        <ellipse cx="12.6" cy="21" rx="1.1" ry="0.65" fill="#ff9eb5" opacity="0.9" />
        <ellipse cx="23.4" cy="21" rx="1.1" ry="0.65" fill="#ff9eb5" opacity="0.9" />
      </>,
    );
  }

  // 5. Critic (验收官) — Soft Amber/Cream Inspector Bunny with green verify check badge
  if (botId === "critic") {
    return wrap(
      <>
        <defs>
          <linearGradient id={`${uid}-cri`} x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stopColor="#fef3c7" />
            <stop offset="100%" stopColor="#fde68a" />
          </linearGradient>
        </defs>
        <circle cx="18" cy="18" r="18" fill={`url(#${uid}-cri)`} />
        {/* Tall bunny ears */}
        <ellipse cx="14" cy="10.2" rx="2.5" ry="5.5" transform="rotate(-10 14 10.2)" fill="#ffffff" stroke="#1e293b" strokeWidth="1.3" />
        <ellipse cx="22" cy="10.2" rx="2.5" ry="5.5" transform="rotate(10 22 10.2)" fill="#ffffff" stroke="#1e293b" strokeWidth="1.3" />
        <ellipse cx="14" cy="10.5" rx="1.1" ry="3.2" transform="rotate(-10 14 10.5)" fill="#fbcfe8" />
        <ellipse cx="22" cy="10.5" rx="1.1" ry="3.2" transform="rotate(10 22 10.5)" fill="#fbcfe8" />
        {/* Bunny face */}
        <ellipse cx="18" cy="21.4" rx="9" ry="7.6" fill="#ffffff" stroke="#1e293b" strokeWidth="1.4" />
        {/* Attentive sparkling eyes */}
        <circle cx="14.7" cy="20.4" r="1.35" fill="#1e293b" />
        <circle cx="21.3" cy="20.4" r="1.35" fill="#1e293b" />
        <circle cx="14.3" cy="19.9" r="0.45" fill="#ffffff" />
        <circle cx="20.9" cy="19.9" r="0.45" fill="#ffffff" />
        <ellipse cx="11.7" cy="22.6" rx="1.5" ry="0.9" fill="#ff9eb5" />
        <ellipse cx="24.3" cy="22.6" rx="1.5" ry="0.9" fill="#ff9eb5" />
        <path d="M16.6 22.8q1.4 1.2 2.8 0" fill="none" stroke="#1e293b" strokeWidth="1.2" strokeLinecap="round" />
        {/* Cute emerald check badge on corner */}
        <circle cx="27.2" cy="26.8" r="4.5" fill="#10b981" stroke="#ffffff" strokeWidth="1.2" />
        <path d="M25.4 26.8l1.2 1.2 2.4-2.5" fill="none" stroke="#ffffff" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" />
      </>,
    );
  }

  // 6. Custom role bot — Deterministic cute Pastel Mochi Spirit
  const [c1, c2, c3] = CUSTOM_PALETTES[hashBotId(botId) % CUSTOM_PALETTES.length];
  return wrap(
    <>
      <defs>
        <linearGradient id={`${uid}-cus`} x1="0%" y1="0%" x2="100%" y2="100%">
          <stop offset="0%" stopColor={c1} />
          <stop offset="100%" stopColor={c2} />
        </linearGradient>
      </defs>
      <circle cx="18" cy="18" r="18" fill={`url(#${uid}-cus)`} />
      <circle cx="12" cy="12" r="2.2" fill={c3} opacity="0.28" />
      <ellipse cx="18" cy="20" rx="9" ry="7.8" fill="#ffffff" stroke="#1e293b" strokeWidth="1.4" />
      <circle cx="14.6" cy="19.2" r="1.35" fill="#1e293b" />
      <circle cx="21.4" cy="19.2" r="1.35" fill="#1e293b" />
      <circle cx="14.2" cy="18.7" r="0.45" fill="#ffffff" />
      <circle cx="21" cy="18.7" r="0.45" fill="#ffffff" />
      <ellipse cx="11.6" cy="21.3" rx="1.5" ry="0.9" fill="#ff9eb5" />
      <ellipse cx="24.4" cy="21.3" rx="1.5" ry="0.9" fill="#ff9eb5" />
      <path d="M16.5 21.8q1.5 1.3 3 0" fill="none" stroke="#1e293b" strokeWidth="1.2" strokeLinecap="round" />
    </>,
  );
}
