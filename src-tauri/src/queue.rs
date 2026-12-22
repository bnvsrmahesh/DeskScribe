use crate::{audio::Recorder, library::Library, models::model};
use crate::{
    control_lock,
    policy::{notice, public_message},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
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
    interrupted: std::sync::atomic::AtomicBool,
}
impl Runtime {
    pub fn active(&self) -> bool {
        control_lock(&self.recorder).active()
    }
    pub fn interrupt(&self) {
        self.interrupted
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(p) = control_lock(&self.worker).as_mut() {
            let _ = p.kill();
        }
    }
}
pub async fn process(db: Arc<Library>, rt: Arc<Runtime>) {
    loop {
        tokio::time::sleep(Duration::from_millis(900)).await;
        rt.interrupted
            .store(false, std::sync::atomic::Ordering::Release);
        if rt.active() {
            continue;
        }
        let cfg = db.settings();
        let Ok(m) = model(cfg["model"].as_str().unwrap_or("small")) else {
            continue;
        };
        if !db.home.join("Models").join(m.file()).is_file() {
            continue;
        }
        let Ok(Some(id)) = db.claim() else { continue };
        let (library, runtime) = (db.clone(), rt.clone());
        let outcome =
            tokio::task::spawn_blocking(move || transcribe(&library, &runtime, id, m.id, &cfg))
                .await;
        if !matches!(outcome, Ok(Ok(()))) {
            let interrupted =
                rt.active() || rt.interrupted.load(std::sync::atomic::Ordering::Acquire);
            let fallback =
                "Transcription stopped. Check the selected model and available memory, then retry.";
            let result = if interrupted {
                db.state(id, "queued", 0)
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
        if let Some(mut child) = control_lock(&rt.worker).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn transcribe(db: &Library, rt: &Runtime, id: i64, model: &str, cfg: &Value) -> Result<()> {
    let mut audio = std::fs::File::open(db.dir(id)?.join("Audio.wav")).map_err(|_| {
        notice(
            "Audio unavailable. Check the recording folder and reconnect storage before retrying.",
        )
    })?;
    let len = audio.metadata()?.len().saturating_sub(44);
    const INVALID: &str = "Audio format is invalid. Check the original WAV before retrying.";
    ensure!(len > 0 && len % 4 == 0, notice(INVALID));
    let mut head = [0; 44];
    audio.read_exact(&mut head)?;
    ensure!(
        len < u32::MAX as u64 - 36 && head == crate::timeline::header(len as u32),
        notice(INVALID)
    );
    let mut child = Command::new(std::env::current_exe()?.with_file_name("worker.exe"))
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            notice("Cannot start worker.exe. Check the installation and runtime files, then retry.")
        })?;
    let mut send = child
        .stdin
        .take()
        .ok_or_else(|| notice("Transcription worker input unavailable."))?;
    let mut recv = BufReader::new(
        child
            .stdout
            .take()
            .ok_or_else(|| notice("Transcription worker output unavailable."))?,
    );
    *control_lock(&rt.worker) = Some(child);
    ensure!(!rt.active());
    writeln!(
        send,
        "{}",
        json!({"models":db.home.join("Models"),"id":model,"threads":cfg["threads"],"language":cfg["language"]})
    )?;
    let mut done = 0;
    let mut result = vec![];
    while done < len {
        ensure!(!rt.active());
        let n = (len - done).min(64000 * 28) as u32;
        let mut buf = vec![0; n as usize];
        audio.read_exact(&mut buf)?;
        send.write_all(&n.to_le_bytes())?;
        send.write_all(&buf)?;
        send.flush()?;
        let mut response = String::new();
        ensure!(
            recv.read_line(&mut response)? > 0,
            notice(
                "Worker stopped unexpectedly. Check memory and reinstall the selected model if this repeats."
            )
        );
        result.extend(serde_json::from_str::<Vec<Value>>(&response)?);
        done += n as u64;
        db.state(id, "working", 100 * done / len)?;
    }
    send.write_all(&0u32.to_le_bytes())?;
    drop(send);
    // Wait without holding the mutex during the worker shutdown.
    let mut child = control_lock(&rt.worker)
        .take()
        .ok_or_else(|| notice("Transcription worker is unavailable."))?;
    ensure!(
        child.wait()?.success(),
        notice("Transcription worker failed. Check the model and retry.")
    );
    db.publish(id, &Value::Array(result), false)
        .map_err(|_| notice("Unable to save the transcript. Check disk space and folder access."))
}
