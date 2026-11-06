// Trackpad and touch gestures shared by the main plot (plot.ts) and the viewer charts
// (viewer/areazoom.ts): a pinch zooms x and y together by one factor around the pointer
// (Alt/Option = x only, Shift = y only, as the area zoom). The zoom maths is in zoom.ts.
//   - Chrome, Firefox and Safari on macOS send a trackpad pinch as ctrl+wheel;
//   - Safari also sends gesture* events (while one is active the ctrl+wheel is ignored, so the
//     zoom is never applied twice; on iOS they come with touch pointers and are skipped);
//   - two touch pointers pinch, one touch pointer pans (when the chart pans).
// `start` marks the first event of a gesture: the caller pushes one undo step then.
import { GestureClock, pinchAxes, type PinchAxes } from "./zoom";

export interface GestureHandlers {
  /** Pinch: zoom by `f` (< 1 = in) around the client point (cx, cy). */
  zoom(f: number, cx: number, cy: number, axes: PinchAxes, start: boolean): void;
  /** Wheel without ctrl (two-finger scroll); absent = the page scrolls as usual. */
  wheel?(e: WheelEvent, start: boolean): void;
  /** One-finger touch drag by (dx, dy) px; absent = no touch pan. */
  pan?(dx: number, dy: number, start: boolean): void;
}

/** Installs the gestures on `el`; returns a function that removes them. */
export function installPinch(el: HTMLElement, h: GestureHandlers): () => void {
  const clock = new GestureClock();
  let gesturing = false;
  let g0 = 1;
  let gStart = false;
  let touchStart = false;
  const pts = new Map<number, { x: number; y: number }>();
  const on: [string, (e: Event) => void, AddEventListenerOptions?][] = [];
  const add = <E extends Event>(type: string, fn: (e: E) => void, o?: AddEventListenerOptions) => on.push([type, fn as (e: Event) => void, o]);

  add<WheelEvent>(
    "wheel",
    (e) => {
      if (e.ctrlKey) {
        e.preventDefault();
        if (gesturing) return;
        const unit = e.deltaMode === 1 ? 16 : 1;
        h.zoom(Math.exp(e.deltaY * unit * 0.01), e.clientX, e.clientY, pinchAxes(e), clock.start(e.timeStamp));
      } else if (h.wheel) {
        e.preventDefault();
        h.wheel(e, clock.start(e.timeStamp));
      }
    },
    { passive: false },
  );
  add("gesturestart", (e) => {
    e.preventDefault();
    g0 = 1;
    gStart = true;
    gesturing = true;
  });
  add("gestureend", (e) => {
    e.preventDefault();
    g0 = 1;
    gesturing = false;
  });
  add("gesturechange", (e) => {
    e.preventDefault();
    const ge = e as unknown as { scale: number; clientX: number; clientY: number; altKey: boolean; shiftKey: boolean };
    if (pts.size >= 2 || !(ge.scale > 0) || !Number.isFinite(ge.scale)) return;
    const f = g0 / ge.scale;
    g0 = ge.scale;
    h.zoom(f, ge.clientX, ge.clientY, pinchAxes(ge), gStart);
    gStart = false;
  });
  add<PointerEvent>("pointerdown", (e) => {
    if (e.pointerType !== "touch") return;
    pts.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (pts.size === 1) touchStart = true;
  });
  add<PointerEvent>("pointermove", (e) => {
    const prev = pts.get(e.pointerId);
    if (e.pointerType !== "touch" || !prev) return;
    e.preventDefault();
    if (pts.size === 1 && h.pan) {
      h.pan(e.clientX - prev.x, e.clientY - prev.y, touchStart);
      touchStart = false;
    } else if (pts.size === 2) {
      const other = [...pts.entries()].find(([id]) => id !== e.pointerId)![1];
      const d0 = Math.hypot(prev.x - other.x, prev.y - other.y);
      const d1 = Math.hypot(e.clientX - other.x, e.clientY - other.y);
      if (d0 > 10 && d1 > 10) {
        h.zoom(d0 / d1, (e.clientX + other.x) / 2, (e.clientY + other.y) / 2, "xy", touchStart);
        touchStart = false;
      }
    }
    pts.set(e.pointerId, { x: e.clientX, y: e.clientY });
  });
  const end = (e: PointerEvent) => pts.delete(e.pointerId);
  add("pointerup", end);
  add("pointercancel", end);

  for (const [t, fn, o] of on) el.addEventListener(t, fn, o);
  return () => {
    for (const [t, fn, o] of on) el.removeEventListener(t, fn, o);
  };
}
