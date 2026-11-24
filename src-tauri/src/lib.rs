use dmvfx_core::{
    audio::DenoiseLevel,
    autotrim::{self, AutoTrim},
    sync::{self, SyncResult},
    export::{self, ExportJob, ExportResult, Plan},
    preview::{self, DenoisePreview},
    probe::{self, MediaInfo},
    tools, Cancel,
};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{Emitter, State};

#[derive(Default)]
struct AppState {
    export: Cancel,
    proxy: Cancel,
    proxy_aux: Cancel,
    ab: Cancel,
    analyze: Cancel,
}

type CmdResult<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?.map_err(err)
}

#[tauri::command]
async fn probe_media(path: String) -> CmdResult<MediaInfo> {
    blocking(move || probe::probe(&PathBuf::from(path))).await
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProxyProgress {
    path: String,
    fraction: f64,
}

#[tauri::command]
async fn make_proxy(app: tauri::AppHandle, state: State<'_, AppState>, path: String, audio_streams: Vec<usize>, aux: Option<bool>) -> CmdResult<String> {
    let cancel = if aux.unwrap_or(false) { state.proxy_aux.clone() } else { state.proxy.clone() };
    cancel.cancel();
    std::thread::sleep(std::time::Duration::from_millis(150));
    cancel.reset();
    blocking(move || {
        let info = probe::probe(&PathBuf::from(&path))?;
        let p = preview::proxy(&info, &audio_streams, true, &cancel, |fraction| {
            let _ = app.emit("proxy-progress", ProxyProgress { path: path.clone(), fraction });
        })?;
        Ok(p.to_string_lossy().to_string())
    })
    .await
}

#[tauri::command]
async fn get_frame(path: String, t: f64) -> CmdResult<String> {
    blocking(move || {
        let info = probe::probe(&PathBuf::from(&path))?;
        Ok(preview::frame(&info, t)?.to_string_lossy().to_string())
    })
    .await
}

#[tauri::command]
async fn get_waveform(path: String, audio_streams: Vec<usize>) -> CmdResult<Vec<u8>> {
    blocking(move || {
        let info = probe::probe(&PathBuf::from(&path))?;
        preview::waveform(&info, &audio_streams, 50, &Cancel::new())
    })
    .await
}

#[tauri::command]
fn plan_export(duration: f64, max_kbps_720: u32, kbps_1080: u32) -> Plan {
    export::plan(duration, max_kbps_720, kbps_1080)
}

#[tauri::command]
async fn denoise_preview(state: State<'_, AppState>, path: String, audio_streams: Vec<usize>, start: f64, duration: f64, level: DenoiseLevel, loudnorm: bool) -> CmdResult<DenoisePreview> {
    let cancel = state.ab.clone();
    cancel.reset();
    blocking(move || {
        let info = probe::probe(&PathBuf::from(&path))?;
        preview::denoise_preview(&info, &audio_streams, start, duration, level, loudnorm, &cancel)
    })
    .await
}

#[tauri::command]
async fn start_export(app: tauri::AppHandle, state: State<'_, AppState>, job: ExportJob) -> CmdResult<ExportResult> {
    let cancel = state.export.clone();
    cancel.reset();
    blocking(move || export::run(&job, &cancel, &|p| {
        let _ = app.emit("export-progress", p);
    }))
    .await
}

#[tauri::command]
async fn sync_cameras(app: tauri::AppHandle, state: State<'_, AppState>, main_path: String, main_streams: Vec<usize>, aux_path: String, aux_streams: Vec<usize>) -> CmdResult<SyncResult> {
    let cancel = state.analyze.clone();
    cancel.reset();
    blocking(move || {
        let main = probe::probe(&PathBuf::from(&main_path))?;
        let aux = probe::probe(&PathBuf::from(&aux_path))?;
        sync::analyze(&main, &main_streams, &aux, &aux_streams, &cancel, |f| {
            let _ = app.emit("analyze-progress", f);
        })
    })
    .await
}

#[tauri::command]
async fn auto_trim(app: tauri::AppHandle, state: State<'_, AppState>, path: String, audio_streams: Vec<usize>, start: f64, end: f64) -> CmdResult<AutoTrim> {
    let cancel = state.analyze.clone();
    cancel.reset();
    blocking(move || {
        let info = probe::probe(&PathBuf::from(&path))?;
        let model = tools::model().ok_or_else(|| anyhow::anyhow!("安装包里缺少语音识别模型"))?;
        autotrim::detect(&info, &audio_streams, (start, end), &model, &cancel, |f| {
            let _ = app.emit("analyze-progress", f);
        })
    })
    .await
}

#[tauri::command]
fn cancel_analyze(state: State<'_, AppState>) {
    state.analyze.cancel();
}

#[tauri::command]
fn cancel_export(state: State<'_, AppState>) {
    state.export.cancel();
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolStatus {
    name: String,
    path: String,
    ok: bool,
}

#[tauri::command]
fn tool_status() -> Vec<ToolStatus> {
    let mut list: Vec<ToolStatus> = [tools::FFMPEG, tools::FFPROBE, tools::DEEP_FILTER, tools::WHISPER]
        .iter()
        .map(|n| {
            let flag = match *n {
                tools::DEEP_FILTER => "--version",
                tools::WHISPER => "-h",
                _ => "-version",
            };
            let ok = tools::command(n).arg(flag).output().map(|o| o.status.success()).unwrap_or(false);
            ToolStatus { name: n.to_string(), path: tools::bin(n).to_string_lossy().to_string(), ok }
        })
        .collect();
    let model = tools::model();
    list.push(ToolStatus { name: "speech-model".into(), path: model.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(), ok: model.is_some() });
    list
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![probe_media, make_proxy, get_waveform, plan_export, denoise_preview, start_export, cancel_export, tool_status, sync_cameras, auto_trim, cancel_analyze, get_frame])
        .run(tauri::generate_context!())
        .expect("failed to start application");
}
