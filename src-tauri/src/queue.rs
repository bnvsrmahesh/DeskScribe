use crate::{
    audio::Recorder,
    jobs,
    library::{JobChunk, Library},
    models::{VAD_MODEL, model, verify},
};
use crate::{
    control_lock,
    policy::{notice, public_message},
};
use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

pub const WARM_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(PartialEq, Eq, Clone, Debug)]
struct WarmKey {
    gpu: bool,
    model_id: String,
    vad_id: String,
    models_dir: String,
}

pub struct WarmWorker {
    child: Child,
    send: BufWriter<ChildStdin>,
    recv: BufReader<ChildStdout>,
    key: WarmKey,
    last_used: Instant,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageInfo {
    pub stage: String,
    pub recording_ms: u64,
    pub completed_recording_ms: u64,
    pub session_completed_ms: u64,
    pub speech_ms: u64,
    pub decoded_ms: u64,
    pub elapsed_ms: u64,
    pub model: String,
    pub backend: String,
    pub vad_fallback: bool,
}

#[derive(Default)]
pub struct Runtime {
    pub preferences: Mutex<()>,
    pub recorder: Mutex<Recorder>,
    pub transfer: Mutex<String>,
    pub notice: Mutex<String>,
    pub worker: Mutex<Option<Child>>,
    pub warm_worker: Mutex<Option<WarmWorker>>,
    pub gpu_failures: AtomicU32,
    pub processor: Mutex<String>,
    pub stage: Mutex<StageInfo>,
    interrupted: AtomicBool,
}

impl Runtime {
    pub fn active(&self) -> bool {
        control_lock(&self.recorder).active()
    }
    fn interrupted(&self, cfg: &Value) -> bool {
        self.interrupted.load(Ordering::Acquire) || !can_transcribe(self.active(), cfg)
    }
    pub fn interrupt(&self) {
        self.interrupted.store(true, Ordering::Release);
        if let Some(p) = control_lock(&self.worker).as_mut() {
            let _ = p.kill();
        }
        if let Some(mut w) = control_lock(&self.warm_worker).take() {
            let _ = w.child.kill();
            let _ = w.child.wait();
        }
    }
    fn set_stage(&self, stage: &str) {
        control_lock(&self.stage).stage = stage.into();
    }
}

fn can_transcribe(recording: bool, cfg: &Value) -> bool {
    !recording || cfg["background"] == true
}

pub async fn process(db: Arc<Library>, rt: Arc<Runtime>) {
    loop {
        tokio::time::sleep(Duration::from_millis(900)).await;
        let expired = {
            let mut guard = control_lock(&rt.warm_worker);
            if guard
                .as_ref()
                .is_some_and(|w| w.last_used.elapsed() >= WARM_IDLE_TIMEOUT)
            {
                guard.take()
            } else {
                None
            }
        };
        if let Some(w) = expired {
            let _ = tokio::task::spawn_blocking(move || shutdown_warm_worker(w)).await;
        }
        rt.interrupted.store(false, Ordering::Release);
        let cfg = db.settings();
        if rt.interrupted(&cfg) {
            continue;
        }
        let Ok(m) = model(cfg["model"].as_str().unwrap_or("small")) else {
            continue;
        };
        if !db.home.join("Models").join(m.file()).is_file() {
            continue;
        }
        let Ok(Some(id)) = db.claim() else { continue };
        let (library, runtime, settings) = (db.clone(), rt.clone(), cfg.clone());
        let outcome =
            tokio::task::spawn_blocking(move || transcribe(&library, &runtime, id, &settings))
                .await;
        if !matches!(outcome, Ok(Ok(()))) {
            let fallback =
                "Transcription stopped. Check the selected model and available memory, then retry.";
            let result = if rt.interrupted(&cfg) {
                db.requeue(id)
            } else {
                let reason = match outcome {
                    Ok(Err(e)) => public_message(&e, fallback),
                    _ => fallback.into(),
                };
                db.fail_job(id, &reason)
            };
            if result.is_err() {
                *control_lock(&rt.notice) =
                    "Unable to update the queue. Check storage and restart.".into();
            }
        }
        cleanup(&rt);
        control_lock(&rt.processor).clear();
        *control_lock(&rt.stage) = StageInfo::default();
    }
}

pub fn release_warm_worker(rt: &Runtime) {
    let warm = control_lock(&rt.warm_worker).take();
    if let Some(w) = warm {
        shutdown_warm_worker(w);
    }
}

fn shutdown_warm_worker(mut w: WarmWorker) {
    let _ = w.send.flush();
    drop(w.send);
    drop(w.recv);
    for _ in 0..20 {
        if let Ok(Some(_)) = w.child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = w.child.kill();
    let _ = w.child.wait();
}

fn cleanup(rt: &Runtime) {
    let child = control_lock(&rt.worker).take();
    if let Some(mut child) = child {
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub fn gpu_available() -> bool {
    std::env::current_exe().is_ok_and(|p| p.with_file_name("worker-gpu.exe").is_file())
        && std::env::var_os("SystemRoot").is_some_and(|p| {
            std::path::PathBuf::from(p)
                .join("System32/vulkan-1.dll")
                .is_file()
        })
}

fn with_fallback<T>(
    rt: &Runtime,
    cfg: &Value,
    available: bool,
    mut run: impl FnMut(bool) -> Result<T>,
) -> Result<T> {
    let gpu = available && cfg["gpu"] != false;
    if gpu {
        let label = "GPU (Vulkan)".to_string();
        *control_lock(&rt.processor) = label.clone();
        control_lock(&rt.stage).backend = label;
        let result = run(true);
        if result.is_ok() {
            rt.gpu_failures.store(0, Ordering::Relaxed);
            return result;
        }
        if rt.interrupted(cfg) {
            return result;
        }
        rt.gpu_failures.fetch_add(1, Ordering::Relaxed);
        cleanup(rt);
    }
    ensure!(!rt.interrupted(cfg));
    let label = if gpu {
        "CPU (GPU unavailable)"
    } else {
        "CPU"
    }
    .to_string();
    *control_lock(&rt.processor) = label.clone();
    control_lock(&rt.stage).backend = label;
    run(false)
}

fn finish_transcription_job(db: &Library, id: i64, result: &Value) -> Result<()> {
    if !crate::library::has_speech_text(result)
        && db
            .segments(id, false)
            .ok()
            .is_some_and(|prev| crate::library::has_speech_text(&prev))
    {
        let _ = db.checkpoint(id, 1, None);
        anyhow::bail!(notice(
            "Retranscription returned no speech. Kept the existing transcript; check language, model, or audio settings."
        ));
    }
    db.publish(id, result, false).map_err(|e| {
        anyhow::anyhow!(public_message(
            &e,
            "Unable to save the transcript. Check disk space and folder access.",
        ))
    })
}

fn transcribe(db: &Library, rt: &Runtime, id: i64, cfg: &Value) -> Result<()> {
    rt.set_stage("Analyzing audio");
    let result = with_fallback(rt, cfg, gpu_available(), |gpu| {
        recognize(db, rt, id, cfg, gpu)
    })?;
    rt.set_stage("Saving results");
    finish_transcription_job(db, id, &result)
}

fn take_matching_warm_worker(rt: &Runtime, key: &WarmKey, allow_warm: bool) -> Option<WarmWorker> {
    let existing = {
        let mut guard = control_lock(&rt.warm_worker);
        if allow_warm && guard.as_ref().is_some_and(|w| w.key == *key) {
            guard.take()
        } else {
            None
        }
    };
    if let Some(mut w) = existing {
        if matches!(w.child.try_wait(), Ok(None)) {
            return Some(w);
        }
        let _ = w.child.wait();
    }
    None
}

fn spawn_warm_worker(
    rt: &Runtime,
    cfg: &Value,
    key: &WarmKey,
) -> Result<(BufWriter<ChildStdin>, BufReader<ChildStdout>)> {
    release_warm_worker(rt);
    rt.set_stage("Loading model");
    let name = if key.gpu {
        "worker-gpu.exe"
    } else {
        "worker.exe"
    };
    let mut child = Command::new(std::env::current_exe()?.with_file_name(name))
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            notice("Cannot start worker.exe. Check the installation and runtime files, then retry.")
        })?;
    let mut send = BufWriter::new(
        child
            .stdin
            .take()
            .ok_or_else(|| notice("Transcription worker input unavailable."))?,
    );
    let mut recv = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(|| notice("Transcription worker output unavailable."))?,
    );
    *control_lock(&rt.worker) = Some(child);

    let init_res: Result<()> = (|| {
        writeln!(
            send,
            "{}",
            json!({
                "models": &key.models_dir,
                "id": &key.model_id,
                "vadId": &key.vad_id,
                "threads": cfg["threads"],
                "multiJob": true,
            })
        )?;
        send.flush()?;
        let mut ready_line = String::new();
        ensure!(
            recv.read_line(&mut ready_line)? > 0 && ready_line.ends_with('\n'),
            notice("Transcription worker failed to initialize. Check the model and retry.")
        );
        let ready: Value = serde_json::from_str(&ready_line)?;
        ensure!(
            ready["ready"] == true,
            notice("Transcription worker did not become ready. Check the model and retry.")
        );
        Ok(())
    })();

    if let Err(err) = init_res {
        cleanup(rt);
        return Err(err);
    }
    Ok((send, recv))
}

fn recognize(db: &Library, rt: &Runtime, id: i64, cfg: &Value, gpu: bool) -> Result<Value> {
    ensure!(!rt.interrupted(cfg));
    let m = model(cfg["model"].as_str().unwrap_or("small"))?;
    let models_dir = db.home.join("Models");
    let key = WarmKey {
        gpu,
        model_id: m.id.to_string(),
        vad_id: VAD_MODEL.id.to_string(),
        models_dir: models_dir.to_string_lossy().into_owned(),
    };
    let allow_warm = cfg["warmWorker"] != false;
    let (mut send, mut recv) = match take_matching_warm_worker(rt, &key, allow_warm) {
        Some(w) => {
            *control_lock(&rt.worker) = Some(w.child);
            (w.send, w.recv)
        }
        None => spawn_warm_worker(rt, cfg, &key)?,
    };

    let job_res: Result<Value> = (|| {
        let result = run_chunks(db, rt, id, cfg, &mut send, &mut recv)?;
        send.flush()?;
        let mut done_line = String::new();
        ensure!(
            recv.read_line(&mut done_line)? > 0 && done_line.ends_with('\n'),
            notice("Transcription worker stopped before completing the job.")
        );
        let done_val: Value = serde_json::from_str(&done_line)?;
        ensure!(
            done_val["jobDone"] == true,
            notice("Transcription worker did not confirm job completion.")
        );
        Ok(result)
    })();

    let result = match job_res {
        Ok(v) => v,
        Err(err) => {
            cleanup(rt);
            return Err(err);
        }
    };

    // Wait without holding the mutex during worker shutdown or warm re-parking.
    let mut child = control_lock(&rt.worker)
        .take()
        .ok_or_else(|| notice("Transcription worker is unavailable."))?;
    if rt.interrupted(cfg) {
        let _ = child.kill();
        let _ = child.wait();
        anyhow::bail!(notice("Transcription interrupted."));
    }
    if allow_warm {
        *control_lock(&rt.warm_worker) = Some(WarmWorker {
            child,
            send,
            recv,
            key,
            last_used: Instant::now(),
        });
    } else {
        let _ = send.flush();
        drop(send);
        drop(recv);
        ensure!(
            child.wait()?.success(),
            notice("Transcription worker failed. Check the model and retry.")
        );
    }
    Ok(result)
}

const CHUNK: u64 = 64000 * 28;
const PRE_ROLL: u64 = 64000 * 2;
const LOOKAHEAD: u64 = 64000 * 2;

fn vad_tag_for_state(state: &str) -> &[u8] {
    match state {
        "silero" => VAD_MODEL.hash.as_bytes(),
        "fallback" => b"vad:fallback",
        _ => b"vad:off",
    }
}

fn update_context_from_segments(
    context: &mut [String; 2],
    last_end_ms: &mut [u64; 2],
    segments: &[Value],
) {
    for seg in segments {
        let Some(ch) = seg["source"].as_u64().filter(|&s| s < 2) else {
            continue;
        };
        if seg["uncertain"] == true {
            continue;
        }
        if let Some(text) = seg["text"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
            context[ch as usize] = text.to_string();
            let seg_end = seg["end"]
                .as_u64()
                .or_else(|| seg["ms"].as_u64())
                .unwrap_or(0);
            last_end_ms[ch as usize] = last_end_ms[ch as usize].max(seg_end);
        }
    }
}

fn extract_checkpoint_chunk(
    content: &str,
    context: &mut [String; 2],
    last_end_ms: &mut [u64; 2],
) -> Result<Vec<Value>> {
    let parsed: Value = serde_json::from_str(content)?;
    if let Some(arr) = parsed.as_array() {
        update_context_from_segments(context, last_end_ms, arr);
        return Ok(arr.clone());
    }
    let segments: Vec<Value> = serde_json::from_value(parsed["segments"].clone())?;
    if let Some(ctx) = parsed["context"].as_array() {
        for ch in 0..2 {
            if let Some(s) = ctx.get(ch).and_then(Value::as_str) {
                context[ch] = s.to_string();
            }
        }
        if let Some(ends) = parsed["lastEndMs"].as_array() {
            for ch in 0..2 {
                if let Some(e) = ends.get(ch).and_then(Value::as_u64) {
                    last_end_ms[ch] = e;
                }
            }
        } else {
            for seg in &segments {
                if let Some(ch) = seg["source"].as_u64().filter(|&s| s < 2) {
                    let seg_end = seg["end"].as_u64().or_else(|| seg["ms"].as_u64()).unwrap_or(0);
                    last_end_ms[ch as usize] = last_end_ms[ch as usize].max(seg_end);
                }
            }
        }
    } else {
        update_context_from_segments(context, last_end_ms, &segments);
    }
    Ok(segments)
}

fn expected_vad_state_for(db: &Library, skip_silence: bool) -> &'static str {
    let vad_path = db.home.join("Models").join(VAD_MODEL.file());
    if !skip_silence {
        "disabled"
    } else if vad_path.is_file() && verify(&vad_path, &VAD_MODEL).unwrap_or(false) {
        "silero"
    } else {
        "fallback"
    }
}

fn run_chunks(
    db: &Library,
    rt: &Runtime,
    id: i64,
    cfg: &Value,
    send: impl Write,
    recv: impl BufRead,
) -> Result<Value> {
    let skip_silence = cfg["skipSilence"] != false;
    let expected_vad_state = expected_vad_state_for(db, skip_silence);
    run_chunks_with_vad_state(db, rt, id, cfg, send, recv, expected_vad_state)
}

fn run_chunks_with_vad_state(
    db: &Library,
    rt: &Runtime,
    id: i64,
    cfg: &Value,
    mut send: impl Write,
    mut recv: impl BufRead,
    expected_vad_state: &'static str,
) -> Result<Value> {
    // FILE_SHARE_READ keeps the recording immutable while we validate and process it.
    const UNAVAILABLE: &str =
        "Audio unavailable. Check the recording folder and reconnect storage before retrying.";
    let mut audio = std::fs::File::options()
        .read(true)
        .share_mode(1)
        .open(db.dir(id)?.join("Audio.wav"))
        .map_err(|_| notice(UNAVAILABLE))?;
    let meta = audio.metadata()?;
    let len = meta.len().saturating_sub(44);
    const INVALID: &str = "Audio format is invalid. Check the original WAV before retrying.";
    ensure!(len > 0 && len % 4 == 0, notice(INVALID));
    let mut head = [0; 44];
    audio.read_exact(&mut head)?;
    ensure!(
        len < u32::MAX as u64 - 36 && head == crate::timeline::header(len as u32),
        notice(INVALID)
    );

    let started_at = Instant::now();
    let m = model(cfg["model"].as_str().unwrap_or("small"))?;
    let (profile, resolved_lang) = crate::profiles::reconcile_profile_and_language(
        cfg["recognitionProfile"].as_str(),
        cfg["language"].as_str().unwrap_or("en"),
    );
    let recognition_profile = profile.as_str();
    let language = resolved_lang;
    let quality = cfg["quality"].as_str().unwrap_or("balanced");
    let skip_silence = cfg["skipSilence"] != false;
    let dedupe_echo = cfg["dedupeEcho"] != false;
    let highlight_uncertain = cfg["highlightUncertain"] != false;
    let adaptive_nr = cfg["adaptiveNoiseReduction"].as_str().unwrap_or("auto");
    let auto_gain = cfg["autoGain"].as_str().unwrap_or("auto");
    let vocab_profile = cfg["vocabularyProfile"].as_str().unwrap_or("general");
    let vocab_enabled = cfg["vocabularyEnabled"] != false;
    let remember_corrections = cfg["rememberCorrections"] == true;
    let disable_vocab = db
        .job_options(id)
        .ok()
        .is_some_and(|o| o["disableVocab"] == true);
    let mut custom_vocab: Vec<String> = if vocab_enabled && !disable_vocab {
        cfg["vocabulary"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if !disable_vocab {
        if let Ok(conn) = db.db.lock() {
            let explicit_pid: Option<i64> = conn
                .query_row(
                    "SELECT primary_project_id FROM meeting_organization
                     WHERE meeting_id = ?1 AND assignment_source = 'manual' AND project_locked = 1
                       AND primary_project_id IS NOT NULL",
                    [id],
                    |r| r.get(0),
                )
                .ok();
            if let Some(pid) = explicit_pid {
                if let Ok(project_hints) = crate::projects::whisper_hints_for_project(&conn, pid) {
                    custom_vocab.extend(project_hints);
                }
            }
        }
    }
    let corrections: Vec<String> = if remember_corrections && !disable_vocab {
        cfg["corrections"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|item| {
                        item["preferred"]
                            .as_str()
                            .or_else(|| item["to"].as_str())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let vocab = crate::profiles::build_active_hints(
        vocab_profile,
        &custom_vocab,
        vocab_enabled,
        &corrections,
        remember_corrections,
        disable_vocab,
        40,
    );

    let expected_vad_tag = vad_tag_for_state(expected_vad_state);
    if expected_vad_state == "fallback" {
        *control_lock(&rt.notice) =
            "Speech detector unavailable; using amplitude fallback.".into();
    }

    let total_ms = len / 64;
    {
        let mut s = control_lock(&rt.stage);
        s.recording_ms = total_ms;
        s.model = m.id.into();
        s.vad_fallback = expected_vad_state == "fallback";
    }

    let modified = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let vocab_json = serde_json::to_string(&vocab)?;
    // Bind each result to its precise input, position, profile, preprocessing and inference format.
    let base_fingerprint = Sha256::new()
        .chain_update(b"chunk-v3")
        .chain_update(m.hash)
        .chain_update(recognition_profile)
        .chain_update(language)
        .chain_update(quality)
        .chain_update(adaptive_nr)
        .chain_update(auto_gain)
        .chain_update(vocab_profile)
        .chain_update([
            u8::from(skip_silence),
            u8::from(dedupe_echo),
            u8::from(disable_vocab),
            u8::from(vocab_enabled),
            u8::from(remember_corrections),
        ])
        .chain_update(&vocab_json)
        .chain_update(len.to_le_bytes())
        .chain_update(modified.to_le_bytes());

    let chunk_digest = |vad_tag: &[u8], end: u64, bytes: &[u8], response: &str| {
        base_fingerprint
            .clone()
            .chain_update(vad_tag)
            .chain_update(end.to_le_bytes())
            .chain_update(bytes)
            .chain_update(response)
            .finalize()
            .to_vec()
    };

    let mut done = 0;
    let mut result: Vec<Value> = vec![];
    let mut last_context = [String::new(), String::new()];
    let mut last_end_ms = [0u64, 0u64];
    for chunk in db.chunks(id)? {
        ensure!(!rt.interrupted(cfg));
        let n = (len - done).min(CHUNK);
        let mut bytes = vec![0; n as usize];
        audio.read_exact(&mut bytes)?;
        if n == 0
            || chunk.done != done + n
            || chunk.digest != chunk_digest(expected_vad_tag, chunk.done, &bytes, &chunk.content)
        {
            db.checkpoint(id, len, None)?;
            done = 0;
            result.clear();
            last_context = [String::new(), String::new()];
            last_end_ms = [0u64, 0u64];
            audio.seek(SeekFrom::Start(44))?;
            break;
        }
        let saved = extract_checkpoint_chunk(&chunk.content, &mut last_context, &mut last_end_ms)?;
        jobs::dedupe_boundary_into(&mut result, saved);
        done = chunk.done;
    }
    ensure!(!rt.interrupted(cfg));
    let session_start_ms = done / 64;
    {
        let mut st = control_lock(&rt.stage);
        st.completed_recording_ms = session_start_ms;
        st.session_completed_ms = 0;
    }

    writeln!(
        send,
        "{}",
        json!({
            "models": db.home.join("Models"),
            "id": m.id,
            "vadId": VAD_MODEL.id,
            "threads": cfg["threads"],
            "recognitionProfile": recognition_profile,
            "language": language,
            "quality": quality,
            "skipSilence": skip_silence,
            "suppressNst": true,
            "dedupeEcho": dedupe_echo,
            "highlightUncertain": highlight_uncertain,
            "adaptiveNoiseReduction": adaptive_nr,
            "autoGain": auto_gain,
            "vocab": vocab,
            "disableVocab": disable_vocab,
            "framed": true,
            "structured": true,
            "offsetMs": done / 64,
            "initialContext": last_context,
            "initialContextEndMs": last_end_ms
        })
    )?;

    while done < len {
        ensure!(!rt.interrupted(cfg));
        rt.set_stage(if skip_silence {
            "Detecting speech & transcribing"
        } else {
            "Transcribing"
        });
        let n = (len - done).min(CHUNK);
        let mut core_buf = vec![0; n as usize];
        audio.seek(SeekFrom::Start(44 + done))?;
        audio.read_exact(&mut core_buf)?;

        let read_start = done.saturating_sub(PRE_ROLL);
        let read_end = (done + n + LOOKAHEAD).min(len);
        let send_len = (read_end - read_start) as u32;
        let pre_roll_ms = ((done - read_start) / 64) as u32;
        let valid_ms = ((done + n - read_start) / 64) as u32;

        let mut payload = vec![0; send_len as usize];
        audio.seek(SeekFrom::Start(44 + read_start))?;
        audio.read_exact(&mut payload)?;

        send.write_all(&send_len.to_le_bytes())?;
        send.write_all(&pre_roll_ms.to_le_bytes())?;
        send.write_all(&valid_ms.to_le_bytes())?;
        send.write_all(&payload)?;
        send.flush()?;

        let mut response = String::new();
        ensure!(
            recv.read_line(&mut response)? > 0 && response.ends_with('\n'),
            notice(
                "Worker stopped unexpectedly. Check memory and reinstall the selected model if this repeats."
            )
        );
        let parsed: Value = serde_json::from_str(&response)?;
        let worker_vad_fallback = !parsed.is_array()
            && (parsed["stats"]["vadState"] == "fallback"
                || parsed["stats"]["vadFallback"] == true);
        let lines: Vec<Value> = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else {
            let stats = &parsed["stats"];
            let mut st = control_lock(&rt.stage);
            st.speech_ms += stats["speechMs"].as_u64().unwrap_or(0);
            st.decoded_ms += stats["decodedMs"].as_u64().unwrap_or(0);
            st.elapsed_ms = started_at.elapsed().as_millis() as u64;
            if worker_vad_fallback {
                st.vad_fallback = true;
            }
            serde_json::from_value(parsed["segments"].clone())?
        };
        if worker_vad_fallback && skip_silence {
            *control_lock(&rt.notice) =
                "Speech detector unavailable; using amplitude fallback.".into();
        }
        let chunk_vad_state = if !skip_silence {
            "disabled"
        } else if worker_vad_fallback || expected_vad_state == "fallback" {
            "fallback"
        } else {
            "silero"
        };
        let chunk_vad_tag = vad_tag_for_state(chunk_vad_state);

        let until = (done + n) / 64;
        let max_end = read_end / 64;
        for line in &lines {
            let start = line["ms"]
                .as_u64()
                .ok_or_else(|| notice("Invalid worker timestamp."))?;
            ensure!(
                (done / 64..until).contains(&start)
                    && line["end"]
                        .as_u64()
                        .is_some_and(|end| (start..=max_end).contains(&end)),
                notice("Unexpected timestamps. Check the worker installation and retry.")
            );
        }

        if let Some(ctx) = (!parsed.is_array())
            .then(|| parsed["context"].as_array())
            .flatten()
        {
            for ch in 0..2 {
                if let Some(s) = ctx.get(ch).and_then(Value::as_str) {
                    last_context[ch] = s.to_string();
                }
            }
            if let Some(ends) = parsed["lastEndMs"].as_array() {
                for ch in 0..2 {
                    if let Some(e) = ends.get(ch).and_then(Value::as_u64) {
                        last_end_ms[ch] = e;
                    }
                }
            } else {
                for seg in &lines {
                    if let Some(ch) = seg["source"].as_u64().filter(|&s| s < 2) {
                        let seg_end = seg["end"].as_u64().or_else(|| seg["ms"].as_u64()).unwrap_or(0);
                        last_end_ms[ch as usize] = last_end_ms[ch as usize].max(seg_end);
                    }
                }
            }
        } else {
            update_context_from_segments(&mut last_context, &mut last_end_ms, &lines);
        }

        let stored_json = serde_json::to_string(&json!({
            "v": 2,
            "segments": lines,
            "context": last_context,
            "lastEndMs": last_end_ms,
            "vadState": chunk_vad_state
        }))?;
        jobs::dedupe_boundary_into(&mut result, lines);
        let end = done + n;
        db.checkpoint(
            id,
            len,
            Some(JobChunk {
                done: end,
                digest: chunk_digest(chunk_vad_tag, end, &core_buf, &stored_json),
                content: stored_json,
            }),
        )?;
        done = end;
        {
            let mut st = control_lock(&rt.stage);
            st.completed_recording_ms = end / 64;
            st.session_completed_ms = (end / 64).saturating_sub(session_start_ms);
        }
    }
    send.write_all(&0u32.to_le_bytes())?;
    send.flush()?;
    let (observed_speech_ms, observed_vad_fallback) = {
        let mut st = control_lock(&rt.stage);
        st.completed_recording_ms = total_ms;
        st.session_completed_ms = total_ms.saturating_sub(session_start_ms);
        (st.speech_ms, st.vad_fallback)
    };
    rt.set_stage("Combining transcript");
    let mut cleaned = jobs::clean_segments(result);
    if dedupe_echo {
        jobs::merge(&mut cleaned);
    } else {
        cleaned.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));
    }
    let final_lines = jobs::merge_paragraphs(cleaned);
    if observed_speech_ms >= 2500 && final_lines.is_empty() && !observed_vad_fallback {
        let _ = db.warn(
            id,
            "Speech was detected, but recognition returned no text. Check language or audio quality.",
        );
    }
    Ok(Value::Array(final_lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::segment;
    #[test]
    fn gpu_acceleration_is_optional_and_falls_back_once() {
        let mut tried = vec![];
        let rt = Runtime::default();
        let value = with_fallback(&rt, &json!({}), true, |gpu| {
            tried.push(gpu);
            ensure!(!gpu);
            Ok(7)
        })
        .unwrap();
        assert_eq!(tried, [true, false]);
        assert_eq!(value, 7);
        for (settings, available) in [(json!({"gpu":false}), true), (json!({}), false)] {
            assert!(!with_fallback(&rt, &settings, available, Ok).unwrap());
        }
        let mut calls = 0;
        let interrupted: Result<()> = with_fallback(&rt, &json!({}), true, |_| {
            calls += 1;
            rt.interrupt();
            anyhow::bail!("stop")
        });
        assert!(interrupted.is_err());
        assert_eq!(calls, 1);
    }

    fn fixture() -> (tempfile::TempDir, Library, i64) {
        let temp = tempfile::tempdir().unwrap();
        let db = Library::open(temp.path().into()).unwrap();
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let mut audio = crate::timeline::header(64000 * 60).to_vec();
        audio.resize(44 + 64000 * 56, 0);
        audio.resize(44 + 64000 * 60, 23);
        std::fs::write(db.dir(id).unwrap().join("Audio.wav"), audio).unwrap();
        db.finish(id, 60000, true).unwrap();
        assert_eq!(db.claim().unwrap(), Some(id));
        (temp, db, id)
    }

    fn interrupted(db: &Library, id: i64) {
        let replies = format!("{}\n[]\n[", json!([segment(0, 50, 90, "private")]));
        let result = run_chunks(
            db,
            &Runtime::default(),
            id,
            &json!({}),
            std::io::sink(),
            replies.as_bytes(),
        );
        assert!(result.is_err());
        let row = &db.list("").unwrap()[0];
        assert_eq!(row["processedMs"], 56000);
        assert_eq!(row["progress"], 93);
        assert!(db.list("private").unwrap().is_empty());
        assert!(db.segments(id, false).is_err());
        assert!(!db.dir(id).unwrap().join("Transcript.json").exists());
    }

    #[test]
    fn restart_skips_two_complete_chunks_including_silence_and_publishes_once() {
        let (temp, db, id) = fixture();
        interrupted(&db, id);
        drop(db);
        let db = Library::open(temp.path().into()).unwrap();
        db.recover().unwrap();
        assert_eq!(db.list("").unwrap()[0]["processedMs"], 56000);
        assert_eq!(db.claim().unwrap(), Some(id));
        let mut sent = Vec::new();
        let reply = format!("{}\n", json!([segment(1, 56050, 56100, "tail")]));
        let lines = run_chunks(
            &db,
            &Runtime::default(),
            id,
            &json!({"background":true}),
            &mut sent,
            reply.as_bytes(),
        )
        .unwrap();
        let mut split = sent.splitn(2, |&b| b == b'\n');
        let config: Value = serde_json::from_slice(split.next().unwrap()).unwrap();
        assert_eq!(config["offsetMs"], 56000);
        assert_eq!(config["framed"], true);
        let payload = split.next().unwrap();
        // 12-byte framed header (len + preRollMs + validMs) + 2s pre-roll + 4s tail + 4-byte EOF.
        assert_eq!(payload.len(), 12 + 64000 * 6 + 4);
        assert_eq!(u32::from_le_bytes(payload[4..8].try_into().unwrap()), 2000);
        assert_eq!(u32::from_le_bytes(payload[8..12].try_into().unwrap()), 6000);
        assert_eq!(payload[12 + 64000 * 2], 23);
        assert_eq!(
            lines,
            json!([
                segment(0, 50, 90, "private"),
                segment(1, 56050, 56100, "tail")
            ])
        );
        db.publish(id, &lines, false).unwrap();
        assert_eq!(db.list("private").unwrap()[0]["processedMs"], 0);
    }

    #[test]
    fn mismatched_audio_model_or_language_discards_incompatible_work() {
        for cfg in [
            json!({"model":"medium"}),
            json!({"language":"hi"}),
            json!({}),
        ] {
            let (_temp, db, id) = fixture();
            interrupted(&db, id);
            if cfg == json!({}) {
                let path = db.dir(id).unwrap().join("Audio.wav");
                let mut audio = std::fs::read(&path).unwrap();
                audio[50] = 17;
                std::fs::write(path, audio).unwrap();
            }
            db.requeue(id).unwrap();
            assert_eq!(db.list("").unwrap()[0]["progress"], 93);
            assert_eq!(db.claim().unwrap(), Some(id));
            let mut sent = Vec::new();
            assert!(run_chunks(&db, &Runtime::default(), id, &cfg, &mut sent, &b""[..]).is_err());
            let config: Value =
                serde_json::from_slice(sent.split(|&b| b == b'\n').next().unwrap()).unwrap();
            assert_eq!(config["offsetMs"], 0);
            let row = &db.list("").unwrap()[0];
            assert_eq!(row["processedMs"], 0);
            assert_eq!(row["progress"], 0);
        }
    }

    #[test]
    fn deletion_erases_unpublished_text_even_if_final_cleanup_is_interrupted() {
        let (_temp, db, id) = fixture();
        interrupted(&db, id);
        db.requeue(id).unwrap();
        db.db.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_commit BEFORE DELETE ON meetings BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
        assert!(db.delete(id, false, false).is_err());
        assert_eq!(db.list("").unwrap()[0]["processedMs"], 0);
    }

    #[test]
    fn legacy_jobs_without_a_saved_chunk_restart_at_zero() {
        let (_temp, db, id) = fixture();
        db.state(id, "working", 66).unwrap();
        db.recover().unwrap();
        assert_eq!(db.list("").unwrap()[0]["progress"], 0);
    }

    #[test]
    fn retry_rejects_worker_output_from_before_the_resume_point() {
        let (_temp, db, id) = fixture();
        interrupted(&db, id);
        db.fail_job(id, "Worker stopped").unwrap();
        db.enqueue(id).unwrap();
        assert_eq!(db.list("").unwrap()[0]["progress"], 93);
        assert_eq!(db.claim().unwrap(), Some(id));
        let stale = format!("{}\n", json!([segment(1, 50, 100, "tail")]));
        let result = run_chunks(
            &db,
            &Runtime::default(),
            id,
            &json!({}),
            std::io::sink(),
            stale.as_bytes(),
        );
        assert!(result.is_err());
        assert_eq!(db.list("").unwrap()[0]["processedMs"], 56000);
    }

    #[test]
    fn concurrent_work_requires_explicit_opt_in() {
        assert!(!can_transcribe(true, &json!({})));
        assert!(!can_transcribe(true, &json!({"background":false})));
        assert!(can_transcribe(true, &json!({"background":true})));
        assert!(can_transcribe(false, &json!({})));
    }

    #[test]
    fn quality_or_vocabulary_changes_invalidate_incompatible_checkpoints() {
        for cfg in [
            json!({"quality":"high"}),
            json!({"vocabulary":["Databricks"],"vocabularyEnabled":true}),
            json!({"skipSilence":false}),
        ] {
            let (_temp, db, id) = fixture();
            interrupted(&db, id);
            db.requeue(id).unwrap();
            assert_eq!(db.claim().unwrap(), Some(id));
            let mut sent = Vec::new();
            assert!(run_chunks(&db, &Runtime::default(), id, &cfg, &mut sent, &b""[..]).is_err());
            let config: Value =
                serde_json::from_slice(sent.split(|&b| b == b'\n').next().unwrap()).unwrap();
            assert_eq!(config["offsetMs"], 0);
            assert_eq!(db.list("").unwrap()[0]["progress"], 0);
        }
    }

    #[test]
    fn legacy_v020_hindi_setting_without_profile_does_not_force_general_english_in_worker_config() {
        let (_temp, db, id) = fixture();
        let mut sent = Vec::new();
        let reply = format!("{}\n[]\n[]\n", json!([segment(0, 50, 90, "namaste")]));
        let cfg = json!({"language": "hi", "background": true});
        run_chunks(
            &db,
            &Runtime::default(),
            id,
            &cfg,
            &mut sent,
            reply.as_bytes(),
        )
        .unwrap();
        let config: Value =
            serde_json::from_slice(sent.split(|&b| b == b'\n').next().unwrap()).unwrap();
        assert_eq!(config["language"], "hi");
        assert_ne!(config["recognitionProfile"], "general_english");
        assert_eq!(config["recognitionProfile"], "explicit_language");
    }

    #[test]
    fn resumed_chunk_passes_saved_channel_context_and_marks_vad_fallback_digest() {
        let (_temp, db, id) = fixture();
        let chunk0 = json!({
            "segments": [segment(0, 50, 90, "previous sentence.")],
            "context": ["previous sentence.", ""],
            "stats": {
                "vadState": "fallback",
                "vadFallback": true,
                "speechMs": 500,
                "decodedMs": 28000
            }
        });
        let interrupted_replies = format!("{}\n[\n", chunk0);
        let first_run = run_chunks(
            &db,
            &Runtime::default(),
            id,
            &json!({"background": true}),
            std::io::sink(),
            interrupted_replies.as_bytes(),
        );
        assert!(first_run.is_err());

        let saved_chunks = db.chunks(id).unwrap();
        assert_eq!(saved_chunks.len(), 1);
        assert_eq!(saved_chunks[0].done, 28000 * 64);

        db.fail_job(id, "Worker stopped").unwrap();
        db.enqueue(id).unwrap();
        assert_eq!(db.claim().unwrap(), Some(id));

        let mut sent = Vec::new();
        let resume_replies = format!("{}\n[]\n", json!([segment(1, 28050, 28100, "resumed")]));
        run_chunks(
            &db,
            &Runtime::default(),
            id,
            &json!({"background": true}),
            &mut sent,
            resume_replies.as_bytes(),
        )
        .unwrap();
        let config: Value =
            serde_json::from_slice(sent.split(|&b| b == b'\n').next().unwrap()).unwrap();
        assert_eq!(config["offsetMs"], 28000);
        assert_eq!(config["initialContext"], json!(["previous sentence.", ""]));
    }

    #[test]
    fn remember_corrections_toggle_controls_vocab_hints_independently() {
        let reply = format!("{}\n[]\n[]\n", json!([segment(0, 50, 90, "ok")]));

        // rememberCorrections: false -> Snowflake included, Databricks excluded
        let (_temp1, db1, id1) = fixture();
        let mut sent1 = Vec::new();
        let cfg_off = json!({
            "vocabulary": ["Snowflake"],
            "vocabularyEnabled": true,
            "corrections": [{"heard": "snow", "preferred": "Databricks"}],
            "rememberCorrections": false,
            "background": true
        });
        run_chunks(
            &db1,
            &Runtime::default(),
            id1,
            &cfg_off,
            &mut sent1,
            reply.as_bytes(),
        )
        .unwrap();
        let config1: Value =
            serde_json::from_slice(sent1.split(|&b| b == b'\n').next().unwrap()).unwrap();
        let vocab1 = config1["vocab"].as_array().unwrap();
        assert!(vocab1.iter().any(|v| v == "Snowflake"));
        assert!(!vocab1.iter().any(|v| v == "Databricks"));

        // rememberCorrections: true -> both Snowflake and Databricks included
        let (_temp2, db2, id2) = fixture();
        let mut sent2 = Vec::new();
        let cfg_on = json!({
            "vocabulary": ["Snowflake"],
            "vocabularyEnabled": true,
            "corrections": [{"heard": "snow", "preferred": "Databricks"}],
            "rememberCorrections": true,
            "background": true
        });
        run_chunks(
            &db2,
            &Runtime::default(),
            id2,
            &cfg_on,
            &mut sent2,
            reply.as_bytes(),
        )
        .unwrap();
        let config2: Value =
            serde_json::from_slice(sent2.split(|&b| b == b'\n').next().unwrap()).unwrap();
        let vocab2 = config2["vocab"].as_array().unwrap();
        assert!(vocab2.iter().any(|v| v == "Snowflake"));
        assert!(vocab2.iter().any(|v| v == "Databricks"));

        // Per-meeting disableVocab = true -> both excluded
        let (_temp3, db3, id3) = fixture();
        db3.set_disable_vocab(id3, true).unwrap();
        let mut sent3 = Vec::new();
        run_chunks(
            &db3,
            &Runtime::default(),
            id3,
            &cfg_on,
            &mut sent3,
            reply.as_bytes(),
        )
        .unwrap();
        let config3: Value =
            serde_json::from_slice(sent3.split(|&b| b == b'\n').next().unwrap()).unwrap();
        assert_eq!(config3["vocab"], json!([]));
        assert_eq!(config3["disableVocab"], true);

        // vocabularyEnabled: false + rememberCorrections: true -> only Databricks included, disableVocab: false
        let (_temp4, db4, id4) = fixture();
        let mut sent4 = Vec::new();
        let cfg_corr_only = json!({
            "vocabulary": ["Snowflake"],
            "vocabularyEnabled": false,
            "corrections": [{"heard": "snow", "preferred": "Databricks"}],
            "rememberCorrections": true,
            "background": true
        });
        run_chunks(
            &db4,
            &Runtime::default(),
            id4,
            &cfg_corr_only,
            &mut sent4,
            reply.as_bytes(),
        )
        .unwrap();
        let config4: Value =
            serde_json::from_slice(sent4.split(|&b| b == b'\n').next().unwrap()).unwrap();
        assert_eq!(config4["vocab"], json!(["Databricks"]));
        assert_eq!(config4["disableVocab"], false);
    }

    #[test]
    fn extract_checkpoint_chunk_and_vad_tag_handle_v2_and_legacy_formats() {
        let mut ctx = [String::new(), String::new()];
        let mut end_ms = [0u64; 2];
        let legacy = json!([segment(0, 10, 20, "hello"), segment(1, 30, 40, "world")]).to_string();
        let segs = extract_checkpoint_chunk(&legacy, &mut ctx, &mut end_ms).unwrap();
        assert_eq!(segs.len(), 2);
        assert_eq!(ctx, ["hello".to_string(), "world".to_string()]);
        assert_eq!(end_ms, [20, 40]);

        let v2 = json!({
            "v": 2,
            "segments": [segment(0, 50, 60, "ignored")],
            "context": ["explicit ch0", ""],
            "vadState": "fallback"
        })
        .to_string();
        let segs2 = extract_checkpoint_chunk(&v2, &mut ctx, &mut end_ms).unwrap();
        assert_eq!(segs2.len(), 1);
        assert_eq!(ctx, ["explicit ch0".to_string(), String::new()]);
        assert_eq!(end_ms, [60, 40]);

        assert_eq!(vad_tag_for_state("fallback"), b"vad:fallback");
        assert_eq!(vad_tag_for_state("disabled"), b"vad:off");
        assert_eq!(vad_tag_for_state("silero"), VAD_MODEL.hash.as_bytes());
        assert_ne!(vad_tag_for_state("fallback"), vad_tag_for_state("silero"));
    }

    #[test]
    fn highlight_uncertain_toggle_preserves_checkpoint_compatibility() {
        let (_temp, db, id) = fixture();
        interrupted(&db, id);
        db.requeue(id).unwrap();
        assert_eq!(db.claim().unwrap(), Some(id));

        let mut sent = Vec::new();
        let reply = format!("{}\n", json!([segment(1, 56050, 56100, "tail")]));
        let cfg = json!({"background": true, "highlightUncertain": false});
        let result = run_chunks(
            &db,
            &Runtime::default(),
            id,
            &cfg,
            &mut sent,
            reply.as_bytes(),
        );
        let config: Value =
            serde_json::from_slice(sent.split(|&b| b == b'\n').next().unwrap()).unwrap();
        assert_eq!(config["offsetMs"], 56000);
        result.unwrap();
        assert_eq!(db.list("").unwrap()[0]["progress"], 100);
    }

    #[test]
    fn stage_telemetry_tracks_completed_recording_ms_independently_of_decoded_ms() {
        let (_temp_partial, db_partial, id_partial) = fixture();
        let rt_partial = Runtime::default();
        let partial_chunk0 = json!({
            "segments": [segment(0, 50, 90, "partial")],
            "stats": {
                "speechMs": 6000,
                "decodedMs": 45000,
                "vadState": "silero",
                "vadFallback": false
            }
        });
        let partial_replies = format!("{}\n[\n", partial_chunk0);
        assert!(
            run_chunks(
                &db_partial,
                &rt_partial,
                id_partial,
                &json!({"background": true}),
                std::io::sink(),
                partial_replies.as_bytes(),
            )
            .is_err()
        );
        let partial_stage = serde_json::to_value(&*rt_partial.stage.lock().unwrap()).unwrap();
        let partial_completed = partial_stage["completedRecordingMs"]
            .as_u64()
            .expect("StageInfo must expose completedRecordingMs");
        assert_eq!(partial_completed, 28000);
        assert!(partial_completed <= 60000);
        assert_eq!(partial_stage["decodedMs"], 45000);

        let (_temp, db, id) = fixture();
        let rt = Runtime::default();
        let chunk0 = json!({
            "segments": [segment(0, 50, 90, "hello")],
            "stats": {
                "speechMs": 12000,
                "decodedMs": 95000,
                "vadState": "silero",
                "vadFallback": false
            }
        });
        let replies = format!("{}\n[]\n[]\n", chunk0);
        run_chunks(
            &db,
            &rt,
            id,
            &json!({"background": true}),
            std::io::sink(),
            replies.as_bytes(),
        )
        .unwrap();

        let stage_json = serde_json::to_value(&*rt.stage.lock().unwrap()).unwrap();
        let completed = stage_json["completedRecordingMs"]
            .as_u64()
            .expect("StageInfo must expose completedRecordingMs");
        assert_eq!(stage_json["recordingMs"], 60000);
        assert_eq!(stage_json["speechMs"], 12000);
        assert_eq!(stage_json["decodedMs"], 95000);
        assert!(completed <= 60000);
        assert_eq!(completed, 60000);
        assert!(partial_completed < completed);
        assert_ne!(completed, stage_json["decodedMs"].as_u64().unwrap());
    }

    #[test]
    fn warm_key_mismatch_detection_and_release_warm_worker() {
        let base = WarmKey {
            gpu: true,
            model_id: "large-v3-turbo-q5_0".into(),
            vad_id: VAD_MODEL.id.into(),
            models_dir: "C:\\Models".into(),
        };
        assert_eq!(base, base.clone());
        assert_ne!(
            base,
            WarmKey {
                gpu: false,
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            WarmKey {
                model_id: "small".into(),
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            WarmKey {
                vad_id: "other-vad".into(),
                ..base.clone()
            }
        );
        assert_ne!(
            base,
            WarmKey {
                models_dir: "D:\\Models".into(),
                ..base.clone()
            }
        );
        assert_eq!(WARM_IDLE_TIMEOUT, Duration::from_secs(90));

        let rt = Runtime::default();
        let mut child = Command::new("cmd")
            .args(["/C", "set /p _="])
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let send = BufWriter::new(child.stdin.take().unwrap());
        let recv = BufReader::new(child.stdout.take().unwrap());
        *control_lock(&rt.warm_worker) = Some(WarmWorker {
            child,
            send,
            recv,
            key: base.clone(),
            last_used: Instant::now(),
        });
        assert!(
            take_matching_warm_worker(
                &rt,
                &WarmKey {
                    gpu: false,
                    ..base.clone()
                },
                true
            )
            .is_none()
        );
        assert!(control_lock(&rt.warm_worker).is_some());
        assert!(take_matching_warm_worker(&rt, &base, false).is_none());
        assert!(control_lock(&rt.warm_worker).is_some());

        release_warm_worker(&rt);
        assert!(control_lock(&rt.warm_worker).is_none());
    }

    #[test]
    fn review_fixes_session_speed_context_end_ms_and_empty_decode_warning() {
        // 1. Important #1: resumed session speed uses sessionCompletedMs (only new chunk delta).
        let (_temp, db, id) = fixture();
        interrupted(&db, id);
        db.requeue(id).unwrap();
        assert_eq!(db.claim().unwrap(), Some(id));
        let rt = Runtime::default();
        let reply = format!("{}\n", json!({
            "segments": [segment(1, 56050, 56100, "tail")],
            "context": ["", "tail"],
            "lastEndMs": [0, 56100],
            "stats": {"speechMs": 50, "decodedMs": 4000, "vadState": "silero", "vadFallback": false}
        }));
        let mut sent = Vec::new();
        run_chunks(&db, &rt, id, &json!({"background": true}), &mut sent, reply.as_bytes()).unwrap();
        let st = serde_json::to_value(&*rt.stage.lock().unwrap()).unwrap();
        assert_eq!(st["completedRecordingMs"], 60000);
        assert!(
            st["sessionCompletedMs"].as_u64().is_some_and(|v| v <= 4000 && v > 0),
            "expected sessionCompletedMs <= 4000 for 4s tail, got: {st}"
        );

        // 2. Critical #3: v2 checkpoint persists lastEndMs and forwards initialContextEndMs on resume.
        let (_temp2, db2, id2) = fixture();
        let rt2 = Runtime::default();
        let chunk0_reply = format!("{}\n", json!({
            "segments": [segment(0, 24000, 25050, "early pause sentence.")],
            "context": ["early pause sentence.", ""],
            "lastEndMs": [25050, 0],
            "stats": {"speechMs": 1050, "decodedMs": 28000, "vadState": "silero", "vadFallback": false}
        }));
        let mut s2 = Vec::new();
        assert!(run_chunks(&db2, &rt2, id2, &json!({"background": true}), &mut s2, chunk0_reply.as_bytes()).is_err());
        db2.requeue(id2).unwrap();
        assert_eq!(db2.claim().unwrap(), Some(id2));
        let mut s3 = Vec::new();
        let tail_reply = format!("{}\n[]\n", json!([segment(1, 28050, 28100, "ok")]));
        run_chunks(&db2, &rt2, id2, &json!({"background": true}), &mut s3, tail_reply.as_bytes()).unwrap();
        let cfg3: Value = serde_json::from_slice(s3.split(|&b| b == b'\n').next().unwrap()).unwrap();
        assert_eq!(cfg3["initialContextEndMs"], json!([25050, 0]));

        // 3. Important #4: empty decode despite substantial Silero speech surfaces clear warning,
        // whereas fallback amplitude-mode empty decodes remain quiet (not flagged as false Silero speech).
        let (_temp3, db3, id3) = fixture();
        let rt3 = Runtime::default();
        let empty_speech_replies = "{\"segments\":[],\"context\":[\"\",\"\"],\"lastEndMs\":[0,0],\"stats\":{\"speechMs\":4500,\"decodedMs\":4500,\"vadState\":\"silero\",\"vadFallback\":false}}\n".repeat(3);
        let out = run_chunks_with_vad_state(
            &db3,
            &rt3,
            id3,
            &json!({"background": true}),
            &mut Vec::new(),
            empty_speech_replies.as_bytes(),
            "silero",
        )
        .unwrap();
        assert_eq!(out, json!([]));
        let row = &db3.list("").unwrap()[0];
        assert!(
            row["warning"].as_str().unwrap_or("").contains("no text"),
            "expected empty decode warning on substantial Silero speech, got: {row}"
        );

        let (_temp4, db4, id4) = fixture();
        let rt4 = Runtime::default();
        let out_fallback = run_chunks(
            &db4,
            &rt4,
            id4,
            &json!({"background": true}),
            &mut Vec::new(),
            empty_speech_replies.as_bytes(),
        )
        .unwrap();
        assert_eq!(out_fallback, json!([]));
        assert!(
            db4.list("").unwrap()[0]["warning"].as_str().unwrap_or("").is_empty(),
            "expected no empty-decode warning under fallback mode"
        );
    }

    #[test]
    fn finish_transcription_job_clears_chunks_and_preserves_prior_usable_transcript_on_empty_result() {
        let (_temp, db, id) = fixture();
        let usable = json!([
            {"source": 0, "ms": 0, "end": 1200, "speaker": "Me", "text": "Confirmed speaker transcript."}
        ]);
        db.publish(id, &usable, false).unwrap();
        db.enqueue(id).unwrap();
        assert_eq!(db.claim().unwrap(), Some(id));
        db.checkpoint(
            id,
            1000,
            Some(crate::library::JobChunk {
                done: 1000,
                digest: vec![1, 2, 3],
                content: "[]".into(),
            }),
        )
        .unwrap();
        assert_eq!(db.chunks(id).unwrap().len(), 1);

        let err = finish_transcription_job(&db, id, &json!([])).unwrap_err();
        assert!(err.to_string().contains("Kept the existing transcript"));
        assert!(db.chunks(id).unwrap().is_empty());
        assert_eq!(db.segments(id, false).unwrap(), usable);
    }
}
