//! Headless driver for the core pipeline, used for testing.
//! cargo run -p dmvfx-core --example cli -- export <file> [--start s] [--end s] [--denoise light|standard|strong] [--loudnorm] [--1080] [--fast] [--out dir] [--max720 kbps]
//! cargo run -p dmvfx-core --example cli -- probe|check720|proxy|wave|ab <file>
use dmvfx_core::{audio::DenoiseLevel, autotrim, live, sync, check, export, preview, probe, spec::Profile, Cancel};
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let cmd = a[0].as_str();
    let file = PathBuf::from(&a[1]);
    let opt = |k: &str| a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned();
    let flag = |k: &str| a.iter().any(|x| x == k);
    let info = probe::probe(&file)?;
    let all: Vec<usize> = info.audio.iter().map(|x| x.index).collect();
    let streams: Vec<usize> = opt("--streams").map(|s| s.split(',').map(|x| x.parse().unwrap()).collect()).unwrap_or_else(|| all.iter().take(1).cloned().collect());
    let c = Cancel::new();
    match cmd {
        "pad" => {
            let d = std::fs::read(&file)?;
            let p = dmvfx_core::aacpad::pad_adts(&d, 128200.0 / 8.0 * 1024.0 / 48000.0)?;
            std::fs::write(file.with_extension("pad.aac"), &p.data)?;
            println!("frames {} raw {} padded {}", p.frames, p.raw_bytes, p.data.len());
        }
        "probe" => println!("{}", serde_json::to_string_pretty(&info)?),
        "check720" => println!("{}", check::check(&file, &check::CheckSpec { profile: Profile::P720, portrait: false, rate: dmvfx_core::spec::Rate::whole(25), audio_kbps: 128, limit_bytes: Some(300_000_000) }, info.duration, &c, |_| {})?.to_text()),
        "proxy" => println!("{:?}", preview::proxy(&info, &streams, false, &c, |f| eprint!("\rproxy {:.0}%", f * 100.0))?),
        "wave" => {
            let w = preview::waveform(&info, &streams, 50, &c)?;
            println!("{} peaks, max {}", w.len(), w.iter().max().unwrap_or(&0));
        }
        "ab" => println!("{:?}", preview::denoise_preview(&info, &streams, 5.0, 10.0, DenoiseLevel::Standard, true, &c)?),
        "export" => {
            let level = opt("--denoise").map(|l| serde_json::from_str::<DenoiseLevel>(&format!("\"{l}\"")).unwrap());
            let job = export::ExportJob {
                input: file.clone(),
                start: opt("--start").map(|x| x.parse().unwrap()).unwrap_or(0.0),
                end: opt("--end").map(|x| x.parse().unwrap()).unwrap_or(info.duration),
                audio_streams: streams,
                denoise: level,
                loudnorm: flag("--loudnorm"),
                out_dir: PathBuf::from(opt("--out").unwrap_or("out".into())),
                base_name: file.file_stem().unwrap().to_string_lossy().to_string(),
                want_720: !flag("--no720"),
                want_1080: flag("--1080"),
                kbps_1080: 3500,
                max_kbps_720: opt("--max720").map(|x| x.parse().unwrap()).unwrap_or(3000),
                quality: if flag("--fast") { export::Quality::Fast } else { export::Quality::Standard },
                hwaccel: false,
                write_report: true,
                aux: opt("--aux").map(|f| {
                    let ai = probe::probe(&PathBuf::from(&f)).unwrap();
                    export::AuxCamera {
                        input: f.into(),
                        audio_streams: ai.audio.iter().take(1).map(|x| x.index).collect(),
                        alignment: sync::Alignment { offset: opt("--offset").map(|x| x.parse().unwrap()).unwrap_or(0.0), speed: opt("--speed").map(|x| x.parse().unwrap()).unwrap_or(1.0) },
                    }
                }),
                audio_from_aux: flag("--aux-audio"),
                want_main: !flag("--no-main"),
                want_aux: opt("--aux").is_some(),
                size_limit_mb: if flag("--nolimit") { None } else { Some(opt("--limit").map(|x| x.parse().unwrap()).unwrap_or(300)) },
                fps: opt("--fps").map(|x| x.parse().unwrap()),
                audio_kbps: opt("--akbps").map(|x| x.parse().unwrap()).unwrap_or(128),
            };
            let last = std::cell::RefCell::new(String::new());
            let r = export::run(&job, &c, &|p| {
                if p.label != *last.borrow() {
                    eprintln!();
                }
                eprint!("\r[{:>5.1}%] {} {:.0}%   ", p.overall * 100.0, p.label, p.stage_fraction * 100.0);
                *last.borrow_mut() = p.label.clone();
            });
            let r = match r { Ok(r) => r, Err(e) => { eprintln!("\nERROR: {e:#}"); std::process::exit(1) } };
            eprintln!();
            for o in &r.outputs {
                println!("{} kbps={} attempts={}\n{}", o.path, o.video_kbps, o.attempts, o.report.to_text());
            }
            println!("elapsed {:.1}s, pass={}", r.elapsed_secs, r.pass);
        }
        "live" => {
            let out = PathBuf::from(opt("--out").unwrap());
            std::fs::create_dir_all(&out)?;
            let t: f64 = opt("--t").map(|x| x.parse().unwrap()).unwrap_or(0.0);
            let auxi = opt("--aux").map(|p| probe::probe(&PathBuf::from(p))).transpose()?;
            let aux_streams: Vec<usize> = auxi.as_ref().map(|i| i.audio.iter().take(1).map(|x| x.index).collect()).unwrap_or_default();
            let al = sync::Alignment { offset: opt("--offset").map(|x| x.parse().unwrap()).unwrap_or(0.0), speed: 1.0 };
            let la = auxi.as_ref().map(|i| live::LiveAux { info: i, streams: &aux_streams, alignment: al });
            let start = std::time::Instant::now();
            let mut child = live::command(&out, &info, &streams, la, flag("--aux-audio"), t, false).spawn()?;
            while !live::ready(&out.join("main.m3u8")) { std::thread::sleep(std::time::Duration::from_millis(20)); }
            println!("first segment {:.2}s", start.elapsed().as_secs_f64());
            let st = child.wait()?;
            println!("done {:?} in {:.1}s", st, start.elapsed().as_secs_f64());
        }
        "sync" => {
            let aux = probe::probe(&PathBuf::from(opt("--aux").unwrap()))?;
            let aux_streams: Vec<usize> = aux.audio.iter().take(1).map(|x| x.index).collect();
            let t = std::time::Instant::now();
            let r = sync::analyze(&info, &streams, &aux, &aux_streams, &c, |_| {})?;
            println!("{} ({:.1}s)", serde_json::to_string_pretty(&r)?, t.elapsed().as_secs_f64());
        }
        "autotrim" => {
            let model = PathBuf::from(opt("--model").unwrap());
            let t = std::time::Instant::now();
            let r = autotrim::detect(&info, &streams, (0.0, info.duration), (&[], &[]), &model, &c, |_| {})?;
            println!("{} ({:.1}s)", serde_json::to_string_pretty(&r)?, t.elapsed().as_secs_f64());
        }
        _ => anyhow::bail!("unknown command"),
    }
    Ok(())
}
