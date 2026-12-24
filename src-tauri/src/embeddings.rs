use crate::classification::{
    ClassificationDecision, SuggestionProvider, Thresholds, TranscriptChunk, combine_hybrid_scores,
    score_lexical,
};
use crate::embedding_models::{
    EmbedPrefixPolicy, EmbeddingModelSpec, find_spec, verify_ort_dll,
};
use crate::library::Library;
use crate::project_jobs::PREPROC_VERSION;
use crate::projects::ProjectRecord;
use anyhow::{Result, bail, ensure};
use fastembed::{
    InitOptionsUserDefined, Pooling, QuantizationMode, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel,
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const MAX_INTRA_THREADS: usize = 2;
pub const IDLE_UNLOAD_SECS: u64 = 90;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmbedTask {
    Query,
    Passage,
    Document { title: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingDescriptor {
    pub provider: String,
    pub model_id: String,
    pub artifact_hash: String,
    pub quantization: String,
    pub dims: usize,
    pub tokenizer_rev: String,
    pub pooling: String,
    pub task_prompt: String,
    pub preproc_ver: String,
}

impl EmbeddingDescriptor {
    pub fn cache_key(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{}:{}",
            self.provider,
            self.model_id,
            self.artifact_hash,
            self.quantization,
            self.dims,
            self.tokenizer_rev,
            self.pooling,
            self.task_prompt,
            self.preproc_ver
        )
    }
}

pub trait EmbeddingProvider: Send + Sync {
    fn descriptor(&self) -> EmbeddingDescriptor;
    fn embed_batch(&self, task: EmbedTask, inputs: &[String]) -> Result<Vec<Vec<f32>>>;
    fn unload(&self);
}

pub fn apply_prefix(policy: EmbedPrefixPolicy, task: &EmbedTask, text: &str) -> String {
    let trimmed = text.trim();
    match policy {
        EmbedPrefixPolicy::E5QueryPassage => match task {
            EmbedTask::Query => format!("query: {trimmed}"),
            EmbedTask::Passage | EmbedTask::Document { .. } => format!("passage: {trimmed}"),
        },
        EmbedPrefixPolicy::BgeNone => trimmed.to_string(),
        EmbedPrefixPolicy::GemmaTaskPrompt => match task {
            EmbedTask::Query => format!("task: search result | query: {trimmed}"),
            EmbedTask::Passage => format!("title: none | text: {trimmed}"),
            EmbedTask::Document { title } => {
                let t = title.as_deref().unwrap_or("none").trim();
                let t = if t.is_empty() { "none" } else { t };
                format!("title: {t} | text: {trimmed}")
            }
        },
    }
}

pub fn validate_and_normalize_vector(mut vec: Vec<f32>, expected_dims: usize) -> Result<Vec<f32>> {
    ensure!(
        vec.len() == expected_dims,
        "Embedding dimension mismatch: expected {expected_dims}, got {}",
        vec.len()
    );
    let mut sum_sq = 0.0f64;
    for &v in &vec {
        ensure!(v.is_finite(), "Embedding vector contains NaN or infinite value.");
        sum_sq += (v as f64) * (v as f64);
    }
    let norm = sum_sq.sqrt();
    ensure!(norm > 1e-8, "Embedding vector has zero norm.");
    for v in &mut vec {
        *v = ((*v as f64) / norm) as f32;
    }
    Ok(vec)
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let dot: f64 = a
        .iter()
        .zip(b.iter())
        .map(|(&x, &y)| (x as f64) * (y as f64))
        .sum();
    dot.clamp(-1.0, 1.0)
}

pub fn average_and_normalize(vectors: &[Vec<f32>], dims: usize) -> Result<Vec<f32>> {
    ensure!(!vectors.is_empty(), "Cannot average empty vector list.");
    let mut acc = vec![0.0f64; dims];
    for v in vectors {
        ensure!(v.len() == dims, "Vector dimension mismatch in average.");
        for (i, &val) in v.iter().enumerate() {
            ensure!(val.is_finite(), "Non-finite vector component.");
            acc[i] += val as f64;
        }
    }
    let mean: Vec<f32> = acc.into_iter().map(|s| (s / vectors.len() as f64) as f32).collect();
    validate_and_normalize_vector(mean, dims)
}

pub fn encode_f32_le(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn decode_f32_le(bytes: &[u8], expected_dims: usize) -> Result<Vec<f32>> {
    ensure!(
        bytes.len() == expected_dims * 4,
        "Corrupt vector blob length: expected {}, got {}",
        expected_dims * 4,
        bytes.len()
    );
    let mut out = Vec::with_capacity(expected_dims);
    for chunk in bytes.chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        ensure!(v.is_finite(), "Corrupt vector blob contains non-finite value.");
        out.push(v);
    }
    Ok(out)
}

/// Deterministic fast embedding provider for unit tests (hashed character/word features, L2-normalized).
pub struct FakeEmbeddingProvider {
    pub model_id: String,
    pub dims: usize,
    pub revision: String,
}

impl FakeEmbeddingProvider {
    pub fn new(model_id: &str, dims: usize) -> Self {
        Self {
            model_id: model_id.to_string(),
            dims,
            revision: "fake-rev-1".to_string(),
        }
    }
}

impl EmbeddingProvider for FakeEmbeddingProvider {
    fn descriptor(&self) -> EmbeddingDescriptor {
        EmbeddingDescriptor {
            provider: "fake".into(),
            model_id: self.model_id.clone(),
            artifact_hash: self.revision.clone(),
            quantization: "FP32".into(),
            dims: self.dims,
            tokenizer_rev: "ws-v1".into(),
            pooling: "mean".into(),
            task_prompt: "none".into(),
            preproc_ver: PREPROC_VERSION.into(),
        }
    }

    fn embed_batch(&self, _task: EmbedTask, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let mut results = Vec::with_capacity(inputs.len());
        for text in inputs {
            let mut v = vec![0.0f32; self.dims];
            let lower = text.to_lowercase();
            for token in lower.split(|c: char| !c.is_alphanumeric()) {
                if token.len() < 2 {
                    continue;
                }
                let mut hasher = Sha256::new();
                hasher.update(token.as_bytes());
                let digest = hasher.finalize();
                let idx = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) as usize
                    % self.dims;
                let sign = if digest[4] & 1 == 0 { 1.0f32 } else { -1.0f32 };
                v[idx] += sign;
            }
            // Ensure non-zero vector even for empty input.
            if v.iter().all(|&x| x == 0.0) {
                v[0] = 1.0;
            }
            results.push(validate_and_normalize_vector(v, self.dims)?);
        }
        Ok(results)
    }

    fn unload(&self) {}
}

static ORT_INIT: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

pub fn init_ort_from_verified_dll(dll_path: &Path) -> Result<ort::environment::Environment> {
    let res = ORT_INIT.get_or_init(|| {
        match verify_ort_dll(dll_path) {
            Ok(true) => {}
            Ok(false) => {
                return Err(format!(
                    "onnxruntime.dll failed SHA-256/size verification at {}",
                    dll_path.display()
                ));
            }
            Err(e) => return Err(format!("Failed to inspect onnxruntime.dll: {e}")),
        }
        // Disable Microsoft 1DS telemetry before ONNX Runtime initializes.
        // SAFETY: invoked once before ORT initialization.
        unsafe {
            std::env::set_var("ORT_DISABLE_TELEMETRY", "1");
        }
        let builder = ort::init_from(dll_path)
            .map_err(|e| format!("ort::init_from failed: {e}"))?;
        let env = builder
            .with_name("deskscribe-embeddings")
            .with_telemetry(false)
            .build()
            .map_err(|e| format!("ort environment build failed: {e}"))?;
        Ok(env)
    });
    match res {
        Ok(env) => Ok(env.clone()),
        Err(msg) => bail!("{msg}"),
    }
}

struct LoadedSession {
    model: TextEmbedding,
    last_used: Instant,
}

pub struct FastEmbedOnnxProvider {
    spec: &'static EmbeddingModelSpec,
    model_dir: PathBuf,
    ort_dll_path: PathBuf,
    intra_threads: usize,
    session: Mutex<Option<LoadedSession>>,
}

impl FastEmbedOnnxProvider {
    pub fn new(
        model_id: &str,
        model_dir: PathBuf,
        ort_dll_path: PathBuf,
        intra_threads: usize,
    ) -> Result<Self> {
        let spec = find_spec(model_id)?;
        Ok(Self {
            spec,
            model_dir,
            ort_dll_path,
            intra_threads: intra_threads.clamp(1, MAX_INTRA_THREADS),
            session: Mutex::new(None),
        })
    }

    pub fn unload_if_idle(&self, idle_threshold: Duration) -> bool {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(loaded) = guard.as_ref() {
            if loaded.last_used.elapsed() >= idle_threshold {
                *guard = None;
                return true;
            }
        }
        false
    }

    pub fn is_loaded(&self) -> bool {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    fn load_model(&self) -> Result<TextEmbedding> {
        let env = init_ort_from_verified_dll(&self.ort_dll_path)?;

        let onnx_bytes = fs::read(self.model_dir.join("model.onnx"))?;
        let tokenizer_file = fs::read(self.model_dir.join("tokenizer.json"))?;
        let config_file = fs::read(self.model_dir.join("config.json"))
            .unwrap_or_else(|_| b"{}".to_vec());
        let special_tokens_map_file = fs::read(self.model_dir.join("special_tokens_map.json"))
            .unwrap_or_else(|_| b"{}".to_vec());
        let tokenizer_config_file = fs::read(self.model_dir.join("tokenizer_config.json"))
            .unwrap_or_else(|_| b"{}".to_vec());

        let pooling = match self.spec.prefix_policy {
            EmbedPrefixPolicy::BgeNone => Some(Pooling::Cls),
            EmbedPrefixPolicy::E5QueryPassage | EmbedPrefixPolicy::GemmaTaskPrompt => {
                Some(Pooling::Mean)
            }
        };

        let user_model = UserDefinedEmbeddingModel::new(
            onnx_bytes,
            TokenizerFiles {
                tokenizer_file,
                config_file,
                special_tokens_map_file,
                tokenizer_config_file,
            },
        )
        .with_pooling(pooling.unwrap_or(Pooling::Mean))
        .with_quantization(QuantizationMode::None);

        let opts = InitOptionsUserDefined::new()
            .with_environment(env)
            .with_max_length(self.spec.max_tokens)
            .with_intra_threads(self.intra_threads);

        let embedding = TextEmbedding::try_new_from_user_defined(user_model, opts)
            .map_err(|e| anyhow::anyhow!("Failed to initialize ONNX embedding model: {e}"))?;
        Ok(embedding)
    }
}

impl EmbeddingProvider for FastEmbedOnnxProvider {
    fn descriptor(&self) -> EmbeddingDescriptor {
        let pooling = match self.spec.prefix_policy {
            EmbedPrefixPolicy::BgeNone => "cls",
            EmbedPrefixPolicy::E5QueryPassage | EmbedPrefixPolicy::GemmaTaskPrompt => "mean",
        };
        let prompt = match self.spec.prefix_policy {
            EmbedPrefixPolicy::E5QueryPassage => "e5-qp",
            EmbedPrefixPolicy::BgeNone => "bge-none",
            EmbedPrefixPolicy::GemmaTaskPrompt => "gemma-task",
        };
        EmbeddingDescriptor {
            provider: "fastembed-ort".into(),
            model_id: self.spec.id.into(),
            artifact_hash: self.spec.revision.into(),
            quantization: self.spec.quantization.into(),
            dims: self.spec.dimensions,
            tokenizer_rev: "hf-tok-v1".into(),
            pooling: pooling.into(),
            task_prompt: prompt.into(),
            preproc_ver: PREPROC_VERSION.into(),
        }
    }

    fn embed_batch(&self, task: EmbedTask, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let prefixed: Vec<String> = inputs
            .iter()
            .map(|s| apply_prefix(self.spec.prefix_policy, &task, s))
            .collect();

        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            let model = self.load_model()?;
            *guard = Some(LoadedSession {
                model,
                last_used: Instant::now(),
            });
        }
        let loaded = guard.as_mut().unwrap();
        let raw_vecs = loaded
            .model
            .embed(prefixed, Some(16))
            .map_err(|e| anyhow::anyhow!("ONNX embedding inference failed: {e}"))?;
        loaded.last_used = Instant::now();

        let mut out = Vec::with_capacity(raw_vecs.len());
        for v in raw_vecs {
            out.push(validate_and_normalize_vector(v, self.spec.dimensions)?);
        }
        Ok(out)
    }

    fn unload(&self) {
        let mut guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

pub fn build_project_prototype_text(project: &ProjectRecord) -> String {
    let mut parts = vec![project.name.clone()];
    if !project.client.trim().is_empty() {
        parts.push(format!("Client: {}", project.client.trim()));
    }
    if !project.description.trim().is_empty() {
        parts.push(project.description.trim().to_string());
    }
    let terms: Vec<&str> = project
        .terms
        .iter()
        .filter(|t| t.kind != crate::projects::TermKind::Exclusion)
        .map(|t| t.value.as_str())
        .collect();
    if !terms.is_empty() {
        parts.push(format!("Keywords: {}", terms.join(", ")));
    }
    parts.join(". ")
}

pub fn store_project_vectors(
    conn: &mut Connection,
    project_id: i64,
    project_revision: i64,
    section_kind: &str,
    cache_key: &str,
    vector: &[f32],
) -> Result<()> {
    conn.execute(
        "INSERT INTO project_vectors(project_id, project_revision, section_kind, model_key, dimensions, vec)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(project_id, project_revision, section_kind, model_key)
         DO UPDATE SET dimensions = excluded.dimensions, vec = excluded.vec",
        params![
            project_id,
            project_revision,
            section_kind,
            cache_key,
            vector.len() as i64,
            encode_f32_le(vector)
        ],
    )?;
    Ok(())
}

pub fn load_project_vectors(
    conn: &Connection,
    project_id: i64,
    project_revision: i64,
    cache_key: &str,
    expected_dims: usize,
) -> Result<Vec<Vec<f32>>> {
    let mut stmt = conn.prepare(
        "SELECT vec FROM project_vectors
         WHERE project_id = ?1 AND project_revision = ?2 AND model_key = ?3
         ORDER BY section_kind ASC",
    )?;
    let rows = stmt.query_map(params![project_id, project_revision, cache_key], |r| {
        r.get::<_, Vec<u8>>(0)
    })?;
    let mut out = Vec::new();
    for blob in rows {
        out.push(decode_f32_le(&blob?, expected_dims)?);
    }
    Ok(out)
}

pub fn store_meeting_vectors(
    conn: &mut Connection,
    meeting_id: i64,
    version_id: i64,
    cache_key: &str,
    vectors: &[Vec<f32>],
) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM meeting_vectors WHERE meeting_id = ?1 AND version_id = ?2 AND model_key = ?3",
        params![meeting_id, version_id, cache_key],
    )?;
    for (idx, vec) in vectors.iter().enumerate() {
        tx.execute(
            "INSERT INTO meeting_vectors(meeting_id, version_id, section_idx, model_key, dimensions, vec)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                meeting_id,
                version_id,
                idx as i64,
                cache_key,
                vec.len() as i64,
                encode_f32_le(vec)
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn load_meeting_vectors(
    conn: &Connection,
    meeting_id: i64,
    version_id: i64,
    cache_key: &str,
    expected_dims: usize,
) -> Result<Vec<Vec<f32>>> {
    let mut stmt = conn.prepare(
        "SELECT vec FROM meeting_vectors
         WHERE meeting_id = ?1 AND version_id = ?2 AND model_key = ?3
         ORDER BY section_idx ASC",
    )?;
    let rows = stmt.query_map(params![meeting_id, version_id, cache_key], |r| {
        r.get::<_, Vec<u8>>(0)
    })?;
    let mut out = Vec::new();
    for blob in rows {
        out.push(decode_f32_le(&blob?, expected_dims)?);
    }
    Ok(out)
}

/// Computes L2-normalized per-project historical centroids from user-confirmed examples
/// (`confirmed_examples` joined with `meeting_vectors` for the active model cache key).
pub fn load_project_historical_centroids(
    db: &Library,
    cache_key: &str,
    expected_dims: usize,
) -> Result<HashMap<i64, Vec<f32>>> {
    let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    let mut stmt = conn.prepare(
        "SELECT ce.project_id, ce.meeting_id, mv.vec
         FROM confirmed_examples ce
         JOIN meeting_vectors mv
           ON mv.meeting_id = ce.meeting_id
          AND mv.version_id = ce.transcript_version_id
          AND mv.model_key = ?1
         ORDER BY ce.project_id ASC, ce.meeting_id ASC, mv.section_idx ASC",
    )?;
    let rows = stmt.query_map([cache_key], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Vec<u8>>(2)?,
        ))
    })?;

    let mut per_meeting: HashMap<(i64, i64), Vec<Vec<f32>>> = HashMap::new();
    for row in rows {
        let (project_id, meeting_id, blob) = row?;
        if let Ok(vec) = decode_f32_le(&blob, expected_dims) {
            per_meeting.entry((project_id, meeting_id)).or_default().push(vec);
        }
    }

    let mut per_project: HashMap<i64, Vec<Vec<f32>>> = HashMap::new();
    for ((project_id, _meeting_id), section_vecs) in per_meeting {
        let mut avg = vec![0.0f64; expected_dims];
        for v in &section_vecs {
            for (i, &val) in v.iter().enumerate() {
                avg[i] += val as f64;
            }
        }
        let inv = 1.0 / (section_vecs.len() as f64);
        let raw: Vec<f32> = avg.into_iter().map(|s| (s * inv) as f32).collect();
        if let Ok(norm) = validate_and_normalize_vector(raw, expected_dims) {
            per_project.entry(project_id).or_default().push(norm);
        }
    }

    let mut centroids = HashMap::new();
    for (project_id, meeting_vecs) in per_project {
        let mut avg = vec![0.0f64; expected_dims];
        for v in &meeting_vecs {
            for (i, &val) in v.iter().enumerate() {
                avg[i] += val as f64;
            }
        }
        let inv = 1.0 / (meeting_vecs.len() as f64);
        let raw: Vec<f32> = avg.into_iter().map(|s| (s * inv) as f32).collect();
        if let Ok(norm) = validate_and_normalize_vector(raw, expected_dims) {
            centroids.insert(project_id, norm);
        }
    }
    Ok(centroids)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReindexReport {
    pub projects_indexed: usize,
    pub meetings_indexed: usize,
    pub cancelled: bool,
    pub cache_key: String,
}

/// Non-blocking incremental reindex that writes vectors under the new `cache_key` without deleting
/// previous model vectors until the new index completes cleanly (and never re-runs Whisper).
pub fn reindex_all_embeddings(
    db: &Library,
    provider: &dyn EmbeddingProvider,
    cancel: &AtomicBool,
) -> Result<ReindexReport> {
    let desc = provider.descriptor();
    let cache_key = desc.cache_key();
    let mut report = ReindexReport {
        cache_key: cache_key.clone(),
        ..Default::default()
    };

    let projects: Vec<ProjectRecord> = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        crate::projects::list_projects(&conn, false)?
            .into_iter()
            .map(|s| s.project)
            .collect()
    };

    for proj in &projects {
        if cancel.load(Ordering::Acquire) {
            report.cancelled = true;
            return Ok(report);
        }
        let proto = build_project_prototype_text(proj);
        let vecs = provider.embed_batch(EmbedTask::Passage, &[proto])?;
        if let Some(first) = vecs.first() {
            let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
            store_project_vectors(&mut conn, proj.id, proj.revision, "prototype", &cache_key, first)?;
        }
        report.projects_indexed += 1;
    }

    let meeting_ids: Vec<i64> = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT id FROM meetings WHERE has_speech = 1 AND state IN ('ready', 'archived') ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    for mid in meeting_ids {
        if cancel.load(Ordering::Acquire) {
            report.cancelled = true;
            return Ok(report);
        }
        let latest_ver: Option<(i64, String)> = {
            let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
            conn.query_row(
                "SELECT id, content FROM versions WHERE meeting = ?1 ORDER BY id DESC LIMIT 1",
                [mid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()
        };
        let Some((ver_id, raw)) = latest_ver else { continue };
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        let arr = val.as_array().cloned().unwrap_or_default();
        let chunks = crate::classification::clean_and_chunk_segments(&arr, 256, 32);
        if chunks.is_empty() {
            continue;
        }
        let texts: Vec<String> = chunks.into_iter().map(|c| c.text).collect();
        let vecs = provider.embed_batch(EmbedTask::Query, &texts)?;
        let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        store_meeting_vectors(&mut conn, mid, ver_id, &cache_key, &vecs)?;
        report.meetings_indexed += 1;
    }

    Ok(report)
}

pub struct HybridSuggestionEngine<'a> {
    pub provider: &'a dyn EmbeddingProvider,
    pub weights: [f64; 3],
    pub history_centroids: HashMap<i64, Vec<f32>>,
}

impl<'a> HybridSuggestionEngine<'a> {
    pub fn new(
        provider: &'a dyn EmbeddingProvider,
        weights: [f64; 3],
        history_centroids: HashMap<i64, Vec<f32>>,
    ) -> Self {
        Self {
            provider,
            weights,
            history_centroids,
        }
    }
}

impl<'a> SuggestionProvider for HybridSuggestionEngine<'a> {
    fn suggest(
        &self,
        chunks: &[TranscriptChunk],
        title_hint: Option<&str>,
        projects: &[ProjectRecord],
        thresholds: &Thresholds,
    ) -> ClassificationDecision {
        let lex = score_lexical(chunks, title_hint, projects);
        if chunks.is_empty() || projects.is_empty() {
            return combine_hybrid_scores(&lex, None, None, self.weights, thresholds);
        }

        // Sample across the entire transcript (beginning, middle, AND end) so project clues
        // appearing near the end of an hour-long meeting are never silently truncated.
        let max_chunks = 24usize;
        let query_texts: Vec<String> = if chunks.len() <= max_chunks {
            chunks.iter().map(|c| c.text.clone()).collect()
        } else {
            let last = chunks.len() - 1;
            (0..max_chunks)
                .map(|i| {
                    let idx = (i * last) / (max_chunks - 1);
                    chunks[idx].text.clone()
                })
                .collect()
        };
        let proto_texts: Vec<String> = projects.iter().map(build_project_prototype_text).collect();

        let Ok(query_vecs) = self.provider.embed_batch(EmbedTask::Query, &query_texts) else {
            return combine_hybrid_scores(&lex, None, None, self.weights, thresholds);
        };
        let Ok(proto_vecs) = self.provider.embed_batch(EmbedTask::Passage, &proto_texts) else {
            return combine_hybrid_scores(&lex, None, None, self.weights, thresholds);
        };
        let dims = self.provider.descriptor().dims;
        let Ok(doc_vec) = average_and_normalize(&query_vecs, dims) else {
            return combine_hybrid_scores(&lex, None, None, self.weights, thresholds);
        };

        let mut sem_scores = HashMap::new();
        let mut hist_scores = HashMap::new();
        for (proj, pvec) in projects.iter().zip(proto_vecs.iter()) {
            let max_chunk_sim = query_vecs
                .iter()
                .map(|qv| cosine_similarity(qv, pvec))
                .fold(0.0f64, f64::max);
            let doc_sim = cosine_similarity(&doc_vec, pvec);
            let combined_sem = (0.65 * doc_sim + 0.35 * max_chunk_sim).clamp(0.0, 1.0);
            sem_scores.insert(proj.id, combined_sem);

            if let Some(hvec) = self.history_centroids.get(&proj.id) {
                let hsim = cosine_similarity(&doc_vec, hvec).clamp(0.0, 1.0);
                hist_scores.insert(proj.id, hsim);
            }
        }

        let sem_vec: Vec<f64> = lex
            .iter()
            .map(|item| sem_scores.get(&item.project_id).copied().unwrap_or(0.0))
            .collect();
        let hist_vec: Vec<f64> = lex
            .iter()
            .map(|item| hist_scores.get(&item.project_id).copied().unwrap_or(0.0))
            .collect();
        let hist_opt = if hist_scores.is_empty() {
            None
        } else {
            Some(hist_vec.as_slice())
        };
        combine_hybrid_scores(&lex, Some(&sem_vec), hist_opt, self.weights, thresholds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_schema::Audience;
    use crate::projects::{ProjectInput, StartOrgIntent};
    use chrono::DateTime;
    use serde_json::json;

    #[test]
    fn cache_key_changes_when_any_descriptor_field_changes() {
        let base = FakeEmbeddingProvider::new("e5-small", 384).descriptor();
        let mut other = base.clone();
        other.quantization = "INT8".into();
        assert_ne!(base.cache_key(), other.cache_key());

        let mut other2 = base.clone();
        other2.pooling = "cls".into();
        assert_ne!(base.cache_key(), other2.cache_key());
    }

    #[test]
    fn validate_and_normalize_rejects_nan_zero_and_dim_mismatch() {
        assert!(validate_and_normalize_vector(vec![f32::NAN, 1.0], 2).is_err());
        assert!(validate_and_normalize_vector(vec![0.0, 0.0], 2).is_err());
        assert!(validate_and_normalize_vector(vec![1.0], 2).is_err());
        let ok = validate_and_normalize_vector(vec![3.0, 4.0], 2).unwrap();
        assert!((ok[0] - 0.6).abs() < 1e-5);
        assert!((ok[1] - 0.8).abs() < 1e-5);
    }

    #[test]
    fn reindex_preserves_old_model_vectors_and_supports_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let db = Library::open(dir.path().into()).unwrap();
        let pid = db
            .save_project(&ProjectInput {
                id: None,
                name: "Phoenix".into(),
                description: "Azure cloud migration".into(),
                client: "Acme".into(),
                code: "PHX".into(),
                color: String::new(),
                default_audience: Audience::External,
                terms: vec![],
            })
            .unwrap()
            .id;

        let t = DateTime::parse_from_rfc3339("2026-12-24T10:00:00+00:00").unwrap();
        let mid = db.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
        fs::write(db.dir(mid).unwrap().join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
        db.finish(mid, 30_000, false).unwrap();
        db.publish(
            mid,
            &json!([{"ms": 0, "speaker": "Me", "text": "Discussing Azure cloud migration for Phoenix"}]),
            false,
        )
        .unwrap();

        let p1 = FakeEmbeddingProvider::new("model-a", 64);
        let cancel = AtomicBool::new(false);
        let r1 = reindex_all_embeddings(&db, &p1, &cancel).unwrap();
        assert_eq!(r1.projects_indexed, 1);
        assert_eq!(r1.meetings_indexed, 1);
        assert!(!r1.cancelled);

        // Cancelled reindex for model-b leaves model-a vectors intact.
        let p2 = FakeEmbeddingProvider::new("model-b", 64);
        cancel.store(true, Ordering::Release);
        let r2 = reindex_all_embeddings(&db, &p2, &cancel).unwrap();
        assert!(r2.cancelled);

        let conn = db.db.lock().unwrap();
        let old_vecs = load_project_vectors(&conn, pid, 1, &r1.cache_key, 64).unwrap();
        assert_eq!(old_vecs.len(), 1);
    }
}
