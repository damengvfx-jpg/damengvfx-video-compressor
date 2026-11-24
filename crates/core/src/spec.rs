use serde::{Deserialize, Serialize};

/// Hard upload limit for the competition file: 300 MB, counted in decimal
/// bytes so the file is under the limit whichever definition the platform uses.
pub const LIMIT_720_BYTES: u64 = 300_000_000;
/// Size the bitrate calculation aims for, leaving headroom under the limit.
pub const TARGET_720_BYTES: u64 = 260_000_000;
pub const AUDIO_KBPS: u32 = 128;
pub const AUDIO_RATE: u32 = 48_000;

/// Reads as exactly 128kbps whether a tool rounds or truncates to whole kbps.
pub fn audio_bitrate_ok(bps: u64) -> bool {
    let t = AUDIO_KBPS as u64 * 1000;
    (t..t + 450).contains(&bps)
}
pub const FPS: u32 = 25;
pub const MAX_720_VIDEO_KBPS: u32 = 3000;
pub const MIN_720_VIDEO_KBPS: u32 = 500;
pub const DEFAULT_1080_VIDEO_KBPS: u32 = 3500;
/// MP4 container overhead relative to the stream payload.
const MUX_OVERHEAD: f64 = 1.01;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Profile {
    P720,
    P1080,
}

impl Profile {
    pub fn size(self) -> (u32, u32) {
        match self {
            Profile::P720 => (1280, 720),
            Profile::P1080 => (1920, 1080),
        }
    }
    pub fn level(self) -> &'static str {
        match self {
            Profile::P720 => "3.1",
            Profile::P1080 => "4.0",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Profile::P720 => "720P 比赛版",
            Profile::P1080 => "1080P 清晰版",
        }
    }
    pub fn suffix(self) -> &'static str {
        match self {
            Profile::P720 => "720P比赛版",
            Profile::P1080 => "1080P清晰版",
        }
    }
}

/// Video bitrate (kbps) for the 720P version so the whole file lands near
/// `target_bytes`, capped at `max_kbps`.
pub fn video_kbps_for_720(duration: f64, target_bytes: u64, max_kbps: u32) -> u32 {
    if duration <= 0.0 {
        return max_kbps;
    }
    let total_kbps = target_bytes as f64 * 8.0 / duration / 1000.0 / MUX_OVERHEAD;
    let v = (total_kbps - AUDIO_KBPS as f64).floor();
    (v as i64).clamp(MIN_720_VIDEO_KBPS as i64, max_kbps as i64) as u32
}

pub fn estimate_bytes(duration: f64, video_kbps: u32) -> u64 {
    ((video_kbps + AUDIO_KBPS) as f64 * 1000.0 / 8.0 * duration * MUX_OVERHEAD) as u64
}

/// Longest duration (seconds) that still fits under the hard limit at the minimum bitrate.
pub fn max_duration_720() -> f64 {
    LIMIT_720_BYTES as f64 * 8.0 / ((MIN_720_VIDEO_KBPS + AUDIO_KBPS) as f64 * 1000.0 * MUX_OVERHEAD)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitrate_table() {
        assert_eq!(video_kbps_for_720(600.0, TARGET_720_BYTES, 3000), 3000);
        let v15 = video_kbps_for_720(900.0, TARGET_720_BYTES, 3000);
        assert!(v15 > 2000 && v15 < 2200, "{v15}");
        assert!(estimate_bytes(900.0, v15) <= TARGET_720_BYTES);
        let v20 = video_kbps_for_720(1200.0, TARGET_720_BYTES, 3000);
        assert!(estimate_bytes(1200.0, v20) <= TARGET_720_BYTES);
    }
}
