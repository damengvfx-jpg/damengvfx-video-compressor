//! Real-time preview: decodes the original files from a given position and
//! streams low-resolution HLS (one playlist per camera, aux already aligned to
//! the main timeline), so playback starts in about a second without proxies.
use std::path::Path;
use std::process::Command;

use crate::audio;
use crate::export::selected_streams;
use crate::probe::MediaInfo;
use crate::sync::Alignment;
use crate::tools;

pub struct LiveAux<'a> {
    pub info: &'a MediaInfo,
    pub streams: &'a [usize],
    pub alignment: Alignment,
}

fn vchain(input: usize, w: u32, h: u32) -> String {
    format!("[{input}:v:0]scale={w}:{h}:force_original_aspect_ratio=decrease:flags=fast_bilinear,pad={w}:{h}:-1:-1,setsar=1")
}

fn hls(cmd: &mut Command, dir: &Path, name: &str, kbps: u32) {
    let k = format!("{kbps}k");
    cmd.args(["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-pix_fmt", "yuv420p", "-g", "25", "-keyint_min", "25", "-sc_threshold", "0"])
        .args(["-b:v", &k, "-maxrate", &k, "-bufsize", &k])
        .args(["-f", "hls", "-hls_time", "1", "-hls_list_size", "0", "-hls_playlist_type", "event", "-hls_flags", "independent_segments+temp_file", "-hls_segment_filename"])
        .arg(dir.join(format!("{name}%05d.ts")))
        .arg(dir.join(format!("{name}.m3u8")));
}

/// Builds the ffmpeg command writing `main.m3u8` (+ `aux.m3u8`) into `dir`, starting at main-timeline time `t`.
pub fn command(dir: &Path, main: &MediaInfo, main_streams: &[usize], aux: Option<LiveAux>, audio_from_aux: bool, t: f64, hwaccel: bool) -> Command {
    let mut cmd = tools::command(tools::FFMPEG);
    let hw = tools::hwaccel_args(hwaccel);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-fflags", "+genpts"]);
    cmd.args(&hw).args(["-ss", &format!("{t:.3}"), "-i"]).arg(&main.path);
    let (w, h) = if aux.is_some() { (768, 432) } else { (960, 540) };
    let mut graph = vec![format!("{},fps=25[v0]", vchain(0, w, h))];
    let mut lead = 0.0;
    if let Some(a) = &aux {
        let at = a.alignment.map(t);
        lead = (-at).max(0.0) / a.alignment.speed;
        cmd.args(&hw).args(["-ss", &format!("{:.3}", at.max(0.0)), "-i"]).arg(&a.info.path);
        graph.push(format!(
            "{},setpts=(PTS-STARTPTS)/{:.9},tpad=start_duration={lead:.3}:stop=-1,fps=25[v1]",
            vchain(1, w, h),
            a.alignment.speed
        ));
    }
    let (ai, info, streams) = match (&aux, audio_from_aux) {
        (Some(a), true) => (1, a.info, a.streams),
        _ => (0, main, main_streams),
    };
    let sel = selected_streams(info, streams);
    let has_audio = !sel.is_empty();
    if has_audio {
        let delay = if ai == 1 && lead > 0.0 { format!("adelay={}:all=1,", (lead * 1000.0).round() as u64) } else { String::new() };
        graph.push(audio::mix_graph(ai, &sel, false, None).replace("[aout]", "[ar]"));
        graph.push(format!("[ar]{delay}apad[aout]"));
    }
    let rem = format!("{:.3}", (main.duration - t).max(0.1));
    cmd.arg("-filter_complex").arg(graph.join(";"));
    cmd.args(["-map", "[v0]"]);
    if has_audio {
        cmd.args(["-map", "[aout]", "-c:a", "aac", "-b:a", "128k", "-ac", "2", "-ar", "48000"]);
    }
    cmd.args(["-t", &rem]);
    hls(&mut cmd, dir, "main", if aux.is_some() { 1800 } else { 2500 });
    if aux.is_some() {
        cmd.args(["-map", "[v1]", "-an", "-t", &rem]);
        hls(&mut cmd, dir, "aux", 1800);
    }
    cmd
}

/// True once the playlist lists at least one finished segment.
pub fn ready(playlist: &Path) -> bool {
    std::fs::read_to_string(playlist).map(|s| s.contains(".ts")).unwrap_or(false)
}
