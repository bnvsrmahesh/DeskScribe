use chrono::DateTime;
use meeting_assistant::{
    classification::{
        LexicalSuggestionEngine, Thresholds, clean_and_chunk_segments, score_lexical,
    },
    library::Library,
    organization::{
        FieldPatch, MeetingCoordinator, OrgChangeRequest, QuarantineResolution, StoredSuggestionProvider,
        batch_apply_with_progress, historical_preview, preview,
        resolve_quarantine, undo,
    },
    project_jobs::{ALGO_VERSION, JobStepOutcome, claim_next_org_job, run_one_org_job},
    project_schema::Audience,
    projects::{ProjectInput, ProjectRecord, ProjectTermInput, StartOrgIntent, TermKind},
};
use serde_json::json;
use std::fs;
use std::sync::atomic::AtomicBool;

fn make_project(lib: &Library, name: &str, code: &str, terms: Vec<ProjectTermInput>) -> i64 {
    lib.save_project(&ProjectInput {
        id: None,
        name: name.into(),
        description: String::new(),
        client: String::new(),
        code: code.into(),
        color: String::new(),
        default_audience: Audience::External,
        terms,
    })
    .unwrap()
    .id
}

fn seed_ready_meeting(lib: &Library, ts: &str, text: &str) -> i64 {
    let t = DateTime::parse_from_rfc3339(ts).unwrap();
    let id = lib.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
    fs::write(lib.dir(id).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    lib.finish(id, 45_000, false).unwrap();
    lib.publish(
        id,
        &json!([{"ms": 0, "speaker": "Me", "text": text}]),
        false,
    )
    .unwrap();
    id
}

#[test]
fn critical_1_empty_selection_moves_zero_meetings() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(
        &db,
        "Phoenix",
        "PHX",
        vec![ProjectTermInput {
            kind: TermKind::TicketPrefix,
            value: "PHX-".into(),
        }],
    );
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let id = seed_ready_meeting(&db, "2026-12-24T09:00:00+00:00", "PHX-482 standup");
    let before_folder: String = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT folder FROM meetings WHERE id = ?1", [id], |r| r.get(0))
        .unwrap();

    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phoenix),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();

    // Empty selected_ids MUST process zero meetings and move nothing.
    let outcomes = batch_apply_with_progress(
        &db,
        &coord,
        &plan.handle_id,
        &[],
        &[],
        false,
        false,
        "user",
        &stop,
        1001,
        |_| {},
    )
    .unwrap();
    assert!(outcomes.is_empty(), "empty selection must process zero meetings, got {outcomes:?}");

    let after_folder: String = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT folder FROM meetings WHERE id = ?1", [id], |r| r.get(0))
        .unwrap();
    assert_eq!(before_folder, after_folder);
}

#[test]
fn critical_2_overrides_cannot_diverge_metadata_from_physical_folder() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(&db, "Phoenix", "PHX", vec![]);
    let atlas = make_project(&db, "Atlas", "ATL", vec![]);
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let id = seed_ready_meeting(&db, "2026-12-24T09:05:00+00:00", "Standup notes");
    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phoenix),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();

    let overrides = vec![OrgChangeRequest {
        meeting_id: id,
        project_id: FieldPatch::set(atlas),
        meeting_type: Some("Design Review".into()),
        ..Default::default()
    }];

    let res = batch_apply_with_progress(
        &db,
        &coord,
        &plan.handle_id,
        &[id],
        &overrides,
        false,
        false,
        "user",
        &stop,
        1001,
        |_| {},
    );

    let (folder, pid, mtype): (String, Option<i64>, String) = db
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT m.folder, o.primary_project_id, o.meeting_type
             FROM meetings m JOIN meeting_organization o ON m.id = o.meeting_id
             WHERE m.id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();

    // Either rejected (requiring fresh preview) OR recalculated to Atlas/Design_Review — NEVER Atlas in Phoenix folder!
    if let Ok(outcomes) = res {
        if outcomes.first().is_some_and(|o| o.status == "applied") {
            assert!(
                folder.starts_with("Atlas/"),
                "DB has Atlas ({pid:?}/{mtype}) but physical folder diverged to {folder}"
            );
            assert!(folder.contains("Design_Review"));
        } else {
            assert_ne!(pid, Some(atlas));
            assert!(!folder.starts_with("Phoenix/"));
        }
    } else {
        assert!(!folder.starts_with("Phoenix/"));
    }
}

#[test]
fn critical_3_manual_rename_invalidates_stale_preview_and_preserves_title() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(&db, "Phoenix", "PHX", vec![]);
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let id = seed_ready_meeting(&db, "2026-12-24T09:10:00+00:00", "Phoenix sync");
    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phoenix),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();

    db.rename(id, "New manual title").unwrap();

    let outcomes = batch_apply_with_progress(
        &db,
        &coord,
        &plan.handle_id,
        &[id],
        &[],
        false,
        false,
        "user",
        &stop,
        1001,
        |_| {},
    )
    .unwrap();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(
        outcomes[0].status, "failed",
        "stale preview after rename must fail, got {:?}",
        outcomes[0]
    );

    let title: String = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title FROM meetings WHERE id = ?1", [id], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "New manual title");
}

#[test]
fn critical_4_positive_lexical_classification_succeeds_without_mutating_membership() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(
        &db,
        "Phoenix",
        "PHX",
        vec![ProjectTermInput {
            kind: TermKind::TicketPrefix,
            value: "PHX-".into(),
        }],
    );
    let stop = AtomicBool::new(false);

    let id = seed_ready_meeting(
        &db,
        "2026-12-24T09:15:00+00:00",
        "Yesterday we completed PHX-482 for Phoenix. Today we deploy UAT.",
    );

    let outcome = run_one_org_job(
        &db,
        &LexicalSuggestionEngine,
        &db.settings(),
        "lexical-only",
        ALGO_VERSION,
        &Thresholds::default(),
        &stop,
        chrono::Utc::now().timestamp() + 10,
    )
    .unwrap();
    assert_eq!(outcome, JobStepOutcome::Completed);

    // Provisional suggestion stored in classification_results, while membership stays unassigned until approval.
    let conn = db.db.lock().unwrap();
    let (pid, source, org_state): (Option<i64>, String, String) = conn
        .query_row(
            "SELECT primary_project_id, assignment_source, organization_state
             FROM meeting_organization WHERE meeting_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(pid, None, "provisional suggestion must not mutate primary_project_id");
    assert_eq!(source, "unassigned");
    assert_eq!(org_state, "proposed");

    let cands_json: String = conn
        .query_row(
            "SELECT candidates_json FROM classification_results WHERE meeting_id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(cands_json.contains(&format!("\"projectId\":{phoenix}")));
}

#[test]
fn queued_meeting_is_blocked_from_move_and_active_journal_blocks_claim() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(&db, "Phoenix", "PHX", vec![]);
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let t = DateTime::parse_from_rfc3339("2026-12-24T09:20:00+00:00").unwrap();
    let id = db.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
    fs::write(db.dir(id).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(id, 45_000, true).unwrap(); // now state = 'queued'

    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phoenix),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    assert!(
        plan.items[0].blocked_reason.is_some(),
        "queued meeting must be marked blocked in preview"
    );

    let outcomes = batch_apply_with_progress(
        &db,
        &coord,
        &plan.handle_id,
        &[id],
        &[],
        false,
        false,
        "user",
        &stop,
        1001,
        |_| {},
    )
    .unwrap();
    assert_eq!(outcomes[0].status, "failed");

    // Also verify Library::claim skips meetings with an active movement_journal entry.
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "INSERT INTO movement_journal(
                operation_id, meeting_id, expected_revision, root, old_relative_path,
                new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at
             ) VALUES('op-lock', ?1, 1, ?2, 'a/b', 'c/d', '{}', '{}', 'prepared', '2026-12-24T09:20:00Z', '2026-12-24T09:20:00Z')",
            rusqlite::params![id, dir.path().to_string_lossy().to_string()],
        )
        .unwrap();
    }
    assert_eq!(db.claim().unwrap(), None);
}

#[test]
fn historical_preview_deduplicates_proposed_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(&db, "Phoenix", "PHX", vec![]);
    let coord = MeetingCoordinator::new();

    let m1 = seed_ready_meeting(&db, "2026-12-24T09:00:00+00:00", "Standup 1");
    let m2 = seed_ready_meeting(&db, "2026-12-24T10:00:00+00:00", "Standup 2");
    {
        let conn = db.db.lock().unwrap();
        for m in [m1, m2] {
            conn.execute(
                "UPDATE meeting_organization SET primary_project_id = ?1, meeting_type = 'Daily Standup', layout_version = 0 WHERE meeting_id = ?2",
                rusqlite::params![phoenix, m],
            )
            .unwrap();
        }
    }

    let items = historical_preview(&db, &coord, &StoredSuggestionProvider).unwrap();
    assert_eq!(items.len(), 2);
    assert_ne!(
        items[0].proposed_folder, items[1].proposed_folder,
        "historical preview must not propose duplicate destination paths"
    );
}

#[test]
fn undo_restores_independent_field_locks() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phoenix = make_project(&db, "Phoenix", "PHX", vec![]);
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let id = seed_ready_meeting(&db, "2026-12-24T09:30:00+00:00", "Phoenix kickoff");
    // Initially all locks are 0.
    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phoenix),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    let outcomes = batch_apply_with_progress(
        &db,
        &coord,
        &plan.handle_id,
        &[id],
        &[],
        false,
        false,
        "user",
        &stop,
        1001,
        |_| {},
    )
    .unwrap();
    let history_id = outcomes[0].history_id.unwrap();

    undo(&db, &coord, history_id, 1002).unwrap();

    let locks: (i64, i64, i64, i64) = db
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT project_locked, title_locked, type_locked, audience_locked
             FROM meeting_organization WHERE meeting_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(locks, (0, 0, 0, 0), "undo must restore previous independent field locks");
}

#[test]
fn resolve_quarantine_finish_move_rejects_unverified_destination() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let id = seed_ready_meeting(&db, "2026-12-24T09:40:00+00:00", "Quarantine check");
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "INSERT INTO movement_journal(
                operation_id, meeting_id, expected_revision, root, old_relative_path,
                new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at
             ) VALUES('op-q', ?1, 1, ?2, '2026-12-24/09-40', 'Phoenix/Missing_2026-12-24', '{}',
                      ?3, 'quarantined', '2026-12-24T09:40:00Z', '2026-12-24T09:40:00Z')",
            rusqlite::params![
                id,
                dir.path().to_string_lossy().to_string(),
                json!({"root": dir.path().to_string_lossy().to_string(), "folder": "Phoenix/Missing_2026-12-24", "title": "After"}).to_string()
            ],
        )
        .unwrap();
    }

    let err = resolve_quarantine(&db, id, QuarantineResolution::FinishMove);
    assert!(
        err.is_err(),
        "FinishMove must fail when destination directory does not exist or fails Metadata.json verification"
    );
}

#[test]
fn unicode_lexical_boundaries_and_long_segment_splitting() {
    // 1. Long single segment (> max_tokens) MUST be split into chunks <= max_tokens.
    let long_text = (0..120).map(|i| format!("word{i}")).collect::<Vec<_>>().join(" ");
    let chunks = clean_and_chunk_segments(&[json!({"ms": 0, "speaker": "Me", "text": long_text})], 32, 4);
    assert!(chunks.len() >= 4, "long single segment must be split, got {} chunks", chunks.len());
    assert!(chunks.iter().all(|c| c.token_count <= 32));

    // 2. Unicode word boundary: short Devanagari term must not match inside a longer Devanagari word.
    let proj = ProjectRecord {
        id: 1,
        name: "Alpha".into(),
        normalized_name: "alpha".into(),
        folder_key: "Alpha".into(),
        description: String::new(),
        client: String::new(),
        code: String::new(),
        color: String::new(),
        default_audience: Audience::Unknown,
        archived_at: None,
        revision: 1,
        created_at: String::new(),
        updated_at: String::new(),
        terms: vec![meeting_assistant::projects::ProjectTerm {
            id: 1,
            project_id: 1,
            kind: TermKind::Vocabulary,
            value: "काम".into(),
            normalized_value: "काम".into(),
        }],
    };
    let embedded = clean_and_chunk_segments(
        &[json!({"ms": 0, "speaker": "Me", "text": "आज शुभकामनाएं भेजनी हैं"})],
        128,
        0,
    );
    let scores_embedded = score_lexical(&embedded, None, &[proj.clone()]);
    assert_eq!(
        scores_embedded[0].raw_points, 0.0,
        "term inside longer Devanagari word must not falsely match"
    );

    let standalone = clean_and_chunk_segments(
        &[json!({"ms": 0, "speaker": "Me", "text": "आज काम पूरा करना है"})],
        128,
        0,
    );
    let scores_standalone = score_lexical(&standalone, None, &[proj]);
    assert!(
        scores_standalone[0].raw_points > 0.0,
        "standalone Devanagari term must match"
    );
}

#[test]
fn worker_expired_claim_cannot_overwrite_reclaimed_job() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let _id = seed_ready_meeting(&db, "2026-12-24T09:50:00+00:00", "Ownership test");

    let base_ts = chrono::Utc::now().timestamp() + 100;
    let job1 = claim_next_org_job(&db, base_ts, 60).unwrap().unwrap();
    // Simulate lease expiry and second worker reclaiming the same job.
    let job2 = claim_next_org_job(&db, base_ts + 120, 60).unwrap().unwrap();
    assert_eq!(job1.id, job2.id);
    assert_ne!(job1.lease_until, job2.lease_until);

    // Worker 1 attempting to renew its stale lease must fail.
    let renewed = meeting_assistant::project_jobs::renew_org_job_lease(
        &db,
        job1.id,
        &job1.lease_until,
        "2099-01-01T00:00:00+00:00",
    )
    .unwrap();
    assert!(!renewed);

    // Worker 1 attempting to fail using its stale lease must return LostLease and leave job2 running.
    let stale_fail = meeting_assistant::project_jobs::fail_org_job(
        &db,
        job1.id,
        &job1.lease_until,
        job1.attempts,
        "stale error",
        base_ts + 125,
    )
    .unwrap();
    assert_eq!(stale_fail, JobStepOutcome::LostLease);

    // Worker 2 failing on attempt 3 transitions to terminal 'failed' (never stuck running).
    let terminal = meeting_assistant::project_jobs::fail_org_job(
        &db,
        job2.id,
        &job2.lease_until,
        3,
        "terminal error",
        base_ts + 126,
    )
    .unwrap();
    assert_eq!(terminal, JobStepOutcome::FailedTerminal);
    let status: String = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT status FROM organization_jobs WHERE id = ?1", [job2.id], |r| r.get(0))
        .unwrap();
    assert_eq!(status, "failed");
}

#[test]
fn cross_drive_source_removal_preserves_unexpected_user_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let id = seed_ready_meeting(&db, "2026-12-24T09:55:00+00:00", "Cross drive safety");
    let src_dir = db.dir(id).unwrap();
    let dst_dir = dir.path().join("dst_verified");
    fs::create_dir_all(&dst_dir).unwrap();
    fs::copy(src_dir.join("Metadata.json"), dst_dir.join("Metadata.json")).unwrap();

    // User adds an unmanaged file into src_dir after copy.
    let extra_file = src_dir.join("MyNotes.pdf");
    fs::write(&extra_file, b"important user file").unwrap();

    let res = meeting_assistant::organization::remove_verified_managed_dir(&src_dir, &dst_dir, id);
    assert!(res.is_err(), "must refuse to remove source folder containing unmanaged user file");
    assert!(extra_file.exists(), "user file must be preserved");
}
