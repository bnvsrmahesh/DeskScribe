use crate::{
    audio::Recorder,
    library::{JobChunk, Library},
    models::model,
};
use crate::{
    control_lock,
    policy::{notice, public_message},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
#[derive(Default)]
pub struct Runtime {
    pub preferences: Mutex<()>,
    pub recorder: Mutex<Recorder>,
    pub transfer: Mutex<String>,
    pub notice: Mutex<String>,
    pub worker: Mutex<Option<Child>>,
    pub processor: Mutex<String>,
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
        *control_lock(&rt.processor) = "GPU (Vulkan)".into();
        let result = run(true);
        if result.is_ok() || rt.interrupted(cfg) {
            return result;
        }
        cleanup(rt);
    }
    ensure!(!rt.interrupted(cfg));
    *control_lock(&rt.processor) = if gpu { "CPU (GPU unavailable)" } else { "CPU" }.into();
    run(false)
}
fn transcribe(db: &Library, rt: &Runtime, id: i64, cfg: &Value) -> Result<()> {
    let result = with_fallback(rt, cfg, gpu_available(), |gpu| {
        recognize(db, rt, id, cfg, gpu)
    })?;
    db.publish(id, &result, false)
        .map_err(|_| notice("Unable to save the transcript. Check disk space and folder access."))
}
fn recognize(db: &Library, rt: &Runtime, id: i64, cfg: &Value, gpu: bool) -> Result<Value> {
    ensure!(!rt.interrupted(cfg));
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
    let m = model(cfg["model"].as_str().unwrap_or("small"))?;
    let language = cfg["language"].as_str().unwrap_or("en");
    let modified = meta
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    // Bind each result to its precise input, position and inference format.
    let fingerprint = Sha256::new()
        .chain_update(b"chunk-v1")
        .chain_update(m.hash)
        .chain_update(language)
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
    let mut result = vec![];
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
        result.extend(serde_json::from_str::<Vec<Value>>(&chunk.content)?);
        done = chunk.done;
    }
    ensure!(!rt.interrupted(cfg));
    writeln!(
        send,
        "{}",
        json!({"models":db.home.join("Models"),"id":m.id,"threads":cfg["threads"],"language":language,"offsetMs":done / 64})
    )?;
    while done < len {
        ensure!(!rt.interrupted(cfg));
        let n = (len - done).min(CHUNK) as u32;
        let mut buf = vec![0; n as usize];
        audio.read_exact(&mut buf)?;
        send.write_all(&n.to_le_bytes())?;
        send.write_all(&buf)?;
        send.flush()?;
        let mut response = String::new();
        ensure!(
            recv.read_line(&mut response)? > 0 && response.ends_with('\n'),
            notice(
                "Worker stopped unexpectedly. Check memory and reinstall the selected model if this repeats."
            )
        );
        let lines: Vec<Value> = serde_json::from_str(&response)?;
        let until = (done + n as u64) / 64;
        for line in &lines {
            let start = line["ms"]
                .as_u64()
                .ok_or_else(|| notice("Invalid worker timestamp."))?;
            ensure!(
                (done / 64..until).contains(&start)
                    && line["end"]
                        .as_u64()
                        .is_some_and(|end| (start..=until).contains(&end)),
                notice("Unexpected timestamps. Check the worker installation and retry.")
            );
        }
        result.extend(lines);
        done += n as u64;
        db.checkpoint(
            id,
            len,
            Some(JobChunk {
                done,
                digest: digest(done, &buf, &response),
                content: response,
            }),
        )?;
    }
    send.write_all(&0u32.to_le_bytes())?;
    Ok(Value::Array(result))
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
        let payload = split.next().unwrap();
        assert_eq!(payload.len(), 4 + 64000 * 4 + 4);
        assert_eq!(payload[4], 23);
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
}
