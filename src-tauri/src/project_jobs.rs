use crate::classification::{
    ClassificationOutcome, SuggestionProvider, Thresholds, clean_and_chunk_segments,
};
use crate::library::Library;
use crate::naming::{classify_meeting_type, extract_topic, resolve_audience};
use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub const ORG_JOB_LEASE_SECS: i64 = 60;
pub const PREPROC_VERSION: &str = "preproc-v1";
pub const ALGO_VERSION: &str = "algo-v1";

/// Single canonical model key used by both `Library::publish` enqueue and the background
/// classification worker so the 11-part `input_key` never mismatches on first run.
pub fn effective_model_key(settings: &Value) -> String {
    if settings["semanticEnabled"] == true {
        if let Some(id) = settings["embeddingModel"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return id.to_string();
        }
    }
    "lexical-only".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgJobInputKeyComponents {
    pub meeting_id: i64,
    pub version_id: i64,
    pub title_hash: String,
    pub org_rev: i64,
    pub catalog_rev: String,
    pub history_rev: String,
    pub locks_rev: u8,
    pub settings_hash: String,
    pub model_key: String,
    pub preproc_ver: String,
    pub algo_ver: String,
}

fn short_hash(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

pub fn compute_input_key(c: &OrgJobInputKeyComponents) -> String {
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        c.meeting_id,
        c.version_id,
        c.title_hash,
        c.org_rev,
        c.catalog_rev,
        c.history_rev,
        c.locks_rev,
        c.settings_hash,
        c.model_key,
        c.preproc_ver,
        c.algo_ver
    )
}

pub fn compute_meeting_input_key(
    db: &Connection,
    meeting_id: i64,
    settings: &Value,
    model_key: &str,
    algo_ver: &str,
) -> Result<Option<String>> {
    let latest_version: Option<i64> = db
        .query_row(
            "SELECT id FROM versions WHERE meeting = ?1 ORDER BY id DESC LIMIT 1",
            [meeting_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(version_id) = latest_version else {
        return Ok(None);
    };

    let row: Option<(String, i64, i64, i64, i64, i64, i64)> = db
        .query_row(
            "SELECT m.title, m.has_speech,
                    COALESCE(mo.placement_revision, 1),
                    COALESCE(mo.project_locked, 0),
                    COALESCE(mo.title_locked, 0),
                    COALESCE(mo.type_locked, 0),
                    COALESCE(mo.audience_locked, 0)
             FROM meetings m
             LEFT JOIN meeting_organization mo ON mo.meeting_id = m.id
             WHERE m.id = ?1",
            [meeting_id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .optional()?;
    let Some((title, has_speech, org_rev, p_lock, t_lock, ty_lock, a_lock)) = row else {
        return Ok(None);
    };
    if has_speech == 0 {
        return Ok(None);
    }

    let (proj_count, proj_rev_sum): (i64, i64) = db.query_row(
        "SELECT COUNT(*), COALESCE(SUM(revision), 0) FROM projects",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (hist_count, hist_max): (i64, String) = db.query_row(
        "SELECT COUNT(*), COALESCE(MAX(confirmed_at), '') FROM confirmed_examples",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let locks_rev = (if p_lock != 0 { 1 } else { 0 })
        | (if t_lock != 0 { 2 } else { 0 })
        | (if ty_lock != 0 { 4 } else { 0 })
        | (if a_lock != 0 { 8 } else { 0 });

    let org_settings = json!({
        "organizationMode": settings["organizationMode"],
        "embeddingModel": settings["embeddingModel"],
        "rulesMode": settings["rulesMode"],
    });

    let components = OrgJobInputKeyComponents {
        meeting_id,
        version_id,
        title_hash: short_hash(title.trim()),
        org_rev,
        catalog_rev: format!("{proj_count}-{proj_rev_sum}"),
        history_rev: format!("{hist_count}-{}", short_hash(&hist_max)),
        locks_rev,
        settings_hash: short_hash(&org_settings.to_string()),
        model_key: model_key.to_string(),
        preproc_ver: PREPROC_VERSION.to_string(),
        algo_ver: algo_ver.to_string(),
    };
    Ok(Some(compute_input_key(&components)))
}

pub fn enqueue_org_job_tx(
    tx: &Transaction<'_>,
    meeting_id: i64,
    kind: &str,
    input_key: &str,
    now_utc: &str,
) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO organization_jobs(
            meeting_id, kind, input_key, status, attempts, next_attempt_at, lease_until, safe_error
         ) VALUES(?1, ?2, ?3, 'pending', 0, ?4, '', '')",
        params![meeting_id, kind, input_key, now_utc],
    )?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimedOrgJob {
    pub id: i64,
    pub meeting_id: i64,
    pub kind: String,
    pub input_key: String,
    pub attempts: i64,
    pub lease_until: String,
}

fn format_utc_secs(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .unwrap_or_else(Utc::now)
        .to_rfc3339()
}

pub fn claim_next_org_job(
    db: &Library,
    now_utc: i64,
    lease_secs: i64,
) -> Result<Option<ClaimedOrgJob>> {
    let now_iso = format_utc_secs(now_utc);
    let lease_until = format_utc_secs(now_utc + lease_secs.max(1));

    let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(i64, i64, String, String, i64)> = tx
        .query_row(
            "SELECT id, meeting_id, kind, input_key, attempts
             FROM organization_jobs
             WHERE attempts < 3 AND (
                 (status = 'pending' AND next_attempt_at <= ?1)
                 OR (status = 'running' AND lease_until != '' AND lease_until < ?1)
             )
             ORDER BY id ASC LIMIT 1",
            [&now_iso],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;

    let Some((id, meeting_id, kind, input_key, attempts)) = row else {
        return Ok(None);
    };
    let next_attempts = attempts + 1;
    tx.execute(
        "UPDATE organization_jobs
         SET status = 'running', attempts = ?1, lease_until = ?2, safe_error = ''
         WHERE id = ?3",
        params![next_attempts, lease_until, id],
    )?;
    tx.commit()?;

    Ok(Some(ClaimedOrgJob {
        id,
        meeting_id,
        kind,
        input_key,
        attempts: next_attempts,
        lease_until,
    }))
}

pub fn renew_org_job_lease(
    db: &Library,
    job_id: i64,
    old_lease: &str,
    new_lease: &str,
) -> Result<bool> {
    let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    let updated = conn.execute(
        "UPDATE organization_jobs
         SET lease_until = ?1
         WHERE id = ?2 AND status = 'running' AND lease_until = ?3",
        params![new_lease, job_id, old_lease],
    )?;
    Ok(updated == 1)
}

pub const MAX_ORG_JOB_ATTEMPTS: i64 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStepOutcome {
    Idle,
    Preempted,
    Completed,
    DiscardedStale,
    LostLease,
    FailedRetryable,
    FailedTerminal,
}

pub fn fail_org_job(
    db: &Library,
    job_id: i64,
    expected_lease: &str,
    attempts: i64,
    safe_error: &str,
    now_utc: i64,
) -> Result<JobStepOutcome> {
    let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    if attempts >= MAX_ORG_JOB_ATTEMPTS {
        let updated = conn.execute(
            "UPDATE organization_jobs
             SET status = 'failed', lease_until = '', safe_error = ?1
             WHERE id = ?2 AND status = 'running' AND lease_until = ?3",
            params![safe_error, job_id, expected_lease],
        )?;
        return Ok(if updated == 1 {
            JobStepOutcome::FailedTerminal
        } else {
            JobStepOutcome::LostLease
        });
    }
    let backoff_secs = if attempts <= 1 { 30 } else { 120 };
    let next_attempt_at = format_utc_secs(now_utc + backoff_secs);
    let updated = conn.execute(
        "UPDATE organization_jobs
         SET status = 'pending', lease_until = '', next_attempt_at = ?1, safe_error = ?2
         WHERE id = ?3 AND status = 'running' AND lease_until = ?4",
        params![next_attempt_at, safe_error, job_id, expected_lease],
    )?;
    Ok(if updated == 1 {
        JobStepOutcome::FailedRetryable
    } else {
        JobStepOutcome::LostLease
    })
}

struct LeaseHeartbeatGuard {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for LeaseHeartbeatGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn start_lease_heartbeat(
    db: Arc<Library>,
    job_id: i64,
    lease_holder: Arc<Mutex<String>>,
) -> LeaseHeartbeatGuard {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let handle = std::thread::spawn(move || {
        let interval_ms = (ORG_JOB_LEASE_SECS.max(3) as u64 * 1000) / 3;
        let mut elapsed = 0u64;
        while !stop_flag.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(100));
            elapsed += 100;
            if elapsed >= interval_ms {
                elapsed = 0;
                let old_lease = lease_holder.lock().map(|g| g.clone()).unwrap_or_default();
                if old_lease.is_empty() {
                    break;
                }
                let new_lease = format_utc_secs(Utc::now().timestamp() + ORG_JOB_LEASE_SECS);
                match renew_org_job_lease(&db, job_id, &old_lease, &new_lease) {
                    Ok(true) => {
                        if let Ok(mut g) = lease_holder.lock() {
                            *g = new_lease;
                        }
                    }
                    _ => break,
                }
            }
        }
    });
    LeaseHeartbeatGuard {
        stop,
        handle: Some(handle),
    }
}

pub fn run_one_org_job(
    db: &Library,
    provider: &dyn SuggestionProvider,
    _settings_hint: &Value,
    model_key: &str,
    algo_ver: &str,
    thresholds: &Thresholds,
    preempt: &AtomicBool,
    now_utc: i64,
) -> Result<JobStepOutcome> {
    run_one_org_job_with_heartbeat(db, None, provider, model_key, algo_ver, thresholds, preempt, now_utc)
}

fn run_one_org_job_with_heartbeat(
    db: &Library,
    db_arc: Option<Arc<Library>>,
    provider: &dyn SuggestionProvider,
    model_key: &str,
    algo_ver: &str,
    thresholds: &Thresholds,
    preempt: &AtomicBool,
    now_utc: i64,
) -> Result<JobStepOutcome> {
    if preempt.load(Ordering::Acquire) {
        return Ok(JobStepOutcome::Preempted);
    }
    let Some(job) = claim_next_org_job(db, now_utc, ORG_JOB_LEASE_SECS)? else {
        return Ok(JobStepOutcome::Idle);
    };
    let lease_holder = Arc::new(Mutex::new(job.lease_until.clone()));
    let _heartbeat = db_arc.map(|arc| start_lease_heartbeat(arc, job.id, lease_holder.clone()));

    // Load inputs under brief DB lock, then drop lock during NLP compute.
    let (title, lines, version_id, projects) = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let title: String = conn
            .query_row("SELECT title FROM meetings WHERE id = ?1", [job.meeting_id], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or_default();
        let ver_row: Option<(i64, String)> = conn
            .query_row(
                "SELECT id, content FROM versions WHERE meeting = ?1 ORDER BY id DESC LIMIT 1",
                [job.meeting_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((vid, content)) = ver_row else {
            let active_lease = lease_holder.lock().map(|g| g.clone()).unwrap_or_default();
            let updated = conn.execute(
                "UPDATE organization_jobs SET status = 'stale', lease_until = ''
                 WHERE id = ?1 AND status = 'running' AND lease_until = ?2",
                params![job.id, active_lease],
            )?;
            return Ok(if updated == 1 {
                JobStepOutcome::DiscardedStale
            } else {
                JobStepOutcome::LostLease
            });
        };
        let lines: Value = serde_json::from_str(&content).unwrap_or(json!([]));
        let summaries = crate::projects::list_projects(&conn, false)?;
        let projects: Vec<_> = summaries.into_iter().map(|s| s.project).collect();
        (title, lines, vid, projects)
    };

    if preempt.load(Ordering::Acquire) {
        let active_lease = lease_holder.lock().map(|g| g.clone()).unwrap_or_default();
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        conn.execute(
            "UPDATE organization_jobs
             SET status = 'pending', attempts = MAX(0, attempts - 1), lease_until = ''
             WHERE id = ?1 AND status = 'running' AND lease_until = ?2",
            params![job.id, active_lease],
        )?;
        return Ok(JobStepOutcome::Preempted);
    }

    let empty_vec = Vec::new();
    let arr = lines.as_array().unwrap_or(&empty_vec);
    let chunks = clean_and_chunk_segments(arr, 256, 32);
    let full_text: String = chunks
        .iter()
        .map(|c| c.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");

    let title_hint = if title.trim().is_empty() {
        None
    } else {
        Some(title.as_str())
    };
    let decision = provider.suggest(&chunks, title_hint, &projects, thresholds);
    let suggested_type = classify_meeting_type(&full_text, title_hint);
    let matched_project = decision
        .selected_project_id
        .and_then(|pid| projects.iter().find(|p| p.id == pid));
    let project_terms: Vec<String> = matched_project
        .map(|p| {
            let mut v = vec![p.name.clone()];
            v.extend(p.terms.iter().map(|t| t.value.clone()));
            v
        })
        .unwrap_or_default();
    let suggested_topic = extract_topic(&chunks, &project_terms, &suggested_type, title_hint);
    let suggested_audience = resolve_audience(
        None,
        None,
        matched_project.map(|p| p.default_audience),
    );
    let suggested_title = match &suggested_topic {
        Some(topic) => format!("{suggested_type} - {topic}"),
        None => suggested_type.clone(),
    };

    if preempt.load(Ordering::Acquire) {
        let active_lease = lease_holder.lock().map(|g| g.clone()).unwrap_or_default();
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        conn.execute(
            "UPDATE organization_jobs
             SET status = 'pending', attempts = MAX(0, attempts - 1), lease_until = ''
             WHERE id = ?1 AND status = 'running' AND lease_until = ?2",
            params![job.id, active_lease],
        )?;
        return Ok(JobStepOutcome::Preempted);
    }

    // Re-read fresh settings and re-check 11-part input_key + lease ownership atomically inside commit transaction!
    let fresh_settings = db.settings();
    let active_lease = lease_holder.lock().map(|g| g.clone()).unwrap_or_default();
    let now_iso = Utc::now().to_rfc3339();
    let outcome_str = match decision.outcome {
        ClassificationOutcome::Unassigned => "unassigned",
        ClassificationOutcome::NeedsReview => "needs_review",
        ClassificationOutcome::Proposed => "proposed",
        ClassificationOutcome::AutoAssigned => "auto_assigned",
    };
    let next_org_state = match decision.outcome {
        ClassificationOutcome::Unassigned => "needs_review",
        ClassificationOutcome::NeedsReview => "needs_review",
        ClassificationOutcome::Proposed => "proposed",
        ClassificationOutcome::AutoAssigned => "ready_to_move",
    };

    let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    // Ownership check: ensure our lease is still active before writing anything.
    let owned: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM organization_jobs WHERE id = ?1 AND status = 'running' AND lease_until = ?2)",
        params![job.id, active_lease],
        |r| r.get(0),
    )?;
    if !owned {
        return Ok(JobStepOutcome::LostLease);
    }

    let current_key =
        compute_meeting_input_key(&tx, job.meeting_id, &fresh_settings, model_key, algo_ver)?;
    if current_key.as_deref() != Some(job.input_key.as_str()) {
        tx.execute(
            "UPDATE organization_jobs SET status = 'stale', lease_until = ''
             WHERE id = ?1 AND status = 'running' AND lease_until = ?2",
            params![job.id, active_lease],
        )?;
        if let Some(new_key) = current_key {
            enqueue_org_job_tx(&tx, job.meeting_id, &job.kind, &new_key, &now_iso)?;
        }
        tx.commit()?;
        return Ok(JobStepOutcome::DiscardedStale);
    }

    let evidence_json = json!({
        "topic": suggested_topic,
        "conflictDetected": decision.conflict_detected,
        "reasonCodes": decision.reason_codes,
    });
    tx.execute(
        "INSERT OR REPLACE INTO classification_results(
            meeting_id, transcript_version_id, input_key, algorithm_version, model_key,
            candidates_json, suggested_title, suggested_type, suggested_audience,
            evidence_json, outcome, created_at
         ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            job.meeting_id,
            version_id,
            job.input_key,
            algo_ver,
            model_key,
            serde_json::to_string(&decision.candidates)?,
            suggested_title,
            suggested_type,
            suggested_audience.as_str(),
            evidence_json.to_string(),
            outcome_str,
            now_iso
        ],
    )?;

    // Preserve provisional suggestions in classification_results; only mutate primary_project_id/assignment_source on AutoAssigned!
    let (p_lock, ty_lock, a_lock): (i64, i64, i64) = tx.query_row(
        "SELECT project_locked, type_locked, audience_locked
         FROM meeting_organization WHERE meeting_id = ?1",
        [job.meeting_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if p_lock == 0 && decision.outcome == ClassificationOutcome::AutoAssigned {
        if let Some(pid) = decision.selected_project_id {
            tx.execute(
                "UPDATE meeting_organization
                 SET primary_project_id = ?1,
                     assignment_source = 'auto',
                     organization_state = ?2,
                     updated_at = ?3
                 WHERE meeting_id = ?4",
                params![pid, next_org_state, now_iso, job.meeting_id],
            )?;
        } else {
            tx.execute(
                "UPDATE meeting_organization SET organization_state = ?1, updated_at = ?2 WHERE meeting_id = ?3",
                params![next_org_state, now_iso, job.meeting_id],
            )?;
        }
    } else {
        tx.execute(
            "UPDATE meeting_organization SET organization_state = ?1, updated_at = ?2 WHERE meeting_id = ?3",
            params![next_org_state, now_iso, job.meeting_id],
        )?;
    }
    if ty_lock == 0 {
        tx.execute(
            "UPDATE meeting_organization SET meeting_type = ?1, updated_at = ?2 WHERE meeting_id = ?3",
            params![suggested_type, now_iso, job.meeting_id],
        )?;
    }
    if a_lock == 0 {
        tx.execute(
            "UPDATE meeting_organization SET audience = ?1, updated_at = ?2 WHERE meeting_id = ?3",
            params![suggested_audience.as_str(), now_iso, job.meeting_id],
        )?;
    }

    let finished = tx.execute(
        "UPDATE organization_jobs SET status = 'done', lease_until = ''
         WHERE id = ?1 AND status = 'running' AND lease_until = ?2",
        params![job.id, active_lease],
    )?;
    if finished != 1 {
        return Ok(JobStepOutcome::LostLease);
    }
    tx.commit()?;
    db.bump();
    Ok(JobStepOutcome::Completed)
}

pub fn run_org_worker_loop(
    db: Arc<Library>,
    coord: Arc<crate::organization::MeetingCoordinator>,
    provider: Arc<dyn SuggestionProvider>,
    preempt: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    algo_ver: String,
    thresholds: Thresholds,
) {
    while !shutdown.load(Ordering::Acquire) {
        if preempt.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(150));
            continue;
        }
        let now = Utc::now().timestamp();
        let model_key = effective_model_key(&db.settings());
        let stepped = match run_one_org_job_with_heartbeat(
            &db,
            Some(db.clone()),
            provider.as_ref(),
            &model_key,
            &algo_ver,
            &thresholds,
            &preempt,
            now,
        ) {
            Ok(JobStepOutcome::Completed | JobStepOutcome::DiscardedStale) => true,
            _ => false,
        };
        let moved = if !preempt.load(Ordering::Acquire) {
            crate::organization::process_ready_to_move(&db, &coord, Utc::now().timestamp())
                .unwrap_or(0)
        } else {
            0
        };
        if !stepped && moved == 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classification::LexicalSuggestionEngine;
    use crate::project_schema::Audience;
    use crate::projects::{ProjectInput, ProjectTermInput, StartOrgIntent, TermKind};

    fn seed_project(lib: &Library, name: &str, prefix: &str) -> i64 {
        lib.save_project(&ProjectInput {
            id: None,
            name: name.into(),
            description: String::new(),
            client: String::new(),
            code: prefix.trim_end_matches('-').to_string(),
            color: String::new(),
            default_audience: Audience::External,
            terms: vec![ProjectTermInput {
                kind: TermKind::TicketPrefix,
                value: prefix.into(),
            }],
        })
        .unwrap()
        .id
    }

    #[test]
    fn publish_enqueues_only_for_verified_speech_never_for_silence_or_empty() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let t = DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap();

        let m_empty = lib.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
        lib.finish(m_empty, 10_000, false).unwrap();
        lib.publish(m_empty, &json!([]), false).unwrap();

        let m_silence = lib
            .reserve_with_intent(t + chrono::Duration::minutes(5), &StartOrgIntent::default())
            .unwrap();
        lib.finish(m_silence, 10_000, false).unwrap();
        lib.publish(
            m_silence,
            &json!([{"ms": 0, "speaker": "Me", "text": "[Silence]"}]),
            false,
        )
        .unwrap();

        let m_speech = lib
            .reserve_with_intent(t + chrono::Duration::minutes(10), &StartOrgIntent::default())
            .unwrap();
        lib.finish(m_speech, 10_000, false).unwrap();
        lib.publish(
            m_speech,
            &json!([{"ms": 0, "speaker": "Me", "text": "Yesterday we completed PHX-482."}]),
            false,
        )
        .unwrap();

        let conn = lib.db.lock().unwrap();
        let count_empty: i64 = conn
            .query_row("SELECT COUNT(*) FROM organization_jobs WHERE meeting_id = ?1", [m_empty], |r| r.get(0))
            .unwrap();
        let count_silence: i64 = conn
            .query_row("SELECT COUNT(*) FROM organization_jobs WHERE meeting_id = ?1", [m_silence], |r| r.get(0))
            .unwrap();
        let count_speech: i64 = conn
            .query_row("SELECT COUNT(*) FROM organization_jobs WHERE meeting_id = ?1", [m_speech], |r| r.get(0))
            .unwrap();
        assert_eq!(count_empty, 0);
        assert_eq!(count_silence, 0);
        assert_eq!(count_speech, 1);
    }

    #[test]
    fn lease_recovery_and_active_heartbeat_renewal_prevent_duplicate_claims() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let t = DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap();
        let m1 = lib.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
        lib.finish(m1, 10_000, false).unwrap();
        lib.publish(
            m1,
            &json!([{"ms": 0, "speaker": "Me", "text": "Phoenix sync"}]),
            false,
        )
        .unwrap();

        let now = Utc::now().timestamp() + 10;
        let claimed = claim_next_org_job(&lib, now, 60).unwrap().unwrap();
        // While lease is active (now + 30), cannot be claimed again.
        assert!(claim_next_org_job(&lib, now + 30, 60).unwrap().is_none());

        // Renew lease for another 60s -> even at now + 65 (> original 60s), NOT stolen!
        let new_lease = format_utc_secs(now + 120);
        assert!(renew_org_job_lease(&lib, claimed.id, &claimed.lease_until, &new_lease).unwrap());
        assert!(claim_next_org_job(&lib, now + 65, 60).unwrap().is_none());

        // Once truly expired (now + 125), reclaimed cleanly!
        let reclaimed = claim_next_org_job(&lib, now + 125, 60).unwrap().unwrap();
        assert_eq!(reclaimed.id, claimed.id);
        assert_eq!(reclaimed.attempts, 2);
    }

    #[test]
    fn stale_eleven_part_input_key_and_preemption_guard_commits() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let _phx = seed_project(&lib, "Phoenix", "PHX-");
        let t = DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap();
        let m1 = lib.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
        lib.finish(m1, 10_000, false).unwrap();
        lib.publish(
            m1,
            &json!([{"ms": 0, "speaker": "Me", "text": "Yesterday we completed PHX-482. Today we deploy UAT. No blockers."}]),
            false,
        )
        .unwrap();

        // Preemption prevents running while recording is active.
        let preempt = AtomicBool::new(true);
        let settings = lib.settings();
        let res_preempt = run_one_org_job(
            &lib,
            &LexicalSuggestionEngine,
            &settings,
            "lexical-only",
            ALGO_VERSION,
            &Thresholds::default(),
            &preempt,
            Utc::now().timestamp() + 10,
        )
        .unwrap();
        assert_eq!(res_preempt, JobStepOutcome::Preempted);

        // Mutating title invalidates the queued 11-part input_key -> stale result discarded!
        lib.rename(m1, "Manual User Title").unwrap();
        preempt.store(false, Ordering::Release);
        let res_stale = run_one_org_job(
            &lib,
            &LexicalSuggestionEngine,
            &settings,
            "lexical-only",
            ALGO_VERSION,
            &Thresholds::default(),
            &preempt,
            Utc::now().timestamp() + 10,
        )
        .unwrap();
        assert_eq!(res_stale, JobStepOutcome::DiscardedStale);
    }
}
