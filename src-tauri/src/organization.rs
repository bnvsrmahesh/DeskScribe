use crate::library::{Library, valid_root};
use crate::meeting_paths::{
    MANAGED_MEETING_FILES, build_folder_components, check_case_insensitive_collision,
    validate_v1_folder_key, verify_no_reparse_or_escape,
};
use crate::policy::notice;
use crate::project_schema::Audience;
use crate::projects::ensure_assignable_project;
use anyhow::{Result, bail, ensure};
use chrono::{DateTime, FixedOffset, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const MOVE_PLAN_TTL_SECS: i64 = 300;
static OP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_op_id(prefix: &str) -> String {
    let seq = OP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", Utc::now().timestamp_millis())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MoveFault {
    #[default]
    None,
    BeforeMove,
    AfterMoveBeforeCommit,
    CrossDriveChecksumMismatch,
}

#[derive(Default)]
pub struct MeetingCoordinator {
    locks: Mutex<HashMap<i64, Arc<Mutex<()>>>>,
    leases: Mutex<HashMap<String, i64>>,
    plans: Mutex<HashMap<String, MovePlanHandle>>,
    fault: Mutex<MoveFault>,
}

impl MeetingCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_fault(&self, fault: MoveFault) {
        *self.fault.lock().unwrap_or_else(|e| e.into_inner()) = fault;
    }

    fn take_fault(&self) -> MoveFault {
        let mut guard = self.fault.lock().unwrap_or_else(|e| e.into_inner());
        let current = *guard;
        *guard = MoveFault::None;
        current
    }

    pub fn meeting_lock(&self, meeting_id: i64) -> Arc<Mutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(meeting_id)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub fn playback_lease_acquire(&self, meeting_id: i64, token: &str) -> Result<()> {
        ensure!(!token.trim().is_empty(), "Playback lease token required.");
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.insert(token.to_string(), meeting_id);
        Ok(())
    }

    pub fn playback_lease_release(&self, token: &str) {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.remove(token);
    }

    pub fn playback_lease_release_meeting(&self, meeting_id: i64) {
        let mut leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.retain(|_, mid| *mid != meeting_id);
    }

    pub fn is_playing(&self, meeting_id: i64) -> bool {
        let leases = self.leases.lock().unwrap_or_else(|e| e.into_inner());
        leases.values().any(|&mid| mid == meeting_id)
    }

    pub fn is_busy_or_playing(&self, db: &Library, meeting_id: i64) -> bool {
        if self.is_playing(meeting_id) {
            return true;
        }
        let Ok(conn) = db.db.lock() else {
            return true;
        };
        let state_busy: bool = conn
            .query_row(
                "SELECT state IN ('recording','queued','working','deleting','archiving') FROM meetings WHERE id = ?1",
                [meeting_id],
                |r| r.get(0),
            )
            .unwrap_or(true);
        if state_busy {
            return true;
        }
        has_active_movement_journal(&conn, meeting_id).unwrap_or(true)
    }

    fn store_plan(&self, plan: MovePlanHandle) {
        let mut plans = self.plans.lock().unwrap_or_else(|e| e.into_inner());
        plans.insert(plan.handle_id.clone(), plan);
    }

    fn peek_plan_meeting_ids(&self, handle_id: &str) -> Option<Vec<i64>> {
        let plans = self.plans.lock().unwrap_or_else(|e| e.into_inner());
        plans.get(handle_id).map(|p| p.items.iter().map(|i| i.meeting_id).collect())
    }

    fn take_plan(&self, handle_id: &str) -> Option<MovePlanHandle> {
        let mut plans = self.plans.lock().unwrap_or_else(|e| e.into_inner());
        plans.remove(handle_id)
    }
}

pub fn has_active_movement_journal(conn: &Connection, meeting_id: i64) -> Result<bool> {
    let active: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM movement_journal
            WHERE meeting_id = ?1 AND phase IN ('prepared', 'moved', 'quarantined')
        )",
        [meeting_id],
        |r| r.get(0),
    )?;
    Ok(active)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedOrganization {
    pub project_id: Option<i64>,
    pub project_name: Option<String>,
    pub title: Option<String>,
    pub meeting_type: String,
    pub audience: Audience,
    pub topic: Option<String>,
    pub reason: String,
}

pub trait OrgSuggestionProvider: Send + Sync {
    fn suggest(&self, db: &Library, meeting_id: i64) -> Result<Option<ProposedOrganization>>;
}

pub struct StoredSuggestionProvider;

impl OrgSuggestionProvider for StoredSuggestionProvider {
    fn suggest(&self, db: &Library, meeting_id: i64) -> Result<Option<ProposedOrganization>> {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let row: Option<(String, String, String, String, String)> = conn
            .query_row(
                "SELECT candidates_json, suggested_title, suggested_type, suggested_audience, evidence_json
                 FROM classification_results
                 WHERE meeting_id = ?1",
                [meeting_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        Ok(row.map(|(cand_raw, title, mt, aud, ev_raw)| {
            let cands: Value = serde_json::from_str(&cand_raw).unwrap_or(json!([]));
            let top = cands.as_array().and_then(|a| a.first());
            let pid = top.and_then(|v| v["projectId"].as_i64());
            let pname = top.and_then(|v| v["projectName"].as_str()).map(str::to_string);
            let ev: Value = serde_json::from_str(&ev_raw).unwrap_or(json!({}));
            let topic = ev["topic"]
                .as_str()
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty());
            ProposedOrganization {
                project_id: pid,
                project_name: pname,
                title: if title.trim().is_empty() {
                    None
                } else {
                    Some(title)
                },
                meeting_type: if mt.trim().is_empty() {
                    "General Meeting".into()
                } else {
                    mt
                },
                audience: Audience::parse(&aud),
                topic,
                reason: "stored_classification".into(),
            }
        }))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum FieldPatch<T> {
    #[default]
    Keep,
    Clear,
    Set { value: T },
}

impl<T> FieldPatch<T> {
    pub fn keep() -> Self {
        Self::Keep
    }
    pub fn clear() -> Self {
        Self::Clear
    }
    pub fn set(value: T) -> Self {
        Self::Set { value }
    }
    pub fn is_keep(&self) -> bool {
        matches!(self, Self::Keep)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgChangeRequest {
    pub meeting_id: i64,
    #[serde(default)]
    pub project_id: FieldPatch<i64>,
    pub title: Option<String>,
    pub meeting_type: Option<String>,
    pub audience: Option<Audience>,
    #[serde(default)]
    pub topic: FieldPatch<String>,
    pub target_root: Option<String>,
    pub expected_revision: Option<i64>,
    #[serde(default)]
    pub neutral: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedMoveItem {
    pub meeting_id: i64,
    pub expected_revision: i64,
    pub root: String,
    pub target_root: String,
    pub old_relative_path: String,
    pub new_relative_path: String,
    pub old_layout_version: i64,
    pub project_id: Option<i64>,
    #[serde(default)]
    pub project_revision: Option<i64>,
    #[serde(default)]
    pub project_folder_key: Option<String>,
    pub assignment_source: String,
    pub title: String,
    pub meeting_type: String,
    pub audience: Audience,
    pub topic: Option<String>,
    pub cross_drive: bool,
    pub blocked_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovePlanHandle {
    pub handle_id: String,
    pub expires_at_utc: i64,
    pub items: Vec<PlannedMoveItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchProgress {
    pub completed: usize,
    pub total: usize,
    pub current_meeting_id: i64,
    pub succeeded: usize,
    pub failed: usize,
    pub skipped: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchItemOutcome {
    pub meeting_id: i64,
    pub status: String,
    pub history_id: Option<i64>,
    pub error: Option<String>,
    pub new_folder: Option<String>,
    pub needs_original_removal_confirm: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchMoveResult {
    pub outcomes: Vec<BatchItemOutcome>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveOutcome {
    pub meeting_id: i64,
    pub old_folder: String,
    pub new_folder: String,
    pub placement_revision: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileReport {
    pub rolled_back: usize,
    pub committed: usize,
    pub quarantined: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuarantineResolution {
    KeepOriginal,
    FinishMove,
    ConfirmDelete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoricalPreviewItem {
    pub meeting_id: i64,
    pub selected: bool,
    pub current_folder: String,
    pub proposed_folder: String,
    pub root: String,
    pub project_id: Option<i64>,
    pub project_name: Option<String>,
    pub title: String,
    pub meeting_type: String,
    pub audience: Audience,
    pub topic: Option<String>,
    pub eligible: bool,
    pub skip_reason: Option<String>,
    pub placement_revision: i64,
}

fn normalize_path_key(p: &Path) -> String {
    let raw = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let s = raw.to_string_lossy().replace('/', "\\");
    let stripped = s.strip_prefix("\\\\?\\").unwrap_or(&s);
    stripped.trim_end_matches('\\').to_ascii_lowercase()
}

fn same_normalized_path(a: &Path, b: &Path) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

fn is_cross_drive(src_root: &Path, dst_root: &Path) -> bool {
    !same_normalized_path(src_root, dst_root)
}

fn is_different_volume(src_root: &Path, dst_root: &Path) -> bool {
    let a = normalize_path_key(src_root);
    let b = normalize_path_key(dst_root);
    let drive_a = a.get(0..2);
    let drive_b = b.get(0..2);
    drive_a != drive_b
}

fn inventories_match(a: &Path, b: &Path) -> Result<bool> {
    let read_inv = |dir: &Path| -> Result<std::collections::BTreeMap<String, (u64, String)>> {
        let mut map = std::collections::BTreeMap::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if !meta.is_file() || entry.file_type()?.is_symlink() {
                bail!("Unexpected non-file entry in directory");
            }
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let mut sha = Sha256::new();
            std::io::copy(&mut fs::File::open(entry.path())?, &mut sha)?;
            map.insert(name, (meta.len(), format!("{:x}", sha.finalize())));
        }
        Ok(map)
    };
    Ok(read_inv(a)? == read_inv(b)?)
}

fn ensure_only_managed_files(dir: &Path) -> Result<()> {
    let allowed: HashSet<&str> = MANAGED_MEETING_FILES.into_iter().collect();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        ensure!(
            allowed.contains(name_str.as_ref()),
            notice("Folder contains extra unmanaged files; move skipped to protect your files.")
        );
    }
    Ok(())
}

fn verify_dir_metadata_id(dir: &Path, meeting_id: i64) -> Result<bool> {
    let manifest = dir.join("Metadata.json");
    if !manifest.try_exists()? {
        return Ok(false);
    }
    let meta: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
    Ok(meta["id"] == meeting_id)
}

fn move_dir_same_volume(old_dir: &Path, new_dir: &Path) -> Result<()> {
    ensure!(!new_dir.try_exists()?, notice("Destination folder already exists."));
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::{MOVE_FILE_FLAGS, MoveFileExW};
        use windows::core::PCWSTR;
        let old_w: Vec<u16> = old_dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let new_w: Vec<u16> = new_dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            MoveFileExW(PCWSTR(old_w.as_ptr()), PCWSTR(new_w.as_ptr()), MOVE_FILE_FLAGS(0))
                .map_err(|e| anyhow::anyhow!("MoveFileExW failed: {e}"))?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(old_dir, new_dir)?;
        Ok(())
    }
}

fn sha256_file(path: &Path) -> Result<(u64, String)> {
    let data = fs::read(path)?;
    let len = data.len() as u64;
    let mut hasher = Sha256::new();
    hasher.update(&data);
    let hex: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok((len, hex))
}

fn copy_and_verify_cross_drive(
    old_dir: &Path,
    target_root: &Path,
    new_dir: &Path,
    op_id: &str,
    meeting_id: i64,
    inject_checksum_mismatch: bool,
) -> Result<()> {
    ensure!(!new_dir.try_exists()?, notice("Destination folder already exists."));
    let staging = target_root.join(format!(".staging-{op_id}"));
    if staging.try_exists()? {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;

    let mut expected: Vec<(String, u64, String)> = Vec::new();
    for entry in fs::read_dir(old_dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        ensure!(file_type.is_file(), notice("Cannot copy non-file entry."));
        let name = entry.file_name().to_string_lossy().into_owned();
        let src_path = entry.path();
        let (len, hash) = sha256_file(&src_path)?;
        let dst_path = staging.join(&name);
        fs::copy(&src_path, &dst_path)?;
        expected.push((name, len, hash));
    }

    if inject_checksum_mismatch {
        let _ = fs::remove_dir_all(&staging);
        bail!(notice("Cross-drive copy verification failed (checksum mismatch)."));
    }

    for (name, exp_len, exp_hash) in &expected {
        let dst_path = staging.join(name);
        let (got_len, got_hash) = sha256_file(&dst_path)?;
        if got_len != *exp_len || got_hash != *exp_hash {
            let _ = fs::remove_dir_all(&staging);
            bail!(notice("Cross-drive copy verification failed (checksum mismatch)."));
        }
    }

    if !verify_dir_metadata_id(&staging, meeting_id)? {
        let _ = fs::remove_dir_all(&staging);
        bail!(notice("Cross-drive copy verification failed (invalid Metadata.json)."));
    }

    if let Some(parent) = new_dir.parent() {
        fs::create_dir_all(parent)?;
    }
    move_dir_same_volume(&staging, new_dir)?;
    Ok(())
}

fn compute_target_relative_path(
    target_root: &Path,
    current_root: &Path,
    current_rel: &str,
    project_folder_key: Option<&str>,
    meeting_type: &str,
    audience: Audience,
    topic: Option<&str>,
    started: DateTime<FixedOffset>,
    neutral: bool,
    planned_targets: &HashSet<String>,
) -> Result<String> {
    let same_root = !is_cross_drive(current_root, target_root);
    for idx in 1u32..500 {
        let (proj_seg, meet_seg) = build_folder_components(
            project_folder_key,
            meeting_type,
            audience,
            topic,
            started,
            neutral,
            idx,
        );
        let candidate_rel = format!("{proj_seg}/{meet_seg}");
        if same_root && candidate_rel.eq_ignore_ascii_case(current_rel) {
            return Ok(candidate_rel);
        }
        let lower_key = format!(
            "{}::{}",
            target_root.to_string_lossy().to_lowercase(),
            candidate_rel.to_lowercase()
        );
        if planned_targets.contains(&lower_key) {
            continue;
        }
        let parent = target_root.join(&proj_seg);
        if check_case_insensitive_collision(&parent, &meet_seg)? {
            continue;
        }
        return Ok(candidate_rel);
    }
    bail!("Unable to find a collision-free folder name.");
}

struct MeetingOrgState {
    root: String,
    folder: String,
    started: String,
    title: String,
    state: String,
    primary_project_id: Option<i64>,
    assignment_source: String,
    meeting_type: String,
    audience: String,
    layout_version: i64,
    placement_revision: i64,
    project_locked: i64,
    title_locked: i64,
    type_locked: i64,
    audience_locked: i64,
}

fn load_meeting_org_state(conn: &Connection, meeting_id: i64) -> Result<MeetingOrgState> {
    let row = conn
        .query_row(
            "SELECT m.root, m.folder, m.started, m.title, m.state,
                    mo.primary_project_id,
                    COALESCE(mo.assignment_source, 'unassigned'),
                    COALESCE(mo.meeting_type, ''),
                    COALESCE(mo.audience, 'Unknown'),
                    COALESCE(mo.layout_version, 0),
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
                Ok(MeetingOrgState {
                    root: r.get(0)?,
                    folder: r.get(1)?,
                    started: r.get(2)?,
                    title: r.get(3)?,
                    state: r.get(4)?,
                    primary_project_id: r.get(5)?,
                    assignment_source: r.get(6)?,
                    meeting_type: r.get(7)?,
                    audience: r.get(8)?,
                    layout_version: r.get(9)?,
                    placement_revision: r.get(10)?,
                    project_locked: r.get(11)?,
                    title_locked: r.get(12)?,
                    type_locked: r.get(13)?,
                    audience_locked: r.get(14)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Meeting not found."))?;
    Ok(row)
}

pub fn preview(
    db: &Library,
    coordinator: &MeetingCoordinator,
    requests: &[OrgChangeRequest],
    now_utc: i64,
) -> Result<MovePlanHandle> {
    let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    let mut items = Vec::with_capacity(requests.len());
    let mut planned_targets: HashSet<String> = HashSet::new();

    for req in requests {
        let st = load_meeting_org_state(&conn, req.meeting_id)?;
        let root = st.root;
        let old_rel = st.folder;
        let started_raw = st.started;
        let cur_title = st.title;
        let state = st.state;
        let cur_pid = st.primary_project_id;
        let cur_source = st.assignment_source;
        let cur_type = st.meeting_type;
        let cur_aud_raw = st.audience;
        let old_layout = st.layout_version;
        let cur_rev = st.placement_revision;

        if let Some(exp) = req.expected_revision {
            ensure!(exp == cur_rev, notice("Meeting changed since preview. Refresh and try again."));
        }

        let target_root_str = req.target_root.clone().unwrap_or_else(|| root.clone());
        let src_root_path = valid_root(&PathBuf::from(&root))?;
        let dst_root_path = valid_root(&PathBuf::from(&target_root_str))?;

        let next_pid = match req.project_id {
            FieldPatch::Keep => cur_pid,
            FieldPatch::Clear => None,
            FieldPatch::Set { value } => Some(value),
        };
        let (project_revision, project_folder_key): (Option<i64>, Option<String>) = if let Some(pid) = next_pid {
            ensure_assignable_project(&conn, pid)?;
            let row: Option<(i64, String)> = conn
                .query_row(
                    "SELECT revision, folder_key FROM projects WHERE id = ?1",
                    [pid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            match row {
                Some((rev, fk)) => (Some(rev), Some(fk)),
                None => bail!(notice("Project not found.")),
            }
        } else {
            (None, None)
        };

        let next_title = req.title.clone().unwrap_or(cur_title);
        let next_type = req
            .meeting_type
            .clone()
            .unwrap_or_else(|| if cur_type.is_empty() { "General Meeting".into() } else { cur_type });
        let next_aud = req.audience.unwrap_or_else(|| Audience::parse(&cur_aud_raw));
        let next_topic = match &req.topic {
            FieldPatch::Keep | FieldPatch::Clear => None,
            FieldPatch::Set { value } => Some(value.clone()),
        };
        let next_source = if !req.project_id.is_keep() {
            if next_pid.is_some() {
                "manual".to_string()
            } else {
                "unassigned".to_string()
            }
        } else {
            cur_source
        };

        let started = DateTime::parse_from_rfc3339(&started_raw)
            .unwrap_or_else(|_| Utc::now().fixed_offset());

        let new_rel = compute_target_relative_path(
            &dst_root_path,
            &src_root_path,
            &old_rel,
            project_folder_key.as_deref(),
            &next_type,
            next_aud,
            next_topic.as_deref(),
            started,
            req.neutral,
            &planned_targets,
        )?;
        planned_targets.insert(format!(
            "{}::{}",
            dst_root_path.to_string_lossy().to_lowercase(),
            new_rel.to_lowercase()
        ));

        let blocked_reason = if coordinator.is_playing(req.meeting_id) {
            Some("Stop playback to rename folder.".to_string())
        } else if matches!(state.as_str(), "recording" | "queued" | "working" | "deleting" | "archiving") {
            Some(format!("Meeting is currently {state}."))
        } else if has_active_movement_journal(&conn, req.meeting_id)? {
            Some("Meeting has an unresolved or quarantined folder move.".to_string())
        } else {
            None
        };

        items.push(PlannedMoveItem {
            meeting_id: req.meeting_id,
            expected_revision: cur_rev,
            root,
            target_root: target_root_str,
            old_relative_path: old_rel,
            new_relative_path: new_rel,
            old_layout_version: old_layout,
            project_id: next_pid,
            project_revision,
            project_folder_key,
            assignment_source: next_source,
            title: next_title,
            meeting_type: next_type,
            audience: next_aud,
            topic: next_topic,
            cross_drive: is_cross_drive(&src_root_path, &dst_root_path),
            blocked_reason,
        });
    }

    let plan = MovePlanHandle {
        handle_id: next_op_id("plan"),
        expires_at_utc: now_utc + MOVE_PLAN_TTL_SECS,
        items,
    };
    coordinator.store_plan(plan.clone());
    Ok(plan)
}

fn apply_single_item(
    db: &Library,
    coordinator: &MeetingCoordinator,
    item: &PlannedMoveItem,
    confirmed_cross_drive: bool,
    confirmed_original_removal: bool,
    confirmed_by: &str,
) -> Result<BatchItemOutcome> {
    let lock = coordinator.meeting_lock(item.meeting_id);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

    if coordinator.is_playing(item.meeting_id) {
        bail!(notice("Stop playback to rename folder."));
    }
    if item.cross_drive && !confirmed_cross_drive {
        bail!(notice("Cross-drive transfer requires explicit confirmation."));
    }

    let op_id = next_op_id("op");
    let now_iso = Utc::now().to_rfc3339();
    let fault = coordinator.take_fault();

    let src_dir = db.dir(item.meeting_id)?;
    let st = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        load_meeting_org_state(&conn, item.meeting_id)?
    };
    let cur_root = st.root;
    let cur_rel = st.folder;
    let cur_title = st.title;
    let cur_state = st.state;
    let cur_pid = st.primary_project_id;
    let cur_source = st.assignment_source;
    let cur_type = st.meeting_type;
    let cur_aud_raw = st.audience;
    let cur_layout = st.layout_version;
    let cur_rev = st.placement_revision;

    ensure!(
        cur_rev == item.expected_revision,
        notice("Meeting changed since preview. Refresh and try again.")
    );
    ensure!(
        !matches!(cur_state.as_str(), "recording" | "queued" | "working" | "deleting" | "archiving"),
        notice("Meeting is busy and cannot be moved right now.")
    );

    // Revalidate project existence, archive status, revision, and folder_key BEFORE any filesystem mutation.
    if let Some(pid) = item.project_id {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        ensure_assignable_project(&conn, pid)?;
        let row: Option<(i64, String)> = conn
            .query_row(
                "SELECT revision, folder_key FROM projects WHERE id = ?1",
                [pid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((cur_proj_rev, cur_folder_key)) = row else {
            bail!(notice("Project was removed since preview. Generate a new preview before applying."));
        };
        if let Some(exp_proj_rev) = item.project_revision {
            ensure!(
                cur_proj_rev == exp_proj_rev,
                notice("Project changed since preview. Generate a new preview before applying.")
            );
        }
        if let Some(exp_fk) = &item.project_folder_key {
            ensure!(
                &cur_folder_key == exp_fk,
                notice("Project folder destination changed since preview. Generate a new preview before applying.")
            );
        }
    }

    let src_root_norm = valid_root(&PathBuf::from(&cur_root))?;
    let dst_root_norm = valid_root(&PathBuf::from(&item.target_root))?;
    let same_root = same_normalized_path(&src_root_norm, &dst_root_norm);
    let post_rev = cur_rev + 1;
    let original_retained = item.cross_drive && !confirmed_original_removal;

    let next_title_locked = i64::from(!item.title.trim().is_empty());
    let prev_meta = json!({
        "root": cur_root,
        "folder": cur_rel,
        "layoutVersion": cur_layout,
        "projectId": cur_pid,
        "assignmentSource": cur_source,
        "title": cur_title,
        "meetingType": cur_type,
        "audience": cur_aud_raw,
        "projectLocked": st.project_locked,
        "titleLocked": st.title_locked,
        "typeLocked": st.type_locked,
        "audienceLocked": st.audience_locked,
    });
    let next_meta = json!({
        "root": item.target_root,
        "folder": item.new_relative_path,
        "layoutVersion": 1,
        "projectId": item.project_id,
        "assignmentSource": item.assignment_source,
        "title": item.title.trim(),
        "meetingType": item.meeting_type,
        "audience": item.audience.as_str(),
        "projectLocked": 1,
        "titleLocked": next_title_locked,
        "typeLocked": 1,
        "audienceLocked": 1,
        "postRevision": post_rev,
        "originalRetained": original_retained,
    });

    // Metadata-only update if physical path (root AND relative folder) is unchanged.
    if !item.cross_drive && same_root && cur_rel == item.new_relative_path {
        let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE meetings SET title = ?1 WHERE id = ?2",
            params![item.title.trim(), item.meeting_id],
        )?;
        tx.execute(
            "UPDATE meeting_organization
             SET primary_project_id = ?1, assignment_source = ?2, project_locked = 1,
                 title_locked = ?3, meeting_type = ?4, type_locked = 1,
                 audience = ?5, audience_locked = 1, organization_state = 'complete',
                 placement_revision = placement_revision + 1, updated_at = ?6
             WHERE meeting_id = ?7",
            params![
                item.project_id,
                item.assignment_source,
                i64::from(!item.title.trim().is_empty()),
                item.meeting_type,
                item.audience.as_str(),
                now_iso,
                item.meeting_id
            ],
        )?;
        tx.execute(
            "INSERT INTO organization_history(
                batch_id, meeting_id, op_type, prev_meta_json, next_meta_json,
                confirmed_by, created_at, undone_at
             ) VALUES(?1, ?2, 'metadata_update', ?3, ?4, ?5, ?6, NULL)",
            params![
                op_id,
                item.meeting_id,
                prev_meta.to_string(),
                next_meta.to_string(),
                confirmed_by,
                now_iso
            ],
        )?;
        let history_id = tx.last_insert_rowid();
        tx.commit()?;
        db.bump();
        return Ok(BatchItemOutcome {
            meeting_id: item.meeting_id,
            status: "applied".into(),
            history_id: Some(history_id),
            error: None,
            new_folder: Some(item.new_relative_path.clone()),
            needs_original_removal_confirm: false,
        });
    }

    ensure_only_managed_files(&src_dir)?;
    let (dst_proj, dst_meet) = validate_v1_folder_key(&item.new_relative_path)?;
    let dst_root_path = valid_root(&PathBuf::from(&item.target_root))?;
    let dst_parent = dst_root_path.join(dst_proj);
    let dst_dir = dst_parent.join(dst_meet);

    if dst_parent.try_exists()? {
        let meta = dst_parent.symlink_metadata()?;
        ensure!(meta.is_dir() && !meta.file_type().is_symlink(), notice("Invalid destination folder."));
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!((meta.file_attributes() & 0x0400) == 0, notice("Destination cannot be a reparse point."));
        }
    }
    ensure!(
        !check_case_insensitive_collision(&dst_parent, dst_meet)?,
        notice("Destination folder already exists.")
    );

    // Phase 1: Write durable movement_journal row ('prepared').
    {
        let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO movement_journal(
                operation_id, meeting_id, expected_revision, root, old_relative_path,
                new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'prepared', ?9, ?9)",
            params![
                op_id,
                item.meeting_id,
                item.expected_revision,
                item.root,
                cur_rel,
                item.new_relative_path,
                prev_meta.to_string(),
                next_meta.to_string(),
                now_iso
            ],
        )?;
        tx.commit()?;
    }

    if fault == MoveFault::BeforeMove {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        conn.execute(
            "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
            params![Utc::now().to_rfc3339(), op_id],
        )?;
        bail!("Simulated pre-move failure.");
    }

    // Phase 2: Execute filesystem move or cross-drive verified copy.
    let fs_res = if item.cross_drive {
        copy_and_verify_cross_drive(
            &src_dir,
            &dst_root_path,
            &dst_dir,
            &op_id,
            item.meeting_id,
            fault == MoveFault::CrossDriveChecksumMismatch,
        )
    } else {
        fs::create_dir_all(&dst_parent)
            .map_err(anyhow::Error::from)
            .and_then(|_| move_dir_same_volume(&src_dir, &dst_dir))
    };

    if let Err(err) = fs_res {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let _ = conn.execute(
            "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
            params![Utc::now().to_rfc3339(), op_id],
        );
        return Err(err);
    }

    if fault == MoveFault::AfterMoveBeforeCommit {
        bail!("Simulated crash after MoveFileExW before DB commit.");
    }

    // Phase 3: Mark moved, verify destination integrity, and commit SQLite atomically.
    verify_no_reparse_or_escape(&dst_root_path, &dst_dir)?;
    ensure!(
        verify_dir_metadata_id(&dst_dir, item.meeting_id)?,
        notice("Destination Metadata.json verification failed.")
    );

    let history_id = {
        let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE movement_journal SET phase = 'moved', updated_at = ?1 WHERE operation_id = ?2",
            params![Utc::now().to_rfc3339(), op_id],
        )?;
        tx.execute(
            "UPDATE meetings SET root = ?1, folder = ?2, title = ?3 WHERE id = ?4",
            params![item.target_root, item.new_relative_path, item.title.trim(), item.meeting_id],
        )?;
        tx.execute(
            "UPDATE meeting_organization
             SET primary_project_id = ?1, assignment_source = ?2, project_locked = 1,
                 title_locked = ?3, meeting_type = ?4, type_locked = 1,
                 audience = ?5, audience_locked = 1, organization_state = 'complete',
                 layout_version = 1, placement_revision = placement_revision + 1, updated_at = ?6
             WHERE meeting_id = ?7",
            params![
                item.project_id,
                item.assignment_source,
                i64::from(!item.title.trim().is_empty()),
                item.meeting_type,
                item.audience.as_str(),
                Utc::now().to_rfc3339(),
                item.meeting_id
            ],
        )?;
        tx.execute(
            "INSERT INTO organization_history(
                batch_id, meeting_id, op_type, prev_meta_json, next_meta_json,
                confirmed_by, created_at, undone_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)",
            params![
                op_id,
                item.meeting_id,
                if item.cross_drive { "cross_drive_move" } else { "move" },
                prev_meta.to_string(),
                next_meta.to_string(),
                confirmed_by,
                Utc::now().to_rfc3339()
            ],
        )?;
        let hid = tx.last_insert_rowid();
        tx.execute(
            "UPDATE movement_journal SET phase = 'committed', updated_at = ?1 WHERE operation_id = ?2",
            params![Utc::now().to_rfc3339(), op_id],
        )?;
        tx.commit()?;
        hid
    };

    let mut needs_original_removal_confirm = false;
    if item.cross_drive {
        if confirmed_original_removal {
            remove_verified_managed_dir(&src_dir, &dst_dir, item.meeting_id)?;
        } else {
            needs_original_removal_confirm = true;
        }
    }

    db.bump();
    Ok(BatchItemOutcome {
        meeting_id: item.meeting_id,
        status: "applied".into(),
        history_id: Some(history_id),
        error: None,
        new_folder: Some(item.new_relative_path.clone()),
        needs_original_removal_confirm,
    })
}

pub fn remove_verified_managed_dir(src_dir: &Path, dst_dir: &Path, meeting_id: i64) -> Result<()> {
    ensure!(
        dst_dir.try_exists()? && verify_dir_metadata_id(dst_dir, meeting_id)?,
        notice("Cannot remove original folder until destination copy is verified.")
    );
    ensure_only_managed_files(src_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = entry.metadata()?;
        ensure!(
            meta.is_file() && !entry.file_type()?.is_symlink(),
            notice("Original folder contains unexpected entries and was preserved.")
        );
        fs::remove_file(&path)?;
    }
    fs::remove_dir(src_dir)?;
    Ok(())
}

pub fn apply(
    db: &Library,
    coordinator: &MeetingCoordinator,
    handle_id: &str,
    overrides: &[OrgChangeRequest],
    confirmed_cross_drive: bool,
    confirmed_by: &str,
    now_utc: i64,
) -> Result<BatchMoveResult> {
    let all_ids = coordinator
        .peek_plan_meeting_ids(handle_id)
        .ok_or_else(|| notice("Move preview expired or already applied. Preview again."))?;
    let cancel = AtomicBool::new(false);
    let outcomes = batch_apply_with_progress(
        db,
        coordinator,
        handle_id,
        &all_ids,
        overrides,
        confirmed_cross_drive,
        false,
        confirmed_by,
        &cancel,
        now_utc,
        |_| {},
    )?;
    Ok(BatchMoveResult { outcomes })
}

pub fn batch_apply_with_progress(
    db: &Library,
    coordinator: &MeetingCoordinator,
    handle_id: &str,
    selected_ids: &[i64],
    overrides: &[OrgChangeRequest],
    confirmed_cross_drive: bool,
    confirmed_original_removal: bool,
    confirmed_by: &str,
    cancel: &AtomicBool,
    now_utc: i64,
    mut progress_cb: impl FnMut(&BatchProgress),
) -> Result<Vec<BatchItemOutcome>> {
    let plan = coordinator
        .take_plan(handle_id)
        .ok_or_else(|| notice("Move preview expired or already applied. Preview again."))?;
    ensure!(
        now_utc <= plan.expires_at_utc,
        notice("Move preview expired. Preview again before applying.")
    );

    // Empty selection MUST process zero meetings (never silently select all).
    if selected_ids.is_empty() {
        return Ok(Vec::new());
    }

    let selected_set: HashSet<i64> = selected_ids.iter().copied().collect();
    let override_map: HashMap<i64, &OrgChangeRequest> =
        overrides.iter().map(|o| (o.meeting_id, o)).collect();

    let items: Vec<PlannedMoveItem> = plan
        .items
        .into_iter()
        .filter(|it| selected_set.contains(&it.meeting_id))
        .collect();

    // Reject overrides that modify previewed destination fields so metadata and physical path can never diverge.
    for item in &items {
        if let Some(ov) = override_map.get(&item.meeting_id) {
            let project_changed = match ov.project_id {
                FieldPatch::Keep => false,
                FieldPatch::Clear => item.project_id.is_some(),
                FieldPatch::Set { value } => item.project_id != Some(value),
            };
            let topic_changed = !ov.topic.is_keep();
            let changed = project_changed
                || ov.meeting_type.as_ref().is_some_and(|m| m != &item.meeting_type)
                || ov.audience.is_some_and(|a| a != item.audience)
                || topic_changed
                || ov.target_root.as_ref().is_some_and(|r| r != &item.target_root)
                || ov.neutral;
            ensure!(
                !changed,
                notice("Selection changed after preview. Generate a new preview before applying.")
            );
        }
    }

    let total = items.len();
    let mut outcomes = Vec::with_capacity(total);
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;

    for (idx, mut item) in items.into_iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            skipped += 1;
            outcomes.push(BatchItemOutcome {
                meeting_id: item.meeting_id,
                status: "cancelled".into(),
                history_id: None,
                error: None,
                new_folder: None,
                needs_original_removal_confirm: false,
            });
            continue;
        }

        if let Some(ov) = override_map.get(&item.meeting_id) {
            if let Some(title) = &ov.title {
                item.title = title.clone();
            }
        }

        match apply_single_item(
            db,
            coordinator,
            &item,
            confirmed_cross_drive,
            confirmed_original_removal,
            confirmed_by,
        ) {
            Ok(outcome) => {
                succeeded += 1;
                outcomes.push(outcome);
            }
            Err(err) => {
                failed += 1;
                outcomes.push(BatchItemOutcome {
                    meeting_id: item.meeting_id,
                    status: "failed".into(),
                    history_id: None,
                    error: Some(err.to_string()),
                    new_folder: None,
                    needs_original_removal_confirm: false,
                });
            }
        }

        progress_cb(&BatchProgress {
            completed: idx + 1,
            total,
            current_meeting_id: item.meeting_id,
            succeeded,
            failed,
            skipped,
        });
    }

    Ok(outcomes)
}

pub fn undo(
    db: &Library,
    coordinator: &MeetingCoordinator,
    history_id: i64,
    _now_utc: i64,
) -> Result<MoveOutcome> {
    let (meeting_id, prev_raw, next_raw, undone_at): (i64, String, String, Option<String>) = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        conn.query_row(
            "SELECT meeting_id, prev_meta_json, next_meta_json, undone_at
             FROM organization_history WHERE id = ?1",
            [history_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Organization history entry not found."))?
    };

    ensure!(undone_at.is_none(), notice("This organization change was already undone."));

    let lock = coordinator.meeting_lock(meeting_id);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    ensure!(!coordinator.is_playing(meeting_id), notice("Stop playback to undo folder move."));

    let prev: Value = serde_json::from_str(&prev_raw)?;
    let next_val: Value = serde_json::from_str(&next_raw)?;
    let old_rel = prev["folder"].as_str().unwrap_or("").to_string();
    let new_rel = next_val["folder"].as_str().unwrap_or("").to_string();
    let next_root = next_val["root"].as_str().unwrap_or("").to_string();
    let st = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let latest_id: i64 = conn.query_row(
            "SELECT id FROM organization_history WHERE meeting_id = ?1 AND undone_at IS NULL ORDER BY id DESC LIMIT 1",
            [meeting_id],
            |r| r.get(0),
        )?;
        ensure!(
            latest_id == history_id,
            notice("A newer organization change exists; cannot undo an older entry.")
        );
        load_meeting_org_state(&conn, meeting_id)?
    };
    let cur_root = st.root;
    let cur_rel = st.folder;
    let cur_rev = st.placement_revision;

    ensure!(
        !matches!(st.state.as_str(), "recording" | "queued" | "working" | "deleting" | "archiving"),
        notice("Meeting is busy and cannot undo folder move right now.")
    );
    ensure!(cur_rel == new_rel, notice("Meeting folder changed since this operation."));
    if !next_root.is_empty() {
        ensure!(
            same_normalized_path(&PathBuf::from(&cur_root), &PathBuf::from(&next_root)),
            notice("Meeting root changed since this operation.")
        );
    }

    // Guard against overwriting any manual edit (title, project, type, audience, or locks) made after this op.
    if let Some(expected_post_rev) = next_val["postRevision"].as_i64() {
        ensure!(
            cur_rev == expected_post_rev,
            notice("Meeting was edited after this organization change; undo was blocked to preserve your newer edits.")
        );
    }
    let expected_next_title = next_val["title"].as_str().unwrap_or("");
    let expected_next_pid = next_val["projectId"].as_i64();
    let expected_next_type = next_val["meetingType"].as_str().unwrap_or("");
    let expected_next_aud = next_val["audience"].as_str().unwrap_or("Unknown");
    let expected_p_lock = next_val["projectLocked"].as_i64().unwrap_or(st.project_locked);
    let expected_t_lock = next_val["titleLocked"].as_i64().unwrap_or(st.title_locked);
    let expected_ty_lock = next_val["typeLocked"].as_i64().unwrap_or(st.type_locked);
    let expected_a_lock = next_val["audienceLocked"].as_i64().unwrap_or(st.audience_locked);
    ensure!(
        st.title == expected_next_title
            && st.primary_project_id == expected_next_pid
            && st.meeting_type == expected_next_type
            && st.audience == expected_next_aud
            && st.project_locked == expected_p_lock
            && st.title_locked == expected_t_lock
            && st.type_locked == expected_ty_lock
            && st.audience_locked == expected_a_lock,
        notice("Meeting was edited after this organization change; undo was blocked to preserve your newer edits.")
    );

    let prev_root = prev["root"].as_str().unwrap_or(&cur_root).to_string();
    let prev_layout = prev["layoutVersion"].as_i64().unwrap_or(0);
    let prev_pid = prev["projectId"].as_i64();
    let prev_source = prev["assignmentSource"].as_str().unwrap_or("unassigned");
    let prev_title = prev["title"].as_str().unwrap_or("");
    let prev_type = prev["meetingType"].as_str().unwrap_or("");
    let prev_aud = prev["audience"].as_str().unwrap_or("Unknown");
    let prev_p_lock = prev["projectLocked"].as_i64().unwrap_or(0);
    let prev_t_lock = prev["titleLocked"].as_i64().unwrap_or(0);
    let prev_ty_lock = prev["typeLocked"].as_i64().unwrap_or(0);
    let prev_a_lock = prev["audienceLocked"].as_i64().unwrap_or(0);
    let original_retained = next_val["originalRetained"].as_bool().unwrap_or(false);

    let src_dir = db.dir(meeting_id)?;
    let src_root_path = valid_root(&PathBuf::from(&cur_root))?;
    let dst_root = valid_root(&PathBuf::from(&prev_root))?;
    let (seg1, seg2) = old_rel
        .split_once('/')
        .ok_or_else(|| notice("Invalid previous folder path."))?;
    let dst_parent = dst_root.join(seg1);
    let dst_dir = dst_parent.join(seg2);
    let paths_differ = !same_normalized_path(&src_dir, &dst_dir);

    let op_id = next_op_id("undo");
    let now_iso = Utc::now().to_rfc3339();
    let fault = coordinator.take_fault();
    let mut journal_written = false;
    let mut remove_src_after_commit = false;

    if paths_differ {
        ensure!(
            src_dir.is_dir() && verify_dir_metadata_id(&src_dir, meeting_id)?,
            notice("Current meeting folder is missing or invalid; cannot undo safely.")
        );

        let dst_exists = dst_dir.try_exists()?;
        if dst_exists {
            if original_retained
                && verify_dir_metadata_id(&dst_dir, meeting_id)?
                && inventories_match(&src_dir, &dst_dir)?
            {
                // Original copy in previous root was retained and verified intact; restore DB pointer safely.
            } else {
                bail!(notice("Destination folder already exists; cannot undo move safely."));
            }
        } else {
            if dst_parent.try_exists()? {
                ensure!(
                    !check_case_insensitive_collision(&dst_parent, seg2)?,
                    notice("Destination folder already exists; cannot undo move safely.")
                );
            }
            ensure_only_managed_files(&src_dir)?;

            {
                let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                tx.execute(
                    "INSERT INTO movement_journal(
                        operation_id, meeting_id, expected_revision, root, old_relative_path,
                        new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at
                     ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'prepared', ?9, ?9)",
                    params![op_id, meeting_id, cur_rev, cur_root, new_rel, old_rel, next_raw, prev_raw, now_iso],
                )?;
                tx.commit()?;
            }
            journal_written = true;

            if fault == MoveFault::BeforeMove {
                let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
                conn.execute(
                    "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
                    params![Utc::now().to_rfc3339(), op_id],
                )?;
                bail!("Simulated pre-move undo failure.");
            }

            let diff_vol = is_different_volume(&src_root_path, &dst_root);
            let fs_res = if diff_vol {
                copy_and_verify_cross_drive(
                    &src_dir,
                    &dst_root,
                    &dst_dir,
                    &op_id,
                    meeting_id,
                    fault == MoveFault::CrossDriveChecksumMismatch,
                )
            } else {
                fs::create_dir_all(&dst_parent)
                    .map_err(anyhow::Error::from)
                    .and_then(|_| move_dir_same_volume(&src_dir, &dst_dir))
            };

            if let Err(err) = fs_res {
                let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
                let _ = conn.execute(
                    "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
                    params![Utc::now().to_rfc3339(), op_id],
                );
                return Err(err);
            }

            if fault == MoveFault::AfterMoveBeforeCommit {
                bail!("Simulated crash after undo move before DB commit.");
            }

            verify_no_reparse_or_escape(&dst_root, &dst_dir)?;
            ensure!(
                dst_dir.is_dir() && verify_dir_metadata_id(&dst_dir, meeting_id)?,
                notice("Restored meeting folder verification failed.")
            );
            if diff_vol {
                ensure!(
                    inventories_match(&src_dir, &dst_dir)?,
                    notice("Restored cross-volume copy inventory mismatch.")
                );
                remove_src_after_commit = true;
            }
        }
    }

    let next_rev = {
        let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE meetings SET root = ?1, folder = ?2, title = ?3 WHERE id = ?4",
            params![prev_root, old_rel, prev_title, meeting_id],
        )?;
        tx.execute(
            "UPDATE meeting_organization
             SET primary_project_id = ?1, assignment_source = ?2, meeting_type = ?3,
                 audience = ?4, layout_version = ?5,
                 project_locked = ?6, title_locked = ?7, type_locked = ?8, audience_locked = ?9,
                 placement_revision = placement_revision + 1,
                 updated_at = ?10
             WHERE meeting_id = ?11",
            params![
                prev_pid,
                prev_source,
                prev_type,
                prev_aud,
                prev_layout,
                prev_p_lock,
                prev_t_lock,
                prev_ty_lock,
                prev_a_lock,
                now_iso,
                meeting_id
            ],
        )?;
        tx.execute(
            "UPDATE organization_history SET undone_at = ?1 WHERE id = ?2",
            params![now_iso, history_id],
        )?;
        if journal_written {
            tx.execute(
                "UPDATE movement_journal SET phase = 'committed', updated_at = ?1 WHERE operation_id = ?2",
                params![now_iso, op_id],
            )?;
        }
        let rev: i64 = tx.query_row(
            "SELECT placement_revision FROM meeting_organization WHERE meeting_id = ?1",
            [meeting_id],
            |r| r.get(0),
        )?;
        tx.commit()?;
        rev
    };

    if remove_src_after_commit {
        let _ = remove_verified_managed_dir(&src_dir, &dst_dir, meeting_id);
    }

    db.bump();
    Ok(MoveOutcome {
        meeting_id,
        old_folder: new_rel,
        new_folder: old_rel,
        placement_revision: next_rev,
    })
}

/// Consumes meetings in `ready_to_move` state (e.g., after eligible automatic classification or
/// restart recovery) and executes journaled physical folder moves protected by `MeetingCoordinator`.
pub fn process_ready_to_move(
    db: &Library,
    coord: &MeetingCoordinator,
    now_epoch: i64,
) -> Result<usize> {
    let candidates: Vec<(i64, Option<i64>, String, String, String)> = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT mo.meeting_id, mo.primary_project_id, mo.meeting_type, mo.audience, m.title
             FROM meeting_organization mo
             JOIN meetings m ON m.id = mo.meeting_id
             WHERE mo.organization_state = 'ready_to_move'
               AND m.state IN ('ready', 'archived')
               AND NOT EXISTS (
                   SELECT 1 FROM movement_journal mj
                   WHERE mj.meeting_id = mo.meeting_id
                     AND mj.phase IN ('prepared', 'moved', 'quarantined')
               )
             ORDER BY mo.updated_at ASC, mo.meeting_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };

    let mut moved_count = 0usize;
    for (meeting_id, primary_project_id, meeting_type, audience_str, title) in candidates {
        if coord.is_playing(meeting_id) {
            continue;
        }
        let req = OrgChangeRequest {
            meeting_id,
            project_id: match primary_project_id {
                Some(pid) => FieldPatch::set(pid),
                None => FieldPatch::Keep,
            },
            meeting_type: if meeting_type.trim().is_empty() {
                None
            } else {
                Some(meeting_type)
            },
            audience: Some(Audience::parse(&audience_str)),
            title: if title.trim().is_empty() {
                None
            } else {
                Some(title)
            },
            ..Default::default()
        };
        let Ok(plan) = preview(db, coord, &[req], now_epoch) else {
            continue;
        };
        if plan.items.first().map(|i| i.cross_drive).unwrap_or(false) {
            // Never auto-move across drives without explicit user confirmation.
            continue;
        }
        if let Ok(res) = apply(db, coord, &plan.handle_id, &[], false, "auto", now_epoch) {
            if res.outcomes.first().map(|o| o.status.as_str()) == Some("applied") {
                moved_count += 1;
            }
        }
    }
    Ok(moved_count)
}

pub fn reconcile_startup(db: &Library) -> Result<ReconcileReport> {
    let rows: Vec<(String, i64, String, String, String, String, String)> = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT operation_id, meeting_id, root, old_relative_path, new_relative_path,
                    prev_meta_json, next_meta_json
             FROM movement_journal
             WHERE phase IN ('prepared', 'moved')
             ORDER BY created_at ASC",
        )?;
        let iter = stmt.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?;
        iter.collect::<rusqlite::Result<_>>()?
    };

    let mut report = ReconcileReport::default();
    let now_iso = Utc::now().to_rfc3339();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DirProbe {
        PresentVerified,
        Absent,
        Ambiguous,
    }

    fn probe_dir_ownership(root: &str, rel: &str, meeting_id: i64) -> DirProbe {
        let Ok(valid_root_path) = valid_root(&PathBuf::from(root)) else {
            return DirProbe::Ambiguous;
        };
        let Some((seg1, seg2)) = rel.split_once('/') else {
            return DirProbe::Ambiguous;
        };
        let path = valid_root_path.join(seg1).join(seg2);
        match path.try_exists() {
            Ok(false) => DirProbe::Absent,
            Err(_) => DirProbe::Ambiguous,
            Ok(true) => {
                if verify_no_reparse_or_escape(&valid_root_path, &path).is_err() {
                    return DirProbe::Ambiguous;
                }
                match verify_dir_metadata_id(&path, meeting_id) {
                    Ok(true) => DirProbe::PresentVerified,
                    _ => DirProbe::Ambiguous,
                }
            }
        }
    }

    for (op_id, meeting_id, root, old_rel, new_rel, prev_raw, next_raw) in rows {
        let next_meta: Value = serde_json::from_str(&next_raw).unwrap_or(json!({}));
        let target_root_str = next_meta["root"].as_str().unwrap_or(&root);

        let src_probe = probe_dir_ownership(&root, &old_rel, meeting_id);
        let dst_probe = probe_dir_ownership(target_root_str, &new_rel, meeting_id);

        let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match (src_probe, dst_probe) {
            (DirProbe::PresentVerified, DirProbe::Absent) => {
                tx.execute(
                    "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
                    params![now_iso, op_id],
                )?;
                tx.execute(
                    "UPDATE meeting_organization SET organization_state = 'needs_review', updated_at = ?1 WHERE meeting_id = ?2",
                    params![now_iso, meeting_id],
                )?;
                report.rolled_back += 1;
            }
            (DirProbe::Absent, DirProbe::PresentVerified) => {
                let next_pid = next_meta["projectId"].as_i64();
                let next_source = next_meta["assignmentSource"].as_str().unwrap_or("manual");
                let next_title = next_meta["title"].as_str().unwrap_or("");
                let next_type = next_meta["meetingType"].as_str().unwrap_or("");
                let next_aud = next_meta["audience"].as_str().unwrap_or("Unknown");
                let next_layout = next_meta["layoutVersion"].as_i64().unwrap_or(1);
                let next_p_lock = next_meta["projectLocked"].as_i64().unwrap_or(1);
                let next_t_lock = next_meta["titleLocked"].as_i64().unwrap_or(i64::from(!next_title.trim().is_empty()));
                let next_ty_lock = next_meta["typeLocked"].as_i64().unwrap_or(1);
                let next_a_lock = next_meta["audienceLocked"].as_i64().unwrap_or(1);

                tx.execute(
                    "UPDATE meetings SET root = ?1, folder = ?2, title = ?3 WHERE id = ?4",
                    params![target_root_str, new_rel, next_title, meeting_id],
                )?;
                tx.execute(
                    "UPDATE meeting_organization
                     SET primary_project_id = ?1, assignment_source = ?2, meeting_type = ?3,
                         audience = ?4, layout_version = ?5,
                         project_locked = ?6, title_locked = ?7, type_locked = ?8, audience_locked = ?9,
                         organization_state = 'complete',
                         placement_revision = placement_revision + 1, updated_at = ?10
                     WHERE meeting_id = ?11",
                    params![
                        next_pid,
                        next_source,
                        next_type,
                        next_aud,
                        next_layout,
                        next_p_lock,
                        next_t_lock,
                        next_ty_lock,
                        next_a_lock,
                        now_iso,
                        meeting_id
                    ],
                )?;
                tx.execute(
                    "INSERT INTO organization_history(
                        batch_id, meeting_id, op_type, prev_meta_json, next_meta_json,
                        confirmed_by, created_at, undone_at
                     ) VALUES(?1, ?2, 'reconciled_move', ?3, ?4, 'startup_reconcile', ?5, NULL)",
                    params![op_id, meeting_id, prev_raw, next_raw, now_iso],
                )?;
                tx.execute(
                    "UPDATE movement_journal SET phase = 'committed', updated_at = ?1 WHERE operation_id = ?2",
                    params![now_iso, op_id],
                )?;
                report.committed += 1;
            }
            _ => {
                tx.execute(
                    "UPDATE movement_journal SET phase = 'quarantined', updated_at = ?1 WHERE operation_id = ?2",
                    params![now_iso, op_id],
                )?;
                tx.execute(
                    "UPDATE meeting_organization SET organization_state = 'failed', updated_at = ?1 WHERE meeting_id = ?2",
                    params![now_iso, meeting_id],
                )?;
                report.quarantined += 1;
            }
        }
        tx.commit()?;
    }

    Ok(report)
}

pub fn resolve_quarantine(
    db: &Library,
    meeting_id: i64,
    resolution: QuarantineResolution,
) -> Result<()> {
    let mut conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(String, String, String, String, String)> = tx
        .query_row(
            "SELECT operation_id, root, new_relative_path, prev_meta_json, next_meta_json
             FROM movement_journal
             WHERE meeting_id = ?1 AND phase = 'quarantined'
             ORDER BY created_at DESC LIMIT 1",
            [meeting_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let (op_id, root, new_rel, prev_raw, next_raw) =
        row.ok_or_else(|| anyhow::anyhow!("No quarantined move found for meeting."))?;
    let now_iso = Utc::now().to_rfc3339();

    match resolution {
        QuarantineResolution::KeepOriginal => {
            tx.execute(
                "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
                params![now_iso, op_id],
            )?;
            tx.execute(
                "UPDATE meeting_organization SET organization_state = 'needs_review', updated_at = ?1 WHERE meeting_id = ?2",
                params![now_iso, meeting_id],
            )?;
        }
        QuarantineResolution::FinishMove => {
            let next_meta: Value = serde_json::from_str(&next_raw).unwrap_or(json!({}));
            let target_root = next_meta["root"].as_str().unwrap_or(&root);
            let dst_root_path = valid_root(&PathBuf::from(target_root))?;
            let (seg1, seg2) = new_rel
                .split_once('/')
                .ok_or_else(|| notice("Invalid quarantined destination path."))?;
            let dst_dir = dst_root_path.join(seg1).join(seg2);
            ensure!(
                dst_dir.try_exists()?,
                notice("Quarantined destination folder does not exist.")
            );
            verify_no_reparse_or_escape(&dst_root_path, &dst_dir)?;
            ensure!(
                verify_dir_metadata_id(&dst_dir, meeting_id)?,
                notice("Quarantined destination Metadata.json verification failed.")
            );

            let next_pid = next_meta["projectId"].as_i64();
            let next_source = next_meta["assignmentSource"].as_str().unwrap_or("manual");
            let next_title = next_meta["title"].as_str().unwrap_or("");
            let next_type = next_meta["meetingType"].as_str().unwrap_or("");
            let next_aud = next_meta["audience"].as_str().unwrap_or("Unknown");
            let next_layout = next_meta["layoutVersion"].as_i64().unwrap_or(1);
            let next_p_lock = next_meta["projectLocked"].as_i64().unwrap_or(1);
            let next_t_lock = next_meta["titleLocked"].as_i64().unwrap_or(i64::from(!next_title.trim().is_empty()));
            let next_ty_lock = next_meta["typeLocked"].as_i64().unwrap_or(1);
            let next_a_lock = next_meta["audienceLocked"].as_i64().unwrap_or(1);

            tx.execute(
                "UPDATE meetings SET root = ?1, folder = ?2, title = ?3 WHERE id = ?4",
                params![target_root, new_rel, next_title, meeting_id],
            )?;
            tx.execute(
                "UPDATE movement_journal SET phase = 'committed', updated_at = ?1 WHERE operation_id = ?2",
                params![now_iso, op_id],
            )?;
            tx.execute(
                "UPDATE meeting_organization
                 SET primary_project_id = ?1, assignment_source = ?2, meeting_type = ?3,
                     audience = ?4, layout_version = ?5,
                     project_locked = ?6, title_locked = ?7, type_locked = ?8, audience_locked = ?9,
                     organization_state = 'complete', placement_revision = placement_revision + 1,
                     updated_at = ?10
                 WHERE meeting_id = ?11",
                params![
                    next_pid,
                    next_source,
                    next_type,
                    next_aud,
                    next_layout,
                    next_p_lock,
                    next_t_lock,
                    next_ty_lock,
                    next_a_lock,
                    now_iso,
                    meeting_id
                ],
            )?;
            tx.execute(
                "INSERT INTO organization_history(
                    batch_id, meeting_id, op_type, prev_meta_json, next_meta_json,
                    confirmed_by, created_at, undone_at
                 ) VALUES(?1, ?2, 'quarantine_finish', ?3, ?4, 'user', ?5, NULL)",
                params![op_id, meeting_id, prev_raw, next_raw, now_iso],
            )?;
        }
        QuarantineResolution::ConfirmDelete => {
            tx.execute(
                "UPDATE movement_journal SET phase = 'rolled_back', updated_at = ?1 WHERE operation_id = ?2",
                params![now_iso, op_id],
            )?;
        }
    }
    tx.commit()?;
    db.bump();
    Ok(())
}

pub fn historical_preview(
    db: &Library,
    coordinator: &MeetingCoordinator,
    suggester: &dyn OrgSuggestionProvider,
) -> Result<Vec<HistoricalPreviewItem>> {
    let rows: Vec<(i64, String, String, String, String, String, Option<i64>, String, String, i64)> = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT m.id, m.root, m.folder, m.started, m.title, m.state,
                    mo.primary_project_id, COALESCE(mo.meeting_type, ''),
                    COALESCE(mo.audience, 'Unknown'), COALESCE(mo.placement_revision, 1)
             FROM meetings m
             LEFT JOIN meeting_organization mo ON mo.meeting_id = m.id
             WHERE COALESCE(mo.layout_version, 0) = 0
             ORDER BY julianday(m.started) DESC, m.id DESC",
        )?;
        let iter = stmt.query_map([], |r| {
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
                r.get(9)?,
            ))
        })?;
        iter.collect::<rusqlite::Result<_>>()?
    };

    let mut out = Vec::with_capacity(rows.len());
    let mut planned_targets = HashSet::new();

    for (id, root, folder, started_raw, title, state, cur_pid, cur_type, cur_aud, rev) in rows {
        let suggestion = suggester.suggest(db, id)?;
        let pid = cur_pid.or_else(|| suggestion.as_ref().and_then(|s| s.project_id));
        let (pname, pfolder_key) = {
            let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
            if let Some(p) = pid {
                conn.query_row(
                    "SELECT name, folder_key FROM projects WHERE id = ?1",
                    [p],
                    |r| Ok((Some(r.get::<_, String>(0)?), Some(r.get::<_, String>(1)?))),
                )
                .optional()?
                .unwrap_or((None, None))
            } else {
                (None, None)
            }
        };

        let meeting_type = if !cur_type.is_empty() {
            cur_type
        } else {
            suggestion
                .as_ref()
                .map(|s| s.meeting_type.clone())
                .unwrap_or_else(|| "General Meeting".into())
        };
        let audience = {
            let a = Audience::parse(&cur_aud);
            if a != Audience::Unknown {
                a
            } else {
                suggestion.as_ref().map(|s| s.audience).unwrap_or(Audience::Unknown)
            }
        };
        let topic = suggestion.as_ref().and_then(|s| s.topic.clone());
        let started = DateTime::parse_from_rfc3339(&started_raw)
            .unwrap_or_else(|_| Utc::now().fixed_offset());
        let root_path = PathBuf::from(&root);
        let proposed_folder = compute_target_relative_path(
            &root_path,
            &root_path,
            &folder,
            pfolder_key.as_deref(),
            &meeting_type,
            audience,
            topic.as_deref(),
            started,
            false,
            &planned_targets,
        )
        .unwrap_or_else(|_| folder.clone());
        planned_targets.insert(format!(
            "{}::{}",
            root_path.to_string_lossy().to_lowercase(),
            proposed_folder.to_lowercase()
        ));

        let busy_journal = {
            let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
            has_active_movement_journal(&conn, id).unwrap_or(false)
        };
        let skip_reason = if coordinator.is_playing(id) {
            Some("Playing audio".to_string())
        } else if matches!(state.as_str(), "recording" | "queued" | "working" | "deleting" | "archiving") {
            Some(format!("Meeting is {state}"))
        } else if busy_journal {
            Some("Quarantined or active move".to_string())
        } else {
            None
        };

        out.push(HistoricalPreviewItem {
            meeting_id: id,
            selected: false, // ALWAYS unchecked by default!
            current_folder: folder,
            proposed_folder,
            root,
            project_id: pid,
            project_name: pname,
            title,
            meeting_type,
            audience,
            topic,
            eligible: skip_reason.is_none(),
            skip_reason,
            placement_revision: rev,
        });
    }

    Ok(out)
}

pub fn project_rename_move_preview(
    db: &Library,
    coordinator: &MeetingCoordinator,
    project_id: i64,
    now_utc: i64,
) -> Result<MovePlanHandle> {
    let requests: Vec<OrgChangeRequest> = {
        let conn = db.db.lock().map_err(|_| anyhow::anyhow!("DB poisoned"))?;
        let mut stmt = conn.prepare(
            "SELECT mo.meeting_id
             FROM meeting_organization mo
             JOIN meetings m ON m.id = mo.meeting_id
             WHERE mo.primary_project_id = ?1 AND m.state != 'deleting'
             ORDER BY mo.meeting_id ASC",
        )?;
        let rows = stmt.query_map([project_id], |r| r.get::<_, i64>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|meeting_id| OrgChangeRequest {
                meeting_id,
                project_id: FieldPatch::set(project_id),
                ..Default::default()
            })
            .collect()
    };
    preview(db, coordinator, &requests, now_utc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{ProjectInput, StartOrgIntent};

    fn make_project(lib: &Library, name: &str) -> i64 {
        lib.save_project(&ProjectInput {
            id: None,
            name: name.into(),
            description: String::new(),
            client: String::new(),
            code: name[..name.len().min(3)].to_uppercase(),
            color: String::new(),
            default_audience: Audience::External,
            terms: vec![],
        })
        .unwrap()
        .id
    }

    fn seed_ready_meeting(lib: &Library, ts: &str, text: &str) -> i64 {
        let t = DateTime::parse_from_rfc3339(ts).unwrap();
        let id = lib.reserve_with_intent(t, &StartOrgIntent::default()).unwrap();
        let dir = lib.dir(id).unwrap();
        fs::write(dir.join("Audio.wav"), b"RIFF0000WAVEfmt ").unwrap();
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
    fn fault_before_and_after_move_reconciles_idempotently_and_quarantines_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let coord = MeetingCoordinator::new();
        let proj_a = make_project(&lib, "Phoenix");
        let m1 = seed_ready_meeting(&lib, "2026-12-24T09:00:00+00:00", "Phoenix kickoff");

        // 1. Fault BEFORE MoveFileExW -> rolls back cleanly, original stays intact.
        let plan1 = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                meeting_type: Some("Daily Standup".into()),
                audience: Some(Audience::External),
                ..Default::default()
            }],
            1000,
        )
        .unwrap();
        coord.set_fault(MoveFault::BeforeMove);
        let res1 = apply(&lib, &coord, &plan1.handle_id, &[], false, "user", 1010).unwrap();
        assert_eq!(res1.outcomes[0].status, "failed");
        assert!(lib.dir(m1).unwrap().exists());

        // 2. Fault AFTER MoveFileExW before DB commit -> reconcile_startup finishes commit!
        let plan2 = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                meeting_type: Some("Daily Standup".into()),
                audience: Some(Audience::External),
                ..Default::default()
            }],
            1100,
        )
        .unwrap();
        coord.set_fault(MoveFault::AfterMoveBeforeCommit);
        let res2 = apply(&lib, &coord, &plan2.handle_id, &[], false, "user", 1110).unwrap();
        assert_eq!(res2.outcomes[0].status, "failed");

        let rec1 = reconcile_startup(&lib).unwrap();
        assert_eq!(rec1.committed, 1);
        assert_eq!(rec1.quarantined, 0);
        // Second reconcile_startup is a no-op.
        let rec2 = reconcile_startup(&lib).unwrap();
        assert_eq!(rec2, ReconcileReport::default());
        assert!(lib.dir(m1).unwrap().to_string_lossy().contains("Phoenix"));
    }

    #[test]
    fn playback_lease_and_expired_handle_and_unmanaged_file_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let coord = MeetingCoordinator::new();
        let proj_a = make_project(&lib, "Phoenix");
        let m1 = seed_ready_meeting(&lib, "2026-12-24T09:00:00+00:00", "Phoenix sync");

        // Expired handle rejected.
        let expired_plan = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                ..Default::default()
            }],
            1000,
        )
        .unwrap();
        assert!(
            apply(
                &lib,
                &coord,
                &expired_plan.handle_id,
                &[],
                false,
                "user",
                1000 + MOVE_PLAN_TTL_SECS + 1
            )
            .is_err()
        );

        // Active playback lease blocks move.
        coord.playback_lease_acquire(m1, "tok-1").unwrap();
        let plan_play = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                ..Default::default()
            }],
            2000,
        )
        .unwrap();
        assert!(plan_play.items[0].blocked_reason.is_some());
        let res_play = apply(&lib, &coord, &plan_play.handle_id, &[], false, "user", 2005).unwrap();
        assert_eq!(res_play.outcomes[0].status, "failed");
        coord.playback_lease_release("tok-1");

        // Unmanaged extra file blocks move.
        fs::write(lib.dir(m1).unwrap().join("personal_notes.txt"), b"keep me").unwrap();
        let plan_extra = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                ..Default::default()
            }],
            2100,
        )
        .unwrap();
        let res_extra = apply(&lib, &coord, &plan_extra.handle_id, &[], false, "user", 2105).unwrap();
        assert_eq!(res_extra.outcomes[0].status, "failed");
    }

    #[test]
    fn eight_step_multi_move_rename_undo_restart_search_reassign_sequence() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let lib = Library::open(home.clone()).unwrap();
        let coord = MeetingCoordinator::new();
        let proj_a = make_project(&lib, "Alpha");
        let proj_b = make_project(&lib, "Beta");
        let proj_c = make_project(&lib, "Gamma");
        let m1 = seed_ready_meeting(
            &lib,
            "2026-12-24T09:00:00+00:00",
            "UniqueSearchableToken Alpha Beta Gamma architecture review",
        );

        // Step 1: Assign to Project A
        let p1 = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                meeting_type: Some("Daily Standup".into()),
                audience: Some(Audience::External),
                ..Default::default()
            }],
            1000,
        )
        .unwrap();
        let r1 = apply(&lib, &coord, &p1.handle_id, &[], false, "user", 1001).unwrap();
        assert_eq!(r1.outcomes[0].status, "applied");
        assert!(lib.dir(m1).unwrap().to_string_lossy().contains("Alpha"));

        // Step 2: Reassign to Project B
        let p2 = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_b),
                meeting_type: Some("Design Review".into()),
                audience: Some(Audience::Internal),
                ..Default::default()
            }],
            1100,
        )
        .unwrap();
        let r2 = apply(&lib, &coord, &p2.handle_id, &[], false, "user", 1101).unwrap();
        assert_eq!(r2.outcomes[0].status, "applied");
        assert!(lib.dir(m1).unwrap().to_string_lossy().contains("Beta"));

        // Step 3: Rename meeting
        lib.rename(m1, "Gateway Architecture Sync").unwrap();

        // Step 4: Reassign to Project C
        let p4 = preview(
            &lib,
            &coord,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_c),
                meeting_type: Some("Architecture Review".into()),
                audience: Some(Audience::External),
                ..Default::default()
            }],
            1200,
        )
        .unwrap();
        let r4 = apply(&lib, &coord, &p4.handle_id, &[], false, "user", 1201).unwrap();
        assert_eq!(r4.outcomes[0].status, "applied");
        let h4 = r4.outcomes[0].history_id.unwrap();
        assert!(lib.dir(m1).unwrap().to_string_lossy().contains("Gamma"));

        // Step 5: Undo latest operation (back to Beta)
        let undone = undo(&lib, &coord, h4, 1300).unwrap();
        assert!(undone.new_folder.starts_with("Beta/"));
        // Repeated Undo rejected
        assert!(undo(&lib, &coord, h4, 1301).is_err());

        // Step 6: Restart (Library::open + reconcile_startup + recover)
        drop(lib);
        let lib2 = Library::open(home).unwrap();
        assert_eq!(reconcile_startup(&lib2).unwrap(), ReconcileReport::default());
        lib2.recover().unwrap();

        // Step 7: Verify physical folder, Transcript, Audio.wav, FTS5 searchable, and history
        let dir = lib2.dir(m1).unwrap();
        assert!(dir.to_string_lossy().contains("Beta"));
        assert!(dir.join("Audio.wav").exists());
        assert!(dir.join("Transcript.json").exists());
        assert!(dir.join("Transcript.txt").exists());
        assert_eq!(lib2.list("UniqueSearchableToken").unwrap().len(), 1);

        // Step 8: Reassign again to Project A successfully (no idx_movement_active collision!)
        let coord2 = MeetingCoordinator::new();
        let p8 = preview(
            &lib2,
            &coord2,
            &[OrgChangeRequest {
                meeting_id: m1,
                project_id: FieldPatch::set(proj_a),
                meeting_type: Some("Daily Standup".into()),
                audience: Some(Audience::External),
                ..Default::default()
            }],
            2000,
        )
        .unwrap();
        let r8 = apply(&lib2, &coord2, &p8.handle_id, &[], false, "user", 2001).unwrap();
        assert_eq!(r8.outcomes[0].status, "applied");
        assert!(lib2.dir(m1).unwrap().to_string_lossy().contains("Alpha"));
    }
}
