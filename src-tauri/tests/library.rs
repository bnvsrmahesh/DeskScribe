use meeting_assistant::library::*;
use serde_json::json;
#[test]
fn explorer_receives_a_native_meeting_folder() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().join("Test space, 音声")).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let path = db.dir(id).unwrap();
    assert!(path.is_dir());
    assert!(!path.to_string_lossy().contains('/'));
}
#[test]
fn windows_canonical_local_drive_allowed_but_unc_and_device_paths_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let extended = temp.path().canonicalize().unwrap();
    assert_eq!(valid_root(&extended).unwrap(), extended);
    let db = Library::open(extended).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    assert!(db.dir(id).unwrap().exists());
    for name in [
        r"\\server\share",
        r"\\?\UNC\server\share",
        r"\\.\pipe\example",
        r"relative",
    ] {
        let e = valid_root(std::path::Path::new(name)).unwrap_err();
        assert!(e.to_string().contains("local folder on this PC"));
    }
}
#[test]
fn changed_root_applies_only_to_new_meetings_and_persists() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let t = chrono::Local::now().fixed_offset();
    let before = db.reserve(t).unwrap();
    let old = db.dir(before).unwrap();
    let next = temp.path().join("New recordings");
    std::fs::create_dir(&next).unwrap();
    db.change_root(&next).unwrap();
    let after = db.reserve(t).unwrap();
    drop(db);
    let db = Library::open(temp.path().into()).unwrap();
    assert_eq!(db.recording_folder().unwrap(), next);
    assert_eq!(db.dir(before).unwrap(), old);
    assert!(db.dir(after).unwrap().starts_with(&next));
}
#[test]
fn recording_error_unlocks_row_without_overwriting_deletion() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    db.interrupt_recording(id).unwrap();
    assert_eq!(db.list("").unwrap()[0]["state"], "interrupted");
    db.state(id, "deleting", 0).unwrap();
    db.interrupt_recording(id).unwrap();
    assert_eq!(db.list("").unwrap()[0]["state"], "deleting");
    db.delete(id, false, false).unwrap();
}
#[test]
fn queue_reason_does_not_replace_audio_warning_and_retry_clears_reason() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    std::fs::write(db.dir(id).unwrap().join("Audio.wav"), [0; 60]).unwrap();
    db.finish(id, 1, true).unwrap();
    db.warn(id, "Device gap").unwrap();
    assert_eq!(db.claim().unwrap(), Some(id));
    db.fail_job(id, "Invalid WAV").unwrap();
    let item = &db.list("").unwrap()[0];
    assert_eq!(item["failure"], "Invalid WAV");
    assert_eq!(item["warning"], "Device gap");
    assert_eq!(item["state"], "failed");
    db.enqueue(id).unwrap();
    assert_eq!(db.list("").unwrap()[0]["failure"], "");
}
#[test]
fn poisoned_database_returns_an_error() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = db.db.lock().unwrap();
        panic!("test poisoning");
    }));
    assert!(db.list("").is_err());
}
#[test]
fn confirmed_deletion_recovers_after_filesystem_interruption() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    db.publish(
        id,
        &json!([{"ms":0,"speaker":"Me","text":"private"}]),
        false,
    )
    .unwrap();
    db.db.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_commit BEFORE DELETE ON meetings BEGIN SELECT RAISE(ABORT,'interrupt'); END;").unwrap();
    assert!(db.delete(id, false, false).is_err());
    assert!(!dir.join("Transcript.txt").exists());
    drop(db);
    let db = Library::open(temp.path().into()).unwrap();
    db.recover().unwrap();
    assert!(db.list("").unwrap().is_empty());
    assert!(db.list("private").unwrap().is_empty());
    assert!(!dir.exists());
}
#[test]
fn archived_corrections_preserve_original_and_never_restore_audio() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    std::fs::write(dir.join("Audio.wav"), [0; 64]).unwrap();
    let original = json!([{"ms":65000,"speaker":"Me","text":"original"}]);
    db.publish(id, &original, false).unwrap();
    db.delete(id, true, false).unwrap();
    let revised = json!([{"ms":65000,"speaker":"Remote Participants","text":"revised"}]);
    db.publish(id, &revised, true).unwrap();
    assert_eq!(db.list("revised").unwrap()[0]["state"], "archived");
    assert_eq!(db.segments(id, true).unwrap(), original);
    assert!(db.enqueue(id).is_err());
    assert!(!dir.join("Audio.wav").exists());
    assert!(
        render(&db.segments(id, false).unwrap(), true)
            .unwrap()
            .contains("    [00:01:05] Remote Participants\n    revised")
    );
}
#[test]
fn deletion_clears_private_partial_files_but_keeps_unmanaged_files() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    db.finish(id, 100, false).unwrap();
    for name in [
        "Transcript.txt.partial",
        "Transcript.json.partial",
        "Metadata.json.partial",
        "own.txt",
    ] {
        std::fs::write(dir.join(name), b"sample").unwrap();
    }
    db.delete(id, false, false).unwrap();
    assert!(dir.join("own.txt").exists());
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    assert!(db.list("").unwrap().is_empty());
}
#[test]
fn malformed_metadata_never_panics_on_recovery() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    std::fs::write(dir.join("Metadata.json"), b"[]").unwrap();
    let mut wav = meeting_assistant::timeline::header(640).to_vec();
    wav.resize(684, 0);
    std::fs::write(dir.join("Audio.wav"), wav).unwrap();
    db.recover().unwrap();
    assert_eq!(db.list("").unwrap()[0]["state"], "interrupted");
}
#[test]
fn reopened_database_recovers_pending_and_partial_only_once() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    db.finish(id, 1000, true).unwrap();
    assert_eq!(db.claim().unwrap(), Some(id));
    let pending = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(pending).unwrap();
    let mut wav = meeting_assistant::timeline::header(0).to_vec();
    wav.resize(64045, 0);
    std::fs::write(dir.join("Audio.wav.partial"), wav).unwrap();
    drop(db);
    let db = Library::open(temp.path().into()).unwrap();
    db.recover().unwrap();
    db.recover().unwrap();
    assert_eq!(db.claim().unwrap(), Some(id));
    assert_eq!(db.claim().unwrap(), None);
    assert_eq!(db.list("").unwrap()[0]["state"], "saved");
    assert_eq!(
        std::fs::metadata(dir.join("Audio.wav")).unwrap().len(),
        64044
    );
}
#[test]
fn collisions_midnight_recovery_and_search() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().to_owned()).unwrap();
    let time = chrono::DateTime::parse_from_rfc3339("2026-12-22T23:59:59+05:30").unwrap();
    let one = db.reserve(time).unwrap();
    let two = db.reserve(time).unwrap();
    assert_ne!(one, two);
    let path = db.dir(one).unwrap();
    assert!(path.ends_with("2026-12-22/23-59-59"));
    assert!(db.dir(two).unwrap().ends_with("23-59-59-02"));
    let mut wav = meeting_assistant::timeline::header(0).to_vec();
    wav.resize(64045, 0);
    std::fs::write(path.join("Audio.wav.partial"), wav).unwrap();
    db.recover().unwrap();
    assert_eq!(
        std::fs::metadata(path.join("Audio.wav")).unwrap().len(),
        64044
    );
    let rows = db.list("").unwrap();
    assert_eq!(
        rows.iter().find(|row| row["id"] == one).unwrap()["duration"],
        1000
    );
    let line = json!([{"ms":300,"speaker":"Me","text":"Sample lantern","source":0}]);
    db.publish(one, &line, false).unwrap();
    assert_eq!(db.list("lantern").unwrap().len(), 1);
    db.publish(
        one,
        &json!([{"ms":300,"speaker":"Me","text":"New umbrella","source":0}]),
        true,
    )
    .unwrap();
    assert!(db.list("lantern").unwrap().is_empty());
    assert_eq!(db.list("umbrella").unwrap().len(), 1);
    assert_eq!(db.segments(one, true).unwrap(), line);
    assert!(db.dir(-5).is_err());
    db.rename(one, "../../something").unwrap();
    assert_eq!(db.dir(one).unwrap(), path);
}
#[test]
fn queue_survives_interruption_and_preserves_audio() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    assert!(db.enqueue(id).is_err());
    let path = db.dir(id).unwrap().join("Audio.wav");
    std::fs::write(&path, vec![0; 128]).unwrap();
    db.finish(id, 1, false).unwrap();
    db.enqueue(id).unwrap();
    assert!(db.enqueue(id).is_err());
    assert_eq!(db.claim().unwrap(), Some(id));
    assert_eq!(db.claim().unwrap(), None);
    db.recover().unwrap();
    assert_eq!(db.claim().unwrap(), Some(id));
    db.state(id, "failed", 0).unwrap();
    assert!(path.exists());
}
#[test]
fn corrupted_partial_does_not_block_other_meetings() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    let p = dir.join("Audio.wav.partial");
    std::fs::write(&p, [9; 256]).unwrap();
    db.recover().unwrap();
    assert!(p.exists());
    let mut wav = meeting_assistant::timeline::header(0).to_vec();
    wav.resize(256, 0);
    std::fs::write(&p, wav).unwrap();
    std::fs::write(dir.join("Metadata.json"), b"{").unwrap();
    db.recover().unwrap();
    assert_eq!(db.list("").unwrap().len(), 1);
    assert_ne!(db.list("").unwrap()[0]["state"], "recording");
}
