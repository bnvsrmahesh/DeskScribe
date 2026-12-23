use chrono::{Duration, Utc};
use meeting_assistant::{library::Library, policy, retention};
use serde_json::json;

#[test]
fn invalid_and_unconfirmed_preferences_are_rejected() {
    for change in [
        json!({"retention":1}),
        json!({"autoDelete":true,"retention":0}),
        json!({"background":"yes"}),
    ] {
        let mut cfg = json!({"model":"small","language":"en","threads":4});
        cfg.as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert!(policy::validate(&cfg).is_err());
    }
}

#[test]
fn switch_requires_explicit_matching_device_and_confirmation() {
    let devices = json!([[{"id":"mic"}],[{"id":"headphones"}]]);
    let mut args = json!({"device":"mic","channel":0});
    assert!(policy::switch_target(&args, &devices).is_err());
    args["confirmed"] = json!(true);
    assert_eq!(
        policy::switch_target(&args, &devices).unwrap(),
        (0, "mic".into())
    );
    for bad in [1, 2, -1] {
        args["channel"] = json!(bad);
        assert!(policy::switch_target(&args, &devices).is_err());
    }
}

#[test]
fn only_confirmed_expired_transcribed_audio_is_removed_and_policy_repeats() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let now = Utc::now();
    let make = |days, state: &str| {
        let id = db
            .reserve((now - Duration::days(days)).fixed_offset())
            .unwrap();
        std::fs::write(db.dir(id).unwrap().join("Audio.wav"), [1; 48]).unwrap();
        db.finish(id, 1000, false).unwrap();
        if state == "ready" {
            db.publish(
                id,
                &json!([{"ms":0,"speaker":"Me","text":"Keep this"}]),
                false,
            )
            .unwrap();
        } else {
            db.state(id, state, 0).unwrap();
        }
        id
    };
    let old = make(30, "ready");
    let recent = make(29, "ready");
    let protected = [
        "saved",
        "queued",
        "failed",
        "working",
        "recording",
        "interrupted",
    ]
    .map(|s| make(40, s));
    let audio = |id| db.dir(id).unwrap().join("Audio.wav").exists();
    let legacy = json!({"retention":30});
    retention::maintain(&db, &legacy, now).unwrap();
    assert!(audio(old));
    assert_eq!(
        retention::preview(&db, 30, now).unwrap()[0]["audioBytes"],
        48
    );
    let mut new = json!({"retention":30,"autoDelete":true,"confirmedIds":[]});
    assert!(retention::prepare(&db, &legacy, &mut new, now).is_err());
    new["confirmedIds"] = json!([old]);
    let batch = retention::prepare(&db, &legacy, &mut new, now).unwrap();
    assert!(new.get("confirmedIds").is_none());
    assert!(audio(old));
    retention::remove(&db, batch).unwrap();
    assert!(!audio(old) && audio(recent));
    assert_eq!(db.segments(old, false).unwrap()[0]["text"], "Keep this");
    retention::maintain(&db, &new, now + Duration::days(1)).unwrap();
    assert!(!audio(recent) && protected.into_iter().all(audio));

    // An old meeting whose transcription found zero speech ([]) must never lose its audio.
    let empty_id = db
        .reserve((now - Duration::days(45)).fixed_offset())
        .unwrap();
    std::fs::write(db.dir(empty_id).unwrap().join("Audio.wav"), [2; 48]).unwrap();
    db.finish(empty_id, 1000, false).unwrap();
    db.publish(empty_id, &json!([]), false).unwrap();
    assert!(retention::preview(&db, 30, now).unwrap().iter().all(|m| m["id"] != empty_id));
    retention::maintain(&db, &new, now + Duration::days(1)).unwrap();
    assert!(audio(empty_id));

    // Deleting audio during active queue processing (queued or working) is refused.
    db.state(old, "queued", 0).unwrap();
    let queued_wav = db.dir(old).unwrap().join("Audio.wav");
    std::fs::write(&queued_wav, [3; 48]).unwrap();
    assert!(db.delete(old, true, false).is_err());
    assert!(queued_wav.exists());
    assert_eq!(db.claim().unwrap(), Some(old));
    assert!(db.delete(old, true, false).is_err());
    assert!(queued_wav.exists());
}

#[test]
fn annotation_only_and_corrupt_transcripts_protect_audio_across_retention_periods() {
    let now = Utc::now();
    for days in [30_u64, 90, 180] {
        let temp = tempfile::tempdir().unwrap();
        let db = Library::open(temp.path().into()).unwrap();
        let started = (now - Duration::days(days as i64 + 1)).fixed_offset();

        let create_meeting = || {
            let id = db.reserve(started).unwrap();
            std::fs::write(db.dir(id).unwrap().join("Audio.wav"), [7; 64]).unwrap();
            db.finish(id, 1000, false).unwrap();
            id
        };

        let publish_ready = |lines: serde_json::Value| {
            let id = create_meeting();
            db.publish(id, &lines, false).unwrap();
            id
        };

        let silence_single = publish_ready(json!([
            {"ms": 0, "speaker": "Me", "text": "[Silence]"}
        ]));
        let silence_repeated = publish_ready(json!([
            {"ms": 0, "speaker": "Me", "text": "[Silence]"},
            {"ms": 5000, "speaker": "Computer audio", "text": "[Silence]"}
        ]));
        let blank_audio = publish_ready(json!([
            {"ms": 0, "speaker": "Me", "text": "[BLANK_AUDIO]"}
        ]));
        let music = publish_ready(json!([
            {"ms": 0, "speaker": "Me", "text": "[Music]"}
        ]));
        let whitespace = publish_ready(json!([
            {"ms": 0, "speaker": "Me", "text": "   \n  "}
        ]));
        let empty = publish_ready(json!([]));

        let corrupt = create_meeting();
        db.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO versions(meeting,content,edited) VALUES(?,'not-json{',0)",
                [corrupt],
            )
            .unwrap();
        db.state(corrupt, "ready", 100).unwrap();

        let non_ready = ["failed", "interrupted", "queued", "working"].map(|state| {
            let id = publish_ready(json!([
                {"ms": 0, "speaker": "Me", "text": "Prior transcript before non-ready state."}
            ]));
            db.state(id, state, 0).unwrap();
            id
        });

        let control = publish_ready(json!([
            {"ms": 0, "speaker": "Me", "text": "Please maintain silence during the test."}
        ]));

        let protected = [
            silence_single,
            silence_repeated,
            blank_audio,
            music,
            whitespace,
            empty,
            corrupt,
            non_ready[0],
            non_ready[1],
            non_ready[2],
            non_ready[3],
        ];
        let audio = |id| db.dir(id).unwrap().join("Audio.wav").exists();

        let preview = retention::preview(&db, days, now).unwrap();
        let preview_ids: Vec<i64> = preview.iter().filter_map(|m| m["id"].as_i64()).collect();
        assert_eq!(
            preview_ids,
            vec![control],
            "retention {days}d preview should include only the genuine ready meeting"
        );
        let list = db.list("").unwrap();
        for id in [
            silence_single,
            silence_repeated,
            blank_audio,
            music,
            whitespace,
            empty,
            corrupt,
        ] {
            let row = list.iter().find(|m| m["id"] == id).unwrap();
            assert_eq!(row["hasSpeech"], false, "row {id} must report hasSpeech=false");
        }
        assert_eq!(
            list.iter().find(|m| m["id"] == control).unwrap()["hasSpeech"],
            true
        );

        let disabled_cfg = json!({"retention": days, "autoDelete": false});
        retention::maintain(&db, &disabled_cfg, now).unwrap();
        assert!(
            protected.iter().chain([control].iter()).all(|&id| audio(id)),
            "disabled autoDelete for {days}d must not remove any Audio.wav"
        );

        assert!(retention::remove(&db, vec![silence_single, corrupt]).is_err());
        assert!(audio(silence_single) && audio(corrupt));

        let enabled_cfg = json!({"retention": days, "autoDelete": true});
        retention::maintain(&db, &enabled_cfg, now).unwrap();

        for id in protected {
            assert!(
                audio(id),
                "Audio.wav for protected meeting {id} must remain under {days}d retention"
            );
        }
        assert!(
            !audio(control),
            "Audio.wav for genuine expired ready meeting must be removed under {days}d retention"
        );

        assert_eq!(
            db.segments(silence_single, false).unwrap(),
            json!([{"ms": 0, "speaker": "Me", "text": "[Silence]"}])
        );
        assert_eq!(
            db.segments(silence_repeated, false).unwrap(),
            json!([
                {"ms": 0, "speaker": "Me", "text": "[Silence]"},
                {"ms": 5000, "speaker": "Computer audio", "text": "[Silence]"}
            ])
        );
    }
}
