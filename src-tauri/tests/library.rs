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
#[test]
fn delete_auto_retained_protects_non_speech_corrupt_and_non_ready_while_manual_delete_works() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let make_wav = |id: i64| {
        let wav = db.dir(id).unwrap().join("Audio.wav");
        std::fs::write(&wav, [5; 64]).unwrap();
        wav
    };
    let state_of = |id: i64| -> String {
        db.list("")
            .unwrap()
            .into_iter()
            .find(|m| m["id"] == id)
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    assert!(!has_speech_text(&json!(null)));
    assert!(!has_speech_text(&json!({})));
    assert!(!has_speech_text(&json!([])));
    assert!(!has_speech_text(&json!([{"ms":0,"speaker":"Me","text":"   \n "}])));
    assert!(!has_speech_text(&json!([{"ms":0,"speaker":"Me","text":"... --- !!!"}])));
    assert!(!has_speech_text(&json!([{"ms":0,"speaker":"Me","text":"[Silence]"}])));
    assert!(!has_speech_text(&json!([{"ms":0,"speaker":"Me","text":"[BLANK_AUDIO]"}])));
    assert!(!has_speech_text(&json!([{"ms":0,"speaker":"Me","text":"[Music]"}])));
    assert!(has_speech_text(&json!([{"ms":0,"speaker":"Me","text":"Please maintain silence."}])));

    // 1. Annotation-only [Silence] transcript is rejected by delete_auto_retained,
    //    leaves Audio.wav and legacy version intact, yet manual delete(id, true, false) succeeds.
    let silence_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let silence_wav = make_wav(silence_id);
    db.finish(silence_id, 1000, false).unwrap();
    db.publish(
        silence_id,
        &json!([{"ms":0,"speaker":"Me","text":"[Silence]"}]),
        false,
    )
    .unwrap();
    let err = db.delete_auto_retained(silence_id).unwrap_err();
    assert!(err.to_string().contains("no verified speech transcript"));
    assert!(silence_wav.exists());
    assert_eq!(state_of(silence_id), "ready");
    assert_eq!(
        db.segments(silence_id, false).unwrap(),
        json!([{"ms":0,"speaker":"Me","text":"[Silence]"}])
    );
    db.delete(silence_id, true, false).unwrap();
    assert!(!silence_wav.exists());
    assert_eq!(state_of(silence_id), "archived");

    // 2. Corrupt JSON and non-array JSON are rejected by delete_auto_retained.
    let corrupt_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let corrupt_wav = make_wav(corrupt_id);
    db.finish(corrupt_id, 1000, false).unwrap();
    db.db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(?,'not-json{',0)",
            [corrupt_id],
        )
        .unwrap();
    db.state(corrupt_id, "ready", 100).unwrap();
    assert!(db.delete_auto_retained(corrupt_id).is_err());
    assert!(corrupt_wav.exists());
    assert_eq!(state_of(corrupt_id), "ready");

    let non_array_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let non_array_wav = make_wav(non_array_id);
    db.finish(non_array_id, 1000, false).unwrap();
    db.db
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(?,'{\"text\":\"hello\"}',0)",
            [non_array_id],
        )
        .unwrap();
    db.state(non_array_id, "ready", 100).unwrap();
    assert!(db.delete_auto_retained(non_array_id).is_err());
    assert!(non_array_wav.exists());

    // 3. Non-ready states (failed, interrupted, queued, working) are rejected even with prior speech.
    for target_state in ["failed", "interrupted", "queued", "working"] {
        let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
        let wav = make_wav(id);
        db.finish(id, 1000, false).unwrap();
        db.publish(
            id,
            &json!([{"ms":0,"speaker":"Me","text":"Prior verified speech."}]),
            false,
        )
        .unwrap();
        if target_state == "failed" {
            db.state(id, "working", 0).unwrap();
            db.fail_job(id, "Disk error").unwrap();
        } else {
            db.state(id, target_state, 0).unwrap();
        }
        assert!(db.delete_auto_retained(id).is_err());
        assert!(wav.exists());
        assert_eq!(state_of(id), target_state);
    }

    // 4. Genuine speech in ready state without job failure is removed by delete_auto_retained.
    let genuine_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let genuine_wav = make_wav(genuine_id);
    db.finish(genuine_id, 1000, false).unwrap();
    db.publish(
        genuine_id,
        &json!([{"ms":0,"speaker":"Me","text":"Please maintain silence."}]),
        false,
    )
    .unwrap();
    db.delete_auto_retained(genuine_id).unwrap();
    assert!(!genuine_wav.exists());
    assert_eq!(state_of(genuine_id), "archived");
    assert_eq!(
        db.segments(genuine_id, false).unwrap(),
        json!([{"ms":0,"speaker":"Me","text":"Please maintain silence."}])
    );
}

#[test]
fn legacy_database_migrates_speech_metadata_and_list_ignores_unparseable_versions_without_parsing() {
    let temp = tempfile::tempdir().unwrap();
    let db_dir = temp.path().join("Database");
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("library.sqlite");
    let root = temp.path().join("Recordings").to_string_lossy().into_owned();

    // 1. Create a v0.2.0-era SQLite database without has_text / has_speech columns.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE meetings(
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 root TEXT NOT NULL,
                 folder TEXT NOT NULL,
                 started TEXT NOT NULL,
                 title TEXT NOT NULL DEFAULT '',
                 duration INTEGER DEFAULT 0,
                 state TEXT DEFAULT 'recording',
                 progress INTEGER DEFAULT 0,
                 warning TEXT DEFAULT '',
                 options TEXT NOT NULL DEFAULT '{}',
                 UNIQUE(root,folder)
             );
             CREATE TABLE versions(
                 id INTEGER PRIMARY KEY,
                 meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE,
                 content TEXT NOT NULL,
                 edited INTEGER NOT NULL
             );
             CREATE TABLE job_failures(
                 meeting INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,
                 reason TEXT NOT NULL
             );
             CREATE TABLE job_chunks(
                 meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE,
                 done INTEGER NOT NULL,
                 digest BLOB NOT NULL,
                 content TEXT NOT NULL,
                 PRIMARY KEY(meeting,done)
             );
             CREATE VIRTUAL TABLE searchable USING fts5(body);",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress) VALUES(1,?,?,?,?,1000,'ready',100)",
            rusqlite::params![root, "2026-01-01/10-00-01", "2026-01-01T10:00:01+00:00", "Silence meeting"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(1,?,0)",
            [json!([{"ms":0,"speaker":"Me","text":"[Silence]"}]).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress) VALUES(2,?,?,?,?,2000,'ready',100)",
            rusqlite::params![root, "2026-01-01/10-00-02", "2026-01-01T10:00:02+00:00", "Budget meeting"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(2,?,0)",
            [json!([{"ms":0,"speaker":"Me","text":"Budget approved."}]).to_string()],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress) VALUES(3,?,?,?,?,3000,'ready',100)",
            rusqlite::params![root, "2026-01-01/10-00-03", "2026-01-01T10:00:03+00:00", "Corrupt meeting"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(3,'corrupt-not-json{',0)",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress) VALUES(4,?,?,?,?,4000,'saved',0)",
            rusqlite::params![root, "2026-01-01/10-00-04", "2026-01-01T10:00:04+00:00", "Saved meeting"],
        )
        .unwrap();
    }

    // 2. Re-open with Library::open to trigger schema migration + backfill.
    let db = Library::open(temp.path().into()).unwrap();

    // 3. Verify legacy schema was migrated with has_text and has_speech columns.
    let columns: Vec<String> = {
        let conn = db.db.lock().unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(meetings)").unwrap();
        stmt.query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert!(
        columns.iter().any(|c| c == "has_text"),
        "meetings table must have migrated has_text column, found: {columns:?}"
    );
    assert!(
        columns.iter().any(|c| c == "has_speech"),
        "meetings table must have migrated has_speech column, found: {columns:?}"
    );

    // 4. Verify db.list("") returns migrated hasSpeech/text values without parsing versions.content.
    let rows = db.list("").unwrap();
    let row_by_id = |list: &[serde_json::Value], id: i64| -> serde_json::Value {
        list.iter().find(|r| r["id"] == id).unwrap().clone()
    };

    let m1 = row_by_id(&rows, 1);
    assert_eq!(m1["text"], true);
    assert_eq!(m1["hasSpeech"], false);

    let m2 = row_by_id(&rows, 2);
    assert_eq!(m2["text"], true);
    assert_eq!(m2["hasSpeech"], true);

    let m3 = row_by_id(&rows, 3);
    assert_eq!(m3["text"], true);
    assert_eq!(m3["hasSpeech"], false);

    let m4 = row_by_id(&rows, 4);
    assert_eq!(m4["text"], false);
    assert_eq!(m4["hasSpeech"], false);

    // Overwrite Meeting 2's raw versions.content with an unparseable sentinel;
    // db.list("") must not parse versions.content and must keep reporting persisted metadata.
    db.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE versions SET content = 'UNEXPECTED_LIVE_JSON_READ' WHERE meeting = 2",
            [],
        )
        .unwrap();
    let after_overwrite = db.list("").unwrap();
    let m2_after = row_by_id(&after_overwrite, 2);
    assert_eq!(m2_after["text"], true);
    assert_eq!(m2_after["hasSpeech"], true);

    // 5. Measure db.list("") latency across 200 synthetic ~15 KB transcript meetings (~3 MB total).
    let bench_temp = tempfile::tempdir().unwrap();
    let bench_db = Library::open(bench_temp.path().into()).unwrap();
    let mut segments = Vec::with_capacity(120);
    for idx in 0..120 {
        segments.push(json!({
            "ms": idx * 1000,
            "speaker": if idx % 2 == 0 { "Me" } else { "Remote Participants" },
            "text": "Quarterly engineering review covering latency budgets, audio capture reliability, and database query optimization."
        }));
    }
    let large_transcript = serde_json::Value::Array(segments);
    let approx_json_bytes = serde_json::to_string_pretty(&large_transcript).unwrap().len();
    assert!(
        approx_json_bytes >= 14_000,
        "expected ~15 KB transcript JSON, got {approx_json_bytes} bytes"
    );

    let base_time = chrono::DateTime::parse_from_rfc3339("2026-01-02T09:00:00+00:00").unwrap();
    for i in 0..200_i64 {
        let id = bench_db
            .reserve(base_time + chrono::Duration::seconds(i))
            .unwrap();
        bench_db.finish(id, 120_000, false).unwrap();
        bench_db.publish(id, &large_transcript, false).unwrap();
    }

    let start = std::time::Instant::now();
    let listed = bench_db.list("").unwrap();
    let elapsed = start.elapsed();
    assert_eq!(listed.len(), 200);
    assert!(
        listed
            .iter()
            .all(|row| row["text"] == true && row["hasSpeech"] == true)
    );
    eprintln!(
        "db.list(\"\") across 200 meetings (~{} bytes JSON each, ~{} KB total) took {:?}",
        approx_json_bytes,
        (approx_json_bytes * 200) / 1024,
        elapsed
    );
}

#[test]
fn library_list_scales_from_10_to_5000_meetings_without_json_parsing() {
    use std::time::Instant;
    let large_transcript = serde_json::json!(
        (0..120)
            .map(|idx| json!({
                "ms": idx * 1000,
                "speaker": if idx % 2 == 0 { "Me" } else { "Computer audio" },
                "text": "Quarterly review covering latency budgets, transcription reliability, and query optimization."
            }))
            .collect::<Vec<_>>()
    );
    let raw_json = serde_json::to_string_pretty(&large_transcript).unwrap();
    let mut timings = Vec::new();
    for count in [10usize, 100, 500, 1000, 5000] {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        {
            let mut db = lib.db.lock().unwrap();
            let tx = db.transaction().unwrap();
            for i in 1..=count {
                tx.execute(
                    "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress,has_text,has_speech) VALUES(?,'C:\\rec',?,'2026-01-01T10:00:00+00:00',?,120000,'ready',100,1,1)",
                    rusqlite::params![i as i64, format!("2026-01-01/10-00-{i:04}"), format!("Meeting {i}")],
                ).unwrap();
                tx.execute(
                    "INSERT INTO versions(meeting,content,edited) VALUES(?,?,0)",
                    rusqlite::params![i as i64, raw_json],
                ).unwrap();
            }
            tx.commit().unwrap();
        }
        let t0 = Instant::now();
        let rows = lib.list("").unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rows.len(), count);
        assert_eq!(rows[0]["hasSpeech"], true);
        timings.push((count, ms));
    }
    eprintln!("[P2.1 scale benchmark] db.list(\"\") timings (ms): {timings:?}");
    let ms_100 = timings.iter().find(|(c, _)| *c == 100).unwrap().1;
    assert!(ms_100 < 50.0, "100-meeting list took {ms_100:.2} ms (expected << 50 ms)");
}

#[test]
fn recover_protects_interrupted_older_archiving_on_non_speech_or_malformed_audio() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();

    // Simulate an interrupted automatic deletion started by an older version:
    // state='archiving' (options='{}' without manualArchive marker) on a [Silence] meeting.
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    std::fs::write(dir.join("Audio.wav"), [1u8; 64]).unwrap();
    db.finish(id, 4000, false).unwrap();
    db.publish(
        id,
        &json!([{"ms": 0, "end": 4000, "speaker": "Computer audio", "text": "[Silence]"}]),
        false,
    )
    .unwrap();
    db.db
        .lock()
        .unwrap()
        .execute("UPDATE meetings SET state='archiving', options='{}' WHERE id=?", [id])
        .unwrap();

    // On restart, recover() must NOT delete protected Audio.wav or mark it archived!
    db.recover().unwrap();
    assert!(
        dir.join("Audio.wav").is_file(),
        "protected Audio.wav must survive recover() from an interrupted old archiving state"
    );
    let row = &db.list("").unwrap()[0];
    assert_eq!(row["state"], "ready");

    // Genuine verified speech left in 'archiving' WITHOUT manualArchive (e.g. interrupted v0.3.1
    // auto-delete on verified speech) still finishes cleanly.
    let genuine_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let genuine_dir = db.dir(genuine_id).unwrap();
    std::fs::write(genuine_dir.join("Audio.wav"), [2u8; 64]).unwrap();
    db.finish(genuine_id, 4000, false).unwrap();
    db.publish(
        genuine_id,
        &json!([{"ms": 0, "end": 4000, "speaker": "Me", "text": "Genuine speech here."}]),
        false,
    )
    .unwrap();
    db.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE meetings SET state='archiving', options='{}' WHERE id=?",
            [genuine_id],
        )
        .unwrap();
    db.recover().unwrap();
    assert!(!genuine_dir.join("Audio.wav").exists());
    let genuine_row = db
        .list("")
        .unwrap()
        .into_iter()
        .find(|r| r["id"] == genuine_id)
        .unwrap();
    assert_eq!(genuine_row["state"], "archived");

    // Interrupted explicit manual audio-only deletion on [Silence] still finishes on restart:
    // hold an open handle on Audio.wav so fs::remove_file fails with sharing violation right
    // after committing `state='archiving'` and `manualArchive=true`.
    let manual_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let manual_dir = db.dir(manual_id).unwrap();
    let manual_wav = manual_dir.join("Audio.wav");
    std::fs::write(&manual_wav, [3u8; 64]).unwrap();
    db.finish(manual_id, 4000, false).unwrap();
    db.publish(
        manual_id,
        &json!([{"ms": 0, "end": 4000, "speaker": "Computer audio", "text": "[Silence]"}]),
        false,
    )
    .unwrap();
    let hold = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&manual_wav)
            .unwrap()
    };
    assert!(db.delete(manual_id, true, false).is_err());
    drop(hold);
    db.recover().unwrap();
    assert!(
        !manual_wav.exists(),
        "interrupted manual audio-only delete should finish after restart"
    );

    // Unavailable storage/folder during recover() of an 'archiving' row must keep state='archiving'
    // and warn instead of silently marking it 'archived'.
    let offline_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    db.finish(offline_id, 4000, false).unwrap();
    db.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE meetings SET state='archiving', options='{}', root=? WHERE id=?",
            rusqlite::params![
                temp.path().join("MissingDrive").to_string_lossy().as_ref(),
                offline_id
            ],
        )
        .unwrap();
    db.recover().unwrap();
    let offline_row = db
        .list("")
        .unwrap()
        .into_iter()
        .find(|r| r["id"] == offline_id)
        .unwrap();
    assert_eq!(offline_row["state"], "archiving");
    assert_eq!(
        offline_row["warning"],
        "Removal incomplete. Check storage access and restart to retry."
    );
}

#[test]
fn malformed_transcript_missing_timestamps_or_speaker_never_qualifies_for_auto_deletion() {
    // Missing ms / speaker / invalid bounds / empty speaker must be rejected by has_speech_text.
    for bad in [
        json!([{"text": "Hello team, welcome."}]),
        json!([{"ms": 100, "text": "Missing speaker"}]),
        json!([{"speaker": "Me", "text": "Missing timestamp"}]),
        json!([{"ms": -10, "speaker": "Me", "text": "Negative timestamp"}]),
        json!([{"ms": 100, "speaker": "   ", "text": "Blank speaker"}]),
        json!([{"ms": 500, "end": 100, "speaker": "Me", "text": "Inverted end"}]),
        json!([{"ms": 0, "speaker": "Me", "text": "Valid first"}, {"text": "Malformed second"}]),
    ] {
        assert!(
            !has_speech_text(&bad),
            "malformed transcript must return has_speech_text=false: {bad}"
        );
    }

    // Legacy v0.2.0 format without explicit `end` but valid `ms`, `speaker`, `text` remains valid.
    assert!(has_speech_text(&json!([
        {"ms": 0, "speaker": "Me", "text": "Please maintain silence."}
    ])));

    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    std::fs::write(dir.join("Audio.wav"), [9u8; 64]).unwrap();
    db.finish(id, 4000, false).unwrap();
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(?, '{\"0\":0}', 0)",
            [id],
        )
        .ok();
        // Store a malformed JSON array missing `ms` and `speaker` directly in versions + stale has_speech=1
        conn.execute("DELETE FROM versions WHERE meeting=?", [id]).unwrap();
        conn.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(?, '[{\"text\":\"Hello team\"}]', 0)",
            [id],
        )
        .unwrap();
        conn.execute(
            "UPDATE meetings SET state='ready', has_text=1, has_speech=1 WHERE id=?",
            [id],
        )
        .unwrap();
    }
    assert!(
        db.delete_auto_retained(id).is_err(),
        "delete_auto_retained must reject malformed transcript missing timestamp/speaker"
    );
    assert!(dir.join("Audio.wav").is_file());
}

#[test]
fn empty_retranscription_never_replaces_usable_current_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let dir = db.dir(id).unwrap();
    std::fs::write(dir.join("Audio.wav"), [4u8; 64]).unwrap();
    db.finish(id, 5000, false).unwrap();

    let usable = json!([
        {"source": 0, "ms": 0, "end": 2200, "speaker": "Me", "text": "Approved release notes."}
    ]);
    db.publish(id, &usable, false).unwrap();
    let orig_json = std::fs::read_to_string(dir.join("Transcript.json")).unwrap();
    let orig_txt = std::fs::read_to_string(dir.join("Transcript.txt")).unwrap();

    // Simulate failed retranscription returning [] while meeting is queued/working.
    db.enqueue(id).unwrap();
    assert_eq!(db.claim().unwrap(), Some(id));
    assert!(
        db.publish(id, &json!([]), false).is_err(),
        "empty retranscription must not overwrite a usable current transcript"
    );
    assert!(
        db.publish(
            id,
            &json!([{"source": 0, "ms": 0, "end": 1000, "speaker": "Me", "text": "[Silence]"}]),
            false
        )
        .is_err(),
        "annotation-only retranscription must not overwrite a usable current transcript"
    );

    // Current version, search index, and exported transcript files must remain intact.
    assert_eq!(db.segments(id, false).unwrap(), usable);
    assert_eq!(std::fs::read_to_string(dir.join("Transcript.json")).unwrap(), orig_json);
    assert_eq!(std::fs::read_to_string(dir.join("Transcript.txt")).unwrap(), orig_txt);
    assert_eq!(db.list("Approved").unwrap().len(), 1);

    // Retranscribing an annotation-only [Silence] transcript into clean [] remains allowed.
    let silence_id = db.reserve(chrono::Local::now().fixed_offset()).unwrap();
    let silence_dir = db.dir(silence_id).unwrap();
    std::fs::write(silence_dir.join("Audio.wav"), [5u8; 64]).unwrap();
    db.finish(silence_id, 5000, false).unwrap();
    db.publish(
        silence_id,
        &json!([{"source": 1, "ms": 0, "end": 5000, "speaker": "Computer audio", "text": "[Silence]"}]),
        false,
    )
    .unwrap();
    db.enqueue(silence_id).unwrap();
    assert_eq!(db.claim().unwrap(), Some(silence_id));
    db.publish(silence_id, &json!([]), false).unwrap();
    assert_eq!(db.segments(silence_id, false).unwrap(), json!([]));
}

#[test]
fn project_schema_migrates_v031_library_idempotently_and_preserves_all_legacy_data() {
    use meeting_assistant::project_schema::CURRENT_SCHEMA_VERSION;

    let temp = tempfile::tempdir().unwrap();
    let db_dir = temp.path().join("Database");
    std::fs::create_dir_all(&db_dir).unwrap();
    let db_path = db_dir.join("library.sqlite");
    let root = temp.path().join("Recordings").to_string_lossy().into_owned();
    let transcript_speech = json!([{"ms": 0, "speaker": "Me", "text": "Kickoff roadmap review"}]);
    let transcript_silence = json!([{"ms": 0, "speaker": "Me", "text": "[Silence]"}]);

    // 1. Build a populated v0.3.1 SQLite DB (with all v0.3.1 tables and triggers).
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE meetings(id INTEGER PRIMARY KEY AUTOINCREMENT, root TEXT NOT NULL, folder TEXT NOT NULL, started TEXT NOT NULL, title TEXT NOT NULL DEFAULT '', duration INTEGER DEFAULT 0, state TEXT DEFAULT 'recording', progress INTEGER DEFAULT 0, warning TEXT DEFAULT '', options TEXT NOT NULL DEFAULT '{}', has_text INTEGER NOT NULL DEFAULT 0, has_speech INTEGER NOT NULL DEFAULT 0, UNIQUE(root,folder));
             CREATE TABLE versions(id INTEGER PRIMARY KEY, meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE, content TEXT NOT NULL, edited INTEGER NOT NULL);
             CREATE TABLE job_failures(meeting INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE, reason TEXT NOT NULL);
             CREATE TABLE job_chunks(meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE, done INTEGER NOT NULL, digest BLOB NOT NULL, content TEXT NOT NULL, PRIMARY KEY(meeting,done));
             CREATE TRIGGER clear_job_chunks AFTER UPDATE OF state ON meetings WHEN NEW.state IN ('ready','archiving','archived','deleting') BEGIN DELETE FROM job_chunks WHERE meeting=NEW.id; END;
             CREATE TRIGGER clear_job_error AFTER UPDATE OF state ON meetings WHEN NEW.state!='failed' BEGIN DELETE FROM job_failures WHERE meeting=NEW.id; END;
             CREATE VIRTUAL TABLE searchable USING fts5(body);",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress,options,has_text,has_speech)
             VALUES(1,?,'2026-02-01/09-00-00','2026-02-01T09:00:00+00:00','Alpha Planning',60000,'ready',100,'{\"disableVocab\":true}',1,1)",
            [&root],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO versions(id,meeting,content,edited) VALUES(10,1,?,0)",
            [transcript_speech.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO searchable(rowid,body) VALUES(1,'Kickoff roadmap review')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress,options,has_text,has_speech)
             VALUES(2,?,'2026-02-01/10-00-00','2026-02-01T10:00:00+00:00','',30000,'working',50,'{}',0,0)",
            [&root],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO job_chunks(meeting,done,digest,content) VALUES(2,64000,X'010203','chunk-body')",
            [],
        )
        .unwrap();

        conn.execute(
            "INSERT INTO meetings(id,root,folder,started,title,duration,state,progress,options,has_text,has_speech)
             VALUES(3,?,'2026-02-01/11-00-00','2026-02-01T11:00:00+00:00','   ',15000,'failed',25,'{}',1,0)",
            [&root],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO versions(id,meeting,content,edited) VALUES(11,3,?,0)",
            [transcript_silence.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO job_failures(meeting,reason) VALUES(3,'Simulated decode error')",
            [],
        )
        .unwrap();
    }

    // 2. First open migrates v0.3.1 -> v0.4.0 project schema.
    let lib = Library::open(temp.path().into()).unwrap();
    let initial_rows: Vec<(i64, Option<i64>, String, i64, i64, String, i64, i64, String)> = {
        let conn = lib.db.lock().unwrap();
        let fk: i64 = conn.query_row("PRAGMA foreign_keys", [], |r| r.get(0)).unwrap();
        let jm: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
        assert_eq!(fk, 1);
        assert_eq!(jm.to_lowercase(), "wal");
        assert_eq!(sync, 2);

        let sv: String = conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key='project_schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sv, CURRENT_SCHEMA_VERSION.to_string());

        let triggers: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='trigger' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(triggers, vec!["clear_job_chunks", "clear_job_error"]);

        let mut stmt = conn
            .prepare(
                "SELECT meeting_id, primary_project_id, assignment_source, project_locked, title_locked, organization_state, layout_version, placement_revision, updated_at
                 FROM meeting_organization ORDER BY meeting_id",
            )
            .unwrap();
        stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
    };

    assert_eq!(initial_rows.len(), 3);
    assert_eq!(
        (
            initial_rows[0].0,
            initial_rows[0].1,
            initial_rows[0].2.as_str(),
            initial_rows[0].3,
            initial_rows[0].4,
            initial_rows[0].5.as_str(),
            initial_rows[0].6,
            initial_rows[0].7,
        ),
        (1, None, "unassigned", 0, 1, "complete", 0, 1)
    );
    assert_eq!(initial_rows[1].4, 0);
    assert_eq!(initial_rows[1].6, 0);
    assert_eq!(initial_rows[1].5, "complete");
    assert_eq!(initial_rows[2].4, 0);
    assert_eq!(initial_rows[2].6, 0);
    assert_eq!(initial_rows[2].5, "complete");

    // Verify all legacy data remains intact.
    assert_eq!(lib.segments(1, false).unwrap(), transcript_speech);
    assert_eq!(lib.segments(3, false).unwrap(), transcript_silence);
    let listed = lib.list("").unwrap();
    let by_id = |id: i64| listed.iter().find(|r| r["id"] == id).unwrap().clone();
    assert_eq!(by_id(1)["hasSpeech"], true);
    assert_eq!(by_id(1)["disableVocab"], true);
    assert_eq!(by_id(2)["processedMs"], 1000);
    assert_eq!(by_id(3)["failure"], "Simulated decode error");
    assert_eq!(by_id(3)["hasSpeech"], false);
    assert_eq!(lib.list("roadmap").unwrap().len(), 1);
    drop(lib);

    // 3. Second open via a separate observer connection verifies PRAGMA data_version is unchanged
    //    and total_changes() on the reopened connection is 0.
    let observer = rusqlite::Connection::open(&db_path).unwrap();
    let dv_before: i64 = observer
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();

    let lib2 = Library::open(temp.path().into()).unwrap();
    {
        let conn2 = lib2.db.lock().unwrap();
        assert_eq!(
            conn2.total_changes(),
            0,
            "second Library::open must execute zero row mutations"
        );
        let second_rows: Vec<(i64, Option<i64>, String, i64, i64, String, i64, i64, String)> = conn2
            .prepare(
                "SELECT meeting_id, primary_project_id, assignment_source, project_locked, title_locked, organization_state, layout_version, placement_revision, updated_at
                 FROM meeting_organization ORDER BY meeting_id",
            )
            .unwrap()
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(second_rows, initial_rows);
    }
    let dv_after: i64 = observer
        .query_row("PRAGMA data_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        dv_after, dv_before,
        "second Library::open must not commit any write transaction"
    );
}

#[test]
fn project_schema_rejects_unfiled_in_validator_and_sqlite_check() {
    use meeting_assistant::project_schema::validate_project_name;

    for reserved in ["Unfiled", "unfiled", "  UNFILED  ", "Ｕｎｆｉｌｅｄ"] {
        assert!(
            validate_project_name(reserved).is_err(),
            "validate_project_name must reject {reserved:?}"
        );
    }

    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path().into()).unwrap();
    let conn = lib.db.lock().unwrap();
    for bad in ["Unfiled", "unfiled", "  UNFILED  "] {
        let err = conn
            .execute(
                "INSERT INTO projects(name,normalized_name,folder_key,created_at,updated_at) VALUES(?1,?2,?3,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
                rusqlite::params![bad, bad, format!("fk-{bad}")],
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("CHECK constraint failed"),
            "expected CHECK constraint failure for {bad:?}, got: {err}"
        );
    }
}

#[test]
fn project_schema_enforces_restrict_on_projects_and_cascade_on_meetings() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path().into()).unwrap();
    let id = lib.reserve(chrono::Local::now().fixed_offset()).unwrap();
    lib.publish(
        id,
        &json!([{"ms": 0, "speaker": "Me", "text": "Constraint test"}]),
        false,
    )
    .unwrap();

    let conn = lib.db.lock().unwrap();
    let version_id: i64 = conn
        .query_row("SELECT id FROM versions WHERE meeting=?", [id], |r| r.get(0))
        .unwrap();

    conn.execute(
        "INSERT INTO projects(id,name,normalized_name,folder_key,created_at,updated_at)
         VALUES(100,'Alpha','alpha','alpha','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
        [],
    )
    .unwrap();

    // Reference project from meeting_organization (created by reserve()), meeting_project_links, and confirmed_examples.
    assert_eq!(
        conn.execute(
            "UPDATE meeting_organization
             SET primary_project_id=100, assignment_source='manual', updated_at='2026-01-01T00:00:00Z'
             WHERE meeting_id=?",
            [id],
        )
        .unwrap(),
        1
    );
    conn.execute(
        "INSERT INTO meeting_project_links(meeting_id,project_id,confirmed_at) VALUES(?,100,'2026-01-01T00:00:00Z')",
        [id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO confirmed_examples(meeting_id,project_id,transcript_version_id,confirmed_at) VALUES(?,100,?,'2026-01-01T00:00:00Z')",
        rusqlite::params![id, version_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO classification_results(meeting_id,transcript_version_id,input_key,algorithm_version,model_key,candidates_json,outcome,created_at)
         VALUES(?,?,'in-1','v1','m1','[]','needs_review','2026-01-01T00:00:00Z')",
        rusqlite::params![id, version_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO organization_jobs(meeting_id,kind,input_key,next_attempt_at)
         VALUES(?,'classify','in-1','2026-01-01T00:00:00Z')",
        [id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO organization_history(batch_id,meeting_id,op_type,prev_meta_json,next_meta_json,confirmed_by,created_at)
         VALUES('b1',?,'assign','{}','{}','user','2026-01-01T00:00:00Z')",
        [id],
    )
    .unwrap();

    let err = conn.execute("DELETE FROM projects WHERE id=100", []).unwrap_err();
    assert!(
        err.to_string().contains("FOREIGN KEY constraint failed"),
        "expected ON DELETE RESTRICT error, got: {err}"
    );

    // Deleting the meeting cascades all meeting-scoped records.
    conn.execute("DELETE FROM meetings WHERE id=?", [id]).unwrap();
    for table in [
        "meeting_organization",
        "meeting_project_links",
        "confirmed_examples",
        "classification_results",
        "organization_jobs",
        "organization_history",
    ] {
        let count: i64 = conn
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE meeting_id=?"),
                [id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "expected {table} to cascade delete for meeting {id}");
    }

    // Once meeting references are gone, deleting the project succeeds.
    assert_eq!(conn.execute("DELETE FROM projects WHERE id=100", []).unwrap(), 1);
}

#[test]
fn project_schema_movement_journal_allows_multiple_terminal_rows_but_one_active_row() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path().into()).unwrap();
    let conn = lib.db.lock().unwrap();

    let insert = |op_id: &str, phase: &str| {
        conn.execute(
            "INSERT INTO movement_journal(operation_id,meeting_id,expected_revision,root,old_relative_path,new_relative_path,prev_meta_json,next_meta_json,phase,created_at,updated_at)
             VALUES(?,42,1,'root','a','b','{}','{}',?,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
            rusqlite::params![op_id, phase],
        )
    };

    insert("op-committed-1", "committed").unwrap();
    insert("op-committed-2", "committed").unwrap();
    insert("op-rolled-back-1", "rolled_back").unwrap();
    insert("op-rolled-back-2", "rolled_back").unwrap();

    insert("op-active-prepared", "prepared").unwrap();
    for conflicting in ["prepared", "moved", "quarantined"] {
        let err = insert(&format!("op-conflict-{conflicting}"), conflicting).unwrap_err();
        assert!(
            err.to_string().contains("UNIQUE constraint failed"),
            "expected idx_movement_active failure for {conflicting}, got: {err}"
        );
    }

    conn.execute(
        "UPDATE movement_journal SET phase='moved' WHERE operation_id='op-active-prepared'",
        [],
    )
    .unwrap();
    assert!(insert("op-conflict-after-moved", "quarantined").is_err());

    conn.execute(
        "UPDATE movement_journal SET phase='committed' WHERE operation_id='op-active-prepared'",
        [],
    )
    .unwrap();
    insert("op-active-quarantined", "quarantined").unwrap();
}

#[test]
fn project_crud_summary_stats_remove_and_intent_end_to_end() {
    use meeting_assistant::project_schema::Audience;
    use meeting_assistant::projects::{
        IntentMode, ProjectInput, ProjectTermInput, RemoveResolution, SnapshotFilter,
        StartOrgIntent, TermKind, whisper_hints_for_project,
    };

    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();

    // 1. Validation, collision rejection, term deduplication.
    assert!(
        db.save_project(&ProjectInput {
            id: None,
            name: "Unfiled".into(),
            description: String::new(),
            client: String::new(),
            code: String::new(),
            color: String::new(),
            default_audience: Audience::Unknown,
            terms: vec![],
        })
        .is_err()
    );
    let phoenix = db
        .save_project(&ProjectInput {
            id: None,
            name: "Phoenix".into(),
            description: "Cloud migration".into(),
            client: "Acme".into(),
            code: "PHX".into(),
            color: "#2563eb".into(),
            default_audience: Audience::External,
            terms: vec![
                ProjectTermInput {
                    kind: TermKind::Vocabulary,
                    value: "Databricks".into(),
                },
                ProjectTermInput {
                    kind: TermKind::Vocabulary,
                    value: "  databricks ".into(),
                },
                ProjectTermInput {
                    kind: TermKind::Alias,
                    value: "PHX Core".into(),
                },
                ProjectTermInput {
                    kind: TermKind::TranscriptionVariant,
                    value: "Feenix".into(),
                },
                ProjectTermInput {
                    kind: TermKind::Exclusion,
                    value: "Phoenix city".into(),
                },
            ],
        })
        .unwrap();
    assert_eq!(phoenix.terms.len(), 4);
    assert!(
        db.save_project(&ProjectInput {
            id: None,
            name: " phoenix ".into(),
            description: String::new(),
            client: String::new(),
            code: String::new(),
            color: String::new(),
            default_audience: Audience::Unknown,
            terms: vec![],
        })
        .is_err()
    );
    {
        let conn = db.db.lock().unwrap();
        assert_eq!(
            whisper_hints_for_project(&conn, phoenix.id).unwrap(),
            vec!["Databricks", "PHX Core"]
        );
    }

    // 2. Reserve across two roots and verify summary stats + distinct root_paths.
    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T10:00:00+00:00").unwrap();
    let m1 = db
        .reserve_with_intent(
            t1,
            &StartOrgIntent {
                mode: IntentMode::ExplicitProject,
                project_id: Some(phoenix.id),
                title: Some("Migration Kickoff".into()),
            },
        )
        .unwrap();
    let root1 = db.root().to_string_lossy().into_owned();
    db.finish(m1, 45_000, true).unwrap(); // queued

    let alt_root = temp.path().join("SecondRoot");
    std::fs::create_dir(&alt_root).unwrap();
    db.change_root(&alt_root).unwrap();
    let t2 = chrono::DateTime::parse_from_rfc3339("2026-12-24T11:30:00+00:00").unwrap();
    let m2 = db
        .reserve_with_intent(
            t2,
            &StartOrgIntent {
                mode: IntentMode::ExplicitProject,
                project_id: Some(phoenix.id),
                title: None,
            },
        )
        .unwrap();
    db.finish(m2, 90_000, false).unwrap();
    db.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE meeting_organization SET organization_state = 'needs_review' WHERE meeting_id = ?",
            [m2],
        )
        .unwrap();

    let summaries = db.list_projects(false).unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].meeting_count, 2);
    assert_eq!(summaries[0].total_duration_ms, 135_000);
    assert_eq!(summaries[0].pending_transcription_count, 1);
    assert_eq!(summaries[0].needs_review_count, 1);
    assert_eq!(summaries[0].last_meeting_at.as_deref(), Some(t2.to_rfc3339().as_str()));
    assert_eq!(summaries[0].root_paths.len(), 2);
    assert!(summaries[0].root_paths.contains(&root1));
    assert!(
        summaries[0]
            .root_paths
            .contains(&alt_root.to_string_lossy().into_owned())
    );

    // 3. Archive hides from active list & default list_filtered, preserves browsing via include_archived.
    db.archive_project(phoenix.id).unwrap();
    assert!(db.list_projects(false).unwrap().is_empty());
    assert!(
        db.list_filtered(&SnapshotFilter {
            include_archived: false,
            ..Default::default()
        })
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        db.list_filtered(&SnapshotFilter {
            include_archived: true,
            ..Default::default()
        })
        .unwrap()
        .len(),
        2
    );
    assert_eq!(db.list("").unwrap().len(), 2);
    db.restore_project(phoenix.id).unwrap();

    // 4. Rename updates title_locked independently.
    db.rename(m2, "Cutover Plan").unwrap();
    let m2_row = db
        .list_filtered(&SnapshotFilter {
            review_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(m2_row.len(), 1);
    assert_eq!(m2_row[0]["id"], m2);
    assert_eq!(m2_row[0]["org"]["titleLocked"], true);
    db.rename(m2, "   ").unwrap();
    let m2_cleared = db
        .list_filtered(&SnapshotFilter {
            review_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(m2_cleared[0]["org"]["titleLocked"], false);

    // 5. Remove preview & confirm with overlapping secondary links + confirmed examples.
    let atlas = db
        .save_project(&ProjectInput {
            id: None,
            name: "Atlas".into(),
            description: String::new(),
            client: String::new(),
            code: "ATL".into(),
            color: String::new(),
            default_audience: Audience::Internal,
            terms: vec![],
        })
        .unwrap();
    let m3 = db
        .reserve_with_intent(t2 + chrono::Duration::minutes(30), &StartOrgIntent::default())
        .unwrap();
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "INSERT INTO meeting_project_links(meeting_id, project_id, confirmed_at) VALUES(?1, ?2, ?3)",
            rusqlite::params![m3, phoenix.id, "2026-12-24T12:00:00Z"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO meeting_project_links(meeting_id, project_id, confirmed_at) VALUES(?1, ?2, ?3)",
            rusqlite::params![m3, atlas.id, "2026-12-24T12:00:00Z"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO confirmed_examples(meeting_id, project_id, transcript_version_id, confirmed_at) VALUES(?1, ?2, NULL, ?3)",
            rusqlite::params![m1, phoenix.id, "2026-12-24T12:00:00Z"],
        )
        .unwrap();
    }
    let preview = db.project_remove_preview(phoenix.id).unwrap();
    assert_eq!(preview.primary_meeting_count, 2);
    assert_eq!(preview.secondary_link_count, 1);
    assert_eq!(preview.confirmed_example_count, 1);

    // Direct SQL delete MUST fail due to ON DELETE RESTRICT.
    assert!(
        db.db
            .lock()
            .unwrap()
            .execute("DELETE FROM projects WHERE id = ?", [phoenix.id])
            .is_err()
    );

    db.project_remove_confirm(phoenix.id, RemoveResolution::Reassign(atlas.id))
        .unwrap();
    assert!(db.get_project(phoenix.id).is_err());
    let atlas_after = db.project_remove_preview(atlas.id).unwrap();
    assert_eq!(atlas_after.primary_meeting_count, 2);
    assert_eq!(atlas_after.secondary_link_count, 1);
    assert_eq!(atlas_after.confirmed_example_count, 1);
}

#[test]
fn versioned_paths_support_layout_v0_and_v1_reject_escapes_and_resolve_folders() {
    use meeting_assistant::project_schema::Audience;
    use meeting_assistant::projects::{IntentMode, ProjectInput, StartOrgIntent};

    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let phoenix = db
        .save_project(&ProjectInput {
            id: None,
            name: "Phoenix".into(),
            description: String::new(),
            client: String::new(),
            code: "PHX".into(),
            color: String::new(),
            default_audience: Audience::External,
            terms: vec![],
        })
        .unwrap();

    // 1. layout_version = 0 continues to resolve cleanly.
    let now = chrono::Local::now().fixed_offset();
    let m0 = db
        .reserve_with_intent(
            now,
            &StartOrgIntent {
                mode: IntentMode::ExplicitProject,
                project_id: Some(phoenix.id),
                title: None,
            },
        )
        .unwrap();
    let dir0 = db.dir(m0).unwrap();
    assert!(dir0.exists());

    // 2. layout_version = 1 resolves verified folder & rejects metadata id mismatch or escape.
    let v1_parent = db.root().join(&phoenix.folder_key);
    let v1_dir = v1_parent.join("Standup_External_2026-12-24");
    std::fs::create_dir_all(&v1_dir).unwrap();
    std::fs::write(
        v1_dir.join("Metadata.json"),
        serde_json::to_vec(&serde_json::json!({ "id": m0 })).unwrap(),
    )
    .unwrap();
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "UPDATE meetings SET folder = ?1 WHERE id = ?2",
            rusqlite::params!["Phoenix/Standup_External_2026-12-24", m0],
        )
        .unwrap();
        conn.execute(
            "UPDATE meeting_organization SET layout_version = 1 WHERE meeting_id = ?1",
            [m0],
        )
        .unwrap();
    }
    assert_eq!(db.dir(m0).unwrap(), v1_dir);

    // Metadata id mismatch must be rejected.
    std::fs::write(
        v1_dir.join("Metadata.json"),
        serde_json::to_vec(&serde_json::json!({ "id": 99999 })).unwrap(),
    )
    .unwrap();
    assert!(db.dir(m0).is_err());

    // Restore valid Metadata.json and verify today_folders & open_project_folders.
    std::fs::write(
        v1_dir.join("Metadata.json"),
        serde_json::to_vec(&serde_json::json!({ "id": m0 })).unwrap(),
    )
    .unwrap();
    assert_eq!(db.today_folders().unwrap(), vec![v1_parent.clone()]);
    assert_eq!(db.open_project_folders(phoenix.id).unwrap(), vec![v1_parent]);

    // Path traversal in DB folder column must be rejected.
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "UPDATE meetings SET folder = '../escape' WHERE id = ?1",
            [m0],
        )
        .unwrap();
    }
    assert!(db.dir(m0).is_err());
}

#[test]
fn historical_preview_batch_cancel_cross_drive_and_project_rename_preview() {
    use meeting_assistant::organization::{
        FieldPatch, MeetingCoordinator, MoveFault, OrgChangeRequest, StoredSuggestionProvider,
        batch_apply_with_progress, historical_preview, preview, project_rename_move_preview,
    };
    use meeting_assistant::project_schema::Audience;
    use meeting_assistant::projects::{ProjectInput, StartOrgIntent};
    use std::sync::atomic::AtomicBool;

    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let coord = MeetingCoordinator::new();
    let phoenix = db
        .save_project(&ProjectInput {
            id: None,
            name: "Phoenix".into(),
            description: String::new(),
            client: String::new(),
            code: "PHX".into(),
            color: String::new(),
            default_audience: Audience::External,
            terms: vec![],
        })
        .unwrap();

    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T09:00:00+00:00").unwrap();
    let t2 = chrono::DateTime::parse_from_rfc3339("2026-12-21T09:00:00+00:00").unwrap();
    let m1 = db.reserve_with_intent(t1, &StartOrgIntent::default()).unwrap();
    let m2 = db.reserve_with_intent(t2, &StartOrgIntent::default()).unwrap();
    for m in [m1, m2] {
        std::fs::write(db.dir(m).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
        db.finish(m, 30_000, false).unwrap();
        db.publish(
            m,
            &serde_json::json!([{"ms": 0, "speaker": "Me", "text": "Phoenix sync"}]),
            false,
        )
        .unwrap();
    }

    // 1. Historical preview is read-only and all items default to selected = false.
    let hist = historical_preview(&db, &coord, &StoredSuggestionProvider).unwrap();
    assert_eq!(hist.len(), 2);
    assert!(hist.iter().all(|item| !item.selected && item.eligible));

    // 2. Batch apply with mid-batch cancellation leaves second meeting untouched.
    let plan = preview(
        &db,
        &coord,
        &[
            OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(phoenix.id),
                meeting_type: Some("Daily Standup".into()),
                audience: Some(Audience::External),
                ..Default::default()
            },
            OrgChangeRequest {
                meeting_id: m2,
                project_id: FieldPatch::set(phoenix.id),
                meeting_type: Some("Design Review".into()),
                audience: Some(Audience::External),
                ..Default::default()
            },
        ],
        1000,
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let outcomes = batch_apply_with_progress(
        &db,
        &coord,
        &plan.handle_id,
        &[m1, m2],
        &[],
        false,
        false,
        "user",
        &cancel,
        1005,
        |prog| {
            if prog.completed == 1 {
                cancel.store(true, std::sync::atomic::Ordering::Release);
            }
        },
    )
    .unwrap();
    assert_eq!(outcomes[0].status, "applied");
    assert_eq!(outcomes[1].status, "cancelled");
    assert!(db.dir(m1).unwrap().to_string_lossy().contains("Phoenix"));
    assert!(db.dir(m2).unwrap().to_string_lossy().contains("2026-12-21"));

    // 3. Cross-drive transfer verifies SHA-256 and retains original until confirmed.
    let alt_root = temp.path().join("AltDriveRoot");
    std::fs::create_dir(&alt_root).unwrap();
    let orig_m2_dir = db.dir(m2).unwrap();
    let xd_plan_bad = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: m2,
            project_id: FieldPatch::set(phoenix.id),
            meeting_type: Some("Design Review".into()),
            audience: Some(Audience::External),
            target_root: Some(alt_root.to_string_lossy().into_owned()),
            ..Default::default()
        }],
        1100,
    )
    .unwrap();
    assert!(xd_plan_bad.items[0].cross_drive);
    coord.set_fault(MoveFault::CrossDriveChecksumMismatch);
    let xd_fail = batch_apply_with_progress(
        &db,
        &coord,
        &xd_plan_bad.handle_id,
        &[m2],
        &[],
        true,
        false,
        "user",
        &AtomicBool::new(false),
        1105,
        |_| {},
    )
    .unwrap();
    assert_eq!(xd_fail[0].status, "failed");
    assert!(orig_m2_dir.exists());

    let xd_plan_ok = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: m2,
            project_id: FieldPatch::set(phoenix.id),
            meeting_type: Some("Design Review".into()),
            audience: Some(Audience::External),
            target_root: Some(alt_root.to_string_lossy().into_owned()),
            ..Default::default()
        }],
        1200,
    )
    .unwrap();
    let xd_ok = batch_apply_with_progress(
        &db,
        &coord,
        &xd_plan_ok.handle_id,
        &[m2],
        &[],
        true,
        false,
        "user",
        &AtomicBool::new(false),
        1205,
        |_| {},
    )
    .unwrap();
    assert_eq!(xd_ok[0].status, "applied");
    assert!(xd_ok[0].needs_original_removal_confirm);
    assert!(orig_m2_dir.exists(), "original must remain until explicitly confirmed");
    assert!(db.dir(m2).unwrap().starts_with(&alt_root));

    // 4. Project rename builds explicit move preview without auto-relocating.
    let renamed = db
        .save_project(&ProjectInput {
            id: Some(phoenix.id),
            name: "Phoenix Next".into(),
            description: String::new(),
            client: String::new(),
            code: "PHX".into(),
            color: String::new(),
            default_audience: Audience::External,
            terms: vec![],
        })
        .unwrap();
    assert_eq!(renamed.folder_key, "Phoenix_Next");
    let rename_plan = project_rename_move_preview(&db, &coord, phoenix.id, 1300).unwrap();
    assert_eq!(rename_plan.items.len(), 2);
    assert!(rename_plan
        .items
        .iter()
        .all(|i| i.new_relative_path.starts_with("Phoenix_Next/")));
    assert!(
        db.dir(m1).unwrap().to_string_lossy().contains("Phoenix\\"),
        "project rename must not auto-relocate existing folders"
    );
}
