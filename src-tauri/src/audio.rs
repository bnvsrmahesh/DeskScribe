use crate::{
    devices::{self, Event, Sources},
    library::{Library, repair},
    timeline::{Timeline, cutoff, header, ready},
};
use anyhow::{Result, ensure};
use serde::Serialize;
#[cfg(test)]
mod tests {
    use super::*;
    fn generated(
        ch: usize,
        _id: String,
        tx: mpsc::SyncSender<Event>,
        stop: Arc<AtomicBool>,
        _start: u64,
        offset: u64,
    ) {
        if tx.send(Event::Health(ch, true)).is_err() {
            return;
        }
        let mut n = 0;
        while !stop.load(SeqCst) {
            if ch == 0 && n == 4 {
                let _ = tx.send(Event::Health(ch, false));
                break;
            }
            if tx
                .send(Event::Samples(
                    ch,
                    offset + n * 160,
                    vec![if ch == 0 { 0.25 } else { -0.25 }; 160],
                    16000,
                ))
                .is_err()
            {
                break;
            }
            n += 1;
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn wait(status: &Mutex<Status>, mode: &str) {
        let begin = Instant::now();
        while status.lock().unwrap().mode != mode {
            assert!(
                begin.elapsed() < Duration::from_secs(4),
                "waiting for {mode}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn failed_creation_marks_interrupted_without_restart() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let p = db.dir(id).unwrap().join("Audio.wav.partial");
        std::fs::write(&p, b"existing data").unwrap();
        let mut recorder = Recorder::default();
        recorder
            .launch(db.clone(), Some(id), ["a".into(), "b".into()], generated)
            .unwrap();
        wait(&recorder.status, "");
        assert_eq!(db.list("").unwrap()[0]["state"], "interrupted");
        assert_eq!(std::fs::read(p).unwrap(), b"existing data");
        db.delete(id, false, false).unwrap();
    }
    #[test]
    fn background_recording_continues_until_manual_stop() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let mut recorder = Recorder::default();
        recorder
            .launch(
                db.clone(),
                Some(id),
                ["".into(), "b".into()],
                |ch, id, tx, stop, start, offset| {
                    if !id.is_empty() {
                        generated(ch, id, tx, stop, start, offset);
                    }
                },
            )
            .unwrap();
        wait(&recorder.status, "recording");
        let s = recorder.snapshot();
        assert!(crate::policy::background_on_close(&s.mode, s.id));
        thread::sleep(Duration::from_millis(350));
        assert!(recorder.snapshot().ms > s.ms);
        assert!(recorder.active());
        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
        assert_eq!(db.list("").unwrap()[0]["state"], "queued");
        assert!(
            std::fs::metadata(db.dir(id).unwrap().join("Audio.wav"))
                .unwrap()
                .len()
                > 6400
        );
    }
    #[test]
    fn discard_does_not_publish_audio_or_a_job() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let path = db.dir(id).unwrap();
        let mut recorder = Recorder::default();
        recorder
            .launch(db.clone(), Some(id), ["a".into(), "b".into()], generated)
            .unwrap();
        wait(&recorder.status, "recording");
        recorder.control(Command::Discard).unwrap();
        wait(&recorder.status, "");
        assert!(db.list("").unwrap().is_empty());
        assert!(!path.exists());
    }
    #[test]
    fn simulated_disconnect_pause_resume_and_stop() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let db2 = db.clone();
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let other = status.clone();
        let handle = thread::spawn(move || {
            run(
                &db2,
                Some(id),
                ["a".into(), "b".into()],
                &other,
                rx,
                Arc::new(AtomicBool::new(false)),
                generated,
            )
        });
        wait(&status, "recording");
        thread::sleep(Duration::from_millis(240));
        assert_eq!(status.lock().unwrap().live, [false, true]);
        tx.send((Command::Pause, devices::qpc())).unwrap();
        wait(&status, "paused");
        let paused = status.lock().unwrap().ms;
        thread::sleep(Duration::from_millis(80));
        assert_eq!(paused, status.lock().unwrap().ms);
        tx.send((Command::Resume, devices::qpc())).unwrap();
        wait(&status, "recording");
        thread::sleep(Duration::from_millis(150));
        tx.send((Command::Stop, devices::qpc())).unwrap();
        handle.join().unwrap().unwrap();
        let row = &db.list("").unwrap()[0];
        assert_eq!(row["state"], "queued");
        assert!(
            row["warning"]
                .as_str()
                .unwrap()
                .contains("Microphone disconnected")
        );
        let wav = std::fs::read(db.dir(id).unwrap().join("Audio.wav")).unwrap();
        assert_eq!(&wav[..44], &header((wav.len() - 44) as u32));
        let tail = &wav[44 + 6400..];
        assert!(
            tail.chunks_exact(4)
                .any(|frame| frame[..2] == [0, 0] && frame[2..] != [0, 0])
        );
        assert_eq!(status.lock().unwrap().ms, (wav.len() - 44) as u64 / 64);
    }
    #[test]
    fn storage_thresholds_protect_partial_audio() {
        assert_eq!(storage_warning(2_000_000_000), None);
        assert_eq!(storage_warning(800_000_000), Some(false));
        assert_eq!(storage_warning(255_999_999), Some(true));
    }
}
use std::{
    fs::OpenOptions,
    io::{BufWriter, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub mode: String,
    pub ms: u64,
    pub levels: [f32; 2],
    pub warning: String,
    pub live: [bool; 2],
    pub id: Option<i64>,
}
pub enum Command {
    Pause,
    Resume,
    Stop,
    Discard,
}
#[derive(Default)]
pub struct Recorder {
    pub status: Arc<Mutex<Status>>,
    control: Option<Sender<(Command, u64)>>,
    halt: Arc<AtomicBool>,
}
impl Recorder {
    pub fn snapshot(&self) -> Status {
        crate::control_lock(&self.status).clone()
    }
    pub fn active(&self) -> bool {
        !self.snapshot().mode.is_empty()
    }
    pub fn control(&self, cmd: Command) -> Result<()> {
        let timestamp = devices::qpc();
        if !matches!(cmd, Command::Resume) {
            self.halt.store(true, SeqCst);
        }
        self.control
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Idle"))?
            .send((cmd, timestamp))
            .map_err(|_| anyhow::anyhow!("Recording ended"))
    }
    pub fn start(&mut self, db: Arc<Library>, ids: Sources, test: bool) -> Result<()> {
        ensure!(!self.active());
        if !test {
            ensure!(
                fs2::available_space(db.recording_folder()?)? > 256_000_000,
                crate::policy::notice(
                    "Low disk space. Free at least 256 MB on the recording drive before starting."
                )
            )
        }
        let id = if test {
            None
        } else {
            Some(db.reserve(chrono::Local::now().fixed_offset())?)
        };
        self.launch(db, id, ids, devices::capture)
    }
    fn launch(
        &mut self,
        db: Arc<Library>,
        id: Option<i64>,
        ids: Sources,
        capture: Capture,
    ) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.halt = Arc::new(AtomicBool::new(false));
        let halt = self.halt.clone();
        self.control = Some(tx);
        let status = self.status.clone();
        *crate::control_lock(&status) = Status {
            mode: "starting".into(),
            id,
            ..Default::default()
        };
        let library = db.clone();
        let started=thread::Builder::new().name("recorder".into()).spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(||
                run(&library, id, ids, &status, rx, halt, capture)
            ));
            let failed=!matches!(outcome,Ok(Ok(())));
            let marked=!failed || id.is_none_or(|id| library.interrupt_recording(id).is_ok());
            let mut s = crate::control_lock(&status);
            s.mode.clear();
            s.live = [false; 2];
            s.levels = [0.; 2];
            s.id=None;
            if failed {
                s.warning = if id.is_none() {"Device test failed. Refresh audio devices and check permissions."}
                else if !marked {"Unable to update the library. Check storage and restart to recover the recording."}
                else {"Recording interrupted. Check disk space and restart to recover any audio."}.into()
            }
        });
        if let Err(err) = started {
            self.control = None;
            *crate::control_lock(&self.status) = Status::default();
            if let Some(id) = id {
                db.interrupt_recording(id)?;
            }
            return Err(err.into());
        }
        Ok(())
    }
}
struct Inputs {
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
    rx: Receiver<Event>,
}
impl Drop for Inputs {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        let (_, empty) = mpsc::channel();
        drop(std::mem::replace(&mut self.rx, empty));
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}
fn storage_warning(free: u64) -> Option<bool> {
    (free < 1_000_000_000).then_some(free < 256_000_000)
}
type Capture = fn(usize, String, mpsc::SyncSender<Event>, Arc<AtomicBool>, u64, u64);
fn run(
    db: &Library,
    id: Option<i64>,
    ids: Sources,
    status: &Mutex<Status>,
    rx: Receiver<(Command, u64)>,
    stop: Arc<AtomicBool>,
    capture: Capture,
) -> Result<()> {
    let mut file = None;
    if let Some(id) = id {
        let path = db.dir(id)?.join("Audio.wav.partial");
        let mut f = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(path)?);
        f.write_all(&header(0))?;
        f.flush()?;
        file = Some(f);
    }
    let mut line = Timeline::default();
    let mut discard = false;
    let mut checkpoint = Instant::now();
    let mut gaps = vec![];
    'session: loop {
        let (tx, packets) = mpsc::sync_channel(256);
        let requested = [!ids[0].is_empty(), !ids[1].is_empty()];
        let mut established = false;
        let offset = line.position();
        let start = devices::qpc();
        let mut inputs = Inputs {
            stop: stop.clone(),
            threads: vec![],
            rx: packets,
        };
        for (ch, device) in ids.clone().into_iter().enumerate() {
            let sender = tx.clone();
            let flag = stop.clone();
            inputs.threads.push(thread::spawn(move || {
                capture(ch, device, sender, flag, start, offset)
            }));
        }
        drop(tx);
        let mut last = [Instant::now(); 2];
        let mut warning = false;
        let pause = loop {
            let cmd = rx.recv_timeout(Duration::from_millis(12));
            let target = cutoff(
                start,
                offset,
                cmd.as_ref().ok().map(|v| v.1),
                devices::qpc(),
            );
            let mut action = match cmd {
                Ok((Command::Pause, _)) if id.is_some() => Some(true),
                Ok((Command::Stop, _)) | Err(mpsc::RecvTimeoutError::Disconnected) => Some(false),
                Ok((Command::Discard, _)) => {
                    discard = true;
                    Some(false)
                }
                _ => None,
            };
            if action.is_some() {
                stop.store(true, SeqCst);
            }
            if discard {
                break 'session;
            }
            let mut s = crate::control_lock(status);
            s.ms = target / 16;
            let packets: Box<dyn Iterator<Item = Event> + '_> = if action.is_some() {
                Box::new(inputs.rx.iter())
            } else {
                Box::new(inputs.rx.try_iter().take(256))
            };
            for packet in packets {
                match packet {
                    Event::Samples(ch, stamp, data, rate) => {
                        s.levels[ch] = data
                            .iter()
                            .map(|v| v.abs())
                            .fold(0., f32::max)
                            .min(1.0)
                            .sqrt();
                        last[ch] = Instant::now();
                        line.push(ch, stamp, &data, rate);
                    }
                    Event::Health(ch, ok) => {
                        s.live[ch] = ok;
                        if !ok {
                            s.warning = format!(
                                "{} disconnected at {}s. Retrying the same device.",
                                if ch == 0 {
                                    "Microphone"
                                } else {
                                    "Computer audio"
                                },
                                s.ms / 1000
                            );
                            gaps.push(s.warning.clone());
                            warning = true
                        }
                    }
                    Event::Gap(ch) => {
                        s.warning = format!("Audio gap on channel {} at {}s", ch + 1, s.ms / 1000);
                        gaps.push(s.warning.clone());
                    }
                }
            }
            if !established {
                if ready(requested, s.live) {
                    established = true;
                    s.mode = if id.is_none() { "testing" } else { "recording" }.into();
                } else if action.is_some() || target - offset > 24000 || warning {
                    if action.is_none() {
                        s.warning="Selected devices could not start. Refresh devices, choose available sources and try again.".into();
                    }
                    drop(s);
                    drop(inputs);
                    line.clear_pending();
                    if offset == 0 {
                        discard = true
                    }
                    break 'session;
                } else {
                    continue;
                }
            }
            for (ch, stamp) in last.iter().enumerate() {
                if stamp.elapsed().as_millis() > 150 {
                    s.levels[ch] = 0.
                }
            }
            if !s.live.iter().any(|v| *v) && target - offset > 32000 && action.is_none() {
                s.warning = "No sources available. Check devices before resuming.".into();
                action = Some(id.is_some())
            }
            if id.is_none() && s.ms >= 10000 {
                action = Some(false)
            }
            if target > 1_060_000_000 {
                action = Some(false);
                s.warning = "Recording saved before reaching the WAV limit.".into()
            }
            if checkpoint.elapsed().as_secs() >= 5 {
                if let Some(f) = file.as_mut() {
                    f.flush()?;
                    f.get_ref().sync_data()?;
                    let free = fs2::available_space(db.root())?;
                    if let Some(critical) = storage_warning(free) {
                        if critical {
                            action = Some(false);
                            s.warning = "Recording stopped due to low storage.".into()
                        } else {
                            s.warning = "Low storage. Free disk space soon.".into()
                        }
                    }
                }
                checkpoint = Instant::now()
            }
            if gaps.len() > 1000 {
                gaps.truncate(1000)
            }
            drop(s);
            let until = if action.is_some() {
                target
            } else {
                target.saturating_sub(4000)
            };
            while until > line.position() {
                let data = line.drain((until - line.position()).min(4096) as usize);
                if let Some(f) = file.as_mut() {
                    let bytes: Vec<u8> = data.into_iter().flat_map(i16::to_le_bytes).collect();
                    f.write_all(&bytes)?;
                }
            }
            if let Some(p) = action {
                line.clear_pending();
                break p;
            }
        };
        drop(inputs);
        if !pause {
            break;
        }
        {
            let mut s = crate::control_lock(status);
            s.mode = "paused".into();
            s.levels = [0.; 2];
            s.live = [false; 2];
        }
        if let Some(f) = file.as_mut() {
            f.flush()?;
            f.get_ref().sync_data()?;
        }
        loop {
            match rx.recv() {
                Ok((Command::Resume, _)) => {
                    stop.store(false, SeqCst);
                    crate::control_lock(status).mode = "starting".into();
                    break;
                }
                Ok((Command::Pause, _)) => continue,
                Ok((Command::Discard, _)) => {
                    discard = true;
                    break 'session;
                }
                _ => break 'session,
            }
        }
    }
    crate::control_lock(status).mode = "saving".into();
    if let Some(mut f) = file {
        if discard {
            // Drop pending bytes without BufWriter's implicit flush.
            drop(f.into_parts());
        } else {
            f.flush()?;
            f.get_ref().sync_all()?;
        }
    }
    if let Some(id) = id {
        if discard || line.position() == 0 {
            db.delete(id, false, true)?;
        } else {
            let ms = repair(&db.dir(id)?)?;
            if !gaps.is_empty() {
                db.warn(id, &gaps.join(" · "))?;
            }
            db.finish(id, ms, db.settings()["auto"] != false)?;
        }
    }
    Ok(())
}
