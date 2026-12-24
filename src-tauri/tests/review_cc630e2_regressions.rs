use meeting_assistant::classification::{
    AutoFileConfig, CALIBRATED_HYBRID_WEIGHTS, ClassificationDecision, ClassificationOutcome,
    ProjectCandidate, SuggestionProvider, Thresholds, TranscriptChunk, is_auto_file_eligible,
};
use meeting_assistant::embeddings::{load_project_historical_centroids, store_meeting_vectors};
use meeting_assistant::library::Library;
use meeting_assistant::organization::{
    FieldPatch, MeetingCoordinator, OrgChangeRequest, apply, preview, process_ready_to_move,
};
use meeting_assistant::project_jobs::{
    ALGO_VERSION, JobStepOutcome, effective_model_key, run_one_org_job,
};
use meeting_assistant::project_schema::Audience;
use meeting_assistant::projects::{IntentMode, ProjectInput, SnapshotFilter, StartOrgIntent};
use serde_json::json;
use std::sync::atomic::AtomicBool;

struct AutoPhoenixProvider(i64);

impl SuggestionProvider for AutoPhoenixProvider {
    fn suggest(
        &self,
        _chunks: &[TranscriptChunk],
        _title_hint: Option<&str>,
        _projects: &[meeting_assistant::projects::ProjectRecord],
        _thresholds: &Thresholds,
    ) -> ClassificationDecision {
        ClassificationDecision {
            outcome: ClassificationOutcome::AutoAssigned,
            selected_project_id: Some(self.0),
            candidates: vec![ProjectCandidate {
                project_id: self.0,
                project_name: "Phoenix".into(),
                lexical: 0.90,
                semantic: Some(0.92),
                historical: Some(0.88),
                combined: 0.90,
                fuzzy_only: false,
                reasons: vec!["exact_name:Phoenix".into()],
                segment_indices: vec![0],
            }],
            conflict_detected: false,
            reason_codes: vec!["auto_assigned".into()],
        }
    }
}

struct CompetingSuggestionProvider(i64, i64);

impl SuggestionProvider for CompetingSuggestionProvider {
    fn suggest(
        &self,
        _chunks: &[TranscriptChunk],
        _title_hint: Option<&str>,
        _projects: &[meeting_assistant::projects::ProjectRecord],
        _thresholds: &Thresholds,
    ) -> ClassificationDecision {
        ClassificationDecision {
            outcome: ClassificationOutcome::NeedsReview,
            selected_project_id: Some(self.0),
            candidates: vec![
                ProjectCandidate {
                    project_id: self.0,
                    project_name: "Phoenix".into(),
                    lexical: 0.65,
                    semantic: Some(0.70),
                    historical: None,
                    combined: 0.67,
                    fuzzy_only: false,
                    reasons: vec!["alias:PHX".into()],
                    segment_indices: vec![0],
                },
                ProjectCandidate {
                    project_id: self.1,
                    project_name: "Atlas".into(),
                    lexical: 0.60,
                    semantic: Some(0.64),
                    historical: None,
                    combined: 0.62,
                    fuzzy_only: false,
                    reasons: vec!["alias:ATL".into()],
                    segment_indices: vec![0],
                },
            ],
            conflict_detected: true,
            reason_codes: vec!["competing_projects".into()],
        }
    }
}

#[test]
fn blocker_3_snapshot_filter_deserializes_partial_project_id_and_isolates_projects() {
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
    let empty_proj = db
        .save_project(&ProjectInput {
            id: None,
            name: "EmptyProject".into(),
            description: String::new(),
            client: String::new(),
            code: "EMP".into(),
            color: String::new(),
            default_audience: Audience::Internal,
            terms: vec![],
        })
        .unwrap();

    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T09:00:00+00:00").unwrap();
    let t2 = chrono::DateTime::parse_from_rfc3339("2026-12-20T11:00:00+00:00").unwrap();
    let m1 = db
        .reserve_with_intent(
            t1,
            &StartOrgIntent {
                mode: IntentMode::ExplicitProject,
                project_id: Some(phoenix.id),
                title: Some("Phoenix Kickoff".into()),
            },
        )
        .unwrap();
    let m2 = db.reserve_with_intent(t2, &StartOrgIntent::default()).unwrap();
    for m in [m1, m2] {
        std::fs::write(db.dir(m).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
        db.finish(m, 30_000, false).unwrap();
    }

    let filter_empty: SnapshotFilter =
        serde_json::from_value(json!({ "projectId": empty_proj.id })).unwrap();
    assert_eq!(db.list_filtered(&filter_empty).unwrap().len(), 0);

    let filter_phx: SnapshotFilter =
        serde_json::from_value(json!({ "projectId": phoenix.id })).unwrap();
    let rows_phx = db.list_filtered(&filter_phx).unwrap();
    assert_eq!(rows_phx.len(), 1);
    assert_eq!(rows_phx[0]["id"].as_i64(), Some(m1));

    let filter_unassigned: SnapshotFilter =
        serde_json::from_value(json!({ "unassignedOnly": true })).unwrap();
    let rows_un = db.list_filtered(&filter_unassigned).unwrap();
    assert_eq!(rows_un.len(), 1);
    assert_eq!(rows_un[0]["id"].as_i64(), Some(m2));

    assert!(serde_json::from_value::<SnapshotFilter>(json!({ "projectId": "bad-id" })).is_err());
}

#[test]
fn blocker_2_needs_review_history_op_type_quarantine_prepared_and_explicit_suggestions() {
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

    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T09:00:00+00:00").unwrap();
    let m1 = db.reserve_with_intent(t1, &StartOrgIntent::default()).unwrap();
    std::fs::write(db.dir(m1).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(m1, 30_000, false).unwrap();
    db.publish(
        m1,
        &json!([{"ms": 0, "speaker": "Me", "text": "Phoenix and Atlas overlap review"}]),
        false,
    )
    .unwrap();

    let preempt = AtomicBool::new(false);
    let settings = db.settings();
    let model_key = effective_model_key(&settings);
    let step = run_one_org_job(
        &db,
        &CompetingSuggestionProvider(phoenix.id, atlas.id),
        &settings,
        &model_key,
        ALGO_VERSION,
        &Thresholds::default(),
        &preempt,
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    assert_eq!(step, JobStepOutcome::Completed);

    // Explicit suggestion payload must expose suggestedProject, competingProject, evidence, and current assignment.
    let suggestions = db.list_org_suggestions().unwrap();
    assert_eq!(suggestions.len(), 1);
    let s = &suggestions[0];
    assert_eq!(s.meeting_id, m1);
    assert_eq!(s.current_project_id, None);
    assert_eq!(s.suggested_project_id, Some(phoenix.id));
    assert_eq!(s.suggested_project_name.as_deref(), Some("Phoenix"));
    assert_eq!(s.competing_project_id, Some(atlas.id));
    assert_eq!(s.competing_project_name.as_deref(), Some("Atlas"));
    assert!(s.conflict_detected);
    assert!(s.reason_codes.contains(&"competing_projects".to_string()));

    // Apply move -> verify list_org_history queries op_type AS action without SQLite error.
    let plan = preview(
        &db,
        &coord,
        &[OrgChangeRequest {
            meeting_id: m1,
            project_id: FieldPatch::set(phoenix.id),
            meeting_type: Some("Design Review".into()),
            audience: Some(Audience::External),
            ..Default::default()
        }],
        1000,
    )
    .unwrap();
    let outcomes = apply(&db, &coord, &plan.handle_id, &[], false, "user", 1001).unwrap();
    assert_eq!(outcomes.outcomes[0].status, "applied");

    let hist = db.list_org_history(20).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].meeting_id, m1);
    assert!(!hist[0].action.is_empty());

    // Insert a 'prepared' movement_journal row -> list_org_quarantine must find it!
    {
        let conn = db.db.lock().unwrap();
        conn.execute(
            "INSERT INTO movement_journal(operation_id, meeting_id, expected_revision, root, old_relative_path, new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at)
             VALUES('op-prep-1', ?1, 1, 'C:\\root', 'a/b', 'c/d', '{}', '{}', 'prepared', '2026-12-24T00:00:00Z', '2026-12-24T00:00:00Z')",
            [m1],
        )
        .unwrap();
    }
    let q = db.list_org_quarantine().unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].phase, "prepared");
}

#[test]
fn blocker_5_and_6_publish_and_worker_share_model_key_and_finish_physical_move_with_lease_guard() {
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

    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T10:00:00+00:00").unwrap();
    let m1 = db.reserve_with_intent(t1, &StartOrgIntent::default()).unwrap();
    std::fs::write(db.dir(m1).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(m1, 30_000, false).unwrap();
    db.publish(
        m1,
        &json!([{"ms": 0, "speaker": "Me", "text": "Phoenix architecture sync"}]),
        false,
    )
    .unwrap();

    let preempt = AtomicBool::new(false);
    let settings = db.settings();
    let model_key = effective_model_key(&settings);
    let outcome = run_one_org_job(
        &db,
        &AutoPhoenixProvider(phoenix.id),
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
    assert_eq!(outcome, JobStepOutcome::Completed);

    let org_state = |id: i64| -> String {
        db.db
            .lock()
            .unwrap()
            .query_row(
                "SELECT organization_state FROM meeting_organization WHERE meeting_id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
    };

    // While playback lease is active, process_ready_to_move must defer without moving!
    coord.playback_lease_acquire(m1, "lease-1").unwrap();
    let moved_blocked = process_ready_to_move(&db, &coord, chrono::Utc::now().timestamp()).unwrap();
    assert_eq!(moved_blocked, 0);
    assert_eq!(org_state(m1), "ready_to_move");

    // Release lease -> process_ready_to_move executes journaled physical folder move.
    coord.playback_lease_release("lease-1");
    let moved = process_ready_to_move(&db, &coord, chrono::Utc::now().timestamp()).unwrap();
    assert_eq!(moved, 1);
    let final_dir = db.dir(m1).unwrap();
    assert!(final_dir.to_string_lossy().contains("Phoenix"));
    assert!(final_dir.join("Audio.wav").exists());
    assert!(final_dir.join("Transcript.json").exists());
    assert_eq!(org_state(m1), "complete");
}

#[test]
fn blocker_7_and_9_historical_centroids_learning_controls_and_model_specific_eligibility() {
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

    let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T12:00:00+00:00").unwrap();
    let m1 = db.reserve_with_intent(t1, &StartOrgIntent::default()).unwrap();
    std::fs::write(db.dir(m1).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(m1, 30_000, false).unwrap();
    db.publish(
        m1,
        &json!([{"ms": 0, "speaker": "Me", "text": "Phoenix billing release"}]),
        false,
    )
    .unwrap();

    let version_id: i64 = {
        let conn = db.db.lock().unwrap();
        conn.query_row(
            "SELECT id FROM versions WHERE meeting = ?1 ORDER BY id DESC LIMIT 1",
            [m1],
            |r| r.get(0),
        )
        .unwrap()
    };
    {
        let mut conn = db.db.lock().unwrap();
        store_meeting_vectors(
            &mut conn,
            m1,
            version_id,
            "test-model-cache-key",
            &[vec![0.6, 0.8, 0.0, 0.0]],
        )
        .unwrap();
    }

    // Before opting in as confirmed example, centroids map is empty.
    assert!(
        load_project_historical_centroids(&db, "test-model-cache-key", 4)
            .unwrap()
            .is_empty()
    );

    // Opt in as confirmed example -> centroid populated and L2-normalized.
    db.set_confirmed_example(m1, Some(phoenix.id)).unwrap();
    let centroids = load_project_historical_centroids(&db, "test-model-cache-key", 4).unwrap();
    assert!(centroids.contains_key(&phoenix.id));
    let c = &centroids[&phoenix.id];
    assert!((c[0] - 0.6).abs() < 1e-5 && (c[1] - 0.8).abs() < 1e-5);

    // Reset learning removes confirmed examples and clears centroids.
    let removed = db.reset_learning(Some(phoenix.id)).unwrap();
    assert_eq!(removed, 1);
    assert!(
        load_project_historical_centroids(&db, "test-model-cache-key", 4)
            .unwrap()
            .is_empty()
    );

    // Unverified/unknown model configs must NEVER be auto-file eligible.
    assert!(!is_auto_file_eligible(&AutoFileConfig {
        model_id: "lexical-only",
        revision: "",
        algorithm_version: ALGO_VERSION,
        weights: CALIBRATED_HYBRID_WEIGHTS,
        use_history: false,
    }));
    assert!(!is_auto_file_eligible(&AutoFileConfig {
        model_id: "multilingual-e5-small",
        revision: "unverified-rev",
        algorithm_version: ALGO_VERSION,
        weights: [0.50, 0.30, 0.20],
        use_history: true,
    }));
    assert!(!is_auto_file_eligible(&AutoFileConfig {
        model_id: "multilingual-e5-small",
        revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
        algorithm_version: "algo-v2-unverified",
        weights: [0.50, 0.30, 0.20],
        use_history: true,
    }));
    assert!(!is_auto_file_eligible(&AutoFileConfig {
        model_id: "multilingual-e5-small",
        revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
        algorithm_version: ALGO_VERSION,
        weights: [0.40, 0.35, 0.25], // wrong/uncalibrated weights
        use_history: true,
    }));
    assert!(!is_auto_file_eligible(&AutoFileConfig {
        model_id: "multilingual-e5-base",
        revision: "cea84a7cfcd78e04bc1ef6c7182a06fc72a22fbb",
        algorithm_version: ALGO_VERSION,
        weights: [0.50, 0.50, 0.00],
        use_history: false,
    }));

    // Verified clean-benchmark configs MUST unlock only when user explicitly opts in.
    let e5_small_hist = AutoFileConfig {
        model_id: "multilingual-e5-small",
        revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
        algorithm_version: ALGO_VERSION,
        weights: meeting_assistant::classification::calibrated_weights_for_model(
            "multilingual-e5-small",
            true,
        ),
        use_history: true,
    };
    assert!(is_auto_file_eligible(&e5_small_hist));
    assert!(!Thresholds::calibrated_for_config(&e5_small_hist, false).allow_auto_file);
    assert!(Thresholds::calibrated_for_config(&e5_small_hist, true).allow_auto_file);

    let bge_hist = AutoFileConfig {
        model_id: "bge-small-en-v1.5",
        revision: "ea104dacec62c0de699686887e3f920caeb4f3e3",
        algorithm_version: ALGO_VERSION,
        weights: meeting_assistant::classification::calibrated_weights_for_model(
            "bge-small-en-v1.5",
            true,
        ),
        use_history: true,
    };
    assert!(is_auto_file_eligible(&bge_hist));
    assert!(Thresholds::calibrated_for_config(&bge_hist, true).allow_auto_file);
}
