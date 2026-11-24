use anyhow::{anyhow, bail, Context, Result};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::tools;

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            bail!(CANCELLED)
        }
        Ok(())
    }
}

pub const CANCELLED: &str = "已取消";

fn tail(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Runs a command, reporting progress lines from stdout to `on_line` and
/// killing the process if `cancel` fires.
fn run_with(mut cmd: Command, cancel: &Cancel, mut on_line: impl FnMut(&str)) -> Result<String> {
    cancel.check()?;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let program = format!("{:?}", cmd.get_program());
    let mut child = cmd.spawn().with_context(|| format!("无法启动 {program}"))?;
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    let out_thread = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let status = loop {
        while let Ok(line) = rx.try_recv() {
            on_line(&line);
        }
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            bail!(CANCELLED);
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = out_thread.join();
    while let Ok(line) = rx.try_recv() {
        on_line(&line);
    }
    let err = err_thread.join().unwrap_or_default();
    if !status.success() {
        return Err(anyhow!("{} 执行失败 ({}):\n{}", program, status, tail(&err, 12)));
    }
    Ok(err)
}

/// Runs ffmpeg with machine-readable progress. `total_secs` is the expected
/// output duration and `on_progress` receives a 0..=1 fraction.
pub fn ffmpeg(args: &[String], total_secs: f64, cancel: &Cancel, mut on_progress: impl FnMut(f64)) -> Result<()> {
    let mut cmd = tools::command(tools::FFMPEG);
    cmd.args(["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-nostats", "-progress", "pipe:1"]);
    cmd.args(args);
    run_with(cmd, cancel, |line| {
        if let Some(v) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
            if let Ok(us) = v.trim().parse::<f64>() {
                if total_secs > 0.0 {
                    on_progress((us / 1e6 / total_secs).clamp(0.0, 1.0));
                }
            }
        } else if line.trim() == "progress=end" {
            on_progress(1.0);
        }
    })?;
    Ok(())
}

/// Runs a tool without native progress output; progress is estimated from
/// elapsed time against `expected_secs`.
pub fn timed(mut cmd: Command, expected_secs: f64, cancel: &Cancel, mut on_progress: impl FnMut(f64)) -> Result<String> {
    let start = Instant::now();
    let mut last = Instant::now();
    let stderr = run_with_tick(&mut cmd, cancel, || {
        if last.elapsed() > Duration::from_millis(250) {
            last = Instant::now();
            let f = start.elapsed().as_secs_f64() / expected_secs.max(0.1);
            // asymptotic so the bar never stalls at 100% before completion
            on_progress((1.0 - (-f).exp()).min(0.97));
        }
    })?;
    on_progress(1.0);
    Ok(stderr)
}

fn run_with_tick(cmd: &mut Command, cancel: &Cancel, mut tick: impl FnMut()) -> Result<String> {
    cancel.check()?;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let program = format!("{:?}", cmd.get_program());
    let mut child = cmd.spawn().with_context(|| format!("无法启动 {program}"))?;
    let mut stderr = child.stderr.take().unwrap();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            bail!(CANCELLED);
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        tick();
        std::thread::sleep(Duration::from_millis(100));
    };
    let err = err_thread.join().unwrap_or_default();
    if !status.success() {
        return Err(anyhow!("{} 执行失败 ({}):\n{}", program, status, tail(&err, 12)));
    }
    Ok(err)
}

/// Runs a command to completion and returns stdout bytes.
pub fn output(mut cmd: Command, cancel: &Cancel) -> Result<Vec<u8>> {
    cancel.check()?;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let program = format!("{:?}", cmd.get_program());
    let out = cmd.output().with_context(|| format!("无法启动 {program}"))?;
    if !out.status.success() {
        bail!("{} 执行失败:\n{}", program, tail(&String::from_utf8_lossy(&out.stderr), 12));
    }
    Ok(out.stdout)
}

/// Runs a command to completion and returns its stderr (used for ffmpeg
/// filters that report results on the log, such as loudnorm).
pub fn stderr_of(mut cmd: Command, cancel: &Cancel) -> Result<String> {
    cmd.stdout(Stdio::null());
    run_with_tick(&mut cmd, cancel, || {})
}
