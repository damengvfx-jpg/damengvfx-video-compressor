use dmvfx_core::{
    audio::DenoiseLevel,
    autotrim::{self, AutoTrim},
    sync::{self, SyncResult},
    export::{self, AuxCamera, ExportJob, ExportResult, Plan},
    live,
    preview::{self, DenoisePreview},
    probe::{self, MediaInfo},
    tools, Cancel,
};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{Emitter, State};

struct Live {
    child: Option<std::process::Child>,
    gen: u64,
}

fn live_root() -> PathBuf {
    preview::cache_dir().join("live")
}

/// Tiny HTTP server for the live HLS preview (WebKit's native HLS player needs http).
fn start_server() -> u16 {
    let server = tiny_http::Server::http("127.0.0.1:0").expect("preview server");
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(0);
    std::thread::spawn(move || {
        for req in server.incoming_requests() {
            let url = req.url().split('?').next().unwrap_or("").trim_start_matches('/').to_string();
            let ok = !url.contains("..") && url.split('/').count() == 2;
            let path = live_root().join(&url);
            let header = |k: &str, v: &str| tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap();
            let resp = if !ok {
                None
            } else if url.ends_with(".m3u8") {
                std::fs::read_to_string(&path).ok().map(|text| {
                    let text = text.replacen("#EXTM3U\n", "#EXTM3U\n#EXT-X-START:TIME-OFFSET=0,PRECISE=YES\n", 1);
                    tiny_http::Response::from_data(text.into_bytes())
                        .with_header(header("Content-Type", "application/vnd.apple.mpegurl"))
                        .with_header(header("Cache-Control", "no-cache"))
                })
            } else {
                std::fs::read(&path).ok().map(|b| tiny_http::Response::from_data(b).with_header(header("Content-Type", "video/mp2t")))
            };
            let _ = match resp {
                Some(r) => req.respond(r.with_header(header("Access-Control-Allow-Origin", "*"))),
                None => req.respond(tiny_http::Response::empty(404)),
            };
        }
    });
    port
}

#[derive(Default)]
struct AppState {
    live: std::sync::Mutex<Option<Live>>,
    port: std::sync::OnceLock<u16>,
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LiveUrls {
    main: String,
    aux: Option<String>,
}

fn stop_live(state: &AppState) {
    if let Some(l) = state.live.lock().unwrap().as_mut() {
        if let Some(mut c) = l.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[tauri::command]
async fn live_start(state: State<'_, AppState>, main_path: String, main_streams: Vec<usize>, aux: Option<AuxCamera>, audio_from_aux: bool, t: f64) -> CmdResult<LiveUrls> {
    stop_live(&state);
    let port = *state.port.get_or_init(start_server);
    let gen = {
        let mut g = state.live.lock().unwrap();
        let l = g.get_or_insert(Live { child: None, gen: 0 });
        l.gen += 1;
        l.gen
    };
    let root = live_root();
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let dir = root.join(gen.to_string());
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let main = probe::probe(&PathBuf::from(&main_path)).map_err(err)?;
    let auxi = match &aux {
        Some(a) => Some(probe::probe(&a.input).map_err(err)?),
        None => None,
    };
    let la = match (&aux, &auxi) {
        (Some(a), Some(i)) => Some(live::LiveAux { info: i, streams: &a.audio_streams, alignment: a.alignment }),
        _ => None,
    };
    let mut cmd = live::command(&dir, &main, &main_streams, la, audio_from_aux, t, true);
    let child = cmd.stdin(std::process::Stdio::null()).spawn().map_err(|e| format!("无法启动预览：{e}"))?;
    if let Some(l) = state.live.lock().unwrap().as_mut() {
        l.child = Some(child);
    }
    let started = std::time::Instant::now();
    let want_aux = aux.is_some();
    loop {
        if live::ready(&dir.join("main.m3u8")) && (!want_aux || live::ready(&dir.join("aux.m3u8"))) {
            break;
        }
        let still_running = state.live.lock().unwrap().as_mut().map(|l| l.gen == gen && l.child.as_mut().map(|c| c.try_wait().ok().flatten().is_none()).unwrap_or(false)).unwrap_or(false);
        if !still_running || started.elapsed().as_secs() > 15 {
            return Err("预览启动失败".into());
        }
        tauri::async_runtime::spawn_blocking(|| std::thread::sleep(std::time::Duration::from_millis(30))).await.ok();
    }
    let base = format!("http://127.0.0.1:{port}/{gen}");
    Ok(LiveUrls { main: format!("{base}/main.m3u8"), aux: want_aux.then(|| format!("{base}/aux.m3u8")) })
}

#[tauri::command]
fn live_stop(state: State<'_, AppState>) {
    stop_live(&state);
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
fn plan_export(duration: f64, max_kbps_720: u32, kbps_1080: u32, limit_mb: Option<u32>, audio_kbps: Option<u32>) -> Plan {
    export::plan(duration, max_kbps_720, kbps_1080, limit_mb, audio_kbps.unwrap_or(128))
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
async fn auto_trim(app: tauri::AppHandle, state: State<'_, AppState>, path: String, audio_streams: Vec<usize>, start: f64, end: f64, start_words: Option<Vec<String>>, end_words: Option<Vec<String>>) -> CmdResult<AutoTrim> {
    let cancel = state.analyze.clone();
    cancel.reset();
    blocking(move || {
        let info = probe::probe(&PathBuf::from(&path))?;
        let model = tools::model().ok_or_else(|| anyhow::anyhow!("安装包里缺少语音识别模型"))?;
        autotrim::detect(&info, &audio_streams, (start, end), (&start_words.unwrap_or_default(), &end_words.unwrap_or_default()), &model, &cancel, |f| {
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
        .invoke_handler(tauri::generate_handler![probe_media, make_proxy, get_waveform, plan_export, denoise_preview, start_export, cancel_export, tool_status, sync_cameras, auto_trim, cancel_analyze, get_frame, live_start, live_stop])
        .run(tauri::generate_context!())
        .expect("failed to start application");
}
