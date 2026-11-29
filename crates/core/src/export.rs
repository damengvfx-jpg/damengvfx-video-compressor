use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::aacpad;
use crate::audio::{self, DenoiseLevel};
use crate::check::{self, CheckReport, CheckSpec};
use crate::probe::{self, AudioInfo, MediaInfo};
use crate::runner::{self, Cancel};
use crate::spec::{self, Profile, Rate};
use crate::sync::Alignment;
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
    /// Second camera (2-辅机位); `start`/`end` are on the main camera's timeline.
    #[serde(default)]
    pub aux: Option<AuxCamera>,
    #[serde(default)]
    pub audio_from_aux: bool,
    #[serde(default = "yes")]
    pub want_main: bool,
    #[serde(default)]
    pub want_aux: bool,
    /// Size limit for the 720P output in MB; `None` means no limit.
    #[serde(default = "default_limit")]
    pub size_limit_mb: Option<u32>,
    /// Fixed output frame rate; `None` follows the main camera.
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default = "default_audio")]
    pub audio_kbps: u32,
}

fn default_limit() -> Option<u32> {
    Some(spec::DEFAULT_LIMIT_MB)
}
fn default_audio() -> u32 {
    spec::AUDIO_KBPS
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxCamera {
    pub input: PathBuf,
    pub audio_streams: Vec<usize>,
    pub alignment: Alignment,
}

/// Output frame rate and orientation shared by every output of a job.
struct OutSpec {
    rate: Rate,
    portrait: bool,
}

pub const MAIN_LABEL: &str = "1-主机位";
pub const AUX_LABEL: &str = "2-辅机位";

/// One camera's source range on the shared timeline.
pub(crate) struct Src {
    pub path: PathBuf,
    pub info: MediaInfo,
    pub streams: Vec<usize>,
    pub start: f64,
    pub speed: f64,
}

impl Src {
    fn needs_speed(&self) -> bool {
        (self.speed - 1.0).abs() > 1e-7
    }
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
    pub camera: String,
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
    pub limit_bytes_720: Option<u64>,
    pub target_bytes_720: Option<u64>,
    pub fits: bool,
}

pub fn plan(duration: f64, max_kbps_720: u32, kbps_1080: u32, limit_mb: Option<u32>, audio_kbps: u32) -> Plan {
    let limit = spec::limit_bytes(limit_mb);
    let target = limit.map(spec::target_bytes);
    let k = target.map_or(max_kbps_720, |t| spec::video_kbps_for_size(duration, t, max_kbps_720, audio_kbps));
    let est = spec::estimate_bytes(duration, k, audio_kbps);
    Plan {
        duration,
        kbps_720: k,
        est_bytes_720: est,
        kbps_1080,
        est_bytes_1080: spec::estimate_bytes(duration, kbps_1080, audio_kbps),
        limit_bytes_720: limit,
        target_bytes_720: target,
        fits: limit.map_or(true, |l| est <= l),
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

fn video_chain(p: Profile, portrait: bool) -> String {
    let (w, h) = p.size(portrait);
    format!(
        "scale={w}:{h}:force_original_aspect_ratio=decrease:flags=lanczos:out_color_matrix=bt709:out_range=tv,\
         pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,format=yuv420p"
    )
}

fn x264_args(p: Profile, kbps: u32, quality: Quality, rate: Rate) -> Vec<String> {
    let preset = match quality {
        Quality::Standard => "medium",
        Quality::Fast => "veryfast",
    };
    vec![
        s("-c:v"), s("libx264"), s("-preset"), s(preset), s("-profile:v"), s("high"), s("-level:v"), s(p.level(rate)),
        s("-b:v"), format!("{kbps}k"), s("-maxrate"), format!("{}k", kbps * 3 / 2), s("-bufsize"), format!("{}k", kbps * 2),
        s("-g"), s(rate.round() * 2), s("-keyint_min"), s(rate.round()), s("-fps_mode"), s("cfr"), s("-r"), rate.text(),
        s("-pix_fmt"), s("yuv420p"), s("-color_primaries"), s("bt709"), s("-color_trc"), s("bt709"), s("-colorspace"), s("bt709"),
    ]
}

struct Encode {
    profile: Profile,
    kbps: u32,
    tmp: PathBuf,
}

/// Encodes one or more profiles from a single decode of the source.
fn encode(job: &ExportJob, out: &OutSpec, src: &Src, master: &Path, work: &Path, encs: &[Encode], dur: f64, tracker: &Tracker, keys: (&'static str, &'static str), cancel: &Cancel) -> Result<()> {
    let v = src.info.video.as_ref().with_context(|| format!("{} 没有视频轨", src.info.file_name))?;
    let frames = (dur * out.rate.fps()).round() as u64;
    let mut input = tools::hwaccel_args(job.hwaccel);
    input.extend([s("-ss"), format!("{:.6}", src.start), s("-t"), format!("{:.6}", dur * src.speed + 0.2), s("-i"), src.path.to_string_lossy().into()]);
    let n = encs.len();
    let mut graph = format!("[0:{}]", v.index);
    if src.needs_speed() {
        graph += &format!("setpts=(PTS-STARTPTS)/{:.9},", src.speed);
    }
    graph += &format!("fps={}", out.rate.text());
    if n > 1 {
        graph += &format!(",split={n}{}", (0..n).map(|i| format!("[t{i}]")).collect::<String>());
        for (i, e) in encs.iter().enumerate() {
            graph += &format!(";[t{i}]{}[v{i}]", video_chain(e.profile, out.portrait));
        }
    } else {
        graph += &format!(",{}[v0]", video_chain(encs[0].profile, out.portrait));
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
            args.extend(x264_args(e.profile, e.kbps, job.quality, out.rate));
            args.extend([s("-frames:v"), s(frames)]);
            if pass > 0 {
                let log = work.join(format!("{}_pass", e.tmp.file_stem().unwrap().to_string_lossy()));
                args.extend([s("-pass"), s(pass), s("-passlogfile"), log.to_string_lossy().into()]);
            }
            if pass == 1 {
                args.extend([s("-map"), s("1:a:0"), s("-c:a"), s("copy"), s("-f"), s("null"), format!("null{i}")]);
            } else {
                args.extend([
                    s("-map"), s("1:a:0"), s("-c:a"), s("copy"),
                    s("-movflags"), s("+faststart"), s("-brand"), s("mp42"),
                    s("-metadata"), format!("title={}", job.base_name),
                    s("-metadata"), s("comment=一键快压 EasyPress · 大萌工作室"),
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
pub(crate) fn build_master(job: &ExportJob, src: &Src, work: &Path, dur: f64, tracker: &Tracker, cancel: &Cancel) -> Result<PathBuf> {
    let streams = selected_streams(&src.info, &src.streams);
    let raw = work.join("audio_raw.wav");
    let src_dur = dur * src.speed;
    let mut args = vec![s("-ss"), format!("{:.6}", src.start), s("-t"), format!("{src_dur:.6}"), s("-i"), src.path.to_string_lossy().into()];
    if streams.is_empty() {
        args.extend([s("-f"), s("lavfi"), s("-t"), format!("{dur:.6}"), s("-i"), s("anullsrc=r=48000:cl=stereo"), s("-map"), s("1:a")]);
    } else {
        let mono = job.denoise.is_some();
        args.extend([s("-filter_complex"), audio::mix_graph(0, &streams, mono, Some(src_dur)), s("-map"), s("[aout]")]);
    }
    args.extend([s("-vn"), s("-ar"), s("48000"), s("-c:a"), s("pcm_f32le"), raw.to_string_lossy().into()]);
    runner::ffmpeg(&args, dur, cancel, tracker.stage("audio"))?;

    let mut cur = raw;
    if let Some(level) = job.denoise.filter(|_| !streams.is_empty()) {
        cur = audio::deep_filter(&cur, &work.join("dn"), level, dur, cancel, tracker.stage("denoise"))?;
    }

    let mut master_stage = tracker.stage("master");
    let mut af = Vec::new();
    if src.needs_speed() {
        af.push(format!("atempo={:.9}", src.speed));
    }
    if job.denoise.is_some() && !streams.is_empty() {
        af.push(s("pan=stereo|c0=c0|c1=c0"));
    }
    if job.loudnorm && !streams.is_empty() {
        let m = audio::measure_loudness(&cur, cancel)?;
        master_stage(0.4);
        af.push(audio::loudnorm_filter(&m));
    }
    af.push(format!("aresample=48000,apad=whole_dur={dur:.6},atrim=0:{dur:.6}"));
    let mixed = work.join("audio_master.wav");
    let args = vec![
        s("-i"), cur.to_string_lossy().into(), s("-af"), af.join(","), s("-c:a"), s("pcm_f32le"),
        s("-ar"), s(spec::AUDIO_RATE), s("-ac"), s("2"), mixed.to_string_lossy().into(),
    ];
    runner::ffmpeg(&args, dur, cancel, |f| master_stage(0.4 + 0.3 * f))?;
    let master = work.join("master.m4a");
    encode_exact_aac(&mixed, &master, job.audio_kbps, dur, cancel, |f| master_stage(0.7 + 0.3 * f))?;
    Ok(master)
}

/// The native AAC encoder is ABR and lands under target on quiet material
/// (e.g. 127.4k, or far lower on near-silence). Encode, then pad with AAC fill
/// elements so the measured bitrate reads exactly 128kbps; decoded audio is unchanged.
fn encode_exact_aac(wav: &Path, out: &Path, kbps: u32, dur: f64, cancel: &Cancel, mut progress: impl FnMut(f64)) -> Result<()> {
    let target = kbps as f64 * 1000.0;
    let per_frame = |bps: f64| bps / 8.0 * 1024.0 / spec::AUDIO_RATE as f64;
    let adts = out.with_extension("aac");
    let mut rate = target;
    let mut data = Vec::new();
    for i in 0..4 {
        let args = vec![
            s("-i"), wav.to_string_lossy().into(), s("-c:a"), s("aac"), s("-b:a"), format!("{}", rate.round() as u64),
            s("-ar"), s(spec::AUDIO_RATE), s("-ac"), s("2"), s("-f"), s("adts"), adts.to_string_lossy().into(),
        ];
        runner::ffmpeg(&args, dur, cancel, |f| progress(0.8 * (i as f64 + f) / 4.0))?;
        data = std::fs::read(&adts)?;
        let (bytes, frames) = aacpad::measure(&data)?;
        let actual = bytes as f64 / (frames.max(1) as f64 * per_frame(1.0));
        if actual <= target {
            break;
        }
        rate *= target / actual * 0.99;
    }
    let padded_aac = out.with_file_name("audio_padded.aac");
    let mut aim = target + 200.0;
    for _ in 0..4 {
        std::fs::write(&padded_aac, aacpad::pad_adts(&data, per_frame(aim))?.data)?;
        let args = vec![s("-i"), padded_aac.to_string_lossy().into(), s("-c:a"), s("copy"), out.to_string_lossy().into()];
        runner::ffmpeg(&args, dur, cancel, |_| {})?;
        let br = probe::probe(out)?.audio.first().and_then(|a| a.bit_rate).unwrap_or(0);
        if spec::audio_bitrate_ok(br, kbps) || br == 0 {
            break;
        }
        aim *= (target + 200.0) / br as f64;
    }
    progress(1.0);
    Ok(())
}

pub fn work_dir() -> PathBuf {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    std::env::temp_dir().join("dmvfx").join(format!("job-{t}"))
}

fn camera_stages(quality: Quality, cams: &[(&'static str, &'static str, &'static str)], stages: &mut Vec<(&'static str, String, f64)>) {
    let share = 0.73 / cams.len() as f64;
    for (label, k1, k2) in cams {
        let prefix = if cams.len() > 1 { format!("{label} · ") } else { String::new() };
        match quality {
            Quality::Standard => {
                stages.push((k1, format!("{prefix}第一遍：画面分析"), share * 0.41));
                stages.push((k2, format!("{prefix}第二遍：压制输出"), share * 0.59));
            }
            Quality::Fast => stages.push((k2, format!("{prefix}压制输出"), share)),
        }
    }
}

fn move_into(tmp: &Path, dest: &Path) -> Result<()> {
    if std::fs::rename(tmp, dest).is_err() {
        std::fs::copy(tmp, dest).context("无法写入输出文件")?;
        let _ = std::fs::remove_file(tmp);
    }
    Ok(())
}

/// MD5 of the compressed audio packets, to prove both cameras carry the same audio.
pub fn audio_digest(path: &Path, cancel: &Cancel) -> Result<String> {
    let mut cmd = tools::command(tools::FFMPEG);
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-i"]).arg(path).args(["-map", "0:a:0", "-c", "copy", "-f", "md5", "-"]);
    let out = runner::output(cmd, cancel)?;
    Ok(String::from_utf8_lossy(&out).trim().trim_start_matches("MD5=").to_string())
}

fn video_frames(path: &Path, rate: Rate) -> Result<u64> {
    let info = probe::probe(path)?;
    let v = info.video.context("输出文件没有视频轨")?;
    Ok((v.duration.unwrap_or(info.duration) * rate.fps()).round() as u64)
}

pub fn run(job: &ExportJob, cancel: &Cancel, on_progress: &dyn Fn(Progress)) -> Result<ExportResult> {
    let started = Instant::now();
    if !job.want_720 && !job.want_1080 {
        bail!("请至少选择一个输出版本");
    }
    let info = probe::probe(&job.input)?;
    let aux_info = job.aux.as_ref().map(|a| probe::probe(&a.input)).transpose()?;
    let start = job.start.max(0.0);
    let mut end = job.end.min(info.duration);
    if let (Some(a), Some(ai)) = (&job.aux, &aux_info) {
        end = end.min((ai.duration - a.alignment.offset) / a.alignment.speed);
        if a.alignment.map(start) < -0.02 {
            bail!("入点早于辅机位开机时间，请先自动同步或把入点往后调");
        }
    }
    let mv = info.video.as_ref().with_context(|| format!("{} 没有视频轨", info.file_name))?;
    let out = OutSpec { rate: job.fps.map(Rate::whole).unwrap_or_else(|| Rate::from_source(mv)), portrait: mv.portrait() };
    let fps = out.rate.fps();
    let dur = ((end - start) * fps).floor() / fps;
    if dur < 1.0 {
        bail!("裁切后的时长太短");
    }
    let main_src = Src { path: job.input.clone(), info: info.clone(), streams: job.audio_streams.clone(), start, speed: 1.0 };
    let aux_src = job.aux.as_ref().zip(aux_info).map(|(a, ai)| Src {
        path: a.input.clone(),
        info: ai,
        streams: a.audio_streams.clone(),
        start: a.alignment.map(start).max(0.0),
        speed: a.alignment.speed,
    });
    let dual = aux_src.is_some();
    let mut cams: Vec<(&Src, &'static str, &'static str, &'static str)> = Vec::new();
    if !dual || job.want_main {
        cams.push((&main_src, MAIN_LABEL, "pass1", "pass2"));
    }
    if let Some(a) = aux_src.as_ref().filter(|_| job.want_aux) {
        cams.push((a, AUX_LABEL, "pass1b", "pass2b"));
    }
    if cams.is_empty() {
        bail!("请至少选择一个机位");
    }
    let audio_src = match (&aux_src, job.audio_from_aux) {
        (Some(a), true) => a,
        _ => &main_src,
    };
    std::fs::create_dir_all(&job.out_dir).context("无法创建输出文件夹")?;
    let work = work_dir();
    std::fs::create_dir_all(&work)?;

    let mut stages: Vec<(&'static str, String, f64)> = vec![("audio", s("提取与混合音频"), 0.03)];
    if job.denoise.is_some() {
        stages.push(("denoise", s("AI 人声降噪"), 0.12));
    }
    stages.push(("master", s(if job.loudnorm { "响度标准化与音频编码" } else { "音频编码" }), 0.02));
    let keys: Vec<_> = cams.iter().map(|c| (c.1, c.2, c.3)).collect();
    camera_stages(job.quality, &keys, &mut stages);
    stages.push(("check", s("参数自检"), 0.08));
    stages.push(("retry1", s("超限自动重压：分析"), 0.0));
    stages.push(("retry2", s("超限自动重压：压制"), 0.0));
    let tracker = Tracker { stages, started, cb: on_progress };

    let result = (|| -> Result<ExportResult> {
        let master = build_master(job, audio_src, &work, dur, &tracker, cancel)?;
        let pl = plan(dur, job.max_kbps_720, job.kbps_1080, job.size_limit_mb, job.audio_kbps);
        let limit = pl.limit_bytes_720;
        let cs = |profile| CheckSpec { profile, portrait: out.portrait, rate: out.rate, audio_kbps: job.audio_kbps, limit_bytes: limit };
        let mut pending = Vec::new();
        for (ci, (src, label, k1, k2)) in cams.iter().enumerate() {
            let mut encs = Vec::new();
            if job.want_720 {
                encs.push(Encode { profile: Profile::P720, kbps: pl.kbps_720, tmp: work.join(format!("cam{ci}_720.mp4")) });
            }
            if job.want_1080 {
                encs.push(Encode { profile: Profile::P1080, kbps: job.kbps_1080, tmp: work.join(format!("cam{ci}_1080.mp4")) });
            }
            encode(job, &out, src, &master, &work, &encs, dur, &tracker, (k1, k2), cancel)?;
            for e in encs {
                pending.push((*src, *label, e));
            }
        }

        let mut outputs = Vec::new();
        let n = pending.len() as f64;
        for (i, (src, label, mut e)) in pending.into_iter().enumerate() {
            let mut check_stage = tracker.stage("check");
            let mut report = check::check(&e.tmp, &cs(e.profile), dur, cancel, |f| check_stage((i as f64 + f) / n))?;
            let mut attempts = 1;
            while let Some(l) = limit.filter(|&l| e.profile == Profile::P720 && report.size > l && attempts < 3) {
                attempts += 1;
                let ratio = spec::target_bytes(l) as f64 / report.size as f64;
                e.kbps = ((e.kbps as f64 * ratio * 0.97) as u32).max(spec::MIN_720_VIDEO_KBPS);
                let one = [Encode { profile: e.profile, kbps: e.kbps, tmp: e.tmp.clone() }];
                encode(job, &out, src, &master, &work, &one, dur, &tracker, ("retry1", "retry2"), cancel)?;
                report = check::check(&e.tmp, &cs(e.profile), dur, cancel, |_| {})?;
            }
            let stem = if dual { format!("{}_{}_{}", job.base_name, label, e.profile.suffix()) } else { format!("{}_{}", job.base_name, e.profile.suffix()) };
            let dest = unique_path(&job.out_dir, &stem, "mp4");
            move_into(&e.tmp, &dest)?;
            report.path = dest.to_string_lossy().to_string();
            let camera = if dual { label.to_string() } else { String::new() };
            outputs.push(OutputResult { camera, profile: e.profile, path: report.path.clone(), size: report.size, video_kbps: e.kbps, attempts, report, report_path: None });
        }

        if dual && cams.len() > 1 {
            let digests = outputs.iter().map(|o| audio_digest(Path::new(&o.path), cancel)).collect::<Result<Vec<_>>>()?;
            let frames = outputs.iter().map(|o| video_frames(Path::new(&o.path), out.rate)).collect::<Result<Vec<_>>>()?;
            let same_audio = digests.windows(2).all(|w| w[0] == w[1]);
            let same_len = frames.windows(2).all(|w| w[0] == w[1]);
            let frame_list = frames.iter().map(|f| f.to_string()).collect::<Vec<_>>().join(" / ");
            for o in outputs.iter_mut() {
                check::push_item(&mut o.report, "双机位画面时长一致", "所有输出帧数相同", format!("{frame_list} 帧"), same_len);
                check::push_item(&mut o.report, "双机位音频完全相同", "音频数据逐字节一致", if same_audio { s("一致") } else { s("不一致") }, same_audio);
            }
        }
        if job.write_report {
            for o in outputs.iter_mut() {
                let dest = Path::new(&o.path);
                let rp = dest.with_file_name(format!("{}_自检报告.txt", dest.file_stem().unwrap().to_string_lossy()));
                o.report_path = std::fs::write(&rp, o.report.to_text()).ok().map(|_| rp.to_string_lossy().to_string());
            }
        }
        tracker.emit("check", 1.0);
        let pass = outputs.iter().all(|o| o.report.pass);
        Ok(ExportResult { outputs, duration: dur, elapsed_secs: started.elapsed().as_secs_f64(), pass })
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}
