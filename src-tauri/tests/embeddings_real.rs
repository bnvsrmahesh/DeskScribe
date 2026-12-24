use chrono::DateTime;
use meeting_assistant::classification::SuggestionProvider;
use meeting_assistant::embedding_models::verify_ort_dll;
use meeting_assistant::embeddings::{
    EmbedTask, EmbeddingProvider, FastEmbedOnnxProvider, HybridSuggestionEngine, cosine_similarity,
    load_meeting_vectors, load_project_vectors, reindex_all_embeddings,
};
use meeting_assistant::library::Library;
use meeting_assistant::project_schema::Audience;
use meeting_assistant::projects::{ProjectInput, StartOrgIntent};
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn ort_dll_path() -> PathBuf {
    if let Ok(p) = std::env::var("DESKSCRIBE_ORT_DLL") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("runtime")
        .join("onnxruntime.dll")
}

fn eval_model_dir(id: &str) -> PathBuf {
    let root = std::env::var("DESKSCRIBE_EVAL_MODELS")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("deskscribe_eval_models"));
    root.join(id)
}

#[test]
fn real_onnx_bge_small_and_e5_small_inference_and_reindex() {
    let dll = ort_dll_path();
    assert!(
        dll.exists(),
        "Verified onnxruntime.dll must exist at {}",
        dll.display()
    );
    assert!(
        verify_ort_dll(&dll).unwrap(),
        "onnxruntime.dll failed SHA-256 verification"
    );

    // 1. Verify BGE Small English v1.5 (384-dim, CLS pooling, no prefix)
    let bge_dir = eval_model_dir("bge-small-en-v1.5");
    assert!(
        bge_dir.join("model.onnx").exists(),
        "Missing bge-small-en-v1.5 in {}",
        bge_dir.display()
    );
    let bge = FastEmbedOnnxProvider::new("bge-small-en-v1.5", bge_dir, dll.clone(), 2).unwrap();

    let bge_vecs = bge
        .embed_batch(
            EmbedTask::Query,
            &[
                "We are migrating Kubernetes clusters and PostgreSQL databases to Azure".to_string(),
                "Azure cloud infrastructure migration and Kubernetes deployment".to_string(),
                "Quarterly employee payroll benefits and annual leave policy".to_string(),
            ],
        )
        .unwrap();
    assert_eq!(bge_vecs.len(), 3);
    for v in &bge_vecs {
        assert_eq!(v.len(), 384);
        assert!(v.iter().all(|x| x.is_finite()));
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-3, "Expected unit L2 norm, got {norm}");
    }
    let sim_rel = cosine_similarity(&bge_vecs[0], &bge_vecs[1]);
    let sim_unrel = cosine_similarity(&bge_vecs[0], &bge_vecs[2]);
    assert!(
        sim_rel > sim_unrel + 0.15,
        "Expected related sim ({sim_rel:.3}) >> unrelated sim ({sim_unrel:.3})"
    );
    bge.unload();

    // 2. Verify Multilingual E5 Small (384-dim, Mean pooling, query:/passage: prefixes)
    // including Hinglish + Devanagari semantic matching.
    let e5_dir = eval_model_dir("multilingual-e5-small");
    assert!(
        e5_dir.join("model.onnx").exists(),
        "Missing multilingual-e5-small in {}",
        e5_dir.display()
    );
    let e5 = FastEmbedOnnxProvider::new("multilingual-e5-small", e5_dir, dll, 2).unwrap();

    let q_vecs = e5
        .embed_batch(
            EmbedTask::Query,
            &[
                "Aaj hum payment gateway UPI checkout aur refund latency fix kar rahe hain".to_string(),
                "आज पेमेंट गेटवे यूपीआई चेकआउट और रिफंड लेटेंसी पर चर्चा हुई".to_string(),
            ],
        )
        .unwrap();
    let p_vecs = e5
        .embed_batch(
            EmbedTask::Passage,
            &[
                "Payments Platform: UPI checkout gateway, merchant settlements, and refund processing".to_string(),
                "Office Facilities: cafeteria menu, parking passes, and building air conditioning".to_string(),
            ],
        )
        .unwrap();
    assert_eq!(q_vecs[0].len(), 384);
    assert_eq!(p_vecs[0].len(), 384);

    let hinglish_rel = cosine_similarity(&q_vecs[0], &p_vecs[0]);
    let hinglish_unrel = cosine_similarity(&q_vecs[0], &p_vecs[1]);
    assert!(
        hinglish_rel > hinglish_unrel + 0.05,
        "Expected Hinglish related ({hinglish_rel:.3}) > unrelated ({hinglish_unrel:.3})"
    );

    let devanagari_rel = cosine_similarity(&q_vecs[1], &p_vecs[0]);
    let devanagari_unrel = cosine_similarity(&q_vecs[1], &p_vecs[1]);
    assert!(
        devanagari_rel > devanagari_unrel + 0.05,
        "Expected Devanagari related ({devanagari_rel:.3}) > unrelated ({devanagari_unrel:.3})"
    );

    // 3. Verify SQLite vector cache & non-destructive reindex without re-transcribing audio.
    let dir = tempfile::tempdir().unwrap();
    let db = Library::open(dir.path().into()).unwrap();
    let p_pay = db
        .save_project(&ProjectInput {
            id: None,
            name: "Payments Platform".into(),
            description: "UPI checkout gateway, merchant settlements, and refund processing".into(),
            client: "FinCore".into(),
            code: "PAY".into(),
            color: String::new(),
            default_audience: Audience::Internal,
            terms: vec![],
        })
        .unwrap();
    let p_fac = db
        .save_project(&ProjectInput {
            id: None,
            name: "Office Facilities".into(),
            description: "Cafeteria menu, parking passes, and building HVAC maintenance".into(),
            client: "Internal".into(),
            code: "FAC".into(),
            color: String::new(),
            default_audience: Audience::Internal,
            terms: vec![],
        })
        .unwrap();

    let t = DateTime::parse_from_rfc3339("2026-12-24T10:00:00+00:00").unwrap();
    let mid = db.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
    fs::write(db.dir(mid).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
    db.finish(mid, 60_000, false).unwrap();
    db.publish(
        mid,
        &json!([
            {"ms": 0, "speaker": "Me", "text": "Aaj hum UPI checkout aur merchant refund latency fix kar rahe hain."}
        ]),
        false,
    )
    .unwrap();

    let cancel = AtomicBool::new(false);
    let rep = reindex_all_embeddings(&db, &e5, &cancel).unwrap();
    assert!(!rep.cancelled);
    assert_eq!(rep.projects_indexed, 2);
    assert_eq!(rep.meetings_indexed, 1);

    {
        let conn = db.db.lock().unwrap();
        let pv = load_project_vectors(&conn, p_pay.id, p_pay.revision, &rep.cache_key, 384).unwrap();
        assert_eq!(pv.len(), 1);
        let ver_id: i64 = conn
            .query_row("SELECT id FROM versions WHERE meeting = ?1 ORDER BY id DESC LIMIT 1", [mid], |r| r.get(0))
            .unwrap();
        let mv = load_meeting_vectors(&conn, mid, ver_id, &rep.cache_key, 384).unwrap();
        assert_eq!(mv.len(), 1);
    }

    // 4. Verify HybridSuggestionEngine ranks Payments Platform #1 purely from semantic signal
    // (no explicit project name or terms required).
    let engine = HybridSuggestionEngine::new(&e5, [0.35, 0.55, 0.10], HashMap::new());
    let chunks = meeting_assistant::classification::clean_and_chunk_segments(
        &[json!({"ms": 0, "speaker": "Me", "text": "Aaj hum UPI checkout aur merchant refund latency fix kar rahe hain."})],
        256,
        32,
    );
    let decision = engine.suggest(
        &chunks,
        None,
        &[p_pay.clone(), p_fac.clone()],
        &meeting_assistant::classification::Thresholds::default(),
    );
    assert_eq!(decision.candidates[0].project_id, p_pay.id);
    assert!(decision.candidates[0].semantic.unwrap() > decision.candidates[1].semantic.unwrap());
    e5.unload();
}
