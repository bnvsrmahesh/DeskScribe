use chrono::{DateTime, Duration};
use meeting_assistant::library::Library;
use meeting_assistant::organization::{
    FieldPatch, MeetingCoordinator, MoveFault, OrgChangeRequest, batch_apply_with_progress,
    preview, reconcile_startup, undo,
};
use meeting_assistant::project_schema::Audience;
use meeting_assistant::projects::{ProjectInput, ProjectTermInput, StartOrgIntent, TermKind};
use serde_json::json;
use std::fs;
use std::sync::atomic::AtomicBool;

fn mk_project(db: &Library, name: &str, code: &str) -> i64 {
    db.save_project(&ProjectInput {
        id: None,
        name: name.into(),
        description: format!("{name} workspace"),
        client: "ClientCo".into(),
        code: code.into(),
        color: String::new(),
        default_audience: Audience::External,
        terms: vec![ProjectTermInput {
            kind: TermKind::TicketPrefix,
            value: format!("{code}-"),
        }],
    })
    .unwrap()
    .id
}

fn mk_ready_meeting(db: &Library, day_offset: i64, text: &str) -> i64 {
    let t = DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap()
        + Duration::days(day_offset);
    let id = db
        .reserve_with_intent(t, &StartOrgIntent::default())
        .unwrap();
    fs::write(db.dir(id).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(id, 45_000, false).unwrap();
    db.publish(
        id,
        &json!([{"ms": 0, "speaker": "Me", "text": text}]),
        false,
    )
    .unwrap();
    id
}

/// Finding #1 (Critical): Cross-root undo with identical relative paths (original removed)
/// must move files back to root A and keep Audio.wav & Metadata.json accessible.
#[test]
fn finding1_cross_root_undo_identical_relative_path_restores_audio() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let id = mk_ready_meeting(&db, 1, "PHX-100 Phoenix standup");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let req1 = OrgChangeRequest {
        meeting_id: id,
        project_id: FieldPatch::set(phx),
        meeting_type: Some("Daily Standup".into()),
        ..Default::default()
    };
    let p1 = preview(&db, &coord, &[req1], 1000).unwrap();
    let r1 = batch_apply_with_progress(
        &db, &coord, &p1.handle_id, &[id], &[], false, false, "user", &stop, 1001, |_| {},
    )
    .unwrap();
    assert_eq!(r1[0].status, "applied");

    let root_b = dir.path().join("root_b");
    fs::create_dir_all(&root_b).unwrap();
    let req2 = OrgChangeRequest {
        meeting_id: id,
        target_root: Some(root_b.to_string_lossy().to_string()),
        ..Default::default()
    };
    let p2 = preview(&db, &coord, &[req2], 1100).unwrap();
    assert_eq!(p2.items[0].old_relative_path, p2.items[0].new_relative_path);
    let r2 = batch_apply_with_progress(
        &db, &coord, &p2.handle_id, &[id], &[], true, true, "user", &stop, 1101, |_| {},
    )
    .unwrap();
    assert_eq!(r2[0].status, "applied");
    let dir_in_b = db.dir(id).unwrap();
    assert!(dir_in_b.starts_with(&root_b));
    assert!(dir_in_b.join("Audio.wav").is_file());

    let undone = undo(&db, &coord, r2[0].history_id.unwrap(), 1120).unwrap();
    assert_eq!(undone.meeting_id, id);

    let restored_dir = db.dir(id).unwrap();
    assert!(restored_dir.join("Audio.wav").is_file());
    assert!(restored_dir.join("Metadata.json").is_file());
    assert!(restored_dir.join("Transcript.json").is_file());
    assert!(!dir_in_b.join("Audio.wav").exists());
}

/// Finding #1b: Cross-root undo with original RETAINED restores DB pointer to verified original
/// without failing or deleting the only copy; different relative paths & interrupted undo recover cleanly.
#[test]
fn finding1_cross_root_undo_retained_original_and_interrupted_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let atl = mk_project(&db, "Atlas", "ATL");
    let id = mk_ready_meeting(&db, 2, "PHX-102 Phoenix standup");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    // Organize to Phoenix in root A
    let req1 = OrgChangeRequest {
        meeting_id: id,
        project_id: FieldPatch::set(phx),
        meeting_type: Some("Daily Standup".into()),
        ..Default::default()
    };
    let p1 = preview(&db, &coord, &[req1], 1000).unwrap();
    batch_apply_with_progress(&db, &coord, &p1.handle_id, &[id], &[], false, false, "user", &stop, 1001, |_| {}).unwrap();
    let orig_a = db.dir(id).unwrap();

    // Transfer to root B with DIFFERENT relative path (Atlas/Design Review) and retain original (confirmed_original_removal = false)
    let root_b = dir.path().join("root_b");
    fs::create_dir_all(&root_b).unwrap();
    let req2 = OrgChangeRequest {
        meeting_id: id,
        project_id: FieldPatch::set(atl),
        meeting_type: Some("Design Review".into()),
        target_root: Some(root_b.to_string_lossy().to_string()),
        ..Default::default()
    };
    let p2 = preview(&db, &coord, &[req2], 1100).unwrap();
    assert_ne!(p2.items[0].old_relative_path, p2.items[0].new_relative_path);
    let r2 = batch_apply_with_progress(&db, &coord, &p2.handle_id, &[id], &[], true, false, "user", &stop, 1101, |_| {}).unwrap();
    assert_eq!(r2[0].status, "applied");
    assert!(r2[0].needs_original_removal_confirm);
    assert!(orig_a.join("Audio.wav").is_file());

    // Undo restores DB pointer to verified retained original in root A!
    undo(&db, &coord, r2[0].history_id.unwrap(), 1120).unwrap();
    let restored = db.dir(id).unwrap();
    assert!(restored.join("Audio.wav").is_file());
    assert!(restored.to_string_lossy().contains("Phoenix"));

    // Interrupted undo (AfterMoveBeforeCommit) recovers cleanly via reconcile_startup!
    let id2 = mk_ready_meeting(&db, 3, "PHX-103 Interrupted undo");
    let p3 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id2,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1200,
    )
    .unwrap();
    let r3 = batch_apply_with_progress(&db, &coord, &p3.handle_id, &[id2], &[], false, false, "user", &stop, 1201, |_| {}).unwrap();
    assert_eq!(r3[0].status, "applied");

    coord.set_fault(MoveFault::AfterMoveBeforeCommit);
    assert!(undo(&db, &coord, r3[0].history_id.unwrap(), 1210).is_err());

    let rec = reconcile_startup(&db).unwrap();
    assert_eq!(rec.committed, 1);
    assert!(db.dir(id2).unwrap().join("Audio.wav").is_file());
}

/// Finding #1c: Cross-root undo when destination is occupied or root is unavailable must fail safely
/// and keep the database pointing to the intact copy in root B.
#[test]
fn finding1_cross_root_undo_occupied_or_unavailable_destination_preserves_valid_copy() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let id = mk_ready_meeting(&db, 4, "PHX-104 Phoenix standup");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let p1 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    batch_apply_with_progress(&db, &coord, &p1.handle_id, &[id], &[], false, false, "user", &stop, 1001, |_| {}).unwrap();
    let orig_dir_a = db.dir(id).unwrap();

    let root_b = dir.path().join("root_b");
    fs::create_dir_all(&root_b).unwrap();
    let p2 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            target_root: Some(root_b.to_string_lossy().to_string()),
            ..Default::default()
        }],
        1100,
    )
    .unwrap();
    let r2 = batch_apply_with_progress(&db, &coord, &p2.handle_id, &[id], &[], true, true, "user", &stop, 1101, |_| {}).unwrap();
    assert_eq!(r2[0].status, "applied");

    // Occupy original path in root A with conflicting unrelated content
    fs::create_dir_all(&orig_dir_a).unwrap();
    fs::write(orig_dir_a.join("Audio.wav"), b"DIFFERENT_RECORDING").unwrap();

    assert!(undo(&db, &coord, r2[0].history_id.unwrap(), 1120).is_err());
    let still_dir = db.dir(id).unwrap();
    assert!(still_dir.starts_with(&root_b));
    assert!(still_dir.join("Audio.wav").is_file());
}

/// Finding #2 (High): Manual edits (rename, audience, type, project, locks) after organization
/// must NOT be overwritten by undo; normal undo without intervening edits still succeeds.
#[test]
fn finding2_undo_rejects_after_manual_edits_and_allows_clean_undo() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    // 1. Rename after organize -> undo rejected, manual title preserved
    let id1 = mk_ready_meeting(&db, 5, "PHX-200 Phoenix sync");
    let p1 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id1,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    let r1 = batch_apply_with_progress(&db, &coord, &p1.handle_id, &[id1], &[], false, false, "user", &stop, 1001, |_| {}).unwrap();
    assert_eq!(r1[0].status, "applied");

    db.rename(id1, "Newer manual title").unwrap();
    assert!(undo(&db, &coord, r1[0].history_id.unwrap(), 1050).is_err());
    let title: String = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT title FROM meetings WHERE id = ?1", [id1], |r| r.get(0))
        .unwrap();
    assert_eq!(title, "Newer manual title");

    // 2. Audience/type/lock edit after organize -> undo rejected
    let id2 = mk_ready_meeting(&db, 6, "PHX-201 Audience edit");
    let p2 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id2,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            audience: Some(Audience::External),
            ..Default::default()
        }],
        1100,
    )
    .unwrap();
    let r2 = batch_apply_with_progress(&db, &coord, &p2.handle_id, &[id2], &[], false, false, "user", &stop, 1101, |_| {}).unwrap();
    assert_eq!(r2[0].status, "applied");
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "UPDATE meeting_organization SET audience = 'Internal', audience_locked = 1, placement_revision = placement_revision + 1 WHERE meeting_id = ?1",
            [id2],
        )
        .unwrap();
    }
    assert!(undo(&db, &coord, r2[0].history_id.unwrap(), 1150).is_err());

    // 3. Normal undo without intervening edits succeeds cleanly
    let id3 = mk_ready_meeting(&db, 7, "PHX-202 Clean undo");
    let p3 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id3,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1200,
    )
    .unwrap();
    let r3 = batch_apply_with_progress(&db, &coord, &p3.handle_id, &[id3], &[], false, false, "user", &stop, 1201, |_| {}).unwrap();
    assert_eq!(r3[0].status, "applied");
    let undone = undo(&db, &coord, r3[0].history_id.unwrap(), 1250).unwrap();
    assert_eq!(undone.meeting_id, id3);
    assert!(db.dir(id3).unwrap().join("Audio.wav").is_file());
}

/// Finding #3 (High): Archiving, renaming, or changing a project after preview invalidates the preview.
#[test]
fn finding3_project_archived_or_renamed_after_preview_invalidates_apply() {
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let atl = mk_project(&db, "Atlas", "ATL");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    // 1. Project archived after preview
    let id1 = mk_ready_meeting(&db, 8, "PHX-300 Archive race");
    let p1 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id1,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    db.archive_project(phx).unwrap();
    let r1 = batch_apply_with_progress(&db, &coord, &p1.handle_id, &[id1], &[], false, false, "user", &stop, 1001, |_| {}).unwrap();
    assert_eq!(r1[0].status, "failed");

    let pid1: Option<i64> = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT primary_project_id FROM meeting_organization WHERE meeting_id = ?1", [id1], |r| r.get(0))
        .unwrap();
    assert_eq!(pid1, None);

    // 2. Project renamed (folder destination changed) after preview
    let id2 = mk_ready_meeting(&db, 9, "ATL-301 Rename race");
    let p2 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id2,
            project_id: FieldPatch::set(atl),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1100,
    )
    .unwrap();
    db.save_project(&ProjectInput {
        id: Some(atl),
        name: "Atlas Renamed".into(),
        description: String::new(),
        client: "ClientCo".into(),
        code: "ATL".into(),
        color: String::new(),
        default_audience: Audience::External,
        terms: vec![],
    })
    .unwrap();
    let r2 = batch_apply_with_progress(&db, &coord, &p2.handle_id, &[id2], &[], false, false, "user", &stop, 1101, |_| {}).unwrap();
    assert_eq!(r2[0].status, "failed");
}

/// Finding #4 (High, Privacy): Permanent deletion purges resolved movement_journal metadata,
/// blocks deletion during active/quarantined moves, preserves data on audio-only deletion,
/// and cleans up orphaned resolved journal rows on DB reopen.
#[test]
fn finding4_permanent_deletion_privacy_active_guard_audio_only_and_orphan_migration() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_path_buf();
    let db = Library::open(home.clone()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    // 1. Permanent deletion after organization removes movement_journal row
    let id1 = mk_ready_meeting(&db, 10, "PHX-400 Confidential client architecture");
    let p1 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id1,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    let r1 = batch_apply_with_progress(&db, &coord, &p1.handle_id, &[id1], &[], false, false, "user", &stop, 1001, |_| {}).unwrap();
    assert_eq!(r1[0].status, "applied");
    db.delete(id1, false, false).unwrap();

    let j1: i64 = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM movement_journal WHERE meeting_id = ?1", [id1], |r| r.get(0))
        .unwrap();
    assert_eq!(j1, 0);

    // 2. Audio-only deletion preserves transcripts and project assignment
    let id_aud = mk_ready_meeting(&db, 11, "PHX-401 Audio only delete test");
    let p_aud = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id_aud,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1050,
    )
    .unwrap();
    batch_apply_with_progress(&db, &coord, &p_aud.handle_id, &[id_aud], &[], false, false, "user", &stop, 1051, |_| {}).unwrap();
    db.delete(id_aud, true, false).unwrap();
    assert!(!db.dir(id_aud).unwrap().join("Audio.wav").exists());
    assert!(db.dir(id_aud).unwrap().join("Transcript.json").is_file());
    let pid_aud: Option<i64> = db
        .db
        .lock()
        .unwrap()
        .query_row("SELECT primary_project_id FROM meeting_organization WHERE meeting_id = ?1", [id_aud], |r| r.get(0))
        .unwrap();
    assert_eq!(pid_aud, Some(phx));

    // 3. Active move blocks permanent deletion until reconciled
    let id2 = mk_ready_meeting(&db, 12, "PHX-402 Active move meeting");
    let p2 = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id2,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1200,
    )
    .unwrap();
    coord.set_fault(MoveFault::AfterMoveBeforeCommit);
    let r2 = batch_apply_with_progress(&db, &coord, &p2.handle_id, &[id2], &[], false, false, "user", &stop, 1201, |_| {}).unwrap();
    assert_eq!(r2[0].status, "failed");
    assert!(db.delete(id2, false, false).is_err());

    reconcile_startup(&db).unwrap();
    db.delete(id2, false, false).unwrap();

    // 4. Orphan resolved movement_journal row cleaned on DB reopen (twice)
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "INSERT INTO movement_journal(
                operation_id, meeting_id, expected_revision, root, old_relative_path,
                new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at
             ) VALUES('op-orphan', 999999, 1, 'C:\\\\tmp', 'a/b', 'c/d', '{}', '{\"title\":\"secret\"}', 'committed', '2026-12-24T00:00:00Z', '2026-12-24T00:00:00Z')",
            [],
        )
        .unwrap();
    }
    drop(db);
    let db2 = Library::open(home.clone()).unwrap();
    let orphan_cnt: i64 = db2
        .db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM movement_journal WHERE operation_id = 'op-orphan'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(orphan_cnt, 0);
    drop(db2);
    // Reopen a second time cleanly
    let _db3 = Library::open(home).unwrap();
}

/// Finding #5 (Medium): Explicit three-state FieldPatch contract (keep / clear / set)
/// works end-to-end across JSON round-trip, preview path recalculation, and invalid/archived checks.
#[test]
fn finding5_explicit_three_state_field_patch_contract() {
    let omitted: OrgChangeRequest = serde_json::from_str(r#"{"meetingId":1}"#).unwrap();
    let clear: OrgChangeRequest =
        serde_json::from_str(r#"{"meetingId":1,"projectId":{"action":"clear"},"topic":{"action":"clear"}}"#).unwrap();
    let set: OrgChangeRequest =
        serde_json::from_str(r#"{"meetingId":1,"projectId":{"action":"set","value":42},"topic":{"action":"set","value":"Q4"}}"#).unwrap();

    assert_eq!(omitted.project_id, FieldPatch::Keep);
    assert_eq!(clear.project_id, FieldPatch::Clear);
    assert_eq!(set.project_id, FieldPatch::Set { value: 42 });
    assert_eq!(clear.topic, FieldPatch::Clear);
    assert_eq!(set.topic, FieldPatch::Set { value: "Q4".into() });

    // Round-trip serialization
    let roundtrip: OrgChangeRequest =
        serde_json::from_str(&serde_json::to_string(&clear).unwrap()).unwrap();
    assert_eq!(roundtrip, clear);

    // End-to-end preview: assign -> keep -> clear to Unassigned -> invalid & archived rejected
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let phx = mk_project(&db, "Phoenix", "PHX");
    let id = mk_ready_meeting(&db, 15, "PHX-500 Unassignment test");
    let coord = MeetingCoordinator::new();
    let stop = AtomicBool::new(false);

    let p_set = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::set(phx),
            meeting_type: Some("Daily Standup".into()),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    assert!(p_set.items[0].new_relative_path.starts_with("Phoenix/"));
    batch_apply_with_progress(&db, &coord, &p_set.handle_id, &[id], &[], false, false, "user", &stop, 1001, |_| {}).unwrap();

    // Omitted (Keep) preserves Phoenix
    let p_keep = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            ..Default::default()
        }],
        1100,
    )
    .unwrap();
    assert_eq!(p_keep.items[0].project_id, Some(phx));
    assert!(p_keep.items[0].new_relative_path.starts_with("Phoenix/"));

    // Explicit Clear moves to Unfiled
    let p_clear = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: id,
            project_id: FieldPatch::clear(),
            ..Default::default()
        }],
        1200,
    )
    .unwrap();
    assert_eq!(p_clear.items[0].project_id, None);
    assert!(
        p_clear.items[0].new_relative_path.starts_with("Unfiled/"),
        "expected Unfiled/ prefix, got {}",
        p_clear.items[0].new_relative_path
    );

    // Invalid project ID rejected
    assert!(
        preview(
            &db,
            &coord,
            &[OrgChangeRequest {
                meeting_id: id,
                project_id: FieldPatch::set(999_999),
                ..Default::default()
            }],
            1300,
        )
        .is_err()
    );

    // Archived project rejected
    db.archive_project(phx).unwrap();
    assert!(
        preview(
            &db,
            &coord,
            &[OrgChangeRequest {
                meeting_id: id,
                project_id: FieldPatch::set(phx),
                ..Default::default()
            }],
            1400,
        )
        .is_err()
    );
}
