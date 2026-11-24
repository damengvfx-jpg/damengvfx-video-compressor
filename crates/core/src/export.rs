use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::audio::{self, DenoiseLevel};
use crate::check::{self, CheckReport};
use crate::probe::{self, AudioInfo, MediaInfo};
use crate::runner::{self, Cancel};
use crate::spec::{self, Profile};
use crate::tools;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Quality {
    /// Two-pass x264, best quality for the size.
    Standard,
    /// Single-pass, roughly twice as fast.
    Fast,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportJob {
    pub input: PathBuf,
    pub start: f64,
    pub end: f64,
    pub audio_streams: Vec<usize>,
    pub denoise: Option<DenoiseLevel>,
    pub loudnorm: bool,
    pub out_dir: PathBuf,
    pub base_name: String,
    pub want_720: bool,
    pub want_1080: bool,
    pub kbps_1080: u32,
    pub max_kbps_720: u32,
    pub quality: Quality,
    #[serde(default = "yes")]
    pub hwaccel: bool,
    #[serde(default = "yes")]
    pub write_report: bool,
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub stage: String,
    pub label: String,
    pub stage_fraction: f64,
    pub overall: f64,
    pub elapsed_secs: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputResult {
    pub profile: Profile,
    pub path: String,
    pub size: u64,
    pub video_kbps: u32,
    pub attempts: u32,
    pub report: CheckReport,
    pub report_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub outputs: Vec<OutputResult>,
    pub duration: f64,
    pub elapsed_secs: f64,
    pub pass: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub duration: f64,
    pub kbps_720: u32,
    pub est_bytes_720: u64,
    pub kbps_1080: u32,
    pub est_bytes_1080: u64,
    pub limit_bytes_720: u64,
    pub target_bytes_720: u64,
    pub fits: bool,
}

pub fn plan(duration: f64, max_kbps_720: u32, kbps_1080: u32) -> Plan {
    let k = spec::video_kbps_for_720(duration, spec::TARGET_720_BYTES, max_kbps_720);
    let est = spec::estimate_bytes(duration, k);
    Plan {
        duration,
        kbps_720: k,
        est_bytes_720: est,
        kbps_1080,
        est_bytes_1080: spec::estimate_bytes(duration, kbps_1080),
        limit_bytes_720: spec::LIMIT_720_BYTES,
        target_bytes_720: spec::TARGET_720_BYTES,
        fits: est <= spec::LIMIT_720_BYTES,
    }
}

pub(crate) struct Tracker<'a> {
    stages: Vec<(&'static str, String, f64)>,
    started: Instant,
    cb: &'a dyn Fn(Progress),
}

impl<'a> Tracker<'a> {
    fn emit(&self, key: &str, f: f64) {
        let total: f64 = self.stages.iter().map(|s| s.2).sum();
        let mut before = 0.0;
        for (k, label, w) in &self.stages {
            if *k == key {
                (self.cb)(Progress {
                    stage: key.to_string(),
                    label: label.clone(),
                    stage_fraction: f,
                    overall: ((before + w * f) / total).clamp(0.0, 1.0),
                    elapsed_secs: self.started.elapsed().as_secs_f64(),
                });
                return;
            }
            before += w;
        }
    }
    fn stage(&'a self, key: &'static str) -> impl FnMut(f64) + 'a {
        let mut last = -1.0;
        move |f| {
            if f - last >= 0.002 || f >= 1.0 {
                last = f;
                self.emit(key, f);
            }
        }
    }
}

fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let p = dir.join(format!("{stem}.{ext}"));
    if !p.exists() {
        return p;
    }
    (2..).map(|i| dir.join(format!("{stem} ({i}).{ext}"))).find(|p| !p.exists()).unwrap()
}

fn video_chain(p: Profile) -> String {
    let (w, h) = p.size();
    format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos:out_color_matrix=bt709:out_range=tv,\
         pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,format=yuv420p"
    )
}

fn x264_args(p: Profile, kbps: u32, quality: Quality) -> Vec<String> {
    let preset = match quality {
        Quality::Standard => "medium",
        Quality::Fast => "veryfast",
    };
    vec![
        s("-c:v"), s("libx264"), s("-preset"), s(preset), s("-profile:v"), s("high"), s("-level:v"), s(p.level()),
        s("-b:v"), format!("{kbps}k"), s("-maxrate"), format!("{}k", kbps * 3 / 2), s("-bufsize"), format!("{}k", kbps * 2),
        s("-g"), s(spec::FPS * 2), s("-keyint_min"), s(spec::FPS), s("-fps_mode"), s("cfr"), s("-r"), s(spec::FPS),
        s("-pix_fmt"), s("yuv420p"), s("-color_primaries"), s("bt709"), s("-color_trc"), s("bt709"), s("-colorspace"), s("bt709"),
    ]
}

struct Encode {
    profile: Profile,
    kbps: u32,
    tmp: PathBuf,
}

/// Encodes one or more profiles from a single decode of the source.
fn encode(job: &ExportJob, info: &MediaInfo, master: &Path, work: &Path, encs: &[Encode], dur: f64, tracker: &Tracker, keys: (&'static str, &'static str), cancel: &Cancel) -> Result<()> {
    let v = info.video.as_ref().context("源文件没有视频轨")?;
    let mut input = tools::hwaccel_args(job.hwaccel);
    input.extend([s("-ss"), format!("{:.6}", job.start), s("-t"), format!("{dur:.6}"), s("-i"), job.input.to_string_lossy().into()]);
    let n = encs.len();
    let mut graph = format!("[0:{}]fps={}", v.index, spec::FPS);
    if n > 1 {
        graph += &format!(",split={n}{}", (0..n).map(|i| format!("[t{i}]")).collect::<String>());
        for (i, e) in encs.iter().enumerate() {
            graph += &format!(";[t{i}]{}[v{i}]", video_chain(e.profile));
        }
    } else {
        graph += &format!(",{}[v0]", video_chain(encs[0].profile));
    }
    let passes: &[u8] = match job.quality {
        Quality::Standard => &[1, 2],
        Quality::Fast => &[0],
    };
    for &pass in passes {
        let mut args = input.clone();
        // pass 1 also maps the audio so ffmpeg's per-stream pass log numbering matches pass 2
        args.extend([s("-i"), master.to_string_lossy().into()]);
        args.extend([s("-filter_complex"), graph.clone()]);
        for (i, e) in encs.iter().enumerate() {
            args.extend([s("-map"), format!("[v{i}]")]);
            args.extend(x264_args(e.profile, e.kbps, job.quality));
            if pass > 0 {
                let log = work.join(format!("pass_{:?}", e.profile));
                args.extend([s("-pass"), s(pass), s("-passlogfile"), log.to_string_lossy().into()]);
            }
            if pass == 1 {
                args.extend([s("-map"), s("1:a:0"), s("-c:a"), s("copy"), s("-f"), s("null"), format!("null{i}")]);
            } else {
                args.extend([
                    s("-map"), s("1:a:0"), s("-c:a"), s("copy"),
                    s("-movflags"), s("+faststart"), s("-brand"), s("mp42"),
                    s("-metadata"), format!("title={}", job.base_name),
                    s("-metadata"), s("comment=大萌VFX-视频处理压缩"),
                    s("-f"), s("mp4"), e.tmp.to_string_lossy().into(),
                ]);
            }
        }
        let key = if pass == 1 { keys.0 } else { keys.1 };
        runner::ffmpeg(&args, dur, cancel, tracker.stage(key))?;
    }
    Ok(())
}

pub fn selected_streams<'a>(info: &'a MediaInfo, wanted: &[usize]) -> Vec<&'a AudioInfo> {
    info.audio.iter().filter(|a| wanted.contains(&a.index)).collect()
}

/// Builds the shared audio master (trim, mix, optional AI denoise and loudness
/// normalisation) and encodes it once to AAC so every output carries
/// bit-identical audio.
pub(crate) fn build_master(job: &ExportJob, info: &MediaInfo, work: &Path, dur: f64, tracker: &Tracker, cancel: &Cancel) -> Result<PathBuf> {
    let streams = selected_streams(info, &job.audio_streams);
    let raw = work.join("audio_raw.wav");
    let mut args = vec![s("-ss"), format!("{:.6}", job.start), s("-t"), format!("{dur:.6}"), s("-i"), job.input.to_string_lossy().into()];
    if streams.is_empty() {
        args.extend([s("-f"), s("lavfi"), s("-t"), format!("{dur:.6}"), s("-i"), s("anullsrc=r=48000:cl=stereo"), s("-map"), s("1:a")]);
    } else {
        let mono = job.denoise.is_some();
        args.extend([s("-filter_complex"), audio::mix_graph(0, &streams, mono, Some(dur)), s("-map"), s("[aout]")]);
    }
    args.extend([s("-vn"), s("-ar"), s("48000"), s("-c:a"), s("pcm_f32le"), raw.to_string_lossy().into()]);
    runner::ffmpeg(&args, dur, cancel, tracker.stage("audio"))?;

    let mut cur = raw;
    if let Some(level) = job.denoise.filter(|_| !streams.is_empty()) {
        cur = audio::deep_filter(&cur, &work.join("dn"), level, dur, cancel, tracker.stage("denoise"))?;
    }

    let mut master_stage = tracker.stage("master");
    let mut af = Vec::new();
    if job.denoise.is_some() && !streams.is_empty() {
        af.push(s("pan=stereo|c0=c0|c1=c0"));
    }
    if job.loudnorm && !streams.is_empty() {
        let m = audio::measure_loudness(&cur, cancel)?;
        master_stage(0.4);
        af.push(audio::loudnorm_filter(&m));
    }
    af.push(format!("aresample=48000,apad=whole_dur={dur:.6},atrim=0:{dur:.6}"));
    let master = work.join("master.m4a");
    let args = vec![
        s("-i"), cur.to_string_lossy().into(), s("-af"), af.join(","), s("-c:a"), s("aac"), s("-b:a"), format!("{}k", spec::AUDIO_KBPS),
        s("-ar"), s(spec::AUDIO_RATE), s("-ac"), s("2"), master.to_string_lossy().into(),
    ];
    runner::ffmpeg(&args, dur, cancel, |f| master_stage(0.4 + 0.6 * f))?;
    Ok(master)
}

pub fn work_dir() -> PathBuf {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    std::env::temp_dir().join("dmvfx").join(format!("job-{t}"))
}

pub fn run(job: &ExportJob, cancel: &Cancel, on_progress: &dyn Fn(Progress)) -> Result<ExportResult> {
    let started = Instant::now();
    if !job.want_720 && !job.want_1080 {
        bail!("请至少选择一个输出版本");
    }
    let info = probe::probe(&job.input)?;
    let dur = job.end.min(info.duration) - job.start.max(0.0);
    if dur < 1.0 {
        bail!("裁切后的时长太短");
    }
    std::fs::create_dir_all(&job.out_dir).context("无法创建输出文件夹")?;
    let work = work_dir();
    std::fs::create_dir_all(&work)?;

    let mut stages: Vec<(&'static str, String, f64)> = vec![("audio", s("提取与混合音频"), 0.03)];
    if job.denoise.is_some() {
        stages.push(("denoise", s("AI 人声降噪"), 0.12));
    }
    stages.push(("master", s(if job.loudnorm { "响度标准化与音频编码" } else { "音频编码" }), 0.02));
    match job.quality {
        Quality::Standard => {
            stages.push(("pass1", s("第一遍：画面分析"), 0.30));
            stages.push(("pass2", s("第二遍：压制输出"), 0.43));
        }
        Quality::Fast => stages.push(("pass2", s("压制输出"), 0.73)),
    }
    stages.push(("check", s("参数自检"), 0.08));
    stages.push(("retry1", s("超限自动重压：分析"), 0.0));
    stages.push(("retry2", s("超限自动重压：压制"), 0.0));
    let tracker = Tracker { stages, started, cb: on_progress };

    let result = (|| -> Result<ExportResult> {
        let master = build_master(job, &info, &work, dur, &tracker, cancel)?;
        let pl = plan(dur, job.max_kbps_720, job.kbps_1080);
        let mut encs = Vec::new();
        if job.want_720 {
            encs.push(Encode { profile: Profile::P720, kbps: pl.kbps_720, tmp: work.join("out_720.mp4") });
        }
        if job.want_1080 {
            encs.push(Encode { profile: Profile::P1080, kbps: job.kbps_1080, tmp: work.join("out_1080.mp4") });
        }
        encode(job, &info, &master, &work, &encs, dur, &tracker, ("pass1", "pass2"), cancel)?;

        let mut outputs = Vec::new();
        let n = encs.len() as f64;
        for (i, e) in encs.iter_mut().enumerate() {
            let mut check_stage = tracker.stage("check");
            let mut report = check::check(&e.tmp, e.profile, dur, cancel, |f| check_stage((i as f64 + f) / n))?;
            let mut attempts = 1;
            while e.profile == Profile::P720 && report.size > spec::LIMIT_720_BYTES && attempts < 3 {
                attempts += 1;
                let ratio = spec::TARGET_720_BYTES as f64 / report.size as f64;
                e.kbps = ((e.kbps as f64 * ratio * 0.97) as u32).max(spec::MIN_720_VIDEO_KBPS);
                let one = [Encode { profile: e.profile, kbps: e.kbps, tmp: e.tmp.clone() }];
                encode(job, &info, &master, &work, &one, dur, &tracker, ("retry1", "retry2"), cancel)?;
                report = check::check(&e.tmp, e.profile, dur, cancel, |_| {})?;
            }
            let dest = unique_path(&job.out_dir, &format!("{}_{}", job.base_name, e.profile.suffix()), "mp4");
            if std::fs::rename(&e.tmp, &dest).is_err() {
                std::fs::copy(&e.tmp, &dest).context("无法写入输出文件")?;
                let _ = std::fs::remove_file(&e.tmp);
            }
            report.path = dest.to_string_lossy().to_string();
            let report_path = if job.write_report {
                let rp = dest.with_file_name(format!("{}_自检报告.txt", dest.file_stem().unwrap().to_string_lossy()));
                std::fs::write(&rp, report.to_text()).ok().map(|_| rp.to_string_lossy().to_string())
            } else {
                None
            };
            outputs.push(OutputResult { profile: e.profile, path: report.path.clone(), size: report.size, video_kbps: e.kbps, attempts, report, report_path });
        }
        tracker.emit("check", 1.0);
        let pass = outputs.iter().all(|o| o.report.pass);
        Ok(ExportResult { outputs, duration: dur, elapsed_secs: started.elapsed().as_secs_f64(), pass })
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}
