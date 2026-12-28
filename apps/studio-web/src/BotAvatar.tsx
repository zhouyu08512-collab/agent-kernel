import React, { useEffect, useRef } from "react";
import { LumicoreMode, resolveLumicoreSpec } from "./lumicore";
import { createMascot, Mascot, registerMascot, wakeMascots } from "./lumicoreScheduler";

export function BotAvatar({
  botId,
  appearance,
  size,
  mode = "idle",
  draggable = false
}: {
  botId: string;
  appearance?: { shape?: string; accent_color?: string } | null;
  size: number;
  mode?: LumicoreMode;
  draggable?: boolean;
}): React.ReactElement {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const mascotRef = useRef<Mascot | null>(null);
  const lastPoint = useRef({ x: 0, y: 0 });
  const shape = appearance?.shape;
  const color = appearance?.accent_color;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const spec = resolveLumicoreSpec(botId, { shape, accent_color: color });
    const mascot = createMascot(canvas, size, spec, "idle", draggable);
    mascotRef.current = mascot;
    return registerMascot(mascot);
  }, [botId, shape, color, size, draggable]);

  useEffect(() => {
    if (!mascotRef.current) return;
    mascotRef.current.mode = mode;
    wakeMascots();
  }, [mode, botId, shape, color, size, draggable]);

  const release = () => {
    const mascot = mascotRef.current;
    if (!mascot?.dragging) return;
    mascot.dragging = false;
    mascot.dragYaw = Math.atan2(Math.sin(mascot.dragYaw), Math.cos(mascot.dragYaw));
    mascot.dragEndMs = performance.now();
  };

  const dragHandlers = draggable
    ? {
        onPointerDown: (e: React.PointerEvent<HTMLCanvasElement>) => {
          if (!mascotRef.current) return;
          mascotRef.current.dragging = true;
          lastPoint.current = { x: e.clientX, y: e.clientY };
          e.currentTarget.setPointerCapture(e.pointerId);
          wakeMascots();
        },
        onPointerMove: (e: React.PointerEvent<HTMLCanvasElement>) => {
          const mascot = mascotRef.current;
          if (!mascot?.dragging) return;
          mascot.dragYaw += (e.clientX - lastPoint.current.x) * 0.015;
          const pitch = mascot.dragPitch + (e.clientY - lastPoint.current.y) * 0.013;
          mascot.dragPitch = Math.max(-0.95, Math.min(0.95, pitch));
          lastPoint.current = { x: e.clientX, y: e.clientY };
        },
        onPointerUp: release,
        onPointerCancel: release
      }
    : {};

  return (
    <canvas
      ref={canvasRef}
      className={draggable ? "bot-avatar bot-avatar-drag" : "bot-avatar"}
      style={{ inlineSize: size, blockSize: size }}
      aria-hidden="true"
      {...dragHandlers}
    />
  );
}
