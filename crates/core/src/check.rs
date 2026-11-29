use anyhow::Result;
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::probe::{self, parse_rate};
use crate::runner::{self, Cancel};
use crate::spec::{self, Profile, Rate};

/// What an output is expected to be.
#[derive(Debug, Clone, Copy)]
pub struct CheckSpec {
    pub profile: Profile,
    pub portrait: bool,
    pub rate: Rate,
    pub audio_kbps: u32,
    pub limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckItem {
    pub name: String,
    pub expected: String,
    pub actual: String,
    pub pass: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckReport {
    pub path: String,
    pub profile: Profile,
    pub pass: bool,
    pub size: u64,
    pub items: Vec<CheckItem>,
}

impl CheckReport {
    pub fn to_text(&self) -> String {
        let mut s = format!(
            "一键快压 EasyPress · 自检报告\n文件：{}\n版本：{}\n结论：{}\n\n",
            self.path,
            self.profile.label(),
            if self.pass { "全部通过" } else { "未通过" }
        );
        for it in &self.items {
            s += &format!("[{}] {}：{}（要求：{}）\n", if it.pass { "通过" } else { "失败" }, it.name, it.actual, it.expected);
        }
        s
    }
}

pub fn push_item(r: &mut CheckReport, name: &str, expected: impl Into<String>, actual: impl Into<String>, pass: bool) {
    item(&mut r.items, name, expected, actual, pass);
    r.pass = r.pass && pass;
}

fn item(items: &mut Vec<CheckItem>, name: &str, expected: impl Into<String>, actual: impl Into<String>, pass: bool) {
    items.push(CheckItem { name: name.into(), expected: expected.into(), actual: actual.into(), pass });
}

/// Order of top-level MP4 boxes; `moov` before `mdat` means the file can
/// start playing before it is fully downloaded.
fn top_level_boxes(path: &Path) -> Result<Vec<String>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut pos = 0u64;
    let mut names = Vec::new();
    while pos + 8 <= len && names.len() < 64 {
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 8];
        f.read_exact(&mut h)?;
        let mut size = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as u64;
        let name = String::from_utf8_lossy(&h[4..8]).to_string();
        if size == 1 {
            let mut l = [0u8; 8];
            f.read_exact(&mut l)?;
            size = u64::from_be_bytes(l);
        } else if size == 0 {
            size = len - pos;
        }
        names.push(name);
        if size < 8 {
            break;
        }
        pos += size;
    }
    Ok(names)
}

pub fn check(path: &Path, cs: &CheckSpec, expected_duration: f64, cancel: &Cancel, on_progress: impl FnMut(f64)) -> Result<CheckReport> {
    let info = probe::probe(path)?;
    let profile = cs.profile;
    let (w, h) = profile.size(cs.portrait);
    let fps = cs.rate.fps();
    let mut items = Vec::new();

    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let is_mp4 = ext == "mp4" && info.format_name.contains("mp4");
    item(&mut items, "封装格式", "MP4", format!("{} ({})", ext.to_uppercase(), if info.major_brand.is_empty() { "-" } else { &info.major_brand }), is_mp4);

    match &info.video {
        Some(v) => {
            item(&mut items, "视频编码", "H.264", format!("{} {}", v.codec.to_uppercase(), v.profile), v.codec == "h264");
            item(&mut items, "分辨率", format!("{w}×{h}"), format!("{}×{}", v.width, v.height), v.width == w && v.height == h);
            let sar_ok = v.sar.is_empty() || v.sar == "1:1" || v.sar == "0:1";
            item(&mut items, "像素宽高比", "1:1", if v.sar.is_empty() { "1:1".into() } else { v.sar.clone() }, sar_ok);
            let r = parse_rate(&v.fps_text);
            let a = parse_rate(&v.avg_fps_text);
            let fps_ok = (r - fps).abs() < 1e-3 && (a - fps).abs() < 0.01;
            item(&mut items, "帧率", format!("{} 恒定帧率", cs.rate.label()), format!("{} / 平均 {}", v.fps_text, v.avg_fps_text), fps_ok);
            item(&mut items, "像素格式", "yuv420p (8bit 4:2:0)", v.pix_fmt.clone(), v.pix_fmt == "yuv420p");
            let kbps = v.bit_rate.map(|b| format!("{} kbps", b / 1000)).unwrap_or("-".into());
            item(&mut items, "视频码率", if profile == Profile::P720 && cs.limit_bytes.is_some() { "按大小上限自动计算" } else { "按设置" }, kbps, true);
            if let (Some(n), Some(d)) = (v.nb_frames, v.duration) {
                let exp = (d * fps).round() as i64;
                item(&mut items, "帧数", format!("{} 帧", exp), format!("{} 帧", n), (n as i64 - exp).abs() <= 1);
            }
        }
        None => item(&mut items, "视频轨", "1 条", "缺失", false),
    }

    item(&mut items, "音频轨数量", "1 条", format!("{} 条", info.audio.len()), info.audio.len() == 1);
    if let Some(a) = info.audio.first() {
        item(&mut items, "音频编码", "AAC", format!("{} {}", a.codec.to_uppercase(), a.profile), a.codec == "aac");
        item(&mut items, "采样率", "48kHz", format!("{:.1}kHz", a.sample_rate as f64 / 1000.0), a.sample_rate == spec::AUDIO_RATE);
        let br = a.bit_rate.unwrap_or(0);
        item(&mut items, "音频码率", format!("{}kbps", cs.audio_kbps), format!("{:.0}kbps", br as f64 / 1000.0), spec::audio_bitrate_ok(br, cs.audio_kbps));
        item(&mut items, "声道", "立体声", format!("{} 声道", a.channels), a.channels == 2);
    }

    let vd = info.video.as_ref().and_then(|v| v.duration).unwrap_or(info.duration);
    let ad = info.audio.first().and_then(|a| a.duration).unwrap_or(0.0);
    item(&mut items, "时长", format!("{:.2}s", expected_duration), format!("{:.2}s", info.duration), (info.duration - expected_duration).abs() <= 0.1);
    let diff = (vd - ad).abs();
    item(&mut items, "音画同步（时长差）", "≤ 1 帧 (40ms)", format!("{:.0}ms", diff * 1000.0), diff <= 0.045);

    let mb = info.size as f64 / 1_000_000.0;
    if let (Profile::P720, Some(limit)) = (profile, cs.limit_bytes) {
        item(&mut items, "文件大小", format!("≤ {} MB", limit / 1_000_000), format!("{:.1} MB", mb), info.size <= limit);
    } else {
        item(&mut items, "文件大小", "不限", format!("{:.1} MB", mb), true);
    }

    let boxes = top_level_boxes(path).unwrap_or_default();
    let moov = boxes.iter().position(|b| b == "moov");
    let mdat = boxes.iter().position(|b| b == "mdat");
    let fast = matches!((moov, mdat), (Some(a), Some(b)) if a < b);
    item(&mut items, "网页快速播放 (faststart)", "moov 在文件头", if fast { "是" } else { "否" }, fast);

    let decode = runner::ffmpeg(
        &["-xerror".into(), "-i".into(), path.to_string_lossy().into(), "-f".into(), "null".into(), "-".into()],
        info.duration,
        cancel,
        on_progress,
    );
    match decode {
        Err(e) if e.to_string() == runner::CANCELLED => return Err(e),
        r => item(&mut items, "完整解码校验", "无错误", if r.is_ok() { "无错误".into() } else { "存在解码错误".to_string() }, r.is_ok()),
    }

    Ok(CheckReport { path: info.path, profile, pass: items.iter().all(|i| i.pass), size: info.size, items })
}
