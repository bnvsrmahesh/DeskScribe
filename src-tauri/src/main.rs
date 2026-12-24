#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use anyhow::{Result, ensure};
use meeting_assistant::{
    audio::Command,
    classification::{LexicalSuggestionEngine, Thresholds},
    control_lock,
    device_monitor::{self, DeviceMonitor},
    devices,
    library::{Library, atomic, render, valid_root},
    models, policy, project_jobs,
    queue::{self, Runtime},
    retention,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::{
        Arc, OnceLock,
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
            record.start(db.inner().clone(), actual, action == "test")?;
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
            let rt = Arc::new(Runtime::default());
            let _ = RT.set(rt.clone());
            app.manage(db.clone());
            app.manage(rt.clone());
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
            let open = MenuItem::with_id(app, "open", "Open MeetingAssistant", true, None::<&str>)?;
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
                .tooltip("MeetingAssistant · Idle")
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
                        "MeetingAssistant".to_string()
                    } else {
                        format!(
                            "MeetingAssistant · {} {:02}:{:02}",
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
            std::thread::spawn(move || {
                project_jobs::run_org_worker_loop(
                    org_db,
                    Arc::new(LexicalSuggestionEngine),
                    org_preempt,
                    org_shutdown_worker,
                    "lexical-only".to_string(),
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
