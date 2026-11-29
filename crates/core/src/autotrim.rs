use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use std::path::Path;

use crate::probe::MediaInfo;
use crate::runner::{self, Cancel};
use crate::sync::pcm;
use crate::tools;

pub const START_WORDS: &[&str] = &["大家好", "各位好", "现在开始", "我们开始"];
pub const END_WORDS: &[&str] = &["谢谢大家", "谢谢观看", "到此结束", "就到这里", "再见"];
const PROMPT: &str = "以下是普通话录音。大家好，现在开始。今天就到这里，谢谢大家，再见。";
const RATE: u32 = 16000;
const WINDOW: f64 = 240.0;
const FRAME: usize = 160; // 10 ms

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Phrase {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub time: f64,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTrim {
    pub start: Option<Mark>,
    pub end: Option<Mark>,
    pub phrases: Vec<Phrase>,
    pub claps: Vec<f64>,
}

fn normalize(s: &str) -> String {
    const T2S: &[(char, char)] = &[('們', '们'), ('課', '课'), ('師', '师'), ('見', '见'), ('結', '结'), ('東', '东'), ('謝', '谢'), ('這', '这'), ('裡', '里'), ('節', '节'), ('師', '师'), ('今', '今'), ('學', '学'), ('爲', '为'), ('號', '号')];
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .map(|c| T2S.iter().find(|(t, _)| *t == c).map(|(_, s)| *s).unwrap_or(c))
        .collect()
}

/// Locates `word` in a recognised phrase and interpolates its time span from
/// the phrase's character positions.
fn find_word(p: &Phrase, word: &str) -> Option<(f64, f64)> {
    let chars: Vec<char> = normalize(&p.text).chars().collect();
    let w: Vec<char> = word.chars().collect();
    if chars.is_empty() || w.len() > chars.len() {
        return None;
    }
    let i = (0..=chars.len() - w.len()).find(|&i| chars[i..i + w.len()] == w[..])?;
    let per = (p.end - p.start) / chars.len() as f64;
    Some((p.start + per * i as f64, p.start + per * (i + w.len()) as f64))
}

fn energy_db(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(FRAME)
        .map(|c| {
            let ms = c.iter().map(|s| s * s).sum::<f32>() / c.len().max(1) as f32;
            10.0 * (ms + 1e-10).log10()
        })
        .collect()
}

/// Short, loud transients standing out from the room tone (claps, slates).
fn detect_claps(env: &[f32]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    for i in 50..env.len().saturating_sub(40) {
        let mut prev: Vec<f32> = env[i - 50..i].to_vec();
        prev.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let floor = prev[25];
        let peak = env[i];
        let local_max = env[i.saturating_sub(3)..i + 4].iter().all(|&v| v <= peak);
        let mut after: Vec<f32> = env[i + 5..(i + 40).min(env.len())].to_vec();
        after.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let decays = env[i + 15] < peak - 12.0 && after[after.len() / 2] < peak - 15.0;
        if peak > -24.0 && peak - floor > 18.0 && local_max && decays && out.last().map_or(true, |&l| i - l > 30) {
            out.push(i);
        }
    }
    out
}

/// First moment in `[from, to]` where sustained sound (speech) begins,
/// ignoring short transients.
fn speech_onset(env: &[f32], from: f64, to: f64) -> Option<f64> {
    let fps = RATE as f64 / FRAME as f64;
    let mut sorted = env.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let floor = *sorted.get(sorted.len() / 5)?;
    let a = ((from * fps).max(0.0) as usize).min(env.len());
    let b = ((to * fps).max(0.0) as usize).min(env.len().saturating_sub(30));
    (a..b)
        .find(|&i| {
            let mut w = env[i..i + 30].to_vec();
            w.sort_by(|x, y| x.partial_cmp(y).unwrap());
            env[i] > floor + 12.0 && w[15] > floor + 12.0
        })
        .map(|i| i as f64 / fps)
}

/// Quietest 10 ms frame inside `[from, to]` seconds (window-relative), used to
/// place a cut in the gap between speech and noise.
fn quietest(env: &[f32], from: f64, to: f64) -> Option<f64> {
    let fps = RATE as f64 / FRAME as f64;
    let a = ((from * fps).max(0.0) as usize).min(env.len());
    let b = ((to * fps).max(0.0) as usize).min(env.len());
    if b <= a + 2 {
        return None;
    }
    let smooth = |i: usize| env[i.saturating_sub(2)..(i + 3).min(env.len())].iter().sum::<f32>();
    (a..b).min_by(|&x, &y| smooth(x).partial_cmp(&smooth(y)).unwrap()).map(|i| i as f64 / fps)
}

fn write_wav(path: &Path, samples: &[f32]) -> Result<()> {
    let data: Vec<u8> = samples.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut h = Vec::with_capacity(44 + data.len());
    h.extend(b"RIFF");
    h.extend((36 + data.len() as u32).to_le_bytes());
    h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(RATE.to_le_bytes());
    h.extend((RATE * 2).to_le_bytes());
    h.extend(2u16.to_le_bytes());
    h.extend(16u16.to_le_bytes());
    h.extend(b"data");
    h.extend((data.len() as u32).to_le_bytes());
    h.extend(data);
    std::fs::write(path, h)?;
    Ok(())
}

pub fn transcribe(wav: &Path, model: &Path, cancel: &Cancel) -> Result<Vec<Phrase>> {
    let base = wav.with_extension("");
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let mut cmd = tools::command(tools::WHISPER);
    cmd.arg("-m").arg(model).args(["-l", "zh", "-t", &threads.to_string(), "-np", "-oj", "--prompt", PROMPT, "-f"]).arg(wav).arg("-of").arg(&base);
    runner::output(cmd, cancel).context("语音识别失败")?;
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(base.with_extension("json"))?)?;
    let segs = json["transcription"].as_array().context("语音识别结果格式不对")?;
    Ok(segs
        .iter()
        .filter_map(|s| {
            let text = s["text"].as_str()?.trim().to_string();
            let start = s["offsets"]["from"].as_f64()? / 1000.0;
            let end = s["offsets"]["to"].as_f64()? / 1000.0;
            (!text.is_empty()).then_some(Phrase { text, start, end })
        })
        .collect())
}

struct Window {
    offset: f64,
    env: Vec<f32>,
    phrases: Vec<Phrase>,
}

fn analyse_window(info: &MediaInfo, streams: &[usize], model: &Path, start: f64, len: f64, work: &Path, cancel: &Cancel) -> Result<Window> {
    let samples = pcm(info, streams, RATE, Some((start, len)), cancel)?;
    let wav = work.join(format!("asr_{}.wav", (start * 1000.0) as u64));
    write_wav(&wav, &samples)?;
    let phrases = transcribe(&wav, model, cancel)?;
    Ok(Window { offset: start, env: energy_db(&samples), phrases })
}

/// Suggests in/out points inside `range` (seconds of `info`) by recognising
/// the opening greeting / clap and the closing phrase. The out point lands
/// in the gap right after the closing phrase so the following noise is cut.
pub fn detect(info: &MediaInfo, streams: &[usize], range: (f64, f64), words: (&[String], &[String]), model: &Path, cancel: &Cancel, mut on_progress: impl FnMut(f64)) -> Result<AutoTrim> {
    let (r0, r1) = range;
    let clean = |list: &[String], def: &[&str]| -> Vec<String> {
        let v: Vec<String> = list.iter().map(|w| normalize(w)).filter(|w| !w.is_empty()).collect();
        if v.is_empty() { def.iter().map(|w| w.to_string()).collect() } else { v }
    };
    let (start_words, end_words) = (clean(words.0, START_WORDS), clean(words.1, END_WORDS));
    ensure!(r1 - r0 > 5.0, "有效范围太短");
    if !model.is_file() {
        bail!("找不到语音识别模型：{}", model.display());
    }
    let work = crate::export::work_dir();
    std::fs::create_dir_all(&work)?;
    let result = (|| {
        let len = WINDOW.min(r1 - r0);
        let head = analyse_window(info, streams, model, r0, len, &work, cancel)?;
        on_progress(0.5);
        let tail = if r1 - r0 > len { analyse_window(info, streams, model, r1 - len, len, &work, cancel)? } else { Window { offset: head.offset, env: head.env.clone(), phrases: head.phrases.clone() } };
        on_progress(1.0);

        let fps = RATE as f64 / FRAME as f64;
        let claps: Vec<f64> = detect_claps(&head.env).into_iter().map(|i| head.offset + i as f64 / fps).collect();

        let mut start = None;
        'outer: for p in &head.phrases {
            for w in &start_words {
                if let Some((a, _)) = find_word(p, w) {
                    let a = speech_onset(&head.env, p.start.max(a - 2.0), p.end.max(a + 1.5)).unwrap_or(a);
                    let clap = claps.iter().map(|c| c - head.offset).filter(|&c| c < a).last();
                    let cut = (a - 0.4).max(clap.map_or(0.0, |c| c + 0.15)).max(0.0);
                    start = Some(Mark { time: head.offset + cut, reason: format!("识别到“{}”", p.text) });
                    break 'outer;
                }
            }
        }
        if start.is_none() {
            let first_speech = speech_onset(&head.env, 0.0, len).map(|t| head.offset + t).unwrap_or(f64::MAX);
            if let Some(&c) = claps.iter().filter(|&&c| c < first_speech).last() {
                start = Some(Mark { time: c + 0.5, reason: s_clap() });
            }
        }

        let mut end: Option<(f64, Mark)> = None;
        for p in &tail.phrases {
            for w in &end_words {
                if let Some((_, b)) = find_word(p, w) {
                    if end.as_ref().map_or(true, |(t, _)| b > *t) {
                        let cut = quietest(&tail.env, b - 0.1, (b + 0.6).min(p.end + 0.4)).unwrap_or(b + 0.2);
                        end = Some((b, Mark { time: tail.offset + cut, reason: format!("识别到“{}”", p.text) }));
                    }
                }
            }
        }
        let mut phrases = head.phrases.iter().map(|p| Phrase { text: p.text.clone(), start: p.start + head.offset, end: p.end + head.offset }).collect::<Vec<_>>();
        if tail.offset != head.offset {
            phrases.extend(tail.phrases.iter().map(|p| Phrase { text: p.text.clone(), start: p.start + tail.offset, end: p.end + tail.offset }));
        }
        Ok(AutoTrim { start, end: end.map(|e| e.1), phrases, claps })
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn s_clap() -> String {
    "识别到拍手/打板声".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_timing_and_normalisation() {
        let p = Phrase { text: "好，今天就到這裡，謝謝大家。".into(), start: 10.0, end: 13.0 };
        assert!(find_word(&p, "就到这里").is_some());
        let (_, b) = find_word(&p, "谢谢大家").unwrap();
        assert!((b - 13.0).abs() < 1e-9);
    }
}
