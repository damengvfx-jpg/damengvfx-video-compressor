import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import {
  api, clock, dirname, mb, stem, timecode,
  type DenoiseLevel, type DenoisePreview, type ExportResult, type MediaInfo, type Plan, type Progress, type Quality, type ToolStatus,
} from "./api";
import { LogoMark } from "./components/Logo";
import { Timeline } from "./components/Timeline";

const VIDEO_EXT = ["mp4", "mov", "mxf", "m4v", "mts", "m2ts", "avi", "mkv"];
const PEAKS_PER_SEC = 50;
const isMac = navigator.userAgent.includes("Mac");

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
  const [proxyPct, setProxyPct] = useState<number | null>(null);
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

  const video = useRef<HTMLVideoElement>(null);
  const audioA = useRef<HTMLAudioElement>(null);
  const audioB = useRef<HTMLAudioElement>(null);
  const loadSeq = useRef(0);

  const fps = info?.video?.fps || 25;
  const duration = info?.duration || 0;
  const trimmed = Math.max(0, outPoint - inPoint);
  const snap = useCallback((t: number) => Math.round(t * fps) / fps, [fps]);

  useEffect(() => {
    api.toolStatus().then(setTools).catch(() => setTools([]));
  }, []);

  useEffect(() => {
    const un = listen<{ path: string; fraction: number }>("proxy-progress", (e) => setProxyPct(e.payload.fraction));
    const un2 = listen<Progress>("export-progress", (e) => {
      setProgress(e.payload);
      setStageLog((log) => (log[log.length - 1] === e.payload.label ? log : [...log, e.payload.label]));
    });
    return () => {
      un.then((f) => f());
      un2.then((f) => f());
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
    setProxyPct(null);
    try {
      const mi = await api.probe(path);
      if (seq !== loadSeq.current) return;
      if (!mi.video) throw new Error("这个文件里没有视频画面");
      const monos = mi.audio.filter((a) => a.channels === 1);
      const def = monos.length >= 2 && monos.length === mi.audio.length ? monos.slice(0, 2).map((a) => a.index) : mi.audio.slice(0, 1).map((a) => a.index);
      setInfo(mi);
      setStreams(def);
      setIn(0);
      setOut(mi.duration);
      setCurrent(0);
      setOutDir(dirname(path));
      setBaseName(stem(path));
      api.waveform(path, def).then((p) => seq === loadSeq.current && setPeaks(p)).catch(() => {});
      if (mi.needsProxy) {
        setProxyPct(0);
        const proxy = await api.proxy(path, def);
        if (seq !== loadSeq.current) return;
        setSrc(convertFileSrc(proxy));
        setProxyPct(null);
      } else {
        setSrc(convertFileSrc(path));
      }
    } catch (e) {
      if (seq === loadSeq.current) setLoadError(String(e));
    } finally {
      if (seq === loadSeq.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    const un = getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type === "drop" && e.payload.paths.length) {
        const p = e.payload.paths.find((x) => VIDEO_EXT.includes(x.split(".").pop()?.toLowerCase() || ""));
        if (p) load(p);
      }
    });
    return () => {
      un.then((f) => f());
    };
  }, [load]);

  const pickFile = async () => {
    const p = await open({ multiple: false, directory: false, filters: [{ name: "视频文件", extensions: [...VIDEO_EXT, ...VIDEO_EXT.map((e) => e.toUpperCase())] }] });
    if (typeof p === "string") load(p);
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
    api.plan(trimmed, 3000, kbps1080).then(setPlan).catch(() => {});
  }, [trimmed, kbps1080]);

  // smooth playhead while playing
  useEffect(() => {
    if (!playing) return;
    let raf = 0;
    const tick = () => {
      if (video.current) setCurrent(video.current.currentTime);
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing]);

  const seek = useCallback((t: number) => {
    const v = video.current;
    const nt = Math.min(Math.max(0, t), duration);
    if (v) v.currentTime = nt;
    setCurrent(nt);
  }, [duration]);

  const togglePlay = useCallback(() => {
    const v = video.current;
    if (!v || !src) return;
    if (v.paused) v.play();
    else v.pause();
  }, [src]);

  const step = useCallback((frames: number) => {
    const v = video.current;
    v?.pause();
    seek(snap((v?.currentTime ?? current) + frames / fps));
  }, [seek, snap, fps, current]);

  const markIn = useCallback(() => {
    const t = snap(video.current?.currentTime ?? current);
    setIn(Math.min(t, outPoint - 1));
  }, [snap, current, outPoint]);
  const markOut = useCallback(() => {
    const t = snap(video.current?.currentTime ?? current);
    setOut(Math.max(t, inPoint + 1));
  }, [snap, current, inPoint]);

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
    video.current?.pause();
    setAbBusy(true);
    setAbError(null);
    try {
      const r = await api.denoisePreview(info.path, streams, current, 12, level, loudnorm);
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
    video.current?.pause();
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
        want720, want1080, kbps1080, maxKbps720: 3000, quality, hwaccel: true, writeReport: true,
      });
      setResult(r);
    } catch (e) {
      setExportError(String(e));
    } finally {
      setRunning(false);
    }
  };

  const toolsMissing = tools && tools.some((t) => !t.ok);
  const canExport = !!info && trimmed >= 1 && (want720 || want1080) && !!outDir && !running;
  const sizePct = plan ? Math.min(100, (plan.estBytes720 / plan.limitBytes720) * 100) : 0;
  const v = info?.video;

  const quickTrim = (head: number | null, tail: number | null) => {
    if (head !== null) setIn(Math.min(snap(head), outPoint - 1));
    if (tail !== null) setOut(Math.max(snap(duration - tail), inPoint + 1));
  };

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
            <span className="studio">大萌VFX</span>
            <span className="sep" />
            <span className="product">视频处理压缩</span>
          </div>
        </div>
        <div className="title-right" data-tauri-drag-region>
          {tools && (
            <span className={`pill ${toolsMissing ? "bad" : "good"}`}>
              <i />{toolsMissing ? "压制引擎缺失" : "压制引擎就绪"}
            </span>
          )}
          <span className="version">v0.1.0</span>
        </div>
      </header>

      <main className="workspace">
        <section className="stage">
          <div className={`player card ${!info ? "empty" : ""}`}>
            {!info && !loading && (
              <button className="dropzone" onClick={pickFile}>
                <div className="drop-ring">{Icon.film}</div>
                <div className="drop-title">拖入视频，或点击选择文件</div>
                <div className="drop-sub">支持索尼 FX3 / FX6 拍摄的 MP4、MXF，4K 10bit 素材会自动生成预览</div>
                <div className="drop-tags"><span>MP4</span><span>MOV</span><span>MXF</span><span>4K</span><span>10bit 4:2:2</span></div>
              </button>
            )}
            {loading && !src && (
              <div className="player-overlay">
                <div className="spinner" />
                <div className="overlay-title">{proxyPct === null ? "正在读取素材…" : "正在生成预览代理"}</div>
                {proxyPct !== null && (
                  <>
                    <div className="mini-bar"><span style={{ width: `${proxyPct * 100}%` }} /></div>
                    <div className="overlay-sub">{Math.round(proxyPct * 100)}% · 预览代理只用于浏览打点，最终压制使用原始素材 · 可以先在下方波形上设置入/出点</div>
                  </>
                )}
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
              <video
                ref={video}
                src={src}
                onPlay={() => setPlaying(true)}
                onPause={() => setPlaying(false)}
                onTimeUpdate={(e) => !playing && setCurrent(e.currentTarget.currentTime)}
                onSeeked={(e) => setCurrent(e.currentTarget.currentTime)}
                onClick={togglePlay}
                preload="auto"
              />
            )}
            {src && (
              <div className="tc-overlay">
                <span className="mono big">{timecode(current, fps)}</span>
                {info?.needsProxy && <span className="badge">预览代理</span>}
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
              <button className="icon-btn play" title="播放/暂停 (空格)" onClick={togglePlay} disabled={!src}>{playing ? Icon.pause : Icon.play}</button>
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
              <Timeline duration={duration} fps={fps} peaks={peaks} peaksPerSec={PEAKS_PER_SEC} current={current} inPoint={inPoint} outPoint={outPoint} onSeek={seek} onIn={setIn} onOut={setOut} />
            ) : (
              <div className="timeline-empty">{Icon.wave}<span>导入视频后，这里显示音频波形，用于精确掐头去尾</span></div>
            )}
            {info && (
              <div className="quick-trim">
                <span>快速掐头</span>
                {[5, 10, 15].map((s) => <button key={s} className="chip" onClick={() => quickTrim(s, null)}>开头 {s} 秒</button>)}
                <span className="gap">去尾</span>
                {[5, 10, 15].map((s) => <button key={s} className="chip" onClick={() => quickTrim(null, s)}>结尾 {s} 秒</button>)}
                <button className="chip subtle" onClick={() => { setIn(0); setOut(duration); }}>还原</button>
                <span className="keys">空格 播放 · ←/→ 逐帧 · Shift+←/→ 1秒 · J/L 后退/前进5秒</span>
              </div>
            )}
          </div>
        </section>

        <aside className="side">
          <div className="card panel">
            <div className="panel-head"><h3>素材信息</h3>{info && <button className="link" onClick={pickFile}>更换</button>}</div>
            {info && v ? (
              <>
                <div className="file-name" title={info.path}>{info.fileName}</div>
                <div className="specs">
                  <div><label>分辨率</label><span>{v.width}×{v.height}</span></div>
                  <div><label>帧率</label><span>{v.fps.toFixed(v.fps % 1 ? 2 : 0)} fps</span></div>
                  <div><label>编码</label><span>{v.codec.toUpperCase()} {v.pixFmt.includes("10") ? "10bit" : "8bit"} {v.pixFmt.includes("422") ? "4:2:2" : v.pixFmt.includes("444") ? "4:4:4" : "4:2:0"}</span></div>
                  <div><label>时长</label><span>{clock(info.duration)}</span></div>
                  <div><label>大小</label><span>{(info.size / 1e9).toFixed(2)} GB</span></div>
                  <div><label>时间码</label><span className="mono">{info.timecode || "—"}</span></div>
                </div>
                {Math.abs(v.fps - 25) > 0.01 && <div className="note warn">素材帧率不是 25fps，输出时会转换为 25fps，运动画面可能有轻微卡顿。建议拍摄时设为 25p 或 50p。</div>}
              </>
            ) : (
              <div className="muted">尚未导入素材</div>
            )}
          </div>

          {info && info.audio.length > 0 && (
            <div className="card panel">
              <div className="panel-head"><h3>音轨</h3><span className="muted small">选中的音轨会混合成一路立体声</span></div>
              <div className="tracks">
                {info.audio.map((a, i) => {
                  const on = streams.includes(a.index);
                  return (
                    <button key={a.index} className={`track ${on ? "on" : ""}`} onClick={() => setStreams(on ? streams.filter((x) => x !== a.index) : [...streams, a.index].sort((x, y) => x - y))}>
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
            <p className="muted small">DeepFilterNet 深度学习降噪，去除空调、风扇、电流声等环境噪音，保留讲课人声。</p>
            <Segmented value={level} onChange={setLevel} disabled={!denoiseOn} options={[["light", "轻柔"], ["standard", "标准"], ["strong", "强力"]]} />
            <div className="ab-row">
              <button className="btn ghost small" disabled={!info || !denoiseOn || abBusy || streams.length === 0} onClick={runAb}>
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
              <div><div className="row-title">响度标准化</div><div className="muted small">统一到 -16 LUFS，声音不忽大忽小</div></div>
              <Toggle on={loudnorm} onChange={setLoudnorm} />
            </div>
          </div>

          <div className="card panel output">
            <div className="panel-head"><h3>输出</h3></div>
            <div className={`out-option ${want720 ? "on" : ""}`}>
              <div className="out-top">
                <div>
                  <div className="row-title">720P 比赛版 <span className="tag hot">默认</span></div>
                  <div className="spec-chips"><span>MP4</span><span>H.264</span><span>1280×720</span><span>25fps</span><span>AAC 48kHz 128k</span><span>≤300MB</span></div>
                </div>
                <Toggle on={want720} onChange={setWant720} />
              </div>
              {plan && want720 && (
                <div className="estimate">
                  <div className="est-line"><span>视频码率 <b>{plan.kbps720} kbps</b></span><span>预计 <b>{mb(plan.estBytes720)}</b> / 300 MB</span></div>
                  <div className="size-bar"><span style={{ width: `${sizePct}%` }} className={sizePct > 95 ? "bad" : ""} /><i style={{ left: `${(plan.targetBytes720 / plan.limitBytes720) * 100}%` }} /></div>
                  {!plan.fits && <div className="note bad">成片太长，即使最低码率也会超过 300MB，请缩短时长。</div>}
                </div>
              )}
            </div>
            <div className={`out-option ${want1080 ? "on" : ""}`}>
              <div className="out-top">
                <div>
                  <div className="row-title">1080P 清晰版</div>
                  <div className="spec-chips"><span>1920×1080</span><span>25fps</span><span>音频与 720P 完全一致</span></div>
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
            <span>{want720 && want1080 ? "720P + 1080P" : want1080 ? "1080P" : "720P 比赛版"}{trimmed > 0 ? ` · ${clock(trimmed)}` : ""}</span>
          </button>
        </aside>
      </main>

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
                          <div className="row-title">{o.profile === "p720" ? "720P 比赛版" : "1080P 清晰版"}</div>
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
