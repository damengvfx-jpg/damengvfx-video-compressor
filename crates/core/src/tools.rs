use std::path::PathBuf;
use std::process::Command;

pub const FFMPEG: &str = "ffmpeg";
pub const FFPROBE: &str = "ffprobe";
pub const DEEP_FILTER: &str = "deep-filter";

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Locates a bundled helper binary. Search order: `DMVFX_BIN_DIR`, next to the
/// running executable (Tauri sidecar layout), `../Resources`, then `PATH`.
pub fn bin(name: &str) -> PathBuf {
    let file = exe_name(name);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(d) = std::env::var("DMVFX_BIN_DIR") {
        dirs.push(PathBuf::from(d));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("../Resources"));
        }
    }
    for d in dirs {
        let p = d.join(&file);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(file)
}

pub fn command(name: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(bin(name));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Hardware-accelerated decoding flags; ffmpeg falls back to software decoding
/// when the source format is not supported by the hardware decoder.
pub fn hwaccel_args(enabled: bool) -> Vec<String> {
    if enabled && cfg!(target_os = "macos") {
        vec!["-hwaccel".into(), "videotoolbox".into()]
    } else if enabled && cfg!(windows) {
        vec!["-hwaccel".into(), "d3d11va".into()]
    } else {
        Vec::new()
    }
}

pub const WHISPER: &str = "whisper-cli";
pub const MODEL_FILE: &str = "ggml-small-q5_1.bin";

/// Locates the bundled speech-recognition model.
pub fn model() -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("DMVFX_MODEL") {
        cands.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("../Resources/models").join(MODEL_FILE));
            cands.push(dir.join("models").join(MODEL_FILE));
        }
    }
    cands.into_iter().find(|p| p.is_file())
}
