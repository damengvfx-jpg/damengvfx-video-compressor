import { invoke } from "@tauri-apps/api/core";

export interface VideoInfo {
  index: number; codec: string; profile: string; width: number; height: number;
  fps: number; fpsText: string; avgFpsText: string; pixFmt: string; sar: string;
  bitRate?: number; nbFrames?: number; duration?: number; colorTransfer: string; rotation: number;
}
export interface AudioInfo {
  index: number; codec: string; profile: string; channels: number; layout: string;
  sampleRate: number; bitRate?: number; duration?: number; title: string;
}
export interface MediaInfo {
  path: string; fileName: string; size: number; duration: number; formatName: string;
  majorBrand: string; bitRate?: number; timecode?: string; video?: VideoInfo;
  audio: AudioInfo[]; needsProxy: boolean;
}
export interface Plan {
  duration: number; kbps720: number; estBytes720: number; kbps1080: number;
  estBytes1080: number; limitBytes720: number | null; targetBytes720: number | null; fits: boolean;
}
export type DenoiseLevel = "light" | "standard" | "strong";
export type Quality = "standard" | "fast";
export interface ExportJob {
  input: string; start: number; end: number; audioStreams: number[];
  denoise: DenoiseLevel | null; loudnorm: boolean; outDir: string; baseName: string;
  want720: boolean; want1080: boolean; kbps1080: number; maxKbps720: number;
  quality: Quality; hwaccel: boolean; writeReport: boolean;
  aux?: AuxCamera | null; audioFromAux?: boolean; wantMain?: boolean; wantAux?: boolean;
  sizeLimitMb?: number | null; fps?: number | null; audioKbps?: number;
}
export interface Alignment { offset: number; speed: number }
export interface AuxCamera { input: string; audioStreams: number[]; alignment: Alignment }
export interface SyncResult {
  alignment: Alignment; confidence: number; reliable: boolean; driftMs: number; driftCorrected: boolean;
  overlapStart: number; overlapEnd: number;
}
export interface Phrase { text: string; start: number; end: number }
export interface TrimMark { time: number; reason: string }
export interface AutoTrim { start: TrimMark | null; end: TrimMark | null; phrases: Phrase[]; claps: number[] }
export interface Progress { stage: string; label: string; stageFraction: number; overall: number; elapsedSecs: number }
export interface CheckItem { name: string; expected: string; actual: string; pass: boolean }
export interface CheckReport { path: string; profile: "p720" | "p1080"; pass: boolean; size: number; items: CheckItem[] }
export interface OutputResult {
  camera: string; profile: "p720" | "p1080"; path: string; size: number; videoKbps: number;
  attempts: number; report: CheckReport; reportPath?: string;
}
export interface ExportResult { outputs: OutputResult[]; duration: number; elapsedSecs: number; pass: boolean }
export interface DenoisePreview { original: string; denoised: string; start: number; duration: number }
export interface ToolStatus { name: string; path: string; ok: boolean }

export const api = {
  probe: (path: string) => invoke<MediaInfo>("probe_media", { path }),
  proxy: (path: string, audioStreams: number[], aux = false) => invoke<string>("make_proxy", { path, audioStreams, aux }),
  waveform: (path: string, audioStreams: number[]) => invoke<number[]>("get_waveform", { path, audioStreams }),
  plan: (duration: number, maxKbps720: number, kbps1080: number, limitMb: number | null, audioKbps: number) =>
    invoke<Plan>("plan_export", { duration, maxKbps720, kbps1080, limitMb, audioKbps }),
  denoisePreview: (path: string, audioStreams: number[], start: number, duration: number, level: DenoiseLevel, loudnorm: boolean) =>
    invoke<DenoisePreview>("denoise_preview", { path, audioStreams, start, duration, level, loudnorm }),
  exportVideo: (job: ExportJob) => invoke<ExportResult>("start_export", { job }),
  cancelExport: () => invoke<void>("cancel_export"),
  toolStatus: () => invoke<ToolStatus[]>("tool_status"),
  syncCameras: (mainPath: string, mainStreams: number[], auxPath: string, auxStreams: number[]) =>
    invoke<SyncResult>("sync_cameras", { mainPath, mainStreams, auxPath, auxStreams }),
  autoTrim: (path: string, audioStreams: number[], start: number, end: number, startWords: string[], endWords: string[]) =>
    invoke<AutoTrim>("auto_trim", { path, audioStreams, start, end, startWords, endWords }),
  frame: (path: string, t: number) => invoke<string>("get_frame", { path, t }),
  liveStart: (mainPath: string, mainStreams: number[], aux: AuxCamera | null, audioFromAux: boolean, t: number) =>
    invoke<{ main: string; aux: string | null }>("live_start", { mainPath, mainStreams, aux, audioFromAux, t }),
  liveStop: () => invoke<void>("live_stop"),
  cancelAnalyze: () => invoke<void>("cancel_analyze"),
};

export function timecode(t: number, fps: number): string {
  const f = Math.max(1, Math.round(fps));
  const total = Math.max(0, Math.round(t * fps));
  const ff = total % f;
  const s = Math.floor(total / f);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(Math.floor(s / 3600))}:${p(Math.floor(s / 60) % 60)}:${p(s % 60)}:${p(ff)}`;
}

export function clock(t: number): string {
  const s = Math.max(0, Math.round(t));
  const m = Math.floor(s / 60);
  return `${m}:${String(s % 60).padStart(2, "0")}`;
}

export const mb = (b: number) => `${(b / 1_000_000).toFixed(1)} MB`;

export function dirname(p: string): string {
  const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  return i > 0 ? p.slice(0, i) : p;
}
export function stem(p: string): string {
  const name = p.slice(Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\")) + 1);
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(0, dot) : name;
}
