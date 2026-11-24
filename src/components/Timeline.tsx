import { useCallback, useEffect, useRef, useState } from "react";
import { clock } from "../api";

export interface Lane {
  kind: "video" | "audio";
  label: string;
  /** Clip position on the timeline (seconds) */
  start: number;
  duration: number;
  peaks?: number[];
  tone: "main" | "aux";
  badge?: string;
}

export interface Marker {
  t: number;
  label: string;
}

interface Props {
  duration: number;
  lanes?: Lane[];
  range?: [number, number];
  valid?: [number, number] | null;
  markers?: Marker[];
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

export function Timeline({ duration, lanes, range, valid, markers, fps, peaks, peaksPerSec, current, inPoint, outPoint, onSeek, onIn, onOut }: Props) {
  const wrap = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const r0 = range ? range[0] : 0;
  const r1 = range ? range[1] : duration || 1;
  const [view, setView] = useState<[number, number]>([r0, r1]);
  const [width, setWidth] = useState(800);
  const drag = useRef<null | "in" | "out" | "seek">(null);

  useEffect(() => setView([r0, r1]), [r0, r1]);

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

    const xi = toX(inPoint);
    const xo = toX(outPoint);
    const grad = g.createLinearGradient(0, 0, width, 0);
    grad.addColorStop(0, "#ffb347");
    grad.addColorStop(0.5, "#ff3d81");
    grad.addColorStop(1, "#7b5cff");
    const drawWave = (pk: number[], offset: number, top: number, bottom: number, clipStart: number, clipEnd: number, fill: CanvasGradient | string) => {
      const mid = (top + bottom) / 2;
      const amp = (bottom - top) / 2 - 3;
      for (let x = 0; x < width; x += 2) {
        const t0 = toT(x);
        if (t0 < clipStart || t0 > clipEnd) continue;
        const t1 = toT(x + 2);
        const i0 = Math.max(0, Math.floor((t0 - offset) * peaksPerSec));
        const i1 = Math.min(pk.length, Math.max(i0 + 1, Math.ceil((t1 - offset) * peaksPerSec)));
        let m = 0;
        for (let i = i0; i < i1; i++) m = Math.max(m, pk[i] ?? 0);
        const v = Math.sqrt(m / 255) * amp;
        g.fillStyle = x >= xi && x <= xo ? fill : "rgba(255,255,255,0.14)";
        g.fillRect(x, mid - v, 1.4, Math.max(1, v * 2));
      }
      g.fillStyle = "rgba(255,255,255,0.06)";
      g.fillRect(0, mid, width, 1);
    };
    if (!lanes || lanes.length === 0) {
      drawWave(peaks, 0, RULER + 6, h, 0, duration, grad);
    } else {
      const top0 = RULER + 4;
      const vh = 24;
      const nv = lanes.filter((l) => l.kind === "video").length;
      const na = lanes.length - nv;
      const ah = na ? (h - top0 - nv * (vh + 4) - na * 4) / na : 0;
      let y = top0;
      for (const l of lanes) {
        const lh = l.kind === "video" ? vh : ah;
        const c0 = Math.max(0, toX(l.start));
        const c1 = Math.min(width, toX(l.start + l.duration));
        const col = l.tone === "main" ? "255,61,129" : "61,225,255";
        if (c1 > c0) {
          g.fillStyle = `rgba(${col},${l.kind === "video" ? 0.22 : 0.07})`;
          g.beginPath();
          g.roundRect(c0, y, c1 - c0, lh, 5);
          g.fill();
          g.strokeStyle = `rgba(${col},0.45)`;
          g.lineWidth = 1;
          g.stroke();
          if (l.kind === "video") {
            for (let x = Math.ceil(c0 / 14) * 14; x < c1; x += 14) {
              g.fillStyle = `rgba(${col},0.18)`;
              g.fillRect(x, y + 3, 8, lh - 6);
            }
          } else if (l.peaks) {
            const lg = g.createLinearGradient(0, 0, width, 0);
            if (l.tone === "main") { lg.addColorStop(0, "#ffb347"); lg.addColorStop(1, "#ff3d81"); }
            else { lg.addColorStop(0, "#3de1ff"); lg.addColorStop(1, "#7b5cff"); }
            drawWave(l.peaks, l.start, y, y + lh, l.start, l.start + l.duration, lg);
          }
        }
        g.font = "600 11px 'PingFang SC', 'Noto Sans SC', sans-serif";
        const text = l.label + (l.badge ? `  ·  ${l.badge}` : "");
        const tw = g.measureText(text).width + 14;
        g.fillStyle = "rgba(5,6,10,0.78)";
        g.beginPath();
        g.roundRect(6, y + 3, tw, 18, 5);
        g.fill();
        g.fillStyle = `rgb(${col})`;
        g.fillText(text, 13, y + 12.5);
        y += lh + 4;
      }
    }
    if (valid) {
      const va = toX(valid[0]);
      const vb = toX(valid[1]);
      g.fillStyle = "rgba(90,92,110,0.28)";
      if (va > 0) g.fillRect(0, RULER, Math.min(va, width), h - RULER);
      if (vb < width) g.fillRect(Math.max(0, vb), RULER, width - Math.max(0, vb), h - RULER);
    }
    for (const m of markers ?? []) {
      const x = toX(m.t);
      if (x < -50 || x > width + 50) continue;
      g.fillStyle = "#ffd36b";
      g.beginPath();
      g.moveTo(x, RULER);
      g.lineTo(x + 6, RULER + 6);
      g.lineTo(x, RULER + 12);
      g.closePath();
      g.fill();
      g.fillRect(x - 0.5, RULER, 1, h - RULER);
    }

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
  }, [view, width, peaks, peaksPerSec, current, inPoint, outPoint, fps, toX, toT, lanes, valid, markers, duration]);

  const lo = valid ? valid[0] : 0;
  const hi = valid ? valid[1] : duration;
  const clampT = (t: number) => Math.min(duration, Math.max(0, t));
  const clampMark = (t: number) => Math.min(hi, Math.max(lo, t));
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
      if (drag.current === "in") onIn(Math.min(clampMark(t), outPoint - 1));
      else if (drag.current === "out") onOut(Math.max(clampMark(t), inPoint + 1));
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
      const s = Math.min(Math.max(r0, view[0] + d), r1 - span);
      setView([s, s + span]);
      return;
    }
    const t = toT(local(e));
    const k = Math.exp(e.deltaY * 0.002);
    const ns = Math.min(r1 - r0, Math.max(2 / fps * 20, span * k));
    let a = t - ((t - view[0]) / span) * ns;
    a = Math.max(r0, Math.min(a, r1 - ns));
    setView([a, a + ns]);
  };

  const zoomTo = (center: number, span: number) => {
    const s = Math.min(r1 - r0, span);
    const a = Math.max(r0, Math.min(center - s / 2, r1 - s));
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
          <button className="chip" onClick={() => setView([r0, r1])}>全部</button>
        </div>
      </div>
      <div className={`timeline-canvas ${lanes && lanes.length > 1 ? "multi" : ""}`} ref={wrap} onMouseDown={onDown} onWheel={onWheel} onMouseMove={hover}>
        <canvas ref={canvas} />
      </div>
    </div>
  );
}
