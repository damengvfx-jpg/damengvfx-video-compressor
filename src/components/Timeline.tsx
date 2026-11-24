import { useCallback, useEffect, useRef, useState } from "react";
import { clock } from "../api";

interface Props {
  duration: number;
  fps: number;
  peaks: number[];
  peaksPerSec: number;
  current: number;
  inPoint: number;
  outPoint: number;
  onSeek: (t: number) => void;
  onIn: (t: number) => void;
  onOut: (t: number) => void;
}

const RULER = 24;
const STEPS = [0.04, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600];

export function Timeline({ duration, fps, peaks, peaksPerSec, current, inPoint, outPoint, onSeek, onIn, onOut }: Props) {
  const wrap = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const [view, setView] = useState<[number, number]>([0, duration || 1]);
  const [width, setWidth] = useState(800);
  const drag = useRef<null | "in" | "out" | "seek">(null);

  useEffect(() => setView([0, duration || 1]), [duration]);

  useEffect(() => {
    const el = wrap.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setWidth(el.clientWidth));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const toX = useCallback((t: number) => ((t - view[0]) / (view[1] - view[0])) * width, [view, width]);
  const toT = useCallback((x: number) => view[0] + (x / width) * (view[1] - view[0]), [view, width]);

  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    const h = c.parentElement!.clientHeight;
    const dpr = window.devicePixelRatio || 1;
    c.width = width * dpr;
    c.height = h * dpr;
    c.style.width = `${width}px`;
    c.style.height = `${h}px`;
    const g = c.getContext("2d")!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, width, h);

    // ruler
    const span = view[1] - view[0];
    const step = STEPS.find((s) => (s / span) * width >= 90) ?? 600;
    g.font = "10px 'SF Mono', 'JetBrains Mono', Menlo, monospace";
    g.textBaseline = "middle";
    const first = Math.ceil(view[0] / step) * step;
    for (let t = first; t <= view[1]; t += step) {
      const x = Math.round(toX(t)) + 0.5;
      g.strokeStyle = "rgba(255,255,255,0.16)";
      g.beginPath();
      g.moveTo(x, RULER - 8);
      g.lineTo(x, RULER);
      g.stroke();
      g.fillStyle = "rgba(255,255,255,0.45)";
      const label = step < 1 ? `${clock(Math.floor(t))}+${Math.round((t % 1) * fps)}f` : clock(t);
      g.fillText(label, x + 4, RULER / 2 - 1);
      for (let k = 1; k < 5; k++) {
        const xx = Math.round(toX(t + (step * k) / 5)) + 0.5;
        g.strokeStyle = "rgba(255,255,255,0.07)";
        g.beginPath();
        g.moveTo(xx, RULER - 4);
        g.lineTo(xx, RULER);
        g.stroke();
      }
    }

    // waveform
    const top = RULER + 6;
    const mid = top + (h - top) / 2;
    const amp = (h - top) / 2 - 6;
    const grad = g.createLinearGradient(0, 0, width, 0);
    grad.addColorStop(0, "#ffb347");
    grad.addColorStop(0.5, "#ff3d81");
    grad.addColorStop(1, "#7b5cff");
    const xi = toX(inPoint);
    const xo = toX(outPoint);
    for (let x = 0; x < width; x += 2) {
      const t0 = toT(x);
      const t1 = toT(x + 2);
      const i0 = Math.max(0, Math.floor(t0 * peaksPerSec));
      const i1 = Math.min(peaks.length, Math.max(i0 + 1, Math.ceil(t1 * peaksPerSec)));
      let m = 0;
      for (let i = i0; i < i1; i++) m = Math.max(m, peaks[i] ?? 0);
      const v = Math.sqrt(m / 255) * amp;
      g.fillStyle = x >= xi && x <= xo ? grad : "rgba(255,255,255,0.14)";
      g.fillRect(x, mid - v, 1.4, Math.max(1, v * 2));
    }
    g.fillStyle = "rgba(255,255,255,0.06)";
    g.fillRect(0, mid, width, 1);

    // trimmed areas
    g.fillStyle = "rgba(5,6,10,0.55)";
    if (xi > 0) g.fillRect(0, RULER, Math.min(xi, width), h - RULER);
    if (xo < width) g.fillRect(Math.max(0, xo), RULER, width - Math.max(0, xo), h - RULER);

    // in/out handles
    const handle = (x: number, label: string, left: boolean) => {
      if (x < -20 || x > width + 20) return;
      g.fillStyle = "#3de1ff";
      g.fillRect(x - 1, RULER, 2, h - RULER);
      g.beginPath();
      const w = 22;
      const y = RULER;
      g.roundRect(left ? x : x - w, y, w, 18, left ? [0, 6, 6, 0] : [6, 0, 0, 6]);
      g.fill();
      g.fillStyle = "#04121a";
      g.font = "600 11px 'PingFang SC', 'Noto Sans SC', sans-serif";
      g.fillText(label, left ? x + 5 : x - w + 5, y + 9.5);
    };
    handle(xi, "入", true);
    handle(xo, "出", false);

    // playhead
    const xp = toX(current);
    if (xp >= -2 && xp <= width + 2) {
      g.fillStyle = "#ffffff";
      g.fillRect(xp - 0.75, 0, 1.5, h);
      g.beginPath();
      g.moveTo(xp - 6, 0);
      g.lineTo(xp + 6, 0);
      g.lineTo(xp, 8);
      g.closePath();
      g.fill();
    }
  }, [view, width, peaks, peaksPerSec, current, inPoint, outPoint, fps, toX, toT]);

  const clampT = (t: number) => Math.min(duration, Math.max(0, t));
  const local = (e: React.MouseEvent | MouseEvent) => e.clientX - canvas.current!.getBoundingClientRect().left;

  const onDown = (e: React.MouseEvent) => {
    const x = local(e);
    if (Math.abs(x - toX(inPoint)) < 8) drag.current = "in";
    else if (Math.abs(x - toX(outPoint)) < 8) drag.current = "out";
    else {
      drag.current = "seek";
      onSeek(clampT(toT(x)));
    }
    const move = (ev: MouseEvent) => {
      const t = clampT(toT(local(ev)));
      if (drag.current === "in") onIn(Math.min(t, outPoint - 1));
      else if (drag.current === "out") onOut(Math.max(t, inPoint + 1));
      else onSeek(t);
    };
    const up = () => {
      drag.current = null;
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  const onWheel = (e: React.WheelEvent) => {
    const span = view[1] - view[0];
    if (Math.abs(e.deltaX) > Math.abs(e.deltaY) || e.shiftKey) {
      const d = ((e.shiftKey ? e.deltaY : e.deltaX) / width) * span;
      const s = Math.min(Math.max(0, view[0] + d), duration - span);
      setView([s, s + span]);
      return;
    }
    const t = toT(local(e));
    const k = Math.exp(e.deltaY * 0.002);
    const ns = Math.min(duration, Math.max(2 / fps * 20, span * k));
    let a = t - ((t - view[0]) / span) * ns;
    a = Math.max(0, Math.min(a, duration - ns));
    setView([a, a + ns]);
  };

  const zoomTo = (center: number, span: number) => {
    const s = Math.min(duration, span);
    const a = Math.max(0, Math.min(center - s / 2, duration - s));
    setView([a, a + s]);
  };

  const hover = (e: React.MouseEvent) => {
    const x = local(e);
    const near = Math.abs(x - toX(inPoint)) < 8 || Math.abs(x - toX(outPoint)) < 8;
    canvas.current!.style.cursor = near ? "ew-resize" : "pointer";
  };

  return (
    <div className="timeline">
      <div className="timeline-tools">
        <span className="hint">滚轮缩放 · Shift+滚轮平移 · 拖动青色把手调整入/出点</span>
        <div className="zoom-btns">
          <button className="chip" onClick={() => zoomTo(inPoint, 20)}>放大入点</button>
          <button className="chip" onClick={() => zoomTo(outPoint, 20)}>放大出点</button>
          <button className="chip" onClick={() => zoomTo(current, 20)}>放大播放头</button>
          <button className="chip" onClick={() => setView([0, duration])}>全部</button>
        </div>
      </div>
      <div className="timeline-canvas" ref={wrap} onMouseDown={onDown} onWheel={onWheel} onMouseMove={hover}>
        <canvas ref={canvas} />
      </div>
    </div>
  );
}
