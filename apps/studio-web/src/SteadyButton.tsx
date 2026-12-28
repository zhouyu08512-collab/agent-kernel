import React, { useEffect, useRef, useState } from "react";
import { holdClick, track } from "./steadyButton.ts";
import { useText } from "./usePrefs.ts";

type Props = React.ButtonHTMLAttributes<HTMLButtonElement>;

// A drop-in <button> for approval-type decisions. See steadyButton.ts for why.
// The hint is absolutely positioned so showing it never moves anything itself.
export function SteadyButton({ onClick, className, children, ...rest }: Props): React.ReactElement {
  const { t } = useText();
  const ref = useRef<HTMLButtonElement | null>(null);
  const [held, setHeld] = useState(false);
  useEffect(() => (ref.current ? track(ref.current) : undefined), []);
  useEffect(() => {
    if (!held) return;
    const timer = window.setTimeout(() => setHeld(false), 1600);
    return () => window.clearTimeout(timer);
  }, [held]);
  return (
    <span className="steady-wrap">
      <button
        {...rest}
        ref={ref}
        className={held ? `${className ?? ""} steady-held` : className}
        onClick={(event) => {
          if (ref.current && holdClick(ref.current, event.detail)) {
            event.preventDefault();
            setHeld(true);
            return;
          }
          setHeld(false);
          onClick?.(event);
        }}
      >
        {children}
      </button>
      {held && (
        <span className="steady-hint" role="status">
          {t("按钮刚移动过位置，确认后请再点一次")}
        </span>
      )}
    </span>
  );
}
