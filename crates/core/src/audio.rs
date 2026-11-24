use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

use crate::probe::AudioInfo;
use crate::runner::{self, Cancel};
use crate::tools;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DenoiseLevel {
    Light,
    Standard,
    Strong,
}

impl DenoiseLevel {
    /// Maximum noise attenuation passed to DeepFilterNet.
    pub fn atten_db(self) -> u32 {
        match self {
            DenoiseLevel::Light => 12,
            DenoiseLevel::Standard => 24,
            DenoiseLevel::Strong => 100,
        }
    }
}

/// filter_complex graph that mixes the selected source audio streams into one
/// 48 kHz stream labelled `[aout]`, mono or stereo.
pub fn mix_graph(input: usize, streams: &[&AudioInfo], mono: bool, dur: Option<f64>) -> String {
    let mut parts = Vec::new();
    for (i, a) in streams.iter().enumerate() {
        let pan = match (mono, a.channels) {
            (true, 1) => "anull".to_string(),
            (true, _) => "pan=mono|c0=0.5*c0+0.5*c1".to_string(),
            (false, 1) => "pan=stereo|c0=c0|c1=c0".to_string(),
            (false, _) => "pan=stereo|c0=c0|c1=c1".to_string(),
        };
        parts.push(format!("[{input}:{}]aresample=48000:async=1:first_pts=0,{pan},aformat=sample_fmts=fltp[s{i}]", a.index));
    }
    let mut tail = match streams.len() {
        1 => "[s0]anull".to_string(),
        n => format!("{}amix=inputs={n}:duration=longest:normalize=1", (0..n).map(|i| format!("[s{i}]")).collect::<String>()),
    };
    if let Some(d) = dur {
        tail += &format!(",apad=whole_dur={d:.6},atrim=0:{d:.6}");
    }
    parts.push(format!("{tail}[aout]"));
    parts.join(";")
}

#[derive(Debug, Clone, Copy)]
pub struct Loudness {
    pub i: f64,
    pub tp: f64,
    pub lra: f64,
    pub thresh: f64,
    pub offset: f64,
}

pub const LOUDNORM_TARGET: &str = "I=-16:TP=-1.5:LRA=11";

/// First loudnorm pass: measures integrated loudness of a file.
pub fn measure_loudness(path: &Path, cancel: &Cancel) -> Result<Loudness> {
    let mut cmd = tools::command(tools::FFMPEG);
    cmd.args(["-hide_banner", "-nostdin", "-nostats", "-i"]).arg(path).args([
        "-af",
        &format!("loudnorm={LOUDNORM_TARGET}:print_format=json"),
        "-f",
        "null",
        "-",
    ]);
    let stderr = runner::stderr_of(cmd, cancel)?;
    let start = stderr.rfind('{').context("响度测量失败")?;
    let end = stderr.rfind('}').context("响度测量失败")?;
    let v: serde_json::Value = serde_json::from_str(&stderr[start..=end])?;
    let f = |k: &str| -> f64 { v.get(k).and_then(|x| x.as_str()).and_then(|x| x.parse().ok()).unwrap_or(0.0) };
    Ok(Loudness { i: f("input_i"), tp: f("input_tp"), lra: f("input_lra"), thresh: f("input_thresh"), offset: f("target_offset") })
}

pub fn loudnorm_filter(m: &Loudness) -> String {
    // silent input measures as -inf; skip normalisation in that case
    if !m.i.is_finite() || m.i < -70.0 {
        return "anull".into();
    }
    format!(
        "loudnorm={LOUDNORM_TARGET}:measured_I={:.2}:measured_TP={:.2}:measured_LRA={:.2}:measured_thresh={:.2}:offset={:.2}:linear=true",
        m.i, m.tp, m.lra, m.thresh, m.offset
    )
}

/// Runs DeepFilterNet on a 48 kHz WAV and returns the path of the result.
pub fn deep_filter(input: &Path, out_dir: &Path, level: DenoiseLevel, duration: f64, cancel: &Cancel, on_progress: impl FnMut(f64)) -> Result<std::path::PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    let mut cmd = tools::command(tools::DEEP_FILTER);
    cmd.args(["-D", "-a", &level.atten_db().to_string(), "-o"]).arg(out_dir).arg(input);
    // DeepFilterNet runs at roughly 0.1–0.2× real time on a modern CPU
    runner::timed(cmd, duration * 0.15, cancel, on_progress).context("AI 降噪失败")?;
    let out = out_dir.join(input.file_name().unwrap());
    anyhow::ensure!(out.is_file(), "AI 降噪没有生成输出文件");
    Ok(out)
}
