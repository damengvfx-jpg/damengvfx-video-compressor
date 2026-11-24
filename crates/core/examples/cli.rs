//! Headless driver for the core pipeline, used for testing.
//! cargo run -p dmvfx-core --example cli -- export <file> [--start s] [--end s] [--denoise light|standard|strong] [--loudnorm] [--1080] [--fast] [--out dir] [--max720 kbps]
//! cargo run -p dmvfx-core --example cli -- probe|check720|proxy|wave|ab <file>
use dmvfx_core::{audio::DenoiseLevel, check, export, preview, probe, spec::Profile, Cancel};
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
        "probe" => println!("{}", serde_json::to_string_pretty(&info)?),
        "check720" => println!("{}", check::check(&file, Profile::P720, info.duration, &c, |_| {})?.to_text()),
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
        _ => anyhow::bail!("unknown command"),
    }
    Ok(())
}
