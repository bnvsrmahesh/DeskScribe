use meeting_assistant::classification::{
    ClassificationDecision, ClassificationOutcome, ProjectCandidate, SuggestionProvider,
    Thresholds, TranscriptChunk,
};
use meeting_assistant::library::Library;
use meeting_assistant::organization::{
    FieldPatch, MeetingCoordinator, OrgChangeRequest, StoredSuggestionProvider, apply,
    historical_preview, preview, process_ready_to_move, reconcile_startup, undo,
};
use meeting_assistant::project_jobs::{
    ALGO_VERSION, JobStepOutcome, effective_model_key, run_one_org_job,
};
use meeting_assistant::project_schema::Audience;
use meeting_assistant::projects::{IntentMode, ProjectInput, SnapshotFilter, StartOrgIntent};
use serde_json::json;
use std::sync::atomic::AtomicBool;

struct StaticAutoProvider {
    project_id: i64,
    project_name: String,
}

impl SuggestionProvider for StaticAutoProvider {
    fn suggest(
        &self,
        _chunks: &[TranscriptChunk],
        _title_hint: Option<&str>,
        _projects: &[meeting_assistant::projects::ProjectRecord],
        _thresholds: &Thresholds,
    ) -> ClassificationDecision {
        ClassificationDecision {
            outcome: ClassificationOutcome::AutoAssigned,
            selected_project_id: Some(self.project_id),
            candidates: vec![ProjectCandidate {
                project_id: self.project_id,
                project_name: self.project_name.clone(),
                lexical: 0.91,
                semantic: Some(0.93),
                historical: Some(0.89),
                combined: 0.91,
                fuzzy_only: false,
                reasons: vec!["exact_name".into()],
                segment_indices: vec![0],
            }],
            conflict_detected: false,
            reason_codes: vec!["auto_assigned".into()],
        }
    }
}

#[test]
fn e2e_v040_record_publish_classify_move_undo_and_json_contract() {
    let temp = tempfile::tempdir().unwrap();
    let db = Library::open(temp.path().into()).unwrap();
    let coord = MeetingCoordinator::new();

    // 1. Create two projects
    let phoenix = db
        .save_project(&ProjectInput {
            id: None,
            name: "Phoenix Payments".into(),
            description: "UPI clearing".into(),
            client: "Meridian Bank".into(),
            code: "PHXP".into(),
            color: "#2563eb".into(),
            default_audience: Audience::External,
            terms: vec![],
        })
        .unwrap();
    let atlas = db
        .save_project(&ProjectInput {
            id: None,
            name: "Atlas Core".into(),
            description: "Warehouse sync".into(),
            client: "Northstar".into(),
            code: "ATLC".into(),
            color: "#0f766e".into(),
            default_audience: Audience::Internal,
            terms: vec![],
        })
        .unwrap();

    // 2. Simulate recording with explicit StartOrgIntent (manual title + explicit project)
    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T09:00:00+00:00").unwrap();
    let m_explicit = db
        .reserve_with_intent(
            t1,
            &StartOrgIntent {
                mode: IntentMode::ExplicitProject,
                project_id: Some(atlas.id),
                title: Some("Atlas Kickoff".into()),
            },
        )
        .unwrap();
    std::fs::write(db.dir(m_explicit).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(m_explicit, 45_000, false).unwrap();

    // 3. Simulate auto-detect recording -> publish -> classify -> ready_to_move -> physical move -> undo
    let t2 = chrono::DateTime::parse_from_rfc3339("2026-12-20T11:00:00+00:00").unwrap();
    let m_auto = db.reserve_with_intent(t2, &StartOrgIntent::default()).unwrap();
    let initial_dir = db.dir(m_auto).unwrap();
    std::fs::write(initial_dir.join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(m_auto, 60_000, false).unwrap();
    db.publish(
        m_auto,
        &json!([{"ms": 0, "speaker": "Me", "text": "Phoenix Payments UPI settlement review"}]),
        false,
    )
    .unwrap();

    let preempt = AtomicBool::new(false);
    let settings = db.settings();
    let model_key = effective_model_key(&settings);
    let step = run_one_org_job(
        &db,
        &StaticAutoProvider {
            project_id: phoenix.id,
            project_name: "Phoenix Payments".into(),
        },
        &settings,
        &model_key,
        ALGO_VERSION,
        &Thresholds {
            allow_auto_file: true,
            ..Thresholds::default()
        },
        &preempt,
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    assert_eq!(step, JobStepOutcome::Completed);

    // Physical folder move triggered by ready_to_move consumer
    let moved = process_ready_to_move(&db, &coord, chrono::Utc::now().timestamp()).unwrap();
    assert_eq!(moved, 1);
    let moved_dir = db.dir(m_auto).unwrap();
    assert_ne!(moved_dir, initial_dir);
    assert!(moved_dir.join("Audio.wav").exists());
    assert!(moved_dir.join("Transcript.json").exists());

    // Project filtering isolates Phoenix vs Atlas cleanly
    let phx_rows = db
        .list_filtered(&SnapshotFilter {
            project_id: Some(phoenix.id),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(phx_rows.len(), 1);
    assert_eq!(phx_rows[0]["id"].as_i64(), Some(m_auto));

    // Verify real serialized JSON contracts match frontend TypeScript types
    let hist = db.list_org_history(10).unwrap();
    assert_eq!(hist.len(), 1);
    let hist_json = serde_json::to_value(&hist[0]).unwrap();
    assert!(hist_json.get("meetingId").is_some());
    assert!(hist_json.get("action").is_some());
    assert!(hist_json.get("confirmedBy").is_some());

    let hp = historical_preview(&db, &coord, &StoredSuggestionProvider).unwrap();
    for item in &hp {
        assert!(!item.selected, "Historical preview items must default to unchecked");
        let v = serde_json::to_value(item).unwrap();
        assert!(v.get("currentFolder").is_some());
        assert!(v.get("proposedFolder").is_some());
        assert!(v.get("eligible").is_some());
        assert!(v.get("placementRevision").is_some());
    }

    // Undo restores Audio.wav and Transcript.json back to initial_dir
    undo(&db, &coord, hist[0].id, chrono::Utc::now().timestamp()).unwrap();
    let restored_dir = db.dir(m_auto).unwrap();
    assert_eq!(restored_dir, initial_dir);
    assert!(restored_dir.join("Audio.wav").exists());
    assert!(restored_dir.join("Transcript.json").exists());

    // Startup reconciliation on clean state reports 0 anomalies
    let rec = reconcile_startup(&db).unwrap();
    assert_eq!(rec.quarantined, 0);

    // Explicit preview + apply verifies MovePlanHandle JSON contract
    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: m_auto,
            project_id: FieldPatch::set(phoenix.id),
            ..Default::default()
        }],
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    let plan_json = serde_json::to_value(&plan).unwrap();
    assert!(plan_json.get("handleId").is_some());
    assert!(plan_json.get("expiresAtUtc").is_some());
    let applied = apply(&db, &coord, &plan.handle_id, &[], false, "user", chrono::Utc::now().timestamp()).unwrap();
    assert_eq!(applied.outcomes[0].status, "applied");
}
