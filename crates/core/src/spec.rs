use serde::{Deserialize, Serialize};

use crate::probe::{parse_rate, VideoInfo};

/// Default size limit for the 720P output, in decimal MB.
pub const DEFAULT_LIMIT_MB: u32 = 300;
/// The bitrate calculation aims this far under the size limit, leaving headroom.
pub const TARGET_RATIO: f64 = 0.87;
pub const AUDIO_KBPS: u32 = 128;
pub const AUDIO_RATE: u32 = 48_000;
pub const MAX_720_VIDEO_KBPS: u32 = 3000;
pub const MIN_720_VIDEO_KBPS: u32 = 500;
pub const DEFAULT_1080_VIDEO_KBPS: u32 = 3500;
/// MP4 container overhead relative to the stream payload.
const MUX_OVERHEAD: f64 = 1.01;

/// Reads as exactly `kbps` whether a tool rounds or truncates to whole kbps.
pub fn audio_bitrate_ok(bps: u64, kbps: u32) -> bool {
    let t = kbps as u64 * 1000;
    (t..t + 450).contains(&bps)
}

pub fn limit_bytes(limit_mb: Option<u32>) -> Option<u64> {
    limit_mb.map(|m| m as u64 * 1_000_000)
}

pub fn target_bytes(limit: u64) -> u64 {
    (limit as f64 * TARGET_RATIO) as u64
}

/// Output frame rate as an exact rational.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    pub num: u32,
    pub den: u32,
}

const STANDARD: &[(u32, u32)] = &[(24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1), (50, 1), (60000, 1001), (60, 1)];

impl Rate {
    pub const fn whole(n: u32) -> Rate {
        Rate { num: n, den: 1 }
    }
    pub fn fps(self) -> f64 {
        self.num as f64 / self.den as f64
    }
    pub fn text(self) -> String {
        format!("{}/{}", self.num, self.den)
    }
    pub fn label(self) -> String {
        if self.den == 1 { format!("{}fps", self.num) } else { format!("{:.2}fps", self.fps()) }
    }
    /// Nearest whole-frame GOP length.
    pub fn round(self) -> u32 {
        self.fps().round().max(1.0) as u32
    }
    /// Standard rate matching the source; variable-rate phone footage snaps to
    /// the standard rate closest to its average.
    pub fn from_source(v: &VideoInfo) -> Rate {
        let r = parse_rate(&v.fps_text);
        let a = if parse_rate(&v.avg_fps_text) > 0.0 { parse_rate(&v.avg_fps_text) } else { r };
        let near = |x: f64| STANDARD.iter().map(|&(n, d)| Rate { num: n, den: d }).min_by(|p, q| (p.fps() - x).abs().total_cmp(&(q.fps() - x).abs()));
        match near(r) {
            Some(s) if (s.fps() - r).abs() < 0.01 && (a - r).abs() / r < 0.05 => s,
            _ => near(a).filter(|_| a > 0.0).unwrap_or(Rate::whole(25)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    P720,
    P1080,
}

impl Profile {
    /// Frame size; portrait sources get a portrait frame.
    pub fn size(self, portrait: bool) -> (u32, u32) {
        let (w, h) = match self {
            Profile::P720 => (1280, 720),
            Profile::P1080 => (1920, 1080),
        };
        if portrait { (h, w) } else { (w, h) }
    }
    pub fn level(self, rate: Rate) -> &'static str {
        let high = rate.fps() > 30.5;
        match (self, high) {
            (Profile::P720, false) => "3.1",
            (Profile::P720, true) => "3.2",
            (Profile::P1080, false) => "4.0",
            (Profile::P1080, true) => "4.2",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Profile::P720 => "720P",
            Profile::P1080 => "1080P",
        }
    }
    pub fn suffix(self) -> &'static str {
        self.label()
    }
}

/// Video bitrate (kbps) so the whole file lands near `target_bytes`, capped at `max_kbps`.
pub fn video_kbps_for_size(duration: f64, target_bytes: u64, max_kbps: u32, audio_kbps: u32) -> u32 {
    if duration <= 0.0 {
        return max_kbps;
    }
    let total_kbps = target_bytes as f64 * 8.0 / duration / 1000.0 / MUX_OVERHEAD;
    let v = (total_kbps - audio_kbps as f64).floor();
    (v as i64).clamp(MIN_720_VIDEO_KBPS as i64, max_kbps as i64) as u32
}

pub fn estimate_bytes(duration: f64, video_kbps: u32, audio_kbps: u32) -> u64 {
    ((video_kbps + audio_kbps) as f64 * 1000.0 / 8.0 * duration * MUX_OVERHEAD) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitrate_table() {
        let t = target_bytes(300_000_000);
        assert_eq!(video_kbps_for_size(600.0, t, 3000, 128), 3000);
        let v15 = video_kbps_for_size(900.0, t, 3000, 128);
        assert!(v15 > 2000 && v15 < 2200, "{v15}");
        assert!(estimate_bytes(900.0, v15, 128) <= t);
        let v20 = video_kbps_for_size(1200.0, t, 3000, 128);
        assert!(estimate_bytes(1200.0, v20, 128) <= t);
    }
}
