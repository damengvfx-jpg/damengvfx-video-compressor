import { forwardRef, useCallback, useEffect, useMemo, useRef, useState, type VideoHTMLAttributes } from "react";
import Hls from "hls.js";
import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  api, clock, dirname, mb, stem, timecode,
  type Alignment, type AutoTrim, type SyncResult, type DenoiseLevel, type DenoisePreview, type ExportResult, type MediaInfo, type Plan, type Progress, type Quality, type ToolStatus,
} from "./api";
import { LogoMark } from "./components/Logo";
import { Timeline, type Lane, type Marker } from "./components/Timeline";
import wechatQr from "./assets/wechat.jpg";

const APP_VERSION = "0.4.0";

function camMeta(i: MediaInfo) {
  const v = i.video;
  const ext = i.fileName.split(".").pop()?.toUpperCase() ?? "";
  const res = v ? (v.height >= 2000 ? "4K" : `${v.height}P`) : "";
  const bits = v ? (v.pixFmt.includes("10") ? "10bit" : "8bit") : "";
  const gb = i.size >= 1e9 ? `${(i.size / 1e9).toFixed(2)} GB` : `${(i.size / 1e6).toFixed(0)} MB`;
  const fps = v ? `${v.fps.toFixed(v.fps % 1 ? 2 : 0)}fps` : "";
  return [ext, res, fps, bits, gb].filter(Boolean).join(" · ");
}

const words = (s: string) => s.split(/[,，、;；\s]+/).map((w) => w.trim()).filter(Boolean);

const VIDEO_EXT = ["mp4", "mov", "mxf", "m4v", "mts", "m2ts", "avi", "mkv"];
const PEAKS_PER_SEC = 50;
const isMac = navigator.userAgent.includes("Mac");
const MAIN = "1-主机位";
const AUX = "2-辅机位";
const isVideo = (p: string) => VIDEO_EXT.includes(p.split(".").pop()?.toLowerCase() || "");

interface Cam { info: MediaInfo; streams: number[]; peaks: number[] }

/** Still frames from the original file, for formats the system player can't decode. */
function useStill(path: string | undefined, t: number, enabled: boolean) {
  const [img, setImg] = useState<string | null>(null);
  const busy = useRef(false);
  const want = useRef<{ p: string; t: number } | null>(null);
  const run = useCallback(async () => {
    if (busy.current || !want.current) return;
    const job = want.current;
    want.current = null;
    busy.current = true;
    try {
      setImg(convertFileSrc(await api.frame(job.p, job.t)));
    } catch {
      /* keep last frame */
    }
    busy.current = false;
    if (want.current) run();
  }, []);
  const frame = Math.round(t * 25);
  useEffect(() => {
    if (!enabled || !path) return;
    want.current = { p: path, t: frame / 25 };
    const h = setTimeout(run, 30);
    return () => clearTimeout(h);
  }, [path, frame, enabled, run]);
  useEffect(() => setImg(null), [path]);
  return enabled ? img : null;
}

function defaultStreams(mi: MediaInfo): number[] {
  const monos = mi.audio.filter((a) => a.channels === 1);
  return monos.length >= 2 && monos.length === mi.audio.length ? monos.slice(0, 2).map((a) => a.index) : mi.audio.slice(0, 1).map((a) => a.index);
}

function usePersisted<T>(key: string, init: T): [T, (v: T) => void] {
  const [v, setV] = useState<T>(() => {
    try {
      const s = localStorage.getItem(`dmvfx.${key}`);
      return s === null ? init : (JSON.parse(s) as T);
    } catch {
      return init;
    }
  });
  const set = useCallback((nv: T) => {
    setV(nv);
    localStorage.setItem(`dmvfx.${key}`, JSON.stringify(nv));
  }, [key]);
  return [v, set];
}

function Toggle({ on, onChange, disabled }: { on: boolean; onChange: (v: boolean) => void; disabled?: boolean }) {
  return (
    <button className={`toggle ${on ? "on" : ""}`} disabled={disabled} onClick={() => onChange(!on)} aria-pressed={on}>
      <span />
    </button>
  );
}

function Segmented<T extends string>({ value, options, onChange, disabled }: { value: T; options: [T, string][]; onChange: (v: T) => void; disabled?: boolean }) {
  return (
    <div className={`segmented ${disabled ? "disabled" : ""}`}>
      {options.map(([k, label]) => (
        <button key={k} className={value === k ? "active" : ""} disabled={disabled} onClick={() => onChange(k)}>
          {label}
        </button>
      ))}
    </div>
  );
}

const Icon = {
  play: <svg viewBox="0 0 24 24"><path d="M7 4.5v15l13-7.5z" fill="currentColor" /></svg>,
  pause: <svg viewBox="0 0 24 24"><path d="M6 4h4v16H6zM14 4h4v16h-4z" fill="currentColor" /></svg>,
  prev: <svg viewBox="0 0 24 24"><path d="M18 5v14l-9-7zM6 5h2v14H6z" fill="currentColor" /></svg>,
  next: <svg viewBox="0 0 24 24"><path d="M6 5v14l9-7zM16 5h2v14h-2z" fill="currentColor" /></svg>,
  toIn: <svg viewBox="0 0 24 24"><path d="M5 4h2v16H5zM20 5v14l-11-7z" fill="currentColor" /></svg>,
  toOut: <svg viewBox="0 0 24 24"><path d="M17 4h2v16h-2zM4 5v14l11-7z" fill="currentColor" /></svg>,
  folder: <svg viewBox="0 0 24 24"><path d="M3 6.5A1.5 1.5 0 0 1 4.5 5h5l2 2h8A1.5 1.5 0 0 1 21 8.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z" fill="none" stroke="currentColor" strokeWidth="1.6" /></svg>,
  film: <svg viewBox="0 0 24 24"><rect x="3" y="5" width="18" height="14" rx="2.5" fill="none" stroke="currentColor" strokeWidth="1.6" /><path d="M10 9.5v5l4.5-2.5z" fill="currentColor" /></svg>,
  check: <svg viewBox="0 0 24 24"><path d="M5 12.5l4.2 4.2L19 7" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" /></svg>,
  cross: <svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" /></svg>,
  wave: <svg viewBox="0 0 24 24"><path d="M3 12h2M7 8v8M11 4v16M15 7v10M19 10v4M21 12h0" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" /></svg>,
};

export default function App() {
  const [tools, setTools] = useState<ToolStatus[] | null>(null);
  const [info, setInfo] = useState<MediaInfo | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [src, setSrc] = useState<string | null>(null);
  const [live, setLive] = useState<{ main: string; aux: string | null; t0: number } | null>(null);
  const [starting, setStarting] = useState(false);
  const [liveError, setLiveError] = useState<string | null>(null);
  const liveRef = useRef(live);
  liveRef.current = live;
  const liveSeq = useRef(0);
  const liveMain = useRef<HTMLVideoElement>(null);
  const liveAux = useRef<HTMLVideoElement>(null);
  const [streams, setStreams] = useState<number[]>([]);
  const [peaks, setPeaks] = useState<number[]>([]);
  const [inPoint, setIn] = useState(0);
  const [outPoint, setOut] = useState(0);
  const [current, setCurrent] = useState(0);
  const [playing, setPlaying] = useState(false);

  const [denoiseOn, setDenoiseOn] = usePersisted("denoiseOn", false);
  const [level, setLevel] = usePersisted<DenoiseLevel>("denoiseLevel", "standard");
  const [loudnorm, setLoudnorm] = usePersisted("loudnorm", true);
  const [want720, setWant720] = usePersisted("want720", true);
  const [want1080, setWant1080] = usePersisted("want1080", false);
  const [kbps1080, setKbps1080] = usePersisted("kbps1080", 3500);
  const [limitMb, setLimitMb] = usePersisted<number | null>("limitMb", 300);
  const [fpsOut, setFpsOut] = usePersisted<string>("fpsOut", "source");
  const [audioKbps, setAudioKbps] = usePersisted<string>("audioKbps", "128");
  const [startWords, setStartWords] = usePersisted("startWords", "");
  const [endWords, setEndWords] = usePersisted("endWords", "");
  const [wordsOpen, setWordsOpen] = useState(false);
  const [quality, setQuality] = usePersisted<Quality>("quality", "standard");
  const [outDir, setOutDir] = useState("");
  const [baseName, setBaseName] = useState("");
  const [plan, setPlan] = useState<Plan | null>(null);

  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [stageLog, setStageLog] = useState<string[]>([]);
  const [result, setResult] = useState<ExportResult | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);

  const [ab, setAb] = useState<DenoisePreview | null>(null);
  const [abBusy, setAbBusy] = useState(false);
  const [abSide, setAbSide] = useState<"a" | "b">("b");
  const [abPlaying, setAbPlaying] = useState(false);
  const [abError, setAbError] = useState<string | null>(null);

  const [aux, setAux] = useState<Cam | null>(null);
  const [auxLoading, setAuxLoading] = useState(false);
  const [auxError, setAuxError] = useState<string | null>(null);
  const [alignment, setAlignment] = useState<Alignment>({ offset: 0, speed: 1 });
  const [sync, setSync] = useState<SyncResult | null>(null);
  const [syncBusy, setSyncBusy] = useState(false);
  const [syncError, setSyncError] = useState<string | null>(null);
  const [audioFrom, setAudioFrom] = useState<"main" | "aux">("main");
  const [wantMain, setWantMain] = usePersisted("wantMain", true);
  const [wantAux, setWantAux] = usePersisted("wantAux", true);
  const [trimInfo, setTrimInfo] = useState<AutoTrim | null>(null);
  const [trimBusy, setTrimBusy] = useState(false);
  const [trimError, setTrimError] = useState<string | null>(null);
  const [analyzePct, setAnalyzePct] = useState(0);
  const auxSeq = useRef(0);
  const auxRef = useRef<Cam | null>(null);
  auxRef.current = aux;
  const infoRef = useRef<MediaInfo | null>(null);
  infoRef.current = info;
  const alignRef = useRef(alignment);
  alignRef.current = alignment;

  const audioA = useRef<HTMLAudioElement>(null);
  const audioB = useRef<HTMLAudioElement>(null);
  const loadSeq = useRef(0);

  const fps = info?.video?.fps || 25;
  const duration = info?.duration || 0;
  const trimmed = Math.max(0, outPoint - inPoint);
  const snap = useCallback((t: number) => Math.round(t * fps) / fps, [fps]);
  const dual = !!info && !!aux;
  const auxStart = aux ? -alignment.offset / alignment.speed : 0;
  const auxLen = aux ? aux.info.duration / alignment.speed : 0;
  const valid = useMemo<[number, number] | null>(
    () => (dual ? [Math.ceil(Math.max(0, auxStart) * fps - 1e-6) / fps, Math.floor(Math.min(duration, auxStart + auxLen) * fps + 1e-6) / fps] : null),
    [dual, auxStart, auxLen, duration, fps],
  );
  const toAux = (t: number) => alignment.offset + alignment.speed * t;
  const fromAux = (t: number) => (t - alignment.offset) / alignment.speed;
  const audioAux = dual && audioFrom === "aux";
  const auxOut = dual && (toAux(current) < 0 || toAux(current) > (aux?.info.duration ?? 0));

  const auxT = aux ? Math.min(Math.max(toAux(current), 0), aux.info.duration - 0.04) : 0;
  const mainStill = useStill(info?.path, current, !!info && !playing);
  const auxStill = useStill(aux?.info.path, auxT, !!aux && !auxOut && !playing);

  const stopLive = useCallback((keepPos = true) => {
    liveSeq.current++;
    const v = liveMain.current;
    const l = liveRef.current;
    if (keepPos && l && v) setCurrent(Math.round(Math.min(duration, l.t0 + v.currentTime) * fps) / fps);
    v?.pause();
    liveAux.current?.pause();
    if (l) api.liveStop().catch(() => {});
    setLive(null);
    setPlaying(false);
    setStarting(false);
  }, [duration, fps]);

  const startLive = useCallback(async (t: number) => {
    if (!info) return;
    const seq = ++liveSeq.current;
    setStarting(true);
    setLiveError(null);
    try {
      const u = await api.liveStart(info.path, streams, dual && aux ? { input: aux.info.path, audioStreams: aux.streams, alignment } : null, audioAux, t);
      if (seq !== liveSeq.current) return;
      setLive({ ...u, t0: t });
    } catch (e) {
      if (seq === liveSeq.current) {
        setStarting(false);
        setLiveError(String(e));
      }
    }
  }, [info, streams, dual, aux, alignment, audioAux]);

  const now = () => (liveRef.current && liveMain.current ? liveRef.current.t0 + liveMain.current.currentTime : current);

  useEffect(() => {
    if (liveRef.current || starting) stopLive();
  }, [alignment, audioFrom, aux?.info.path, aux?.streams, info?.path, streams]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    api.toolStatus().then(setTools).catch(() => setTools([]));
  }, []);

  useEffect(() => {
    const un3 = listen<number>("analyze-progress", (e) => setAnalyzePct(e.payload));
    const un2 = listen<Progress>("export-progress", (e) => {
      setProgress(e.payload);
      setStageLog((log) => (log[log.length - 1] === e.payload.label ? log : [...log, e.payload.label]));
    });
    return () => {
      un2.then((f) => f());
      un3.then((f) => f());
    };
  }, []);

  const load = useCallback(async (path: string) => {
    const seq = ++loadSeq.current;
    setLoading(true);
    setLoadError(null);
    setResult(null);
    setAb(null);
    setSrc(null);
    setPeaks([]);
    try {
      const mi = await api.probe(path);
      if (seq !== loadSeq.current) return;
      if (!mi.video) throw new Error("这个文件里没有视频画面");
      const def = defaultStreams(mi);
      setSync(null);
      setTrimInfo(null);
      setInfo(mi);
      setStreams(def);
      setIn(0);
      setOut(mi.duration);
      setCurrent(0);
      setOutDir(dirname(path));
      setBaseName(stem(path));
      api.waveform(path, def).then((p) => seq === loadSeq.current && setPeaks(p)).catch(() => {});
      setSrc(convertFileSrc(path));
    } catch (e) {
      if (seq === loadSeq.current) setLoadError(String(e));
    } finally {
      if (seq === loadSeq.current) setLoading(false);
    }
  }, []);

  const loadAux = useCallback(async (path: string) => {
    const seq = ++auxSeq.current;
    setAuxLoading(true);
    setAuxError(null);
    setSync(null);
    setTrimInfo(null);
    setAlignment({ offset: 0, speed: 1 });
    setResult(null);
    try {
      const mi = await api.probe(path);
      if (seq !== auxSeq.current) return;
      if (!mi.video) throw new Error("这个文件里没有视频画面");
      const def = defaultStreams(mi);
      setAux({ info: mi, streams: def, peaks: [] });
      api.waveform(path, def).then((p) => seq === auxSeq.current && setAux((c) => (c ? { ...c, peaks: p } : c))).catch(() => {});
    } catch (e) {
      if (seq === auxSeq.current) setAuxError(String(e));
    } finally {
      if (seq === auxSeq.current) setAuxLoading(false);
    }
  }, []);

  const removeAux = () => {
    auxSeq.current++;
    setAux(null);
    setAuxError(null);
    setSync(null);
    setAudioFrom("main");
    setAlignment({ offset: 0, speed: 1 });
  };

  const swapCams = () => {
    if (!info || !aux) return;
    const m = info.path;
    load(aux.info.path);
    loadAux(m);
  };

  useEffect(() => {
    const un = getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type !== "drop") return;
      const vids = e.payload.paths.filter(isVideo);
      if (!vids.length) return;
      const dpr = window.devicePixelRatio || 1;
      const el = document.elementFromPoint(e.payload.position.x / dpr, e.payload.position.y / dpr);
      const slot = el?.closest("[data-slot]")?.getAttribute("data-slot");
      if (vids.length >= 2) {
        load(vids[0]);
        loadAux(vids[1]);
      } else if (slot === "aux") loadAux(vids[0]);
      else if (slot === "main" || !infoRef.current) load(vids[0]);
      else if (!auxRef.current) loadAux(vids[0]);
      else load(vids[0]);
    });
    return () => {
      un.then((f) => f());
    };
  }, [load, loadAux]);

  const pickFile = async () => {
    const p = await open({ multiple: false, directory: false, filters: [{ name: "视频文件", extensions: [...VIDEO_EXT, ...VIDEO_EXT.map((e) => e.toUpperCase())] }] });
    if (typeof p === "string") load(p);
  };
  const pickAux = async () => {
    const p = await open({ multiple: false, directory: false, filters: [{ name: "视频文件", extensions: [...VIDEO_EXT, ...VIDEO_EXT.map((e) => e.toUpperCase())] }] });
    if (typeof p === "string") loadAux(p);
  };
  const pickDir = async () => {
    const p = await open({ directory: true, defaultPath: outDir || undefined });
    if (typeof p === "string") setOutDir(p);
  };

  useEffect(() => {
    if (!info) return;
    api.waveform(info.path, streams).then(setPeaks).catch(() => {});
    setAb(null);
  }, [streams]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (trimmed <= 0) return setPlan(null);
    api.plan(trimmed, 3000, kbps1080, limitMb, Number(audioKbps)).then(setPlan).catch(() => {});
  }, [trimmed, kbps1080, limitMb, audioKbps]);

  // smooth playhead while playing
  useEffect(() => {
    if (!playing) return;
    let raf = 0;
    const tick = () => {
      const v = liveMain.current;
      const l = liveRef.current;
      if (v && l) {
        setCurrent(Math.min(duration, l.t0 + v.currentTime));
        const a = liveAux.current;
        if (a) {
          if (a.paused && !v.paused) a.play().catch(() => {});
          if (Math.abs(a.currentTime - v.currentTime) > 0.08) a.currentTime = v.currentTime;
        }
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing, duration]);

  useEffect(() => {
    if (!valid) return;
    setIn(Math.min(Math.max(inPoint, valid[0]), valid[1] - 1));
    setOut(Math.max(Math.min(outPoint, valid[1]), valid[0] + 1));
  }, [valid?.[0], valid?.[1]]); // eslint-disable-line react-hooks/exhaustive-deps

  const seek = useCallback((t: number) => {
    if (liveRef.current || starting) stopLive(false);
    setCurrent(Math.min(Math.max(0, t), duration));
  }, [duration, starting, stopLive]);

  const togglePlay = useCallback(() => {
    if (!info) return;
    if (liveRef.current || starting) stopLive();
    else startLive(current >= duration - 0.1 ? 0 : current);
  }, [info, starting, stopLive, startLive, current, duration]);

  const step = useCallback((frames: number) => {
    const t = now();
    seek(snap(t + frames / fps));
  }, [seek, snap, fps, current]); // eslint-disable-line react-hooks/exhaustive-deps

  const markIn = useCallback(() => {
    const t = snap(now());
    setIn(Math.min(t, outPoint - 1));
  }, [snap, current, outPoint]); // eslint-disable-line react-hooks/exhaustive-deps
  const markOut = useCallback(() => {
    const t = snap(now());
    setOut(Math.max(t, inPoint + 1));
  }, [snap, current, inPoint]); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.target as HTMLElement).tagName === "INPUT" || running) return;
      const k = e.key.toLowerCase();
      if (k === " " || k === "k") { e.preventDefault(); togglePlay(); }
      else if (k === "arrowleft") { e.preventDefault(); step(e.shiftKey ? -fps : -1); }
      else if (k === "arrowright") { e.preventDefault(); step(e.shiftKey ? fps : 1); }
      else if (k === "i") markIn();
      else if (k === "o") markOut();
      else if (k === "j") seek(current - 5);
      else if (k === "l") seek(current + 5);
      else if (k === "home") seek(inPoint);
      else if (k === "end") seek(outPoint);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [togglePlay, step, markIn, markOut, seek, current, inPoint, outPoint, fps, running]);

  const runAb = async () => {
    if (!info) return;
    stopLive();
    setAbBusy(true);
    setAbError(null);
    try {
      const r = audioAux && aux
        ? await api.denoisePreview(aux.info.path, aux.streams, Math.max(0, toAux(current)), 12, level, loudnorm)
        : await api.denoisePreview(info.path, streams, current, 12, level, loudnorm);
      setAb(r);
      setAbSide("b");
      setTimeout(() => playAb(true), 50);
    } catch (e) {
      setAbError(String(e));
    } finally {
      setAbBusy(false);
    }
  };

  const playAb = (force?: boolean) => {
    const a = audioA.current;
    const b = audioB.current;
    if (!a || !b) return;
    if (abPlaying && !force) {
      a.pause();
      b.pause();
      setAbPlaying(false);
      return;
    }
    if (a.ended || b.ended) { a.currentTime = 0; b.currentTime = 0; }
    b.currentTime = a.currentTime;
    a.play();
    b.play();
    setAbPlaying(true);
  };

  useEffect(() => {
    if (audioA.current) audioA.current.muted = abSide !== "a";
    if (audioB.current) audioB.current.muted = abSide !== "b";
  }, [abSide, ab]);

  const startExport = async () => {
    if (!info) return;
    stopLive();
    audioA.current?.pause();
    audioB.current?.pause();
    setAbPlaying(false);
    setRunning(true);
    setResult(null);
    setExportError(null);
    setProgress(null);
    setStageLog([]);
    try {
      const r = await api.exportVideo({
        input: info.path, start: inPoint, end: outPoint, audioStreams: streams,
        denoise: denoiseOn ? level : null, loudnorm, outDir, baseName: baseName.trim() || stem(info.path),
        want720, want1080, kbps1080, maxKbps720: 3000, sizeLimitMb: limitMb, fps: fpsOut === "source" ? null : Number(fpsOut), audioKbps: Number(audioKbps), quality, hwaccel: true, writeReport: true,
        aux: dual && aux ? { input: aux.info.path, audioStreams: aux.streams, alignment } : null,
        audioFromAux: audioAux, wantMain: !dual || wantMain, wantAux: dual && wantAux,
      });
      setResult(r);
    } catch (e) {
      setExportError(String(e));
    } finally {
      setRunning(false);
    }
  };

  const [about, setAbout] = useState(false);
  const toolsMissing = tools && tools.some((t) => !t.ok);
  const canExport = !!info && trimmed >= 1 && (want720 || want1080) && !!outDir && !running && (!dual || wantMain || wantAux);

  const runSync = async () => {
    if (!info || !aux) return;
    stopLive();
    setSyncBusy(true);
    setSyncError(null);
    setAnalyzePct(0);
    try {
      const r = await api.syncCameras(info.path, streams, aux.info.path, aux.streams);
      setSync(r);
      setAlignment(r.alignment);
      setTrimInfo(null);
      const a = Math.ceil(r.overlapStart * fps - 1e-6) / fps;
      const b = Math.floor(r.overlapEnd * fps + 1e-6) / fps;
      setIn(a);
      setOut(b);
      seek(a);
    } catch (e) {
      setSyncError(String(e));
    } finally {
      setSyncBusy(false);
    }
  };

  const nudge = (frames: number) => setAlignment({ ...alignment, offset: alignment.offset + frames / fps });

  const runAutoTrim = async () => {
    if (!info) return;
    stopLive();
    setTrimBusy(true);
    setTrimError(null);
    setAnalyzePct(0);
    const [a, b] = valid ?? [0, duration];
    try {
      const r = audioAux && aux
        ? await api.autoTrim(aux.info.path, aux.streams, toAux(a), toAux(b), words(startWords), words(endWords))
        : await api.autoTrim(info.path, streams, a, b, words(startWords), words(endWords));
      const conv = (t: number) => Math.min(b, Math.max(a, snap(audioAux ? fromAux(t) : t)));
      const mapped: AutoTrim = {
        start: r.start && { ...r.start, time: conv(r.start.time) },
        end: r.end && { ...r.end, time: conv(r.end.time) },
        phrases: r.phrases.map((p) => ({ ...p, start: audioAux ? fromAux(p.start) : p.start, end: audioAux ? fromAux(p.end) : p.end })),
        claps: r.claps.map((c) => (audioAux ? fromAux(c) : c)),
      };
      setTrimInfo(mapped);
      const ni = mapped.start ? mapped.start.time : inPoint;
      const no = mapped.end ? mapped.end.time : outPoint;
      if (no - ni >= 1) {
        setIn(ni);
        setOut(no);
        seek(ni);
      }
    } catch (e) {
      setTrimError(String(e));
    } finally {
      setTrimBusy(false);
    }
  };

  const setAuxStreams = (st: number[]) => {
    if (!aux) return;
    setAux({ ...aux, streams: st });
    setAb(null);
    api.waveform(aux.info.path, st).then((p) => setAux((c) => (c ? { ...c, peaks: p } : c))).catch(() => {});
  };
  const audCam = audioAux && aux ? { info: aux.info, streams: aux.streams, set: setAuxStreams } : { info, streams, set: setStreams };

  const lanes: Lane[] | undefined = dual && aux ? [
    { kind: "video", label: `${MAIN} 画面`, start: 0, duration, tone: "main" },
    { kind: "video", label: `${AUX} 画面`, start: auxStart, duration: auxLen, tone: "aux" },
    { kind: "audio", label: `${MAIN} 音频`, start: 0, duration, peaks, tone: "main", badge: audioFrom === "main" ? "输出用此音频" : undefined },
    { kind: "audio", label: `${AUX} 音频`, start: auxStart, duration: auxLen, peaks: aux.peaks, tone: "aux", badge: audioFrom === "aux" ? "输出用此音频" : undefined },
  ] : undefined;
  const tlRange: [number, number] | undefined = dual ? [Math.min(0, auxStart), Math.max(duration, auxStart + auxLen)] : undefined;
  const markers: Marker[] = [];
  if (trimInfo?.start) markers.push({ t: trimInfo.start.time, label: "开始" });
  if (trimInfo?.end) markers.push({ t: trimInfo.end.time, label: "结束" });
  const offsetText = (o: number) => `${AUX}比${MAIN}${o >= 0 ? "早" : "晚"}开机 ${Math.abs(o).toFixed(3)} 秒`;
  const sizePct = plan?.limitBytes720 ? Math.min(100, (plan.estBytes720 / plan.limitBytes720) * 100) : 0;
  const portrait = !!info?.video && (Math.abs(info.video.rotation) % 180 === 90 ? info.video.width > info.video.height : info.video.height > info.video.width);
  const fpsLabel = fpsOut === "source" ? (info?.video ? `${info.video.fps.toFixed(info.video.fps % 1 ? 2 : 0)}fps` : "跟随源") : `${fpsOut}fps`;


  const eta = useMemo(() => {
    if (!progress || progress.overall < 0.03) return null;
    return (progress.elapsedSecs / progress.overall) * (1 - progress.overall);
  }, [progress]);

  return (
    <div className="app">
      <div className="bg-glow a" />
      <div className="bg-glow b" />
      <header className="titlebar" data-tauri-drag-region>
        <div className="brand" data-tauri-drag-region style={{ paddingLeft: isMac ? 78 : 18 }}>
          <LogoMark size={30} />
          <div className="brand-text" data-tauri-drag-region>
            <span className="studio">一键快压</span><span className="studio-en">EasyPress</span>
          </div>
        </div>
        <div className="title-right" data-tauri-drag-region>
          {toolsMissing && <span className="pill bad"><i />压制引擎缺失</span>}
          <button className="pill about-btn" onClick={() => setAbout(true)}>软件说明</button>
        </div>
      </header>

      <main className="workspace">
        <section className="stage">
          <div className={`player card ${!info ? "empty" : ""} ${info && (aux || auxLoading || auxError) ? "dual" : ""}`}>
            {!info && !loading && (
              <div className="dropzone dual-drop">
                <div className="drop-slots">
                  <button className="drop-slot main" data-slot="main" onClick={pickFile}>
                    <div className="drop-ring">{Icon.film}</div>
                    <div className="drop-title">{MAIN}</div>
                    <div className="drop-sub">拖入主机位文件，或点击选择</div>
                  </button>
                  <button className="drop-slot aux" data-slot="aux" onClick={pickAux}>
                    <div className="drop-ring aux">{aux ? Icon.check : Icon.film}</div>
                    <div className="drop-title">{AUX}</div>
                    <div className="drop-sub">{aux ? aux.info.fileName : "可选，单机位可不导入"}</div>
                  </button>
                </div>
                <div className="drop-sub">支持 MP4、MOV、MXF 等常见格式</div>
              </div>
            )}
            {loading && !src && (
              <div className="player-overlay">
                <div className="spinner" />
                <div className="overlay-title">正在读取素材…</div>
              </div>
            )}
            {loadError && (
              <div className="player-overlay error">
                <div className="overlay-title">无法打开这个文件</div>
                <div className="overlay-sub mono">{loadError}</div>
                <button className="btn ghost" onClick={pickFile}>重新选择</button>
              </div>
            )}
            {src && (
              <div className="pane main" data-slot="main" onClick={togglePlay}>
                <Still img={mainStill} />
                {live && (
                  <HlsVideo
                    ref={liveMain}
                    className={`live ${playing ? "on" : ""}`}
                    src={live.main}
                    autoPlay
                    playsInline
                    onPlaying={() => { setPlaying(true); setStarting(false); liveAux.current?.play().catch(() => {}); }}
                    onEnded={() => stopLive()}
                    onError={() => { setLiveError("播放失败，请重试"); stopLive(); }}
                  />
                )}
                {dual && <span className="pane-tag main">{MAIN}{!audioAux && " · 声音"}</span>}
              </div>
            )}
            {info && (aux || auxLoading || auxError) && (
              <div className="pane aux" data-slot="aux" onClick={togglePlay}>
                {aux ? <Still img={auxStill} /> : (
                  <div className="pane-wait">
                    {auxError ? <span className="bad">{auxError}</span> : <><span className="spinner" /><span>正在读取{AUX}…</span></>}
                  </div>
                )}
                {live?.aux && <HlsVideo ref={liveAux} className={`live ${playing ? "on" : ""}`} src={live.aux} muted autoPlay playsInline />}
                {auxOut && aux && !playing && <div className="pane-off">此时间点{AUX}还没开机或已关机</div>}
                <span className="pane-tag aux">{AUX}{audioAux && " · 声音"}{!sync && aux && " · 未同步"}</span>
              </div>
            )}
            {src && (
              <div className="tc-overlay">
                <span className="mono big">{timecode(current, fps)}</span>
                {starting && <span className="badge">正在启动播放…</span>}
                {liveError && <span className="badge warn">{liveError}</span>}
                {(current < inPoint || current > outPoint) && <span className="badge warn">裁切区域外</span>}
              </div>
            )}
          </div>

          <div className="transport card">
            <div className="tc-group">
              <div className="tc-cell in"><label>入点</label><span className="mono">{timecode(inPoint, fps)}</span></div>
              <div className="tc-cell out"><label>出点</label><span className="mono">{timecode(outPoint, fps)}</span></div>
              <div className="tc-cell dur"><label>成片时长</label><span className="mono">{timecode(trimmed, fps)}</span></div>
            </div>
            <div className="controls">
              <button className="icon-btn" title="跳到入点 (Home)" onClick={() => seek(inPoint)} disabled={!info}>{Icon.toIn}</button>
              <button className="icon-btn" title="上一帧 (←)" onClick={() => step(-1)} disabled={!src}>{Icon.prev}</button>
              <button className="icon-btn play" title="播放/暂停 (空格)" onClick={togglePlay} disabled={!src}>{playing || starting ? Icon.pause : Icon.play}</button>
              <button className="icon-btn" title="下一帧 (→)" onClick={() => step(1)} disabled={!src}>{Icon.next}</button>
              <button className="icon-btn" title="跳到出点 (End)" onClick={() => seek(outPoint)} disabled={!info}>{Icon.toOut}</button>
            </div>
            <div className="mark-group">
              <button className="btn mark" onClick={markIn} disabled={!info}>设为入点 <kbd>I</kbd></button>
              <button className="btn mark" onClick={markOut} disabled={!info}>设为出点 <kbd>O</kbd></button>
            </div>
          </div>

          <div className="card timeline-card">
            {info ? (
              <Timeline duration={duration} lanes={lanes} range={tlRange} valid={valid} markers={markers} fps={fps} peaks={peaks} peaksPerSec={PEAKS_PER_SEC} current={current} inPoint={inPoint} outPoint={outPoint} onSeek={seek} onIn={setIn} onOut={setOut} />
            ) : (
              <div className="timeline-empty">{Icon.wave}<span>导入视频后显示音频波形</span></div>
            )}
          </div>
        </section>

        <aside className="side">
          <div className="card panel cams">
            <div className="panel-head"><h3>机位</h3>{dual && <button className="link" onClick={swapCams}>互换机位</button>}</div>
            <button className={`cam-slot main ${info ? "filled" : ""}`} data-slot="main" onClick={pickFile}>
              <span className="cam-tag main">{MAIN}</span>
              <span className="cam-file">{info ? info.fileName : "拖入或点击导入"}{info && <small>{camMeta(info)}</small>}</span>
            </button>
            <div className={`cam-slot aux ${aux ? "filled" : ""}`} data-slot="aux" onClick={pickAux} role="button">
              <span className="cam-tag aux">{AUX}</span>
              <span className="cam-file">{aux ? aux.info.fileName : auxLoading ? "读取中…" : "拖入辅机位文件（可选）"}{aux && <small>{camMeta(aux.info)}</small>}</span>
              {aux && <button className="link" onClick={(e) => { e.stopPropagation(); removeAux(); }}>移除</button>}
            </div>
            {dual && (
              <>
                <button className="btn primary sync-btn" onClick={runSync} disabled={syncBusy || trimBusy}>
                  {syncBusy ? <><span className="spinner tiny" />正在比对两条音轨波形… {Math.round(analyzePct * 100)}%</> : sync ? "重新自动同步" : "一键自动音画同步"}
                </button>
                {syncError && <div className="note bad mono">{syncError}</div>}
                {sync && (
                  <div className={`sync-result ${sync.reliable ? "good" : "warn"}`}>
                    <div className="sr-main">{sync.reliable ? Icon.check : Icon.cross}<b>{sync.reliable ? "已对齐" : "匹配度低，请人工确认"}</b></div>
                    <div className="muted small">{offsetText(alignment.offset)}</div>
                    <div className="muted small">共同有效时长 {clock(sync.overlapEnd - sync.overlapStart)}，两端多余部分已标灰</div>
                    <div className="muted small">{sync.driftCorrected ? `检测到两台相机时钟漂移 ${sync.driftMs.toFixed(0)} 毫秒，已自动补偿` : "开头结尾都已对齐（漂移小于 1 帧）"}</div>
                    {!sync.reliable && <div className="note warn">请确认两个文件是同一场拍摄，必要时用下方按钮逐帧微调。</div>}
                  </div>
                )}
                <div className="nudge-row">
                  <span className="muted small">辅机位微调</span>
                  <button className="chip" onClick={() => nudge(-1)}>-1 帧</button>
                  <button className="chip" onClick={() => nudge(1)}>+1 帧</button>
                  <span className="mono small">{(alignment.offset >= 0 ? "+" : "") + alignment.offset.toFixed(3)}s</span>
                </div>
                <div className="row-line">
                  <div className="row-title">输出用的声音</div>
                  <Segmented value={audioFrom} onChange={(v) => { setAudioFrom(v); setAb(null); setTrimInfo(null); }} options={[["main", MAIN], ["aux", AUX]]} />
                </div>
              </>
            )}
          </div>

          {info && (
            <div className="card panel">
              <div className="panel-head"><h3>智能掐头去尾</h3></div>
              <button className="btn ghost small" onClick={runAutoTrim} disabled={trimBusy || syncBusy || (dual && !sync)}>
                {trimBusy ? <><span className="spinner tiny" />正在识别语音… {Math.round(analyzePct * 100)}%</> : dual && !sync ? "请先自动同步" : "自动识别开头和结尾"}
              </button>
              <div className="note warn small">结果仅供参考，请播放复核并人工微调 <button className="link" onClick={() => setWordsOpen(!wordsOpen)}>{wordsOpen ? "收起关键词" : "设置关键词"}</button></div>
              {wordsOpen && (
                <>
                  <div className="field"><label>开场语</label><input value={startWords} onChange={(e) => setStartWords(e.target.value)} placeholder="默认：大家好、各位好、现在开始" /></div>
                  <div className="field"><label>结束语</label><input value={endWords} onChange={(e) => setEndWords(e.target.value)} placeholder="默认：谢谢大家、到此结束、再见" /></div>
                </>
              )}
              {trimError && <div className="note bad mono">{trimError}</div>}
              {trimInfo && (
                <div className="trim-result">
                  <div><label>开始</label>{trimInfo.start ? <span><b className="mono">{timecode(trimInfo.start.time, fps)}</b> {trimInfo.start.reason}</span> : <span className="bad">没识别到开场，请人工设置入点</span>}</div>
                  <div><label>结束</label>{trimInfo.end ? <span><b className="mono">{timecode(trimInfo.end.time, fps)}</b> {trimInfo.end.reason}</span> : <span className="bad">没识别到结束语，请人工设置出点</span>}</div>
                </div>
              )}
            </div>
          )}
          {audCam.info && audCam.info.audio.length > 0 && (
            <div className="card panel">
              <div className="panel-head"><h3>音轨{dual ? ` · ${audioAux ? AUX : MAIN}` : ""}</h3></div>
              <div className="tracks">
                {audCam.info.audio.map((a, i) => {
                  const on = audCam.streams.includes(a.index);
                  return (
                    <button key={a.index} className={`track ${on ? "on" : ""}`} onClick={() => audCam.set(on ? audCam.streams.filter((x) => x !== a.index) : [...audCam.streams, a.index].sort((x, y) => x - y))}>
                      <span className="box">{on && Icon.check}</span>
                      <span className="t-name">音轨 {i + 1}{a.title ? ` · ${a.title}` : ""}</span>
                      <span className="t-meta">{a.channels === 1 ? "单声道" : a.channels === 2 ? "立体声" : `${a.channels} 声道`} · {(a.sampleRate / 1000).toFixed(0)}kHz · {a.codec.replace("pcm_", "PCM ").toUpperCase()}</span>
                    </button>
                  );
                })}
              </div>
            </div>
          )}

          <div className="card panel">
            <div className="panel-head">
              <h3>AI 人声降噪</h3>
              <Toggle on={denoiseOn} onChange={setDenoiseOn} />
            </div>
            <Segmented value={level} onChange={setLevel} disabled={!denoiseOn} options={[["light", "轻柔"], ["standard", "标准"], ["strong", "强力"]]} />
            <div className="ab-row">
              <button className="btn ghost small" disabled={!info || !denoiseOn || abBusy || audCam.streams.length === 0} onClick={runAb}>
                {abBusy ? <><span className="spinner tiny" />处理中…</> : "试听对比（当前位置 12 秒）"}
              </button>
              {ab && (
                <div className="ab-player">
                  <button className="icon-btn small" onClick={() => playAb()}>{abPlaying ? Icon.pause : Icon.play}</button>
                  <Segmented value={abSide} onChange={setAbSide} options={[["a", "原声"], ["b", "降噪后"]]} />
                </div>
              )}
            </div>
            {abError && <div className="note bad mono">{abError}</div>}
            {ab && (
              <>
                <audio ref={audioA} src={convertFileSrc(ab.original)} onEnded={() => setAbPlaying(false)} preload="auto" />
                <audio ref={audioB} src={convertFileSrc(ab.denoised)} onEnded={() => setAbPlaying(false)} preload="auto" />
              </>
            )}
            <div className="row-line">
              <div className="row-title">响度标准化</div>
              <Toggle on={loudnorm} onChange={setLoudnorm} />
            </div>
          </div>

          <div className="card panel output">
            <div className="panel-head"><h3>输出</h3></div>
            {dual && (
              <div className="cam-outs">
                <button className={`cam-out main ${wantMain ? "on" : ""}`} onClick={() => setWantMain(!wantMain)}><span className="box">{wantMain && Icon.check}</span>{MAIN}</button>
                <button className={`cam-out aux ${wantAux ? "on" : ""}`} onClick={() => setWantAux(!wantAux)}><span className="box">{wantAux && Icon.check}</span>{AUX}</button>
              </div>
            )}
            <div className={`out-option ${want720 ? "on" : ""}`}>
              <div className="out-top">
                <div>
                  <div className="row-title">720P <span className="tag hot">默认</span></div>
                  <div className="spec-chips"><span>MP4</span><span>H.264</span><span>{portrait ? "720×1280" : "1280×720"}</span><span>{fpsLabel}</span><span>AAC 48kHz {audioKbps}k</span>{limitMb && <span>≤{limitMb}MB</span>}</div>
                </div>
                <Toggle on={want720} onChange={setWant720} />
              </div>
              {plan && want720 && (
                <div className="estimate">
                  <div className="est-line"><span>视频码率 <b>{plan.kbps720} kbps</b></span><span>预计 <b>{mb(plan.estBytes720)}</b>{plan.limitBytes720 ? ` / ${limitMb} MB` : ""}</span></div>
                  {plan.limitBytes720 && plan.targetBytes720 && <div className="size-bar"><span style={{ width: `${sizePct}%` }} className={sizePct > 95 ? "bad" : ""} /><i style={{ left: `${(plan.targetBytes720 / plan.limitBytes720) * 100}%` }} /></div>}
                  {!plan.fits && <div className="note bad">成片太长，即使最低码率也会超过 {limitMb}MB，请缩短时长或调高大小上限。</div>}
                </div>
              )}
            </div>
            <div className={`out-option ${want1080 ? "on" : ""}`}>
              <div className="out-top">
                <div>
                  <div className="row-title">1080P</div>
                </div>
                <Toggle on={want1080} onChange={setWant1080} />
              </div>
              {want1080 && (
                <div className="kbps-row">
                  <label>视频码率</label>
                  <input type="number" min={1000} max={20000} step={100} value={kbps1080} onChange={(e) => setKbps1080(Math.max(500, Number(e.target.value) || 3500))} />
                  <span>kbps</span>
                  {plan && <span className="muted small">预计 {mb(plan.estBytes1080)}</span>}
                </div>
              )}
            </div>
            <div className="row-line">
              <div className="row-title">大小上限</div>
              <select className="select" value={limitMb ?? 0} onChange={(e) => setLimitMb(Number(e.target.value) || null)}>
                {[100, 200, 300, 500, 1000, 2000].map((n) => <option key={n} value={n}>{n >= 1000 ? `${n / 1000} GB` : `${n} MB`}</option>)}
                <option value={0}>不限制</option>
              </select>
            </div>
            <div className="row-line">
              <div className="row-title">帧率</div>
              <Segmented value={fpsOut} onChange={setFpsOut} options={[["source", "跟随源"], ["25", "25"], ["30", "30"], ["50", "50"]]} />
            </div>
            <div className="row-line">
              <div className="row-title">音频码率</div>
              <Segmented value={audioKbps} onChange={setAudioKbps} options={[["128", "128k"], ["192", "192k"]]} />
            </div>
            <div className="row-line">
              <div><div className="row-title">压制模式</div><div className="muted small">{quality === "standard" ? "两遍编码，同样大小画质最好" : "单遍编码，速度约快一倍"}</div></div>
              <Segmented value={quality} onChange={setQuality} options={[["standard", "高画质"], ["fast", "快速"]]} />
            </div>
            <div className="field">
              <label>文件名</label>
              <input value={baseName} onChange={(e) => setBaseName(e.target.value)} placeholder="输出文件名" disabled={!info} />
            </div>
            <div className="field">
              <label>输出到</label>
              <button className="path-btn" onClick={pickDir} disabled={!info} title={outDir}>{Icon.folder}<span><bdi>{outDir || "选择文件夹"}</bdi></span></button>
            </div>
          </div>

          <button className="btn primary big" disabled={!canExport || (plan !== null && !plan.fits && want720)} onClick={startExport}>
            开始压制
          </button>
        </aside>
      </main>

      {about && (
        <div className="modal-back" onClick={() => setAbout(false)}>
          <div className="modal card about" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head"><LogoMark size={30} /><h2>一键快压 <small>EasyPress</small></h2><span className="version">v{APP_VERSION}</span></div>
            <div className="about-body">
              <div className="about-text">
                <p>一键完成同步、剪切、压制和转码的视频压缩工具。单机位直接导入即可压制；双机位导入后按音频波形一键音画同步，统一掐头去尾，输出时长、音频完全一致的 720P / 1080P MP4。适用于讲座、会议、访谈、演出、课程等各类拍摄。</p>
                <ul>
                  <li>单机位、双机位都能用；双机位输出时长逐帧一致、音频完全相同</li>
                  <li>每次压制自动自检，720P 可设大小上限（默认 300MB）</li>
                  <li>自动识别开头结尾仅供参考，请人工复核</li>
                  <li>快捷键：空格 播放 · ←/→ 逐帧 · Shift+←/→ 1 秒 · J/L 5 秒 · I/O 入点/出点</li>
                </ul>
                <div className="about-meta"><span>版本 v{APP_VERSION}</span><span>出品方：大萌工作室</span></div>
                <div className="about-ad">有视频制作、AI 软件开发或教育资源制作需求，都可以联系大萌工作室哦</div>
              </div>
              <div className="about-qr"><img src={wechatQr} alt="微信二维码" /><span>微信扫码联系</span></div>
            </div>
            <div className="modal-actions"><button className="btn primary" onClick={() => setAbout(false)}>好的</button></div>
          </div>
        </div>
      )}

      {(running || result || exportError) && (
        <div className="modal-back">
          <div className="modal card">
            {running && (
              <>
                <div className="modal-head">
                  <LogoMark size={26} />
                  <h2>正在压制</h2>
                  <span className="muted">{baseName}</span>
                </div>
                <div className="big-progress">
                  <div className="pct mono">{Math.floor((progress?.overall ?? 0) * 100)}<small>%</small></div>
                  <div className="pbar"><span style={{ width: `${(progress?.overall ?? 0) * 100}%` }} /></div>
                  <div className="p-meta">
                    <span>{progress?.label ?? "准备中…"}</span>
                    <span className="mono">已用 {clock(progress?.elapsedSecs ?? 0)}{eta !== null ? ` · 剩余约 ${clock(eta)}` : ""}</span>
                  </div>
                </div>
                <ul className="stage-log">
                  {stageLog.map((s, i) => (
                    <li key={s} className={i === stageLog.length - 1 ? "active" : "done"}>
                      <span className="dot">{i === stageLog.length - 1 ? <span className="spinner tiny" /> : Icon.check}</span>{s}
                    </li>
                  ))}
                </ul>
                <div className="modal-actions"><button className="btn ghost" onClick={() => api.cancelExport()}>取消</button></div>
              </>
            )}
            {exportError && !running && (
              <>
                <div className="modal-head"><h2>{exportError.includes("已取消") ? "已取消压制" : "压制失败"}</h2></div>
                {!exportError.includes("已取消") && <pre className="err-box">{exportError}</pre>}
                <div className="modal-actions"><button className="btn primary" onClick={() => setExportError(null)}>好的</button></div>
              </>
            )}
            {result && !running && (
              <>
                <div className="modal-head">
                  <div className={`result-badge ${result.pass ? "good" : "bad"}`}>{result.pass ? Icon.check : Icon.cross}</div>
                  <div>
                    <h2>{result.pass ? "压制完成，自检全部通过" : "压制完成，但自检未通过"}</h2>
                    <div className="muted small">用时 {clock(result.elapsedSecs)} · 成片时长 {clock(result.duration)}</div>
                  </div>
                </div>
                <div className="results">
                  {result.outputs.map((o) => (
                    <div key={o.path} className={`result-card ${o.report.pass ? "good" : "bad"}`}>
                      <div className="rc-head">
                        <div>
                          <div className="row-title">{o.camera ? `${o.camera} · ` : ""}{o.profile === "p720" ? "720P" : "1080P"}</div>
                          <div className="muted small mono" title={o.path}>{o.path.split(/[\\/]/).pop()}</div>
                        </div>
                        <div className="rc-size"><b>{mb(o.size)}</b><span>{o.videoKbps} kbps{o.attempts > 1 ? ` · 自动重压 ${o.attempts - 1} 次` : ""}</span></div>
                      </div>
                      <div className="checks">
                        {o.report.items.map((it) => (
                          <div key={it.name} className={`check ${it.pass ? "ok" : "fail"}`} title={`要求：${it.expected}`}>
                            <span className="ci">{it.pass ? Icon.check : Icon.cross}</span>
                            <span className="cn">{it.name}</span>
                            <span className="ca mono">{it.actual}</span>
                          </div>
                        ))}
                      </div>
                      <div className="rc-actions">
                        <button className="btn ghost small" onClick={() => revealItemInDir(o.path)}>{isMac ? "在访达中显示" : "打开所在文件夹"}</button>
                      </div>
                    </div>
                  ))}
                </div>
                <div className="modal-actions"><button className="btn primary" onClick={() => setResult(null)}>完成</button></div>
              </>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

/** Live HLS preview: native on macOS (WebKit), hls.js on Windows (WebView2). */
const HlsVideo = forwardRef<HTMLVideoElement, VideoHTMLAttributes<HTMLVideoElement> & { src: string }>(({ src, ...rest }, ref) => {
  const el = useRef<HTMLVideoElement | null>(null);
  useEffect(() => {
    const v = el.current;
    if (!v) return;
    if (v.canPlayType("application/vnd.apple.mpegurl") || !Hls.isSupported()) {
      v.src = src;
      return;
    }
    const hls = new Hls({ startPosition: 0, liveSyncDurationCount: 1, maxBufferLength: 10, backBufferLength: 10 });
    hls.on(Hls.Events.ERROR, (_, d) => { if (d.fatal) v.dispatchEvent(new Event("error")); });
    hls.loadSource(src);
    hls.attachMedia(v);
    return () => hls.destroy();
  }, [src]);
  return (
    <video
      {...rest}
      ref={(n) => {
        el.current = n;
        if (typeof ref === "function") ref(n);
        else if (ref) ref.current = n;
      }}
    />
  );
});

function Still({ img }: { img: string | null }) {
  return (
    <div className="still">
      {img ? <img src={img} alt="" draggable={false} /> : <span className="spinner" />}
    </div>
  );
}
