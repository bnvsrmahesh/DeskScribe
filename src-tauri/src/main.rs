#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use anyhow::{Result, ensure};
use meeting_assistant::{
    audio::Command,
    classification::{
        AutoFileConfig, CALIBRATED_HYBRID_WEIGHTS, CALIBRATED_NO_HISTORY_WEIGHTS,
        ClassificationDecision, DEFAULT_RECOMMENDED_EMBEDDING_MODEL, LexicalSuggestionEngine,
        SuggestionProvider, Thresholds, TranscriptChunk, is_auto_file_eligible,
    },
    control_lock,
    device_monitor::{self, DeviceMonitor},
    devices, embedding_models,
    embeddings::{self, EmbeddingProvider, FastEmbedOnnxProvider, HybridSuggestionEngine},
    library::{Library, atomic, render, valid_root},
    models,
    organization::{
        self, MeetingCoordinator, OrgChangeRequest, QuarantineResolution, StoredSuggestionProvider,
    },
    policy, project_jobs,
    projects::{ProjectInput, ProjectRecord, RemoveResolution, SnapshotFilter, StartOrgIntent},
    queue::{self, Runtime},
    retention,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tauri::{
    AppHandle, Emitter, Manager,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use windows::Win32::{
    Foundation::*,
    System::RemoteDesktop::WTSRegisterSessionNotification,
    UI::Shell::{DefSubclassProc, SetWindowSubclass},
};
static RT: OnceLock<Arc<Runtime>> = OnceLock::new();
static MONITOR: OnceLock<Arc<DeviceMonitor>> = OnceLock::new();

struct OrgRuntime {
    coordinator: Arc<MeetingCoordinator>,
    embed_transfer: Arc<Mutex<String>>,
    reindex_cancel: Arc<AtomicBool>,
    reindex_status: Arc<Mutex<Value>>,
}

impl OrgRuntime {
    fn new() -> Self {
        Self {
            coordinator: Arc::new(MeetingCoordinator::new()),
            embed_transfer: Arc::new(Mutex::new(String::new())),
            reindex_cancel: Arc::new(AtomicBool::new(false)),
            reindex_status: Arc::new(Mutex::new(json!({
                "running": false,
                "projectsIndexed": 0,
                "meetingsIndexed": 0,
                "cancelled": false,
                "error": null
            }))),
        }
    }
}

fn locate_ort_dll() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("DESKSCRIBE_ORT_DLL") {
        let p = PathBuf::from(env_path);
        if p.is_file() && embedding_models::verify_ort_dll(&p).unwrap_or(false) {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("onnxruntime.dll"), dir.join("runtime").join("onnxruntime.dll")] {
                if candidate.is_file() && embedding_models::verify_ort_dll(&candidate).unwrap_or(false) {
                    return Some(candidate);
                }
            }
        }
    }
    let dev = PathBuf::from("src-tauri/target/runtime/onnxruntime.dll");
    if dev.is_file() && embedding_models::verify_ort_dll(&dev).unwrap_or(false) {
        return Some(dev);
    }
    None
}

/// Production suggestion engine that dynamically uses a verified local ONNX embedding model
/// when enabled and installed, and falls back to lexical-only (Suggestion Mode) otherwise.
struct DesktopSuggestionEngine {
    db: Arc<Library>,
    cached_provider: Mutex<Option<(String, Arc<FastEmbedOnnxProvider>)>>,
}

impl DesktopSuggestionEngine {
    fn new(db: Arc<Library>) -> Self {
        Self {
            db,
            cached_provider: Mutex::new(None),
        }
    }

    fn active_semantic_provider(&self) -> Option<Arc<FastEmbedOnnxProvider>> {
        let cfg = self.db.settings();
        if cfg["semanticEnabled"] == false {
            return None;
        }
        let model_id = cfg["embeddingModel"]
            .as_str()
            .filter(|s| !s.is_empty() && *s != "lexical-only")
            .unwrap_or(DEFAULT_RECOMMENDED_EMBEDDING_MODEL);
        let spec = embedding_models::find_spec(model_id).ok()?;
        if !embedding_models::is_model_installed(&self.db.home, spec).unwrap_or(false) {
            return None;
        }
        let ort_dll = locate_ort_dll()?;
        let mut guard = self.cached_provider.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_id, prov)) = guard.as_ref() {
            if cached_id == model_id {
                return Some(prov.clone());
            }
        }
        let model_dir = embedding_models::model_dir(&self.db.home, model_id).ok()?;
        let provider = Arc::new(FastEmbedOnnxProvider::new(model_id, model_dir, ort_dll, 2).ok()?);
        *guard = Some((model_id.to_string(), provider.clone()));
        Some(provider)
    }
}

impl SuggestionProvider for DesktopSuggestionEngine {
    fn suggest(
        &self,
        chunks: &[TranscriptChunk],
        title_hint: Option<&str>,
        projects: &[ProjectRecord],
        _thresholds: &Thresholds,
    ) -> ClassificationDecision {
        let cfg = self.db.settings();
        let auto_opt_in = cfg["autoFileEnabled"] == true;
        if let Some(provider) = self.active_semantic_provider() {
            let desc = provider.descriptor();
            let history = embeddings::load_project_historical_centroids(
                &self.db,
                &desc.cache_key(),
                desc.dims,
            )
            .unwrap_or_default();
            let use_history = !history.is_empty();
            let weights = if use_history {
                CALIBRATED_HYBRID_WEIGHTS
            } else {
                CALIBRATED_NO_HISTORY_WEIGHTS
            };
            let revision = embedding_models::find_spec(&desc.model_id)
                .map(|s| s.revision)
                .unwrap_or("");
            let af_cfg = AutoFileConfig {
                model_id: &desc.model_id,
                revision,
                algorithm_version: project_jobs::ALGO_VERSION,
                weights,
                use_history,
            };
            let thresholds = Thresholds::calibrated_for_config(&af_cfg, auto_opt_in);
            let engine = HybridSuggestionEngine::new(provider.as_ref(), weights, history);
            engine.suggest(chunks, title_hint, projects, &thresholds)
        } else {
            let thresholds = Thresholds {
                allow_auto_file: false,
                ..Thresholds::default()
            };
            LexicalSuggestionEngine.suggest(chunks, title_hint, projects, &thresholds)
        }
    }
}



unsafe extern "system" fn power(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if let Some(rt) = RT.get() {
        if msg == 0x02b1 && matches!(w.0, 2 | 4 | 7) {
            if let Ok(r) = rt.recorder.lock() {
                let _ = r.control(if r.snapshot().mode == "testing" {
                    Command::Stop
                } else {
                    Command::Pause
                });
            }
        }
        if (msg == 0x218 && w.0 == 4) || (msg == 0x16 && w.0 != 0) {
            if let Ok(r) = rt.recorder.lock() {
                let _ = r.control(Command::Stop);
            }
        }
    }
    if msg == 0x218 && matches!(w.0, 0x07 | 0x12) {
        if let Some(monitor) = MONITOR.get() {
            monitor.reconcile();
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}
fn show(app: &AppHandle) {
    if let Some(monitor) = app.try_state::<Arc<DeviceMonitor>>() {
        monitor.reconcile();
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}
fn scan_devices() -> Result<[Vec<device_monitor::DeviceEndpoint>; 2]> {
    let (inputs, outputs) = std::thread::spawn(devices::enumerate_pair)
        .join()
        .map_err(|_| anyhow::anyhow!("Enumeration failed"))??;
    Ok([inputs, outputs])
}
fn session_icon(paused: bool) -> tauri::image::Image<'static> {
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32i32 {
        for x in 0..32i32 {
            let d = (2 * x - 31).pow(2) + (2 * y - 31).pow(2);
            let pixel = if d > 960 {
                [0, 0, 0, 0]
            } else if d > 730 {
                [255, 255, 255, 255]
            } else if paused
                && (9..=22).contains(&y)
                && ((10..=13).contains(&x) || (18..=21).contains(&x))
            {
                [40, 25, 0, 255]
            } else if paused {
                [255, 183, 30, 255]
            } else {
                [224, 31, 52, 255]
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    tauri::image::Image::new_owned(rgba, 32, 32)
}
fn folder(path: &Path) -> Result<()> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{PCWSTR, w},
    };
    let canonical = valid_root(path)?;
    let wide: Vec<u16> = canonical.as_os_str().encode_wide().collect();
    let native = wide.strip_prefix(&[92, 92, 63, 92]).unwrap_or(&wide);
    let shell_path = std::ffi::OsString::from_wide(native);
    ensure!(
        Path::new(&shell_path).canonicalize()? == canonical,
        policy::notice("Windows could not resolve this recording folder.")
    );
    let target: Vec<u16> = native.iter().copied().chain([0]).collect();
    // Pass a directory to the shell, never an Explorer command line.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        result.0 as isize > 32,
        policy::notice("Windows could not open this folder. Check folder permissions.")
    );
    Ok(())
}
fn copy(text: &str) -> Result<()> {
    use windows::ApplicationModel::DataTransfer::*;
    ensure!(text.len() <= 32_000_000 && !text.is_empty());
    let data = DataPackage::new()?;
    data.SetText(&text.into())?;
    let options = ClipboardContentOptions::new()?;
    options.SetIsRoamable(false)?;
    options.SetIsAllowedInHistory(false)?;
    ensure!(Clipboard::SetContentWithOptions(&data, &options)?);
    Ok(())
}
const SHORTCUTS: [&str; 5] = [
    "Ctrl+Alt+R",
    "Ctrl+Alt+P",
    "Ctrl+Alt+M",
    "Ctrl+Alt+O",
    "Ctrl+Alt+T",
];
fn hotkeys(app: &AppHandle, cfg: &Value) -> Result<()> {
    if std::env::var_os("MEETING_ASSISTANT_SMOKE").is_some() {
        return Ok(());
    }
    let shortcuts = app.global_shortcut();
    let keys = match cfg.get("shortcuts") {
        None => SHORTCUTS.to_vec(),
        Some(value) => {
            let values = value
                .as_array()
                .filter(|a| a.len() == 5)
                .ok_or_else(|| policy::notice("Invalid shortcut settings."))?;
            values
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| policy::notice("Invalid shortcut settings."))?
        }
    };
    policy::install_keys(&keys, |entry| {
        let Some((i, key)) = entry else {
            shortcuts.unregister_all()?;
            return Ok(());
        };
        let pressed = std::sync::atomic::AtomicBool::new(false);
        shortcuts.on_shortcut(key, move |app, _, event| {
            let down = event.state() == ShortcutState::Pressed;
            if !pressed.swap(down, std::sync::atomic::Ordering::SeqCst) && down {
                handle_shortcut(app, i);
            }
        })?;
        Ok(())
    })
}
fn handle_shortcut(app: &AppHandle, index: usize) {
    let rt = app.state::<Arc<Runtime>>();
    let r = control_lock(&rt.recorder);
    let s = r.snapshot();
    if index == 0 && matches!(s.mode.as_str(), "recording" | "paused") {
        let _ = r.control(Command::Stop);
        return;
    }
    if index == 1 {
        if s.mode == "recording" {
            let _ = r.control(Command::Pause);
        }
        if s.mode == "paused" {
            let _ = r.control(Command::Resume);
        }
        return;
    }
    if index == 0 && !s.mode.is_empty() {
        return;
    }
    drop(r);
    show(app);
    let _ = app.emit("shortcut", index);
}
fn inner(app: &AppHandle, action: &str, args: Value) -> Result<Value> {
    let db = app.state::<Arc<Library>>();
    let rt = app.state::<Arc<Runtime>>();
    let id = args["id"].as_i64().unwrap_or(-1);
    let dir = db.home.join("Models");
    // Serialize modifications, and always read the latest saved root under the guard.
    let _preferences =
        matches!(action, "root" | "save" | "start" | "test").then(|| control_lock(&rt.preferences));
    let cfg = db.settings();
    match action {
        "snapshot" => {
            let status = control_lock(&rt.recorder).snapshot();
            let lib_rev = db.revision();
            let since_rev = args["sinceRevision"].as_u64();
            let query = args["query"].as_str().unwrap_or("");
            let want_audio = args["audioFiles"] == true;
            let want_models = args["modelsInfo"] == true;
            let gpu_ok = queue::gpu_available();
            let stage = control_lock(&rt.stage).clone();
            if since_rev == Some(lib_rev) && query.is_empty() && !want_audio && !want_models {
                return Ok(json!({
                    "itemsUnchanged": true,
                    "libraryRevision": lib_rev,
                    "status": status,
                    "stage": stage,
                    "transfer": *control_lock(&rt.transfer),
                    "notice": *control_lock(&rt.notice),
                    "processor": *control_lock(&rt.processor),
                    "gpuWorker": gpu_ok,
                    "root": db.root(),
                }));
            }
            let items_unchanged = since_rev == Some(lib_rev) && query.is_empty() && !want_audio;
            let mut items = if items_unchanged {
                Vec::new()
            } else {
                db.list(query)?
            };
            if !items_unchanged && want_audio {
                retention::annotate(&db, &mut items);
            }
            let active_profile = meeting_assistant::profiles::reconcile_profile_and_language(
                cfg["recognitionProfile"].as_str(),
                cfg["language"].as_str().unwrap_or("en"),
            )
            .0;
            let hardware = models::inspect_hardware(
                gpu_ok,
                cfg["gpu"] != false,
                rt.gpu_failures.load(std::sync::atomic::Ordering::Relaxed),
            );
            let recommended_model = models::recommend_model(active_profile, &hardware);
            let catalog: Vec<_> = models::CATALOG
                .iter()
                .map(|m| {
                    let p = dir.join(m.file());
                    let mut entry = m.metadata();
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("id".into(), json!(m.id));
                        obj.insert("size".into(), json!(m.size));
                        obj.insert(
                            "installed".into(),
                            json!(p.is_file() && p.metadata().map(|v| v.len()).unwrap_or(0) == m.size),
                        );
                        obj.insert(
                            "bytes".into(),
                            json!(p.with_extension("partial").metadata().map(|s| s.len()).unwrap_or(0)),
                        );
                        obj.insert("recommended".into(), json!(m.id == recommended_model));
                    }
                    entry
                })
                .collect();
            let vad_file = dir.join(models::VAD_MODEL.file());
            let vad_installed = vad_file.is_file()
                && vad_file.metadata().map(|v| v.len()).unwrap_or(0) == models::VAD_MODEL.size;
            let vad_bytes = vad_file
                .with_extension("partial")
                .metadata()
                .map(|s| s.len())
                .unwrap_or(0);
            return Ok(json!({
                "itemsUnchanged": items_unchanged,
                "libraryRevision": lib_rev,
                "status": status,
                "items": items,
                "models": catalog,
                "hardware": hardware,
                "recommendedModel": recommended_model,
                "vad": {
                    "id": models::VAD_MODEL.id,
                    "size": models::VAD_MODEL.size,
                    "installed": vad_installed,
                    "bytes": vad_bytes,
                },
                "transfer": *control_lock(&rt.transfer),
                "notice": *control_lock(&rt.notice),
                "space": fs2::available_space(&dir).unwrap_or(0),
                "root": db.root(),
                "gpuWorker": gpu_ok,
                "processor": *control_lock(&rt.processor),
                "stage": stage,
            }));
        }
        "settings" => return Ok(cfg),
        "devices" => {
            if let Some(monitor) = app.try_state::<Arc<DeviceMonitor>>() {
                monitor.reconcile();
            }
            return devices::devices();
        }
        "device_snapshot" => {
            let monitor = app.state::<Arc<DeviceMonitor>>();
            if args["reconcile"] == true {
                monitor.reconcile();
            }
            let snap = monitor.snapshot();
            let saved = [
                cfg["mic"].as_str().unwrap_or(""),
                cfg["output"].as_str().unwrap_or(""),
            ];
            let rec_sources = control_lock(&rt.recorder).snapshot().sources;
            let active_ids = [
                rec_sources[0].as_deref().unwrap_or(""),
                rec_sources[1].as_deref().unwrap_or(""),
            ];
            return Ok(serde_json::to_value(devices::inject_missing_endpoints(
                &snap, saved, active_ids,
            ))?);
        }
        "retention_preview" => {
            return Ok(Value::Array(retention::preview(
                &db,
                args["days"].as_u64().unwrap_or(0),
                chrono::Utc::now(),
            )?));
        }
        "save" => {
            policy::validate(&args)?;
            let mut new = args;
            let batch = retention::prepare(&db, &cfg, &mut new, chrono::Utc::now())?;
            new["root"] = cfg["root"].clone();
            let defaults = json!(SHORTCUTS);
            let previous_keys = cfg.get("shortcuts").unwrap_or(&defaults);
            let keys_changed = new.get("shortcuts").unwrap_or(&defaults) != previous_keys;
            if keys_changed {
                if let Err(err) = hotkeys(app, &new) {
                    return Err(policy::shortcut_rollback(&err, hotkeys(app, &cfg)));
                }
            }
            let startup_changed = (new["startup"] == true) != (cfg["startup"] == true);
            let result = (|| -> Result<()> {
                if startup_changed {
                    let startup = app.autolaunch();
                    if new["startup"] == true {
                        startup.enable()?
                    } else {
                        startup.disable()?
                    }
                }
                atomic(
                    &db.home.join("Settings/preferences.json"),
                    &serde_json::to_vec(&new)?,
                )
            })();
            if let Err(err) = result {
                let rollback = if keys_changed {
                    Some(hotkeys(app, &cfg))
                } else {
                    None
                };
                if startup_changed {
                    let startup = app.autolaunch();
                    let restored = if cfg["startup"] == true {
                        startup.enable()
                    } else {
                        startup.disable()
                    };
                    if restored.is_err() {
                        *control_lock(&rt.notice)="Check Windows startup settings. The previous startup option could not be restored.".into();
                    }
                }
                return Err(match rollback {
                    Some(r) => policy::shortcut_rollback(&err, r),
                    None => err,
                });
            }
            if keys_changed {
                control_lock(&rt.notice).clear();
            }
            db.bump();
            if cfg["background"] == true && new["background"] != true && rt.active() {
                rt.interrupt();
            }
            if retention::remove(&db, batch).is_err() {
                *control_lock(&rt.notice) = retention::INCOMPLETE.into();
            }
        }
        "root" => {
            ensure!(
                !rt.active(),
                policy::notice("Finish recording before changing folders.")
            );
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Choose a private local recordings folder")
                .pick_folder()
            {
                ensure!(
                    !rt.active(),
                    policy::notice("Finish recording before changing folders.")
                );
                return db.change_root(&path);
            }
            return Ok(Value::Null);
        }
        "open_root" => folder(&db.recording_folder()?)?,
        "start" | "test" => {
            let mut record = control_lock(&rt.recorder);
            ensure!(policy::can_start(&record.snapshot().mode));
            let shown: devices::Sources = serde_json::from_value(args["ids"].clone())?;
            let pair = scan_devices()?;
            let detailed = devices::resolve_detailed(&pair, &cfg);
            let actual: devices::Sources =
                std::array::from_fn(|i| detailed[i].effective_id.clone());
            let shown_detailed: [devices::ResolvedSource; 2] = std::array::from_fn(|i| {
                let saved_id = cfg[["mic", "output"][i]].as_str().unwrap_or("").to_owned();
                let is_default = saved_id.is_empty();
                devices::ResolvedSource {
                    saved_id,
                    available: !shown[i].is_empty(),
                    effective_id: shown[i].clone(),
                    is_default,
                }
            });
            devices::check_resolved_sources(&shown_detailed, &detailed, args["single"] == true)?;
            ensure!(args["confirmed"] == true);
            if cfg["background"] != true {
                rt.interrupt();
                queue::release_warm_worker(&rt);
            }
            let intent: StartOrgIntent = args
                .get("orgIntent")
                .cloned()
                .map(serde_json::from_value)
                .transpose()
                .map_err(|_| policy::notice("Invalid starting organization settings."))?
                .unwrap_or_default();
            record.start_with_intent(db.inner().clone(), actual, action == "test", intent)?;
            if cfg["background"] != true {
                rt.interrupt();
            }
        }
        "switch" => {
            let (channel, device) = policy::switch_target(&args, &devices::devices()?)?;
            control_lock(&rt.recorder).switch(channel, device)?;
        }
        "stop" | "pause" | "resume" | "discard" => {
            let record = control_lock(&rt.recorder);
            record.control(match action {
                "stop" => Command::Stop,
                "pause" => Command::Pause,
                "resume" => Command::Resume,
                _ => {
                    ensure!(args["confirmed"] == true);
                    Command::Discard
                }
            })?;
        }
        "segments" => return db.segments(id, args["original"] == true),
        "edit" => db.publish(id, &args["lines"], true)?,
        "rename_speaker" => {
            let from = args["from"].as_str().unwrap_or("").trim();
            let to = args["to"].as_str().unwrap_or("").trim();
            ensure!(!from.is_empty() && !to.is_empty() && to.len() < 128 && !to.chars().any(char::is_control));
            let mut lines = db.segments(id, false)?;
            if let Some(arr) = lines.as_array_mut() {
                for item in arr {
                    if item["speaker"].as_str() == Some(from) {
                        item["speaker"] = json!(to);
                    }
                }
            }
            db.publish(id, &lines, true)?;
        }
        "rename" => db.rename(id, args["title"].as_str().unwrap_or(""))?,
        "enqueue" => db.enqueue_with_options(id, args["disableVocab"].as_bool())?,
        "meeting_options" => db.set_disable_vocab(id, args["disableVocab"] == true)?,
        "delete" => {
            ensure!(args["confirmed"] == true);
            db.delete(id, args["audioOnly"] == true, false)?;
        }
        "audio" => {
            ensure!(!rt.active());
            let file = db.dir(id)?.join("Audio.wav");
            ensure!(file.is_file());
            app.asset_protocol_scope().allow_file(&file)?;
            return Ok(json!(file));
        }
        "folder" => folder(&db.dir(id)?)?,
        "today" => {
            let root = db.root();
            let base = valid_root(&root)?;
            let day = root.join(chrono::Local::now().format("%Y-%m-%d").to_string());
            fs::create_dir_all(&day)?;
            ensure!(day.canonicalize()?.parent() == Some(base.as_path()));
            folder(&day)?
        }
        "copy" => copy(args["text"].as_str().unwrap_or(""))?,
        "export" => {
            let markdown = args["markdown"] == true;
            let ext = if markdown { "md" } else { "txt" };
            let lines = db.segments(id, args["original"] == true)?;
            let data = render(&lines, markdown)?;
            if let Some(file) = rfd::FileDialog::new()
                .add_filter("Transcript", &[ext])
                .set_file_name(format!("Transcript-{id}.{ext}"))
                .save_file()
            {
                ensure!(file.extension().and_then(|x| x.to_str()) == Some(ext));
                let parent = file
                    .parent()
                    .ok_or_else(|| policy::notice("Choose a local export folder."))?;
                valid_root(parent)?;
                ensure!(
                    !parent.join("Metadata.json").exists(),
                    policy::notice("Export outside the original meeting folder.")
                );
                ensure!(
                    !file.exists(),
                    policy::notice("File already exists. Choose a new export filename.")
                );
                use std::io::Write;
                fs::File::options()
                    .create_new(true)
                    .write(true)
                    .open(file)?
                    .write_all(data.as_bytes())?;
            }
        }
        "download" | "remove" => {
            let m = models::model_or_vad(args["model"].as_str().unwrap_or(""))?;
            ensure!(control_lock(&rt.transfer).is_empty());
            if action == "remove" {
                ensure!(args["confirmed"] == true && control_lock(&rt.worker).is_none());
                queue::release_warm_worker(&rt);
                fs::remove_file(dir.join(m.file()))?;
                db.bump();
            } else {
                queue::release_warm_worker(&rt);
                let mut transfer = control_lock(&rt.transfer);
                ensure!(transfer.is_empty());
                *transfer = m.id.to_owned();
                let state = rt.inner().clone();
                let lib_ref = db.inner().clone();
                std::thread::spawn(move || {
                    let result = models::download(&dir, m);
                    *control_lock(&state.notice) = if result.is_ok() {
                        "Model verified and installed."
                    } else {
                        "Download or verification failed. Check space and connection, then retry."
                    }
                    .into();
                    queue::release_warm_worker(&state);
                    lib_ref.bump();
                    control_lock(&state.transfer).clear();
                });
            }
        }
        "projects_list" => {
            let include_archived = args["includeArchived"] == true;
            return Ok(serde_json::to_value(db.list_projects(include_archived)?)?);
        }
        "project_get" => {
            return Ok(serde_json::to_value(db.get_project(id)?)?);
        }
        "project_save" => {
            let input: ProjectInput = serde_json::from_value(args)?;
            return Ok(serde_json::to_value(db.save_project(&input)?)?);
        }
        "project_archive" => {
            db.archive_project(id)?;
        }
        "project_restore" => {
            db.restore_project(id)?;
        }
        "project_remove_preview" => {
            return Ok(serde_json::to_value(db.project_remove_preview(id)?)?);
        }
        "project_remove_confirm" => {
            ensure!(args["confirmed"] == true, policy::notice("Confirm project removal first."));
            let res: RemoveResolution = match args["action"].as_str().unwrap_or("unassign") {
                "reassign" => RemoveResolution::Reassign(
                    args["targetProjectId"]
                        .as_i64()
                        .ok_or_else(|| policy::notice("Choose a target project to reassign meetings."))?,
                ),
                _ => RemoveResolution::Unassign,
            };
            db.project_remove_confirm(id, res)?;
        }
        "project_folders" => {
            let folders = db.open_project_folders(id)?;
            if args["open"] == true {
                if let Some(first) = folders.first() {
                    folder(first)?;
                }
            }
            return Ok(serde_json::to_value(folders)?);
        }
        "today_folders" => {
            let folders = db.today_folders()?;
            if args["open"] == true {
                if let Some(idx) = args["index"].as_u64().map(|v| v as usize) {
                    if let Some(target) = folders.get(idx) {
                        folder(target)?;
                    }
                } else if let Some(first) = folders.first() {
                    folder(first)?;
                }
            }
            return Ok(serde_json::to_value(folders)?);
        }
        "meetings_filtered" => {
            let filter: SnapshotFilter = serde_json::from_value(args)
                .map_err(|_| policy::notice("Invalid meeting filter."))?;
            return Ok(Value::Array(db.list_filtered(&filter)?));
        }
        "set_meeting_locks" => {
            let title = args.get("title").and_then(Value::as_str);
            let project_id = args.get("projectId").map(|v| v.as_i64());
            let meeting_type = args.get("meetingType").and_then(Value::as_str);
            let audience = args.get("audience").and_then(Value::as_str).map(|s| {
                meeting_assistant::project_schema::Audience::parse(s)
            });
            let summary = db.set_manual_locks(id, project_id, title, meeting_type, audience)?;
            return Ok(serde_json::to_value(summary)?);
        }
        "unlock_org_field" => {
            let field = args["field"].as_str().unwrap_or("");
            db.unlock_org_field(id, field)?;
        }
        "set_confirmed_example" => {
            let project_id = args.get("projectId").and_then(Value::as_i64);
            db.set_confirmed_example(id, project_id)?;
        }
        "reset_learning" => {
            let project_id = args.get("projectId").and_then(Value::as_i64);
            let removed = db.reset_learning(project_id)?;
            return Ok(json!({ "removed": removed }));
        }
        "org_suggestions_list" => {
            return Ok(serde_json::to_value(db.list_org_suggestions()?)?);
        }
        "org_preview" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let requests: Vec<OrgChangeRequest> = serde_json::from_value(args["requests"].clone())?;
            let now = chrono::Utc::now().timestamp();
            let plan = organization::preview(&db, &org.coordinator, &requests, now)?;
            return Ok(serde_json::to_value(plan)?);
        }
        "org_apply" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let handle_id = args["handleId"].as_str().unwrap_or("");
            let overrides: Vec<OrgChangeRequest> = args
                .get("overrides")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default();
            let confirmed_cross_drive = args["confirmedCrossDrive"] == true;
            let now = chrono::Utc::now().timestamp();
            if let Some(raw_sel) = args.get("selectedIds") {
                let arr = raw_sel
                    .as_array()
                    .ok_or_else(|| policy::notice("selectedIds must be an array of meeting IDs."))?;
                let mut ids = Vec::with_capacity(arr.len());
                for item in arr {
                    let mid = item
                        .as_i64()
                        .ok_or_else(|| policy::notice("selectedIds contains an invalid meeting ID."))?;
                    ids.push(mid);
                }
                let cancel = AtomicBool::new(false);
                let outcomes = organization::batch_apply_with_progress(
                    &db,
                    &org.coordinator,
                    handle_id,
                    &ids,
                    &overrides,
                    confirmed_cross_drive,
                    false,
                    "user",
                    &cancel,
                    now,
                    |_| {},
                )?;
                return Ok(json!({ "outcomes": outcomes }));
            }
            ensure!(
                args["batch"] != true,
                policy::notice("Batch apply requires an explicit selectedIds array.")
            );
            let res = organization::apply(
                &db,
                &org.coordinator,
                handle_id,
                &overrides,
                confirmed_cross_drive,
                "user",
                now,
            )?;
            return Ok(serde_json::to_value(res)?);
        }
        "org_undo" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let history_id = args["historyId"].as_i64().unwrap_or(-1);
            let now = chrono::Utc::now().timestamp();
            let outcome = organization::undo(&db, &org.coordinator, history_id, now)?;
            return Ok(serde_json::to_value(outcome)?);
        }
        "org_history" => {
            let limit = args["limit"].as_i64().unwrap_or(50).clamp(1, 200);
            return Ok(serde_json::to_value(db.list_org_history(limit)?)?);
        }
        "org_historical_preview" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let items = organization::historical_preview(&db, &org.coordinator, &StoredSuggestionProvider)?;
            return Ok(serde_json::to_value(items)?);
        }
        "org_quarantine_list" => {
            return Ok(serde_json::to_value(db.list_org_quarantine()?)?);
        }
        "org_quarantine_resolve" => {
            let resolution = match args["action"].as_str().unwrap_or("") {
                "finish_move" => QuarantineResolution::FinishMove,
                "keep_original" => QuarantineResolution::KeepOriginal,
                _ => return Err(policy::notice("Choose a valid quarantine resolution.")),
            };
            organization::resolve_quarantine(&db, id, resolution)?;
        }
        "playback_lease_acquire" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let token = args["token"].as_str().unwrap_or("");
            ensure!(!token.is_empty(), policy::notice("Invalid playback lease token."));
            org.coordinator.playback_lease_acquire(id, token)?;
            return Ok(json!({ "acquired": true, "token": token }));
        }
        "playback_lease_release" => {
            let org = app.state::<Arc<OrgRuntime>>();
            if let Some(token) = args["token"].as_str().filter(|s| !s.is_empty()) {
                org.coordinator.playback_lease_release(token);
            } else if id >= 0 {
                org.coordinator.playback_lease_release_meeting(id);
            }
        }
        "embedding_models_list" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let ort_ok = locate_ort_dll().is_some();
            let active_dl = org.embed_transfer.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let reindex = org.reindex_status.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let active_model_id = cfg["embeddingModel"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(DEFAULT_RECOMMENDED_EMBEDDING_MODEL);
            let mut active_auto_eligible = false;
            let list: Vec<Value> = embedding_models::CATALOG
                .iter()
                .map(|spec| {
                    let installed = embedding_models::is_model_installed(&db.home, spec).unwrap_or(false);
                    let eligible_no_hist = is_auto_file_eligible(&AutoFileConfig {
                        model_id: spec.id,
                        revision: spec.revision,
                        algorithm_version: project_jobs::ALGO_VERSION,
                        weights: CALIBRATED_NO_HISTORY_WEIGHTS,
                        use_history: false,
                    });
                    let eligible_hist = is_auto_file_eligible(&AutoFileConfig {
                        model_id: spec.id,
                        revision: spec.revision,
                        algorithm_version: project_jobs::ALGO_VERSION,
                        weights: CALIBRATED_HYBRID_WEIGHTS,
                        use_history: true,
                    });
                    let model_auto_eligible = installed && (eligible_no_hist || eligible_hist);
                    if spec.id == active_model_id && model_auto_eligible {
                        active_auto_eligible = true;
                    }
                    json!({
                        "id": spec.id,
                        "name": spec.name,
                        "repoId": spec.repo_id,
                        "dimensions": spec.dimensions,
                        "license": spec.license,
                        "gated": spec.gated,
                        "downloadBytes": spec.download_bytes,
                        "estRamMb": spec.est_ram_mb,
                        "languages": spec.languages,
                        "useCase": spec.use_case,
                        "installed": installed,
                        "recommended": spec.id == DEFAULT_RECOMMENDED_EMBEDDING_MODEL,
                        "autoFileEligible": model_auto_eligible,
                    })
                })
                .collect();
            return Ok(json!({
                "models": list,
                "recommendedModel": DEFAULT_RECOMMENDED_EMBEDDING_MODEL,
                "autoFileEligible": active_auto_eligible,
                "ortAvailable": ort_ok,
                "downloading": active_dl,
                "reindex": reindex,
            }));
        }
        "embedding_model_import" => {
            let source_path = if let Some(p) = args["sourcePath"].as_str().filter(|s| !s.trim().is_empty()) {
                PathBuf::from(p)
            } else {
                match rfd::FileDialog::new()
                    .set_title("Select local embedding model folder (containing model.onnx and tokenizer.json)")
                    .pick_folder()
                {
                    Some(p) => p,
                    None => return Ok(Value::Null),
                }
            };
            let imported = embedding_models::import_local_gemma(&db.home, &source_path)?;
            db.bump();
            return Ok(json!({ "importedPath": imported.to_string_lossy() }));
        }
        "embedding_model_download" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let model_id = args["modelId"].as_str().unwrap_or("").to_string();
            let spec = embedding_models::find_spec(&model_id)?;
            ensure!(!spec.gated, policy::notice("This model requires manual local import."));
            {
                let mut dl = org.embed_transfer.lock().unwrap_or_else(|e| e.into_inner());
                ensure!(dl.is_empty(), policy::notice("Another embedding download is already in progress."));
                *dl = model_id.clone();
            }
            let home = db.home.clone();
            let org_ref = org.inner().clone();
            let rt_ref = rt.inner().clone();
            let db_ref = db.inner().clone();
            std::thread::spawn(move || {
                let cancel = AtomicBool::new(false);
                let res = embedding_models::download_and_verify(&home, spec, |_, _| {}, &cancel);
                *control_lock(&rt_ref.notice) = if res.is_ok() {
                    "Embedding model verified and installed."
                } else {
                    "Embedding model download or verification failed. Check disk space and connection."
                }
                .into();
                db_ref.bump();
                org_ref.embed_transfer.lock().unwrap_or_else(|e| e.into_inner()).clear();
            });
        }
        "embedding_model_remove" => {
            ensure!(args["confirmed"] == true, policy::notice("Confirm removal first."));
            let model_id = args["modelId"].as_str().unwrap_or("");
            embedding_models::remove_model(&db.home, model_id)?;
            db.bump();
        }
        "embedding_reindex" => {
            let org = app.state::<Arc<OrgRuntime>>();
            let model_id = args["modelId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_RECOMMENDED_EMBEDDING_MODEL)
                .to_string();
            let spec = embedding_models::find_spec(&model_id)?;
            ensure!(
                embedding_models::is_model_installed(&db.home, spec).unwrap_or(false),
                policy::notice("Download the embedding model before reindexing.")
            );
            let ort_dll = locate_ort_dll()
                .ok_or_else(|| policy::notice("ONNX Runtime DLL is missing or failed verification."))?;
            let model_dir = embedding_models::model_dir(&db.home, &model_id)?;
            org.reindex_cancel.store(false, Ordering::Release);
            *org.reindex_status.lock().unwrap_or_else(|e| e.into_inner()) = json!({
                "running": true,
                "projectsIndexed": 0,
                "meetingsIndexed": 0,
                "cancelled": false,
                "error": null
            });
            let org_ref = org.inner().clone();
            let db_ref = db.inner().clone();
            std::thread::spawn(move || {
                let outcome = FastEmbedOnnxProvider::new(&model_id, model_dir, ort_dll, 2)
                    .and_then(|prov| embeddings::reindex_all_embeddings(&db_ref, &prov, &org_ref.reindex_cancel));
                let mut st = org_ref.reindex_status.lock().unwrap_or_else(|e| e.into_inner());
                match outcome {
                    Ok(rep) => {
                        *st = json!({
                            "running": false,
                            "projectsIndexed": rep.projects_indexed,
                            "meetingsIndexed": rep.meetings_indexed,
                            "cancelled": rep.cancelled,
                            "cacheKey": rep.cache_key,
                            "error": null
                        });
                    }
                    Err(_) => {
                        *st = json!({
                            "running": false,
                            "projectsIndexed": 0,
                            "meetingsIndexed": 0,
                            "cancelled": false,
                            "error": "Reindex failed. Verify the embedding model and try again."
                        });
                    }
                }
                db_ref.bump();
            });
        }
        "embedding_reindex_cancel" => {
            let org = app.state::<Arc<OrgRuntime>>();
            org.reindex_cancel.store(true, Ordering::Release);
        }
        "minimize" => app
            .get_webview_window("main")
            .ok_or_else(|| policy::notice("Main window unavailable."))?
            .minimize()?,
        "quit" => {
            ensure!(!rt.active());
            rt.interrupt();
            queue::release_warm_worker(&rt);
            if let Some(monitor) = app.try_state::<Arc<DeviceMonitor>>() {
                monitor.shutdown();
            }
            app.exit(0);
        }
        _ => anyhow::bail!("Unsupported action"),
    }
    Ok(Value::Null)
}

#[tauri::command]
async fn dispatch(app: AppHandle, action: String, args: Value) -> Result<Value, String> {
    let msg = match action.as_str() {
        "start" | "test" => {
            "Unable to start. Refresh devices, check permissions and disk space, then retry."
        }
        "save" => {
            "Settings could not be saved. Check shortcut conflicts, language and startup permissions."
        }
        "copy" => "Private clipboard access failed. Nothing was sent.",
        "switch" => "Unable to switch. Refresh devices and check the recording status.",
        "export" => "Choose a new filename in a private local folder.",
        "root" => "Choose a writable local folder outside source control and synced folders.",
        "enqueue" => "Audio is missing or this recording is already queued.",
        "folder" | "today" | "open_root" => {
            "Folder unavailable. Check the original location and reconnect storage."
        }
        _ => "Action unavailable. Check recording state and local storage, then retry.",
    };
    tauri::async_runtime::spawn_blocking(move || inner(&app, &action, args))
        .await
        .map_err(|_| msg.to_string())?
        .map_err(|err| policy::public_message(&err, msg))
}

fn main() {
    // Isolated WebDriver profiles must never target the user's running app.
    let mut builder = tauri::Builder::default();
    if std::env::var_os("MEETING_ASSISTANT_SMOKE").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)));
    }
    let app = builder
        .plugin(tauri_plugin_autostart::Builder::new().build())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![dispatch])
        .setup(|app| {
            let root = if let Some(test_root) = std::env::var_os("MEETING_ASSISTANT_SMOKE") {
                let profile = std::path::PathBuf::from(test_root).canonicalize()?;
                if profile.parent() != Some(std::env::temp_dir().canonicalize()?.as_path())
                    || !profile
                        .file_name()
                        .is_some_and(|v| v.to_string_lossy().starts_with("meeting-ui-"))
                {
                    return Err("Invalid test profile".into());
                }
                let scratch = profile.join("TestData");
                fs::create_dir_all(&scratch)?;
                if scratch.canonicalize()?.parent() != Some(profile.as_path()) {
                    return Err("Invalid test data folder".into());
                }
                scratch
            } else {
                app.path().local_data_dir()?.join("MeetingAssistant")
            };
            let db = Arc::new(Library::open(root)?);
            db.recover()?;
            let _ = organization::reconcile_startup(&db);
            let rt = Arc::new(Runtime::default());
            let org_rt_state = Arc::new(OrgRuntime::new());
            let _ = RT.set(rt.clone());
            app.manage(db.clone());
            app.manage(rt.clone());
            app.manage(org_rt_state);
            let monitor_app = app.handle().clone();
            let monitor = Arc::new(device_monitor::DeviceMonitor::start(
                Arc::new(device_monitor::WasapiBackend),
                Arc::new(move |snap| {
                    let _ = monitor_app.emit("devices-changed", snap);
                }),
            ));
            let _ = MONITOR.set(monitor.clone());
            app.manage(monitor);
            let win = app
                .get_webview_window("main")
                .ok_or("Main window unavailable")?;
            let hwnd = HWND(win.hwnd()?.0);
            unsafe {
                WTSRegisterSessionNotification(hwnd, 0)?;
                SetWindowSubclass(hwnd, Some(power), 1, 0).ok()?;
            }
            if let Err(err) = hotkeys(app.handle(), &db.settings()) {
                *control_lock(&rt.notice) =
                    policy::public_message(&err, "Shortcut conflict. Check Settings.");
            }
            let open = MenuItem::with_id(app, "open", "Open DeskScribe", true, None::<&str>)?;
            let toggle = MenuItem::with_id(app, "toggle", "Start or stop", true, None::<&str>)?;
            let pause = MenuItem::with_id(app, "pause", "Pause or resume", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &toggle, &pause, &quit])?;
            TrayIconBuilder::with_id("recorder")
                .icon(
                    app.default_window_icon()
                        .ok_or("Window icon unavailable")?
                        .clone(),
                )
                .tooltip("DeskScribe · Idle")
                .menu(&menu)
                .on_menu_event(|app, e| match e.id().as_ref() {
                    "toggle" => handle_shortcut(app, 0),
                    "pause" => handle_shortcut(app, 1),
                    "quit" => {
                        show(app);
                        let _ = app.emit("request-close", ());
                    }
                    _ => show(app),
                })
                .build(app)?;
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let mut prior = String::new();
                let mut prior_mode = String::new();
                let mut last_warning = String::new();
                loop {
                    std::thread::sleep(Duration::from_millis(650));
                    let rt = handle.state::<Arc<Runtime>>();
                    let s = control_lock(&rt.recorder).snapshot();
                    if prior_mode != s.mode {
                        if let Some(tray) = handle.tray_by_id("recorder") {
                            if policy::background_on_close(&s.mode, s.id) {
                                let _ = tray.set_icon(Some(session_icon(s.mode == "paused")));
                            } else if let Some(icon) = handle.default_window_icon() {
                                let _ = tray.set_icon(Some(icon.clone()));
                            }
                        }
                        prior_mode = s.mode.clone();
                    }
                    let title = if s.mode.is_empty() {
                        "DeskScribe".to_string()
                    } else {
                        format!(
                            "DeskScribe · {} {:02}:{:02}",
                            s.mode,
                            s.ms / 60000,
                            s.ms / 1000 % 60
                        )
                    };
                    if title != prior {
                        if let Some(t) = handle.tray_by_id("recorder") {
                            let _ = t.set_tooltip(Some(&title));
                        }
                        if let Some(w) = handle.get_webview_window("main") {
                            let _ = w.set_title(&title);
                        }
                        prior = title;
                    }
                    if s.warning != last_warning {
                        if !s.warning.is_empty() {
                            if let Some(w) = handle.get_webview_window("main") {
                                if !w.is_visible().unwrap_or(true) {
                                    let _ = w.show();
                                }
                                let _ = w.request_user_attention(Some(
                                    tauri::UserAttentionType::Critical,
                                ));
                            }
                        }
                        last_warning = s.warning;
                    }
                }
            });
            let (catalog, runtime) = (db.clone(), rt.clone());
            std::thread::spawn(move || {
                loop {
                    {
                        let _preferences = control_lock(&runtime.preferences);
                        if !runtime.active()
                            && retention::maintain(
                                &catalog,
                                &catalog.settings(),
                                chrono::Utc::now(),
                            )
                            .is_err()
                        {
                            *control_lock(&runtime.notice) = retention::INCOMPLETE.into();
                        }
                    }
                    std::thread::sleep(Duration::from_secs(60));
                }
            });
            let org_shutdown = Arc::new(AtomicBool::new(false));
            let org_preempt = Arc::new(AtomicBool::new(false));
            app.manage(org_shutdown.clone());
            let (org_db, org_rt, org_preempt_watch, org_shutdown_watch) = (
                db.clone(),
                rt.clone(),
                org_preempt.clone(),
                org_shutdown.clone(),
            );
            std::thread::spawn(move || {
                while !org_shutdown_watch.load(Ordering::Acquire) {
                    let busy = org_rt.active() || control_lock(&org_rt.worker).is_some();
                    org_preempt_watch.store(busy, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let org_shutdown_worker = org_shutdown.clone();
            let org_coord_worker = app.state::<Arc<OrgRuntime>>().coordinator.clone();
            let engine = Arc::new(DesktopSuggestionEngine::new(org_db.clone()));
            std::thread::spawn(move || {
                project_jobs::run_org_worker_loop(
                    org_db,
                    org_coord_worker,
                    engine,
                    org_preempt,
                    org_shutdown_worker,
                    project_jobs::ALGO_VERSION.to_string(),
                    Thresholds::default(),
                );
            });
            tauri::async_runtime::spawn(queue::process(db, rt));
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                // Use native state even before the next webview poll.
                if let Some(rt) = window.try_state::<Arc<Runtime>>() {
                    let s = control_lock(&rt.recorder).snapshot();
                    if policy::background_on_close(&s.mode, s.id) && window.hide().is_ok() {
                        let _ = window.emit("recording-background", ());
                        return;
                    }
                }
                let _ = window.emit("request-close", ());
            }
        })
        .build(tauri::generate_context!())
        .expect("MeetingAssistant startup failed");
    app.run(|handle, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            handle.state::<Arc<Runtime>>().interrupt();
            if let Some(org_stop) = handle.try_state::<Arc<AtomicBool>>() {
                org_stop.store(true, Ordering::Release);
            }
            if let Some(monitor) = handle.try_state::<Arc<DeviceMonitor>>() {
                monitor.shutdown();
            }
        }
    });
}
