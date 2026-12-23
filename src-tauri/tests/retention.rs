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
