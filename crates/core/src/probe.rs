use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

use crate::runner::{self, Cancel};
use crate::tools;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoInfo {
    pub index: usize,
    pub codec: String,
    pub profile: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub fps_text: String,
    pub avg_fps_text: String,
    pub pix_fmt: String,
    pub sar: String,
    pub bit_rate: Option<u64>,
    pub nb_frames: Option<u64>,
    pub duration: Option<f64>,
    pub color_transfer: String,
    /// Display rotation in degrees (phone footage).
    pub rotation: i32,
}

impl VideoInfo {
    /// True when the frame is displayed taller than wide.
    pub fn portrait(&self) -> bool {
        let (w, h) = if self.rotation.rem_euclid(180) == 90 { (self.height, self.width) } else { (self.width, self.height) };
        h > w
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioInfo {
    pub index: usize,
    pub codec: String,
    pub profile: String,
    pub channels: u32,
    pub layout: String,
    pub sample_rate: u32,
    pub bit_rate: Option<u64>,
    pub duration: Option<f64>,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub path: String,
    pub file_name: String,
    pub size: u64,
    pub duration: f64,
    pub format_name: String,
    pub major_brand: String,
    pub bit_rate: Option<u64>,
    pub timecode: Option<String>,
    pub video: Option<VideoInfo>,
    pub audio: Vec<AudioInfo>,
    /// True when the source cannot be played directly by the system web view.
    pub needs_proxy: bool,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn num<T: std::str::FromStr>(v: &Value, k: &str) -> Option<T> {
    match v.get(k)? {
        Value::String(x) => x.parse().ok(),
        Value::Number(n) => n.to_string().parse().ok(),
        _ => None,
    }
}
pub fn parse_rate(r: &str) -> f64 {
    let mut it = r.split('/');
    let a: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    let b: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(1.0);
    if b == 0.0 { 0.0 } else { a / b }
}

pub fn probe(path: &Path) -> Result<MediaInfo> {
    let mut cmd = tools::command(tools::FFPROBE);
    cmd.args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"]).arg(path);
    let out = runner::output(cmd, &Cancel::new()).context("读取视频信息失败")?;
    let v: Value = serde_json::from_slice(&out).context("解析视频信息失败")?;
    let format = v.get("format").cloned().unwrap_or(Value::Null);
    let tags = format.get("tags").cloned().unwrap_or(Value::Null);
    let mut timecode = tags.get("timecode").and_then(|x| x.as_str()).map(String::from);
    let mut video = None;
    let mut audio = Vec::new();
    for st in v.get("streams").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
        let index = num::<usize>(&st, "index").unwrap_or(0);
        let stags = st.get("tags").cloned().unwrap_or(Value::Null);
        if timecode.is_none() {
            timecode = stags.get("timecode").and_then(|x| x.as_str()).map(String::from);
        }
        let disposition_pic = st.get("disposition").and_then(|d| d.get("attached_pic")).and_then(|x| x.as_i64()).unwrap_or(0) == 1;
        match s(&st, "codec_type").as_str() {
            "video" if video.is_none() && !disposition_pic => {
                let fps_text = s(&st, "r_frame_rate");
                let avg = s(&st, "avg_frame_rate");
                let fps = if parse_rate(&avg) > 0.0 { parse_rate(&avg) } else { parse_rate(&fps_text) };
                video = Some(VideoInfo {
                    index,
                    codec: s(&st, "codec_name"),
                    profile: s(&st, "profile"),
                    width: num(&st, "width").unwrap_or(0),
                    height: num(&st, "height").unwrap_or(0),
                    fps,
                    fps_text,
                    avg_fps_text: avg,
                    pix_fmt: s(&st, "pix_fmt"),
                    sar: s(&st, "sample_aspect_ratio"),
                    bit_rate: num(&st, "bit_rate"),
                    nb_frames: num(&st, "nb_frames"),
                    duration: num(&st, "duration"),
                    color_transfer: s(&st, "color_transfer"),
                    rotation: st.get("side_data_list").and_then(|l| l.as_array()).into_iter().flatten().find_map(|d| num::<f64>(d, "rotation")).or_else(|| num::<f64>(&stags, "rotate")).unwrap_or(0.0).round() as i32,
                });
            }
            "audio" => audio.push(AudioInfo {
                index,
                codec: s(&st, "codec_name"),
                profile: s(&st, "profile"),
                channels: num(&st, "channels").unwrap_or(0),
                layout: s(&st, "channel_layout"),
                sample_rate: num(&st, "sample_rate").unwrap_or(0),
                bit_rate: num(&st, "bit_rate"),
                duration: num(&st, "duration"),
                title: stags.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            }),
            _ => {}
        }
    }
    let format_name = s(&format, "format_name");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let playable_container = matches!(ext.as_str(), "mp4" | "m4v" | "mov");
    let playable_video = video.as_ref().map(|v| {
        (v.codec == "h264" && v.pix_fmt == "yuv420p") || (cfg!(target_os = "macos") && v.codec == "hevc" && v.pix_fmt.starts_with("yuv420p"))
    }).unwrap_or(false);
    let playable_audio = audio.first().map(|a| a.codec == "aac" && a.channels <= 2).unwrap_or(true);
    Ok(MediaInfo {
        path: path.to_string_lossy().to_string(),
        file_name: path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(),
        size: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
        duration: num(&format, "duration").unwrap_or(0.0),
        major_brand: tags.get("major_brand").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        bit_rate: num(&format, "bit_rate"),
        format_name,
        timecode,
        needs_proxy: !(playable_container && playable_video && playable_audio),
        video,
        audio,
    })
}
