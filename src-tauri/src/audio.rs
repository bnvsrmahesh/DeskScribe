use crate::{
    devices::{self, Discontinuity, Event, Sources, Stop},
    library::{Library, repair},
    projects::StartOrgIntent,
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
        stop: Arc<Stop>,
        _start: u64,
        offset: u64,
    ) {
        if tx.send(Event::Health(ch, true)).is_err() {
            return;
        }
        let mut n = 0;
        while !stop.stopped() {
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
        // Both intervals close at a pause/stop, excluding time spent paused.
        assert_eq!(
            row["warning"].as_str().unwrap().matches("ms gap").count(),
            2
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
    fn switch_preserves_peer_and_rejects_failed_replacements() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let mut recorder = Recorder::default();
        assert!(recorder.switch(0, "second".into()).is_err());
        recorder
            .launch(
                db.clone(),
                Some(id),
                ["first".into(), "peer".into()],
                |ch, name, tx, stop, _, offset| {
                    if tx.send(Event::Health(ch, name != "unavailable")).is_err()
                        || name == "unavailable"
                    {
                        return;
                    }
                    let sample = match name.as_str() {
                        "peer" => -1.,
                        "second" => 1.,
                        _ => 0.5,
                    };
                    // Preload both tracks so assertions do not depend on host timer resolution.
                    let _ = tx.send(Event::Samples(ch, offset, vec![sample; 16000], 16000));
                    while !stop.stopped() {
                        thread::sleep(Duration::from_millis(10));
                    }
                },
            )
            .unwrap();
        let until = |ready: fn(Status) -> bool| {
            let begin = Instant::now();
            while !ready(recorder.snapshot()) {
                assert!(begin.elapsed() < Duration::from_secs(4));
                thread::sleep(Duration::from_millis(5));
            }
        };
        until(|s| s.mode == "recording" && s.ms > 100);
        assert!(recorder.switch(2, "invalid".into()).is_err());
        assert!(recorder.switch(0, "".into()).is_err());
        recorder.switch(0, "unavailable".into()).unwrap();
        until(|s| s.warning.contains("Microphone"));
        assert_eq!(recorder.snapshot().sources[0].as_deref(), Some("first"));
        assert_eq!(recorder.snapshot().live, [true, true]);
        recorder.switch(0, "second".into()).unwrap();
        until(|s| s.sources[0].as_deref() == Some("second"));
        assert_eq!(recorder.snapshot().sources[1].as_deref(), Some("peer"));
        recorder.control(Command::Pause).unwrap();
        wait(&recorder.status, "paused");
        let at = recorder.snapshot().ms;
        recorder.switch(0, "first".into()).unwrap();
        until(|s| s.sources[0].as_deref() == Some("first"));
        assert_eq!(recorder.snapshot().ms, at);
        assert_eq!(recorder.snapshot().live, [false; 2]);
        recorder.control(Command::Resume).unwrap();
        until(|s| s.mode == "recording" && s.levels[0] > 0. && s.levels[0] < 1.);
        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
        let wav = std::fs::read(db.dir(id).unwrap().join("Audio.wav")).unwrap();
        let frames: Vec<_> = wav[44..]
            .chunks_exact(4)
            .map(|f| {
                (
                    i16::from_le_bytes([f[0], f[1]]),
                    i16::from_le_bytes([f[2], f[3]]),
                )
            })
            .collect();
        assert!(frames.contains(&(16383, -32767)));
        assert!(frames.contains(&(32767, -32767)));
        let rows = db.list("").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["warning"], "");
    }
    #[test]
    fn failed_resume_keeps_pause_time_and_allows_another_choice() {
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let mut recorder = Recorder::default();
        recorder
            .launch(
                db.clone(),
                Some(id),
                ["".into(), "ok".into()],
                |ch, id, tx, stop, start, offset| {
                    if id == "unavailable" {
                        let _ = tx.send(Event::Health(ch, false));
                    } else if !id.is_empty() {
                        generated(ch, id, tx, stop, start, offset)
                    }
                },
            )
            .unwrap();
        wait(&recorder.status, "recording");
        recorder.control(Command::Pause).unwrap();
        wait(&recorder.status, "paused");
        let paused = recorder.snapshot().ms;
        recorder.switch(1, "unavailable".into()).unwrap();
        recorder.control(Command::Resume).unwrap();
        let begin = Instant::now();
        while recorder.snapshot().warning.is_empty() {
            assert!(begin.elapsed() < Duration::from_secs(4));
            thread::sleep(Duration::from_millis(5));
        }
        wait(&recorder.status, "paused");
        assert_eq!(recorder.snapshot().ms, paused);
        recorder.switch(1, "ok".into()).unwrap();
        recorder.control(Command::Resume).unwrap();
        wait(&recorder.status, "recording");
        assert!(recorder.snapshot().warning.is_empty());
        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
        assert_eq!(db.list("").unwrap().len(), 1);
    }
    #[test]
    fn storage_thresholds_protect_partial_audio() {
        assert_eq!(storage_warning(2_000_000_000), None);
        assert_eq!(storage_warning(800_000_000), Some(false));
        assert_eq!(storage_warning(255_999_999), Some(true));
    }
    #[test]
    fn disconnect_zeroes_meter_keeps_healthy_track_and_clears_warning_on_recovery() {
        use std::sync::atomic::AtomicU8;
        // 0 = healthy, 1 = drop mic + emit Health(0, false), 2 = emit duplicate Health(0, false) after stray sample
        // plus a stray sample after Health(0, false), 3 = recover mic, 4 = drop mic,
        // 5 = emit Gap while disconnected, 6 = recover mic (gap notice preserved).
        static PHASE: AtomicU8 = AtomicU8::new(0);
        static DUP_DROP_SENT: AtomicBool = AtomicBool::new(false);
        PHASE.store(0, SeqCst);
        DUP_DROP_SENT.store(false, SeqCst);

        fn controlled(
            ch: usize,
            _id: String,
            tx: mpsc::SyncSender<Event>,
            stop: Arc<Stop>,
            _start: u64,
            offset: u64,
        ) {
            if tx.send(Event::Health(ch, true)).is_err() {
                return;
            }
            let mut n = 0u64;
            let mut sent_drop = false;
            let mut sent_dup_drop = false;
            let mut sent_recover = false;
            let mut sent_gap = false;
            let mut sent_gap_drop = false;
            let mut sent_gap_recover = false;
            while !stop.stopped() {
                let phase = PHASE.load(SeqCst);
                if ch == 0 {
                    if phase == 1 && !sent_drop {
                        sent_drop = true;
                        let _ = tx.send(Event::Health(0, false));
                    } else if phase == 2 && !sent_dup_drop {
                        sent_dup_drop = true;
                        let _ = tx.send(Event::Samples(0, offset + n * 160, vec![0.5; 160], 16000));
                        let _ = tx.send(Event::Health(0, false));
                        let _ = tx.send(Event::Samples(0, offset + (n + 1) * 160, vec![0.5; 160], 16000));
                        DUP_DROP_SENT.store(true, SeqCst);
                    } else if phase == 3 && !sent_recover {
                        sent_recover = true;
                        let _ = tx.send(Event::Health(0, true));
                    } else if phase == 4 && !sent_gap_drop {
                        sent_gap_drop = true;
                        let _ = tx.send(Event::Health(0, false));
                    } else if phase == 5 && !sent_gap {
                        sent_gap = true;
                        let _ = tx.send(Event::Gap(0, offset + n * 160, Discontinuity::Missing(320)));
                    } else if phase == 6 && !sent_gap_recover {
                        sent_gap_recover = true;
                        let _ = tx.send(Event::Health(0, true));
                    }
                    if matches!(phase, 0 | 3 | 6) {
                        if tx
                            .send(Event::Samples(0, offset + n * 160, vec![0.25; 160], 16000))
                            .is_err()
                        {
                            break;
                        }
                    }
                } else if tx
                    .send(Event::Samples(1, offset + n * 160, vec![-0.25; 160], 16000))
                    .is_err()
                {
                    break;
                }
                n += 1;
                thread::sleep(Duration::from_millis(10));
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let mut recorder = Recorder::default();
        recorder
            .launch(db.clone(), Some(id), ["mic-a".into(), "spk-b".into()], controlled)
            .unwrap();
        let wait_for = |pred: fn(&Status) -> bool, label: &str| {
            let begin = Instant::now();
            while !pred(&recorder.snapshot()) {
                assert!(begin.elapsed() < Duration::from_secs(4), "timed out waiting for {label}: {:?}", recorder.snapshot().warning);
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for(|s| s.mode == "recording" && s.live == [true, true] && s.levels[0] > 0. && s.levels[1] > 0., "initial live levels");

        PHASE.store(1, SeqCst);
        wait_for(|s| s.live == [false, true], "mic disconnect");
        let after_drop = recorder.snapshot();
        assert_eq!(after_drop.levels[0], 0.0);
        assert!(after_drop.live[1]);
        assert!(after_drop.warning.contains("disconnected"), "warning was: {}", after_drop.warning);

        // Second Health(0, false) after a stray sample (and stray sample after it) must keep levels[0] == 0.0.
        PHASE.store(2, SeqCst);
        let begin = Instant::now();
        while !DUP_DROP_SENT.load(SeqCst) {
            assert!(begin.elapsed() < Duration::from_secs(4), "timed out waiting for DUP_DROP_SENT");
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(30));
        assert_eq!(recorder.snapshot().levels[0], 0.0);
        assert_eq!(recorder.snapshot().live, [false, true]);

        // Recovery clears the stale disconnect warning when both active sources are live.
        PHASE.store(3, SeqCst);
        wait_for(|s| s.live == [true, true] && s.warning.is_empty(), "disconnect warning cleared on recovery");
        wait_for(|s| s.levels[0] > 0.0 && s.levels[1] > 0.0, "both meters active after recovery");

        // Distinct packet-loss gap warning must NOT be cleared by a subsequent Health(0, true).
        PHASE.store(4, SeqCst);
        wait_for(|s| s.live == [false, true] && s.warning.contains("disconnected"), "second disconnect");
        PHASE.store(5, SeqCst);
        wait_for(|s| s.warning.contains("ms gap"), "packet-loss gap warning");
        PHASE.store(6, SeqCst);
        wait_for(|s| s.live == [true, true], "second recovery");
        assert!(recorder.snapshot().warning.contains("ms gap"));

        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
        let row = &db.list("").unwrap()[0];
        assert_eq!(row["state"], "queued");
        assert!(row["warning"].as_str().unwrap().contains("Microphone disconnected"));
        let wav = std::fs::read(db.dir(id).unwrap().join("Audio.wav")).unwrap();
        assert!(
            wav[44..]
                .chunks_exact(4)
                .any(|frame| frame[..2] == [0, 0] && frame[2..] != [0, 0])
        );
    }
    #[test]
    fn switch_preserves_packet_loss_gap_notice_and_clears_disconnect_or_switch_failed() {
        use std::sync::atomic::AtomicU8;
        static SW_PHASE: AtomicU8 = AtomicU8::new(0);
        SW_PHASE.store(0, SeqCst);

        fn controlled(
            ch: usize,
            id: String,
            tx: mpsc::SyncSender<Event>,
            stop: Arc<Stop>,
            _start: u64,
            offset: u64,
        ) {
            if tx.send(Event::Health(ch, id != "unavailable")).is_err() || id == "unavailable" {
                return;
            }
            let mut n = 0u64;
            let mut sent_gap = false;
            let mut sent_drop = false;
            let mut sent_peer_drop = false;
            while !stop.stopped() {
                let phase = SW_PHASE.load(SeqCst);
                if ch == 0 {
                    if phase == 1 && id == "mic-b" && !sent_drop {
                        sent_drop = true;
                        let _ = tx.send(Event::Health(0, false));
                    } else if phase == 2 && id == "mic-c" && !sent_gap {
                        sent_gap = true;
                        let _ = tx.send(Event::Gap(0, offset + n * 160, Discontinuity::Missing(320)));
                    }
                    if tx
                        .send(Event::Samples(0, offset + n * 160, vec![0.25; 160], 16000))
                        .is_err()
                    {
                        break;
                    }
                } else {
                    if phase == 3 && !sent_peer_drop {
                        sent_peer_drop = true;
                        let _ = tx.send(Event::Health(1, false));
                    }
                    if phase < 3
                        && tx
                            .send(Event::Samples(1, offset + n * 160, vec![-0.25; 160], 16000))
                            .is_err()
                    {
                        break;
                    }
                }
                n += 1;
                thread::sleep(Duration::from_millis(10));
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let mut recorder = Recorder::default();
        recorder
            .launch(db.clone(), Some(id), ["mic-a".into(), "spk-b".into()], controlled)
            .unwrap();
        let wait_for = |pred: fn(&Status) -> bool, label: &str| {
            let begin = Instant::now();
            while !pred(&recorder.snapshot()) {
                assert!(
                    begin.elapsed() < Duration::from_secs(4),
                    "timed out waiting for {label}: {:?}",
                    recorder.snapshot().warning
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        wait_for(|s| s.mode == "recording" && s.live == [true, true], "initial recording");

        // 1. Clean switch clears that channel's switch-failed warning.
        recorder.switch(0, "unavailable".into()).unwrap();
        wait_for(|s| s.warning == "Microphone switch failed. Previous device kept.", "switch failed warning");
        recorder.switch(0, "mic-b".into()).unwrap();
        wait_for(|s| s.sources[0].as_deref() == Some("mic-b") && s.warning.is_empty(), "switch cleared switch-failed warning");

        // 2. Clean switch clears that channel's disconnect warning.
        SW_PHASE.store(1, SeqCst);
        wait_for(|s| s.live == [false, true] && s.warning.contains("disconnected"), "mic-b disconnect");
        recorder.switch(0, "mic-c".into()).unwrap();
        wait_for(|s| s.sources[0].as_deref() == Some("mic-c") && s.live == [true, true] && s.warning.is_empty(), "switch cleared disconnect warning");

        // 3. Clean switch preserves a genuine packet-loss gap warning.
        SW_PHASE.store(2, SeqCst);
        wait_for(|s| s.warning.contains("ms gap"), "packet-loss gap warning");
        let gap_before = recorder.snapshot().warning;
        recorder.switch(0, "mic-d".into()).unwrap();
        wait_for(|s| s.sources[0].as_deref() == Some("mic-d"), "switch to mic-d");
        assert_eq!(recorder.snapshot().warning, gap_before);

        // 4. Even when the peer channel is down, clean switch on ch0 must NOT overwrite ch0's surviving gap notice.
        SW_PHASE.store(3, SeqCst);
        wait_for(|s| s.live == [true, false] && s.warning.contains("disconnected"), "peer disconnect");
        // Re-emit gap notice on ch0 so s.warning holds ch0's gap notice while ch1 is disconnected.
        recorder.switch(0, "mic-c".into()).unwrap();
        wait_for(|s| s.sources[0].as_deref() == Some("mic-c"), "switch back to mic-c");
        SW_PHASE.store(2, SeqCst);
        wait_for(|s| s.warning.contains("ms gap"), "gap warning while peer down");
        let gap_while_peer_down = recorder.snapshot().warning;
        recorder.switch(0, "mic-e".into()).unwrap();
        wait_for(|s| s.sources[0].as_deref() == Some("mic-e"), "switch to mic-e");
        assert_eq!(recorder.snapshot().warning, gap_while_peer_down);

        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
    }
    #[test]
    fn start_with_intent_ignores_intent_during_test_and_persists_during_record() {
        use crate::projects::{IntentMode, ProjectInput, ProjectTermInput, TermKind};
        use crate::project_schema::Audience;
        let temp = tempfile::tempdir().unwrap();
        let db = Arc::new(Library::open(temp.path().into()).unwrap());
        let mut recorder = Recorder::default();

        // test == true must ignore even an invalid project_id and title, creating zero DB rows.
        recorder
            .start_with_intent_inner(
                db.clone(),
                ["a".into(), "b".into()],
                true,
                StartOrgIntent {
                    mode: IntentMode::ExplicitProject,
                    project_id: Some(99999),
                    title: Some("Should never persist".into()),
                },
                generated,
            )
            .unwrap();
        wait(&recorder.status, "testing");
        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
        assert!(db.list("").unwrap().is_empty());

        // test == false persists ExplicitProject intent and pre-set title lock.
        let project = db
            .save_project(&ProjectInput {
                id: None,
                name: "Phoenix".into(),
                description: String::new(),
                client: String::new(),
                code: "PHX".into(),
                color: String::new(),
                default_audience: Audience::External,
                terms: vec![ProjectTermInput {
                    kind: TermKind::Vocabulary,
                    value: "Azure".into(),
                }],
            })
            .unwrap();
        recorder
            .start_with_intent_inner(
                db.clone(),
                ["a".into(), "b".into()],
                false,
                StartOrgIntent {
                    mode: IntentMode::ExplicitProject,
                    project_id: Some(project.id),
                    title: Some("Planned Review".into()),
                },
                generated,
            )
            .unwrap();
        wait(&recorder.status, "recording");
        recorder.control(Command::Stop).unwrap();
        wait(&recorder.status, "");
        let rows = db.list("").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["title"], "Planned Review");
        assert_eq!(rows[0]["org"]["primaryProjectId"], project.id);
        assert_eq!(rows[0]["org"]["assignmentSource"], "manual");
        assert_eq!(rows[0]["org"]["projectLocked"], true);
        assert_eq!(rows[0]["org"]["titleLocked"], true);
        assert_eq!(rows[0]["org"]["audience"], "Unknown");
        assert_eq!(rows[0]["org"]["audienceLocked"], false);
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
    pub sources: [Option<String>; 2],
    pub id: Option<i64>,
}
pub enum Command {
    Switch(usize, String),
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
        if let Command::Switch(channel, id) = &cmd {
            ensure!(
                *channel < 2 && !id.trim().is_empty(),
                crate::policy::notice("Choose an available audio device.")
            );
            ensure!(
                matches!(self.snapshot().mode.as_str(), "paused" | "recording"),
                crate::policy::notice("Only a recording or paused meeting can change devices.")
            );
        } else if !matches!(cmd, Command::Resume) {
            self.halt.store(true, SeqCst);
        }
        self.control
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Idle"))?
            .send((cmd, timestamp))
            .map_err(|_| anyhow::anyhow!("Recording ended"))
    }
    pub fn switch(&self, channel: usize, id: String) -> Result<()> {
        self.control(Command::Switch(channel, id))
    }
    pub fn start(&mut self, db: Arc<Library>, ids: Sources, test: bool) -> Result<()> {
        self.start_with_intent(db, ids, test, StartOrgIntent::default())
    }
    pub fn start_with_intent(
        &mut self,
        db: Arc<Library>,
        ids: Sources,
        test: bool,
        intent: StartOrgIntent,
    ) -> Result<()> {
        self.start_with_intent_inner(db, ids, test, intent, devices::capture)
    }
    fn start_with_intent_inner(
        &mut self,
        db: Arc<Library>,
        ids: Sources,
        test: bool,
        intent: StartOrgIntent,
        capture: Capture,
    ) -> Result<()> {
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
            Some(db.reserve_with_intent(chrono::Local::now().fixed_offset(), &intent)?)
        };
        self.launch(db, id, ids, capture)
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
            sources: ids.clone().map(|id| (!id.is_empty()).then_some(id)),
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
            s.sources = [None, None];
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
struct Input {
    stop: Arc<Stop>,
    thread: Option<thread::JoinHandle<()>>,
    rx: Receiver<Event>,
}
impl Input {
    fn open(
        capture: Capture,
        ch: usize,
        device: String,
        session: &Arc<AtomicBool>,
        start: u64,
        offset: u64,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(256);
        let stop = Arc::new(Stop {
            session: session.clone(),
            source: AtomicBool::new(false),
        });
        let flag = stop.clone();
        let thread = thread::spawn(move || capture(ch, device, tx, flag, start, offset));
        Self {
            stop,
            thread: Some(thread),
            rx,
        }
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        self.stop.source.store(true, SeqCst);
        let (_, empty) = mpsc::channel();
        drop(std::mem::replace(&mut self.rx, empty));
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}
struct Replacement {
    id: String,
    input: Input,
    started: Instant,
}
const SOURCE: [&str; 2] = ["Microphone", "Computer audio"];
fn gap_message(ch: usize, start: u64, frames: u64) -> String {
    format!(
        "{} at {} ms · {} ms gap",
        SOURCE[ch],
        start / 16,
        frames.div_ceil(16)
    )
}
fn storage_warning(free: u64) -> Option<bool> {
    (free < 1_000_000_000).then_some(free < 256_000_000)
}
type Capture = fn(usize, String, mpsc::SyncSender<Event>, Arc<Stop>, u64, u64);
fn run(
    db: &Library,
    id: Option<i64>,
    mut ids: Sources,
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
        let requested = [!ids[0].is_empty(), !ids[1].is_empty()];
        let mut established = false;
        let offset = line.position();
        let start = devices::qpc();
        let mut inputs: [Input; 2] = std::array::from_fn(|ch| {
            Input::open(capture, ch, ids[ch].clone(), &stop, start, offset)
        });
        let mut pending: [Option<Replacement>; 2] = [None, None];
        let mut disconnected = [None; 2];
        let mut disconnect_warning: [Option<String>; 2] = [None, None];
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
                Ok((Command::Switch(ch, device), time)) if established && id.is_some() => {
                    pending[ch] = (ids[ch] != device).then(|| Replacement {
                        input: Input::open(capture, ch, device.clone(), &stop, time, target),
                        id: device,
                        started: Instant::now(),
                    });
                    None
                }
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
            for (channel, input) in inputs.iter_mut().enumerate() {
                let packets: Box<dyn Iterator<Item = Event> + '_> = if action.is_some() {
                    Box::new(input.rx.iter())
                } else {
                    Box::new(input.rx.try_iter().take(256))
                };
                for packet in packets {
                    match packet {
                        Event::Samples(ch, stamp, data, rate) => {
                            if s.live[ch] {
                                s.levels[ch] = data
                                    .iter()
                                    .map(|v| v.abs())
                                    .fold(0., f32::max)
                                    .min(1.0)
                                    .sqrt();
                                last[ch] = Instant::now();
                            }
                            if let Some((at, lost)) = line.push(ch, stamp, &data, rate) {
                                s.warning = gap_message(ch, at, lost);
                                gaps.push(s.warning.clone());
                            }
                        }
                        Event::Health(ch, ok) => {
                            s.live[ch] = ok;
                            if !ok {
                                s.levels[ch] = 0.;
                                if disconnected[ch].is_none() {
                                    disconnected[ch] = Some(target);
                                    let msg = format!(
                                        "{} disconnected at {} ms. Retrying the same device.",
                                        SOURCE[ch], s.ms
                                    );
                                    s.warning = msg.clone();
                                    disconnect_warning[ch] = Some(msg);
                                    warning = true
                                }
                            }
                        }
                        Event::Gap(ch, stamp, gap) => {
                            match gap {
                                Discontinuity::Missing(frames) => {
                                    let msg = gap_message(ch, stamp.saturating_sub(frames), frames);
                                    // Loopback can stop delivering packets during silence.
                                    if ch == 0 {
                                        s.warning = msg.clone();
                                    }
                                    gaps.push(msg);
                                }
                                Discontinuity::Unknown => {
                                    gaps.push(format!("{} at {} ms · Windows reported a discontinuity. No confirmed loss.", SOURCE[ch], stamp / 16));
                                }
                            }
                        }
                    }
                }
                if action.is_none() {
                    if let Some(candidate) = pending[channel].take() {
                        match candidate.input.rx.try_recv() {
                            Ok(Event::Health(_, true)) => {
                                *input = candidate.input;
                                line.clear_source_from(channel, target);
                                ids[channel] = candidate.id;
                                s.sources[channel] = Some(ids[channel].clone());
                                s.live[channel] = true;
                                s.levels[channel] = 0.;
                                if let Some(at) = disconnected[channel].take() {
                                    gaps.push(format!(
                                        "{} disconnected at {} ms · {} ms gap",
                                        SOURCE[channel],
                                        at / 16,
                                        target.saturating_sub(at).div_ceil(16)
                                    ));
                                }
                                let was_disconnect_msg = disconnect_warning[channel].take();
                                let switch_failed = format!(
                                    "{} switch failed. Previous device kept.",
                                    SOURCE[channel]
                                );
                                if was_disconnect_msg.as_deref() == Some(s.warning.as_str())
                                    || s.warning == switch_failed
                                {
                                    s.warning.clear();
                                }
                                if s.warning.is_empty()
                                    && let Some(other_msg) = (0..2)
                                        .filter(|&other| requested[other] && !s.live[other])
                                        .find_map(|other| disconnect_warning[other].clone())
                                {
                                    s.warning = other_msg;
                                }
                            }
                            Err(mpsc::TryRecvError::Empty)
                                if candidate.started.elapsed() < Duration::from_millis(1500) =>
                            {
                                pending[channel] = Some(candidate)
                            }
                            _ => {
                                s.warning = format!(
                                    "{} switch failed. Previous device kept.",
                                    SOURCE[channel]
                                );
                            }
                        }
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
                    s.ms = offset / 16;
                    drop(s);
                    line.clear_pending();
                    if offset == 0 {
                        discard = true
                    } else if action.is_none() {
                        break true;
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
            if !s.live.iter().any(|v| *v)
                && target - offset > 32000
                && action.is_none()
                && pending.iter().all(Option::is_none)
            {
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
            for (ch, lost) in disconnected.iter_mut().enumerate() {
                if (s.live[ch] || action.is_some())
                    && let Some(at) = lost.take()
                {
                    let msg = format!(
                        "{} disconnected at {} ms · {} ms gap",
                        SOURCE[ch],
                        at / 16,
                        target.saturating_sub(at).div_ceil(16)
                    );
                    gaps.push(msg);
                    let was_disconnect_msg = disconnect_warning[ch].take();
                    if s.live[ch] && was_disconnect_msg.as_deref() == Some(s.warning.as_str()) {
                        if ready(requested, s.live) {
                            s.warning.clear();
                        } else if let Some(other_msg) = (0..2)
                            .filter(|&other| requested[other] && !s.live[other])
                            .find_map(|other| disconnect_warning[other].clone())
                        {
                            s.warning = other_msg;
                        }
                    }
                }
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
        drop(pending);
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
                Ok((Command::Switch(ch, device), _)) => {
                    ids[ch] = device.clone();
                    crate::control_lock(status).sources[ch] = Some(device);
                }
                Ok((Command::Resume, _)) => {
                    stop.store(false, SeqCst);
                    let mut s = crate::control_lock(status);
                    s.mode = "starting".into();
                    s.warning.clear();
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
