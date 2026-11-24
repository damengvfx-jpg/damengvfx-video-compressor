use anyhow::{ensure, Result};
use rustfft::{num_complex::Complex32, FftPlanner};
use serde::{Deserialize, Serialize};

use crate::audio;
use crate::export::selected_streams;
use crate::probe::MediaInfo;
use crate::runner::{self, Cancel};
use crate::tools;

/// Maps master-timeline seconds to seconds in the auxiliary file:
/// `aux_time = offset + speed * t`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alignment {
    pub offset: f64,
    pub speed: f64,
}

impl Default for Alignment {
    fn default() -> Self {
        Self { offset: 0.0, speed: 1.0 }
    }
}

impl Alignment {
    pub fn map(&self, t: f64) -> f64 {
        self.offset + self.speed * t
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResult {
    pub alignment: Alignment,
    /// Peak-to-noise ratio of the correlation; above ~8 is a reliable match.
    pub confidence: f64,
    pub reliable: bool,
    /// Clock drift between the cameras over the overlap, in milliseconds.
    pub drift_ms: f64,
    pub drift_corrected: bool,
    /// Overlapping range on the master timeline.
    pub overlap_start: f64,
    pub overlap_end: f64,
}

/// Mono PCM of the selected streams at `rate`, optionally a window.
pub fn pcm(info: &MediaInfo, streams: &[usize], rate: u32, window: Option<(f64, f64)>, cancel: &Cancel) -> Result<Vec<f32>> {
    let sel = selected_streams(info, streams);
    ensure!(!sel.is_empty(), "{} 没有选中的音轨", info.file_name);
    let mut cmd = tools::command(tools::FFMPEG);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
    if let Some((s, d)) = window {
        cmd.args(["-ss", &format!("{:.4}", s.max(0.0)), "-t", &format!("{d:.4}")]);
    }
    cmd.args(["-i", &info.path, "-filter_complex"])
        .arg(audio::mix_graph(0, &sel, true, None))
        .args(["-map", "[aout]", "-ar", &rate.to_string(), "-f", "f32le", "-"]);
    let raw = runner::output(cmd, cancel)?;
    Ok(raw.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// Phase-transform weighted cross-correlation (GCC-PHAT). Returns the lag in
/// samples where `b[n + lag] ≈ a[n]`, restricted to `[min_lag, max_lag]`, and
/// the peak-to-noise ratio.
pub fn gcc_phat(a: &[f32], b: &[f32], min_lag: i64, max_lag: i64) -> (f64, f64) {
    let n = (a.len() + b.len()).next_power_of_two();
    let mut planner = FftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let to_c = |x: &[f32]| {
        let mut v: Vec<Complex32> = x.iter().map(|&s| Complex32::new(s, 0.0)).collect();
        v.resize(n, Complex32::new(0.0, 0.0));
        v
    };
    let mut fa = to_c(a);
    let mut fb = to_c(b);
    fwd.process(&mut fa);
    fwd.process(&mut fb);
    for (x, y) in fa.iter_mut().zip(&fb) {
        let c = x.conj() * y;
        let m = c.norm();
        *x = if m > 1e-12 { c / m } else { Complex32::new(0.0, 0.0) };
    }
    inv.process(&mut fa);
    let at = |lag: i64| fa[lag.rem_euclid(n as i64) as usize].re as f64;
    let lo = min_lag.max(-(a.len() as i64) + 1);
    let hi = max_lag.min(b.len() as i64 - 1);
    let (mut best, mut best_v) = (lo, f64::MIN);
    let mut sum_abs = 0.0;
    for lag in lo..=hi {
        let v = at(lag);
        sum_abs += v.abs();
        if v > best_v {
            best_v = v;
            best = lag;
        }
    }
    let mean = sum_abs / ((hi - lo + 1).max(1) as f64);
    let (y0, y1, y2) = (at(best - 1), best_v, at(best + 1));
    let denom = y0 - 2.0 * y1 + y2;
    let frac = if denom.abs() > 1e-12 { (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5) } else { 0.0 };
    (best as f64 + frac, best_v / mean.max(1e-12))
}

const COARSE_RATE: u32 = 4000;
const FINE_RATE: u32 = 16000;
const FINE_WINDOW: f64 = 30.0;
const FINE_SEARCH: f64 = 0.25;
pub const DRIFT_CORRECT_MS: f64 = 20.0;

fn fine_offset(main: &MediaInfo, ms: &[usize], aux: &MediaInfo, as_: &[usize], t: f64, offset: f64, cancel: &Cancel) -> Result<Option<(f64, f64)>> {
    let a = pcm(main, ms, FINE_RATE, Some((t, FINE_WINDOW)), cancel)?;
    let aux_start = t + offset - FINE_SEARCH;
    if aux_start < 0.0 || a.len() < (FINE_RATE as usize) * 5 {
        return Ok(None);
    }
    let b = pcm(aux, as_, FINE_RATE, Some((aux_start, FINE_WINDOW + 2.0 * FINE_SEARCH)), cancel)?;
    let r = FINE_RATE as f64;
    let max = (2.0 * FINE_SEARCH * r) as i64;
    let (lag, conf) = gcc_phat(&a, &b, 0, max);
    Ok(Some((aux_start - t + lag / r, conf)))
}

/// Finds where the auxiliary camera sits relative to the main camera by
/// correlating their audio, then measures clock drift at both ends.
pub fn analyze(main: &MediaInfo, main_streams: &[usize], aux: &MediaInfo, aux_streams: &[usize], cancel: &Cancel, mut on_progress: impl FnMut(f64)) -> Result<SyncResult> {
    let a = pcm(main, main_streams, COARSE_RATE, None, cancel)?;
    on_progress(0.2);
    let b = pcm(aux, aux_streams, COARSE_RATE, None, cancel)?;
    on_progress(0.4);
    ensure!(a.len() > COARSE_RATE as usize * 3 && b.len() > COARSE_RATE as usize * 3, "音频太短，无法同步");
    let (lag, confidence) = gcc_phat(&a, &b, i64::MIN / 4, i64::MAX / 4);
    cancel.check()?;
    on_progress(0.6);
    let mut offset = lag / COARSE_RATE as f64;
    let overlap_start = (-offset).max(0.0);
    let overlap_end = main.duration.min(aux.duration - offset);
    let mut alignment = Alignment { offset, speed: 1.0 };
    let (mut drift_ms, mut drift_corrected) = (0.0, false);
    let span = overlap_end - overlap_start;
    if span > FINE_WINDOW + 2.0 {
        let t0 = overlap_start + 1.0;
        let first = fine_offset(main, main_streams, aux, aux_streams, t0, offset, cancel)?;
        on_progress(0.8);
        if let Some((o0, _)) = first {
            offset = o0;
            alignment.offset = o0;
            if span > 3.0 * FINE_WINDOW {
                let t1 = overlap_end - FINE_WINDOW - 1.0;
                if let Some((o1, c1)) = fine_offset(main, main_streams, aux, aux_streams, t1, o0, cancel)? {
                    if c1 > 6.0 {
                        drift_ms = (o1 - o0) * 1000.0;
                        if drift_ms.abs() > DRIFT_CORRECT_MS {
                            let speed = 1.0 + (o1 - o0) / (t1 - t0);
                            alignment = Alignment { offset: o0 + t0 - speed * t0, speed };
                            drift_corrected = true;
                        } else {
                            alignment.offset = (o0 + o1) / 2.0;
                        }
                    }
                }
            }
        }
    }
    on_progress(1.0);
    let overlap_start = overlap_start.max((-alignment.offset / alignment.speed).max(0.0));
    let overlap_end = main.duration.min((aux.duration - alignment.offset) / alignment.speed);
    let _ = offset;
    Ok(SyncResult { alignment, confidence, reliable: confidence >= 8.0, drift_ms, drift_corrected, overlap_start, overlap_end })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_known_lag() {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let src: Vec<f32> = (0..40000).map(|_| noise()).collect();
        let a = src[5000..35000].to_vec();
        let b: Vec<f32> = src[3000..38000].iter().map(|s| s * 0.5 + noise() * 0.1).collect();
        let (lag, conf) = gcc_phat(&a, &b, -100000, 100000);
        assert!((lag - 2000.0).abs() < 0.5, "lag {lag}");
        assert!(conf > 8.0);
    }
}
