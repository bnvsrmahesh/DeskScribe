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
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageInfo {
    pub stage: String,
    pub recording_ms: u64,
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
    pub processor: Mutex<String>,
    pub stage: Mutex<StageInfo>,
    interrupted: std::sync::atomic::AtomicBool,
}

impl Runtime {
    pub fn active(&self) -> bool {
        control_lock(&self.recorder).active()
    }
    fn interrupted(&self, cfg: &Value) -> bool {
        self.interrupted.load(std::sync::atomic::Ordering::Acquire)
            || !can_transcribe(self.active(), cfg)
    }
    pub fn interrupt(&self) {
        self.interrupted
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(p) = control_lock(&self.worker).as_mut() {
            let _ = p.kill();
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
        rt.interrupted
            .store(false, std::sync::atomic::Ordering::Release);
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
        if result.is_ok() || rt.interrupted(cfg) {
            return result;
        }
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

fn transcribe(db: &Library, rt: &Runtime, id: i64, cfg: &Value) -> Result<()> {
    rt.set_stage("Analyzing audio");
    let result = with_fallback(rt, cfg, gpu_available(), |gpu| {
        recognize(db, rt, id, cfg, gpu)
    })?;
    rt.set_stage("Saving results");
    db.publish(id, &result, false)
        .map_err(|_| notice("Unable to save the transcript. Check disk space and folder access."))
}

fn recognize(db: &Library, rt: &Runtime, id: i64, cfg: &Value, gpu: bool) -> Result<Value> {
    ensure!(!rt.interrupted(cfg));
    rt.set_stage("Loading model");
    let name = if gpu { "worker-gpu.exe" } else { "worker.exe" };
    let mut child = Command::new(std::env::current_exe()?.with_file_name(name))
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            notice("Cannot start worker.exe. Check the installation and runtime files, then retry.")
        })?;
    let send = child
        .stdin
        .take()
        .ok_or_else(|| notice("Transcription worker input unavailable."))?;
    let recv = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(|| notice("Transcription worker output unavailable."))?,
    );
    *control_lock(&rt.worker) = Some(child);
    let result = run_chunks(db, rt, id, cfg, send, recv)?;
    // Wait without holding the mutex during the worker shutdown.
    let mut child = control_lock(&rt.worker)
        .take()
        .ok_or_else(|| notice("Transcription worker is unavailable."))?;
    ensure!(
        child.wait()?.success(),
        notice("Transcription worker failed. Check the model and retry.")
    );
    Ok(result)
}

const CHUNK: u64 = 64000 * 28;
const PRE_ROLL: u64 = 64000 * 2;
const LOOKAHEAD: u64 = 64000 * 2;

fn run_chunks(
    db: &Library,
    rt: &Runtime,
    id: i64,
    cfg: &Value,
    mut send: impl Write,
    mut recv: impl BufRead,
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
    let recognition_profile = cfg["recognitionProfile"]
        .as_str()
        .unwrap_or("general_english");
    let language = cfg["language"].as_str().unwrap_or("en");
    let quality = cfg["quality"].as_str().unwrap_or("balanced");
    let skip_silence = cfg["skipSilence"] != false;
    let dedupe_echo = cfg["dedupeEcho"] != false;
    let highlight_uncertain = cfg["highlightUncertain"] != false;
    let adaptive_nr = cfg["adaptiveNoiseReduction"].as_str().unwrap_or("auto");
    let auto_gain = cfg["autoGain"].as_str().unwrap_or("auto");
    let vocab_profile = cfg["vocabularyProfile"].as_str().unwrap_or("general");
    let vocab_enabled = cfg["vocabularyEnabled"] != false;
    let disable_vocab =
        !vocab_enabled || db.job_options(id).ok().is_some_and(|o| o["disableVocab"] == true);
    let mut custom_vocab: Vec<String> = cfg["vocabulary"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    if cfg["rememberCorrections"] == true {
        if let Some(corr) = cfg["corrections"].as_array() {
            for item in corr {
                if let Some(term) = item["preferred"].as_str().or_else(|| item["to"].as_str()) {
                    custom_vocab.push(term.to_string());
                }
            }
        }
    }
    let vocab: Vec<String> = if disable_vocab {
        Vec::new()
    } else {
        crate::profiles::merged_vocabulary(vocab_profile, &custom_vocab, 40)
    };

    let vad_path = db.home.join("Models").join(VAD_MODEL.file());
    let vad_hash = if skip_silence
        && vad_path.is_file()
        && verify(&vad_path, &VAD_MODEL).unwrap_or(false)
    {
        VAD_MODEL.hash
    } else {
        "none"
    };
    if skip_silence && vad_hash == "none" {
        *control_lock(&rt.notice) =
            "Speech detector unavailable; using amplitude fallback.".into();
    }

    {
        let mut s = control_lock(&rt.stage);
        s.recording_ms = len / 64;
        s.model = m.id.into();
        s.vad_fallback = skip_silence && vad_hash == "none";
    }

    let modified = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let vocab_json = serde_json::to_string(&vocab)?;
    // Bind each result to its precise input, position, profile, preprocessing and inference format.
    let fingerprint = Sha256::new()
        .chain_update(b"chunk-v3")
        .chain_update(m.hash)
        .chain_update(vad_hash)
        .chain_update(recognition_profile)
        .chain_update(language)
        .chain_update(quality)
        .chain_update(adaptive_nr)
        .chain_update(auto_gain)
        .chain_update(vocab_profile)
        .chain_update([
            u8::from(skip_silence),
            u8::from(dedupe_echo),
            u8::from(highlight_uncertain),
            u8::from(disable_vocab),
        ])
        .chain_update(&vocab_json)
        .chain_update(len.to_le_bytes())
        .chain_update(modified.to_le_bytes());

    let digest = |end: u64, bytes: &[u8], response: &str| {
        fingerprint
            .clone()
            .chain_update(end.to_le_bytes())
            .chain_update(bytes)
            .chain_update(response)
            .finalize()
            .to_vec()
    };

    let mut done = 0;
    let mut result: Vec<Value> = vec![];
    for chunk in db.chunks(id)? {
        ensure!(!rt.interrupted(cfg));
        let n = (len - done).min(CHUNK);
        let mut bytes = vec![0; n as usize];
        audio.read_exact(&mut bytes)?;
        if n == 0
            || chunk.done != done + n
            || chunk.digest != digest(chunk.done, &bytes, &chunk.content)
        {
            db.checkpoint(id, len, None)?;
            done = 0;
            result.clear();
            audio.seek(SeekFrom::Start(44))?;
            break;
        }
        let saved: Vec<Value> = serde_json::from_str(&chunk.content)?;
        jobs::dedupe_boundary_into(&mut result, saved);
        done = chunk.done;
    }
    ensure!(!rt.interrupted(cfg));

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
            "offsetMs": done / 64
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
        let lines: Vec<Value> = if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else {
            let stats = &parsed["stats"];
            let mut st = control_lock(&rt.stage);
            st.speech_ms += stats["speechMs"].as_u64().unwrap_or(0);
            st.decoded_ms += stats["decodedMs"].as_u64().unwrap_or(0);
            st.elapsed_ms = started_at.elapsed().as_millis() as u64;
            if stats["vadFallback"] == true {
                st.vad_fallback = true;
            }
            serde_json::from_value(parsed["segments"].clone())?
        };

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

        let stored_json = serde_json::to_string(&lines)?;
        jobs::dedupe_boundary_into(&mut result, lines);
        done += n;
        db.checkpoint(
            id,
            len,
            Some(JobChunk {
                done,
                digest: digest(done, &core_buf, &stored_json),
                content: stored_json,
            }),
        )?;
    }
    send.write_all(&0u32.to_le_bytes())?;
    rt.set_stage("Combining transcript");
    let mut cleaned = jobs::clean_segments(result);
    if dedupe_echo {
        jobs::merge(&mut cleaned);
    } else {
        cleaned.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));
    }
    let final_lines = jobs::merge_paragraphs(cleaned);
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
}
