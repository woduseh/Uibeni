import { type PointerEvent, useEffect, useLayoutEffect, useRef, useState } from 'react';

const INITIAL = { zoom: 1, x: 0, y: 0 };

function viewport(zoom: number, x: number, y: number) {
  const bound = Math.max(120, (zoom - 1) * 260);
  return { zoom, x: Math.max(-bound, Math.min(bound, x)), y: Math.max(-bound, Math.min(bound, y)) };
}

export function useCanvasZoom(slotId: string) {
  const [view, setView] = useState(INITIAL);
  const bodyRef = useRef<HTMLDivElement>(null);
  const drag = useRef<{ startX: number; startY: number; x: number; y: number } | null>(null);
  const { zoom, x, y } = view;
  const previousSlot = useRef(slotId);
  useLayoutEffect(() => {
    if (slotId === previousSlot.current) return;
    previousSlot.current = slotId;
    drag.current = null;
    setView(INITIAL);
  }, [slotId]);

  useEffect(() => {
    const body = bodyRef.current;
    if (!body) return;
    function wheel(event: WheelEvent) {
      const frame =
        event.target instanceof Element
          ? event.target.closest('.pane-frame, .wipe-stage, .onion-stage')
          : null;
      if (!frame) return;
      event.preventDefault();
      const bounds = frame.getBoundingClientRect();
      const cx = event.clientX - bounds.left - bounds.width / 2;
      const cy = event.clientY - bounds.top - bounds.height / 2;
      const factor = event.deltaY < 0 ? 1.22 : 1 / 1.22;
      setView((cur) => {
        const next = Math.max(1, Math.min(4, Math.round(cur.zoom * factor * 100) / 100));
        if (next <= 1.04) return INITIAL;
        if (next === cur.zoom) return cur;
        const delta = 1 / next - 1 / cur.zoom;
        return viewport(next, cur.x + cx * delta, cur.y + cy * delta);
      });
    }
    body.addEventListener('wheel', wheel, { passive: false });
    return () => body.removeEventListener('wheel', wheel);
  }, []);

  function cycleZoom() {
    setView((cur) => (cur.zoom >= 2.5 ? INITIAL : viewport(cur.zoom < 1.5 ? 2 : 3, cur.x, cur.y)));
  }
  function endPan() {
    drag.current = null;
  }
  const gestures = {
    onDoubleClick: () => setView(zoom > 1.05 ? INITIAL : viewport(2, 0, 0)),
    onPointerDown(event: PointerEvent<HTMLDivElement>) {
      if (zoom <= 1) return;
      event.currentTarget.setPointerCapture(event.pointerId);
      drag.current = { startX: event.clientX, startY: event.clientY, x, y };
    },
    onPointerMove(event: PointerEvent<HTMLDivElement>) {
      const start = drag.current;
      if (!start) return;
      setView(
        viewport(
          zoom,
          start.x + (event.clientX - start.startX) / zoom,
          start.y + (event.clientY - start.startY) / zoom,
        ),
      );
    },
    onPointerUp: endPan,
    onPointerCancel: endPan,
    onLostPointerCapture: endPan,
  };
  const transform =
    zoom > 1 ? { transform: `scale(${zoom}) translate(${x}px, ${y}px)` } : undefined;
  return { bodyRef, zoom, cycleZoom, gestures, transform };
}
