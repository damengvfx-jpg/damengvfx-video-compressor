use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::audio::{self, DenoiseLevel};
use crate::export::selected_streams;
use crate::probe::MediaInfo;
use crate::runner::{self, Cancel};
use crate::tools;

fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

pub fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("dmvfx").join("cache")
}

fn cache_key(info: &MediaInfo, extra: &str) -> String {
    let mut h = DefaultHasher::new();
    info.path.hash(&mut h);
    info.size.hash(&mut h);
    if let Ok(m) = std::fs::metadata(&info.path).and_then(|m| m.modified()) {
        m.hash(&mut h);
    }
    extra.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Single still frame (JPEG, 540p) at `t`, for sources the system player can't decode.
pub fn frame(info: &MediaInfo, t: f64) -> Result<PathBuf> {
    let ms = (t.max(0.0) * 1000.0).round() as u64;
    let dir = cache_dir().join("frames");
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("{}_{}.jpg", cache_key(info, "frame"), ms));
    if out.exists() {
        return Ok(out);
    }
    let tmp = out.with_extension("part.jpg");
    let st = tools::command(tools::FFMPEG)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-ss", &format!("{:.3}", ms as f64 / 1000.0), "-i"])
        .arg(&info.path)
        .args(["-map", "0:v:0", "-frames:v", "1", "-vf", "scale=-2:540:flags=fast_bilinear", "-pix_fmt", "yuvj420p", "-q:v", "5"])
        .arg(&tmp)
        .status()
        .context("ffmpeg")?;
    anyhow::ensure!(st.success() && tmp.exists(), "无法读取这一帧画面");
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// Low-resolution H.264/AAC copy for smooth preview of 4K/10-bit/MXF sources.
pub fn proxy(info: &MediaInfo, audio_streams: &[usize], hwaccel: bool, cancel: &Cancel, on_progress: impl FnMut(f64)) -> Result<PathBuf> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir)?;
    let out = dir.join(format!("proxy-{}.mp4", cache_key(info, &format!("{audio_streams:?}"))));
    if out.is_file() {
        return Ok(out);
    }
    let v = info.video.as_ref().context("源文件没有视频轨")?;
    let tmp = out.with_extension("part.mp4");
    let mut args = tools::hwaccel_args(hwaccel);
    args.extend([s("-i"), info.path.clone()]);
    let streams = selected_streams(info, audio_streams);
    let mut graph = format!("[0:{}]scale=-2:540:flags=bilinear,format=yuv420p[vout]", v.index);
    if !streams.is_empty() {
        graph += ";";
        graph += &audio::mix_graph(0, &streams, false, None);
    }
    args.extend([s("-filter_complex"), graph, s("-map"), s("[vout]")]);
    if !streams.is_empty() {
        args.extend([s("-map"), s("[aout]"), s("-c:a"), s("aac"), s("-b:a"), s("128k"), s("-ac"), s("2")]);
    }
    args.extend([
        s("-c:v"), s("libx264"), s("-preset"), s("ultrafast"), s("-tune"), s("fastdecode"), s("-crf"), s("28"),
        s("-g"), s("10"), s("-movflags"), s("+faststart"), s("-f"), s("mp4"), tmp.to_string_lossy().into(),
    ]);
    runner::ffmpeg(&args, info.duration, cancel, on_progress)?;
    std::fs::rename(&tmp, &out)?;
    Ok(out)
}

/// Peak envelope of the selected audio, `per_sec` values per second, 0..=255.
pub fn waveform(info: &MediaInfo, audio_streams: &[usize], per_sec: u32, cancel: &Cancel) -> Result<Vec<u8>> {
    let streams = selected_streams(info, audio_streams);
    if streams.is_empty() {
        return Ok(Vec::new());
    }
    let rate = 8000u32;
    let mut cmd = tools::command(tools::FFMPEG);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-i", &info.path, "-filter_complex"])
        .arg(audio::mix_graph(0, &streams, true, None))
        .args(["-map", "[aout]", "-ar", &rate.to_string(), "-f", "f32le", "-"]);
    let raw = runner::output(cmd, cancel)?;
    let bucket = (rate / per_sec).max(1) as usize;
    let peaks = raw
        .chunks(4 * bucket)
        .map(|c| {
            let m = c.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).abs()).fold(0.0f32, f32::max);
            (m.min(1.0) * 255.0).round() as u8
        })
        .collect();
    Ok(peaks)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DenoisePreview {
    pub original: String,
    pub denoised: String,
    pub start: f64,
    pub duration: f64,
}

/// Short original/denoised clip pair for A/B listening.
pub fn denoise_preview(info: &MediaInfo, audio_streams: &[usize], start: f64, duration: f64, level: DenoiseLevel, loudnorm: bool, cancel: &Cancel) -> Result<DenoisePreview> {
    let streams = selected_streams(info, audio_streams);
    anyhow::ensure!(!streams.is_empty(), "请先选择音轨");
    let start = start.clamp(0.0, (info.duration - 1.0).max(0.0));
    let duration = duration.min(info.duration - start).max(0.5);
    let dir = cache_dir().join(format!("ab-{}", cache_key(info, &format!("{audio_streams:?}{start:.2}{duration:.2}{level:?}{loudnorm}"))));
    std::fs::create_dir_all(&dir)?;
    let raw = dir.join("raw.wav");
    let args = vec![
        s("-ss"), format!("{start:.3}"), s("-t"), format!("{duration:.3}"), s("-i"), info.path.clone(),
        s("-filter_complex"), audio::mix_graph(0, &streams, true, Some(duration)), s("-map"), s("[aout]"),
        s("-ar"), s("48000"), s("-c:a"), s("pcm_f32le"), raw.to_string_lossy().into(),
    ];
    runner::ffmpeg(&args, duration, cancel, |_| {})?;
    let dn = audio::deep_filter(&raw, &dir.join("dn"), level, duration, cancel, |_| {})?;
    let finish = |src: &Path, name: &str| -> Result<String> {
        let mut af = vec![s("pan=stereo|c0=c0|c1=c0")];
        if loudnorm {
            af.push(audio::loudnorm_filter(&audio::measure_loudness(src, cancel)?));
        }
        af.push(s("aresample=48000"));
        let out = dir.join(name);
        let args = vec![s("-i"), src.to_string_lossy().into(), s("-af"), af.join(","), s("-c:a"), s("pcm_s16le"), out.to_string_lossy().into()];
        runner::ffmpeg(&args, duration, cancel, |_| {})?;
        Ok(out.to_string_lossy().to_string())
    };
    Ok(DenoisePreview { original: finish(&raw, "a_original.wav")?, denoised: finish(&dn, "b_denoised.wav")?, start, duration })
}
