use crate::policy::notice;
use crate::projects::{
    MeetingOrgSummary, ProjectInput, ProjectRecord, ProjectRemovePreview, ProjectSummary,
    RemoveResolution, SnapshotFilter, StartOrgIntent,
};
use crate::timeline::header;
use anyhow::{Result, ensure};
use chrono::{DateTime, FixedOffset};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

pub struct Library {
    pub home: PathBuf,
    pub db: Mutex<Connection>,
    pub revision: AtomicU64,
}

pub(crate) struct JobChunk {
    pub done: u64,
    pub digest: Vec<u8>,
    pub content: String,
}

pub fn has_speech_text(lines: &Value) -> bool {
    let Some(arr) = lines.as_array() else {
        return false;
    };
    if arr.is_empty() {
        return false;
    }
    let mut found_speech = false;
    for item in arr {
        if !item.is_object() {
            return false;
        }
        let Some(ms) = item["ms"].as_u64() else {
            return false;
        };
        if let Some(end_val) = item.get("end") {
            let Some(end) = end_val.as_u64() else {
                return false;
            };
            if end < ms {
                return false;
            }
        }
        let Some(who) = item["speaker"].as_str() else {
            return false;
        };
        let trimmed_who = who.trim();
        if trimmed_who.is_empty() || who.len() >= 256 {
            return false;
        }
        let Some(text) = item["text"].as_str() else {
            return false;
        };
        if text.len() >= 65536 {
            return false;
        }
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && !crate::jobs::is_exact_non_speech_annotation(trimmed)
            && !crate::jobs::normalized_words(trimmed).is_empty()
        {
            found_speech = true;
        }
    }
    found_speech
}

pub fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.partial",
        path.extension().unwrap_or_default().to_string_lossy()
    ));
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)?;
    Ok(())
}
pub fn repair(path: &Path) -> Result<u64> {
    let partial = path.join("Audio.wav.partial");
    let dest = path.join("Audio.wav");
    if partial.exists() && !dest.exists() {
        let mut f = OpenOptions::new().read(true).write(true).open(&partial)?;
        let mut actual = [0; 44];
        f.read_exact(&mut actual)?;
        let expected = header(0);
        ensure!(
            actual[..4] == expected[..4] && actual[8..40] == expected[8..40],
            "Unrecognized audio format"
        );
        let bytes = f.metadata()?.len().saturating_sub(44) / 4 * 4;
        ensure!(
            bytes > 0 && bytes < u32::MAX as u64 - 36,
            "No complete audio"
        );
        f.set_len(bytes + 44)?;
        f.rewind()?;
        f.write_all(&header(bytes as u32))?;
        f.sync_all()?;
        drop(f);
        fs::rename(partial, &dest)?;
    }
    let mut complete = fs::File::open(dest)?;
    let bytes = complete.metadata()?.len().saturating_sub(44);
    ensure!(bytes > 0 && bytes % 4 == 0 && bytes < u32::MAX as u64 - 36);
    let mut actual = [0; 44];
    complete.read_exact(&mut actual)?;
    ensure!(actual == header(bytes as u32));
    Ok(bytes / 64)
}
pub fn valid_root(path: &Path) -> Result<PathBuf> {
    use std::path::{Component, Prefix};
    // Windows canonicalization prefixes local drives with \\?\. A UNC share also
    // starts with two backslashes, so inspect the drive type rather than the text.
    fn local_drive(path: &Path) -> bool {
        path.is_absolute()
            && matches!(path.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(),Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    ensure!(
        local_drive(path),
        notice("Choose a local folder on this PC.")
    );
    let canonical = path.canonicalize().map_err(|_| {
        notice("Folder unavailable. Reconnect storage or choose a different folder.")
    })?;
    ensure!(canonical.is_dir(), notice("Choose an existing directory."));
    ensure!(
        canonical.parent().is_some()
            && !canonical
                .ancestors()
                .any(|p| p.join(".git").exists() || p.join("src-tauri/Cargo.toml").exists()),
        notice("Choose a folder outside source control and the drive root.")
    );
    ensure!(
        !canonical
            .to_string_lossy()
            .to_lowercase()
            .contains("onedrive")
            && local_drive(&canonical),
        notice("Choose a local folder outside OneDrive and network shares.")
    );
    Ok(canonical)
}

impl Library {
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }
    pub fn bump(&self) {
        self.revision.fetch_add(1, Ordering::Release);
    }
    fn connection(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| notice("The meeting library is unavailable. Restart the app to recover."))
    }
    pub fn recording_folder(&self) -> Result<PathBuf> {
        let root = self.root();
        valid_root(&root)?;
        Ok(root)
    }
    pub fn change_root(&self, path: &Path) -> Result<Value> {
        valid_root(path)?;
        let mut settings = self.settings();
        ensure!(settings.is_object());
        settings["root"] = json!(path);
        atomic(
            &self.home.join("Settings/preferences.json"),
            &serde_json::to_vec(&settings)?,
        )?;
        self.bump();
        Ok(settings)
    }
    pub fn interrupt_recording(&self, id: i64) -> Result<()> {
        self.connection()?.execute("UPDATE meetings SET state='interrupted',progress=0,warning='Recording interrupted. Check storage and reopen the app to recover any audio.' WHERE id=? AND state='recording'",[id])?;
        self.bump();
        Ok(())
    }
    pub fn fail_job(&self, id: i64, reason: &str) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        ensure!(
            tx.execute(
                "UPDATE meetings SET state='failed' WHERE id=? AND state='working'",
                [id]
            )? == 1
        );
        tx.execute(
            "INSERT OR REPLACE INTO job_failures(meeting,reason) VALUES(?,?)",
            params![id, reason],
        )?;
        tx.commit()?;
        self.bump();
        Ok(())
    }
    pub fn open(home: PathBuf) -> Result<Self> {
        for sub in [
            "Recordings",
            "Database",
            "Logs",
            "Settings",
            "Models",
            "Temp",
        ] {
            fs::create_dir_all(home.join(sub))?;
        }
        let mut db = Connection::open(home.join("Database/library.sqlite"))?;
        db.execute_batch("PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;PRAGMA foreign_keys=ON;
 CREATE TABLE IF NOT EXISTS meetings(id INTEGER PRIMARY KEY AUTOINCREMENT,root TEXT NOT NULL,folder TEXT NOT NULL,started TEXT NOT NULL,title TEXT NOT NULL DEFAULT '',duration INTEGER DEFAULT 0,state TEXT DEFAULT 'recording',progress INTEGER DEFAULT 0,warning TEXT DEFAULT '',options TEXT NOT NULL DEFAULT '{}',has_text INTEGER NOT NULL DEFAULT 0,has_speech INTEGER NOT NULL DEFAULT 0,UNIQUE(root,folder));
 CREATE TABLE IF NOT EXISTS versions(id INTEGER PRIMARY KEY,meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE,content TEXT NOT NULL,edited INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS job_failures(meeting INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,reason TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS job_chunks(meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE,done INTEGER NOT NULL,digest BLOB NOT NULL,content TEXT NOT NULL,PRIMARY KEY(meeting,done));
 CREATE TRIGGER IF NOT EXISTS clear_job_chunks AFTER UPDATE OF state ON meetings WHEN NEW.state IN ('ready','archiving','archived','deleting') BEGIN DELETE FROM job_chunks WHERE meeting=NEW.id; END;
 CREATE TRIGGER IF NOT EXISTS clear_job_error AFTER UPDATE OF state ON meetings WHEN NEW.state!='failed' BEGIN DELETE FROM job_failures WHERE meeting=NEW.id; END;
 CREATE VIRTUAL TABLE IF NOT EXISTS searchable USING fts5(body);")?;
        let columns: Vec<String> = db
            .prepare("PRAGMA table_info(meetings)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .filter_map(Result::ok)
            .collect();
        if !columns.iter().any(|col| col == "options") {
            db.execute(
                "ALTER TABLE meetings ADD COLUMN options TEXT NOT NULL DEFAULT '{}'",
                [],
            )?;
        }
        if !columns.iter().any(|col| col == "has_text") {
            db.execute(
                "ALTER TABLE meetings ADD COLUMN has_text INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        let migrated_has_speech = !columns.iter().any(|col| col == "has_speech");
        if migrated_has_speech {
            db.execute(
                "ALTER TABLE meetings ADD COLUMN has_speech INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        {
            let tx = db.transaction()?;
            let candidates: Vec<(i64, String)> = {
                let sql = if migrated_has_speech {
                    "SELECT m.id, (SELECT v.content FROM versions v WHERE v.meeting = m.id ORDER BY v.id DESC LIMIT 1)
                     FROM meetings m
                     WHERE EXISTS(SELECT 1 FROM versions v WHERE v.meeting = m.id)"
                } else {
                    "SELECT m.id, (SELECT v.content FROM versions v WHERE v.meeting = m.id ORDER BY v.id DESC LIMIT 1)
                     FROM meetings m
                     WHERE m.has_text = 0 AND EXISTS(SELECT 1 FROM versions v WHERE v.meeting = m.id)"
                };
                let mut stmt = tx.prepare(sql)?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            for (id, content) in candidates {
                let has_speech: i64 = if serde_json::from_str::<Value>(&content)
                    .ok()
                    .is_some_and(|v| has_speech_text(&v))
                {
                    1
                } else {
                    0
                };
                tx.execute(
                    "UPDATE meetings SET has_text = 1, has_speech = ? WHERE id = ?",
                    params![has_speech, id],
                )?;
            }
            tx.commit()?;
        }
        crate::project_schema::migrate(&mut db)?;
        Ok(Self {
            home,
            db: Mutex::new(db),
            revision: AtomicU64::new(1),
        })
    }
    pub fn settings(&self) -> Value {
        fs::read(self.home.join("Settings/preferences.json"))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(json!({}))
    }
    pub fn root(&self) -> PathBuf {
        self.settings()["root"]
            .as_str()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.join("Recordings"))
    }
    pub fn reserve(&self, time: DateTime<FixedOffset>) -> Result<i64> {
        self.reserve_with_intent(time, &StartOrgIntent::default())
    }
    pub fn reserve_with_intent(
        &self,
        time: DateTime<FixedOffset>,
        intent: &StartOrgIntent,
    ) -> Result<i64> {
        let initial_title = intent.title.as_deref().map(str::trim).unwrap_or("");
        ensure!(initial_title.len() < 512, "Meeting title is too long.");
        let title_locked = !initial_title.is_empty();
        if intent.mode == crate::projects::IntentMode::ExplicitProject {
            let pid = intent
                .project_id
                .ok_or_else(|| anyhow::anyhow!("Select a project before starting."))?;
            let db = self.connection()?;
            crate::projects::ensure_assignable_project(&db, pid)?;
        }
        let root = self.root();
        let base = valid_root(&root)?;
        let date = time.format("%Y-%m-%d").to_string();
        let day = root.join(&date);
        fs::create_dir_all(&day)?;
        ensure!(day.canonicalize()?.parent() == Some(base.as_path()));
        for n in 1..1000 {
            let mut name = time.format("%H-%M-%S").to_string();
            if n > 1 {
                name.push_str(&format!("-{n:02}"))
            }
            let dir = day.join(&name);
            match fs::create_dir(&dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
            let result: Result<i64> = (|| {
                let mut db = self.connection()?;
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                tx.execute(
                    "INSERT INTO meetings(root,folder,started,title) VALUES(?,?,?,?)",
                    params![
                        root.to_string_lossy(),
                        format!("{date}/{name}"),
                        time.to_rfc3339(),
                        initial_title
                    ],
                )?;
                let id = tx.last_insert_rowid();
                crate::projects::insert_reserved_org(&tx, id, time, intent, title_locked)?;
                atomic(
                    &dir.join("Metadata.json"),
                    &serde_json::to_vec_pretty(
                        &json!({"schema":1,"id":id,"started":time,"channels":["Me","Computer audio"],"rate":16000}),
                    )?,
                )?;
                tx.commit()?;
                Ok(id)
            })();
            match result {
                Ok(id) => {
                    self.bump();
                    return Ok(id);
                }
                Err(err) => {
                    let _ = fs::remove_file(dir.join("Metadata.json"));
                    let _ = fs::remove_file(dir.join("Metadata.json.partial"));
                    let _ = fs::remove_dir(&dir);
                    return Err(err);
                }
            }
        }
        anyhow::bail!("Folder limit")
    }
    pub fn save_project(&self, input: &ProjectInput) -> Result<ProjectRecord> {
        let mut db = self.connection()?;
        let record = crate::projects::save_project(&mut db, input)?;
        self.bump();
        Ok(record)
    }
    pub fn list_projects(&self, include_archived: bool) -> Result<Vec<ProjectSummary>> {
        let db = self.connection()?;
        crate::projects::list_projects(&db, include_archived)
    }
    pub fn get_project(&self, id: i64) -> Result<ProjectRecord> {
        let db = self.connection()?;
        crate::projects::get_project(&db, id)
    }
    pub fn archive_project(&self, id: i64) -> Result<()> {
        let mut db = self.connection()?;
        if crate::projects::archive_project(&mut db, id)? {
            self.bump();
        }
        Ok(())
    }
    pub fn restore_project(&self, id: i64) -> Result<()> {
        let mut db = self.connection()?;
        if crate::projects::restore_project(&mut db, id)? {
            self.bump();
        }
        Ok(())
    }
    pub fn project_remove_preview(&self, id: i64) -> Result<ProjectRemovePreview> {
        let db = self.connection()?;
        crate::projects::project_remove_preview(&db, id)
    }
    pub fn project_remove_confirm(&self, id: i64, resolution: RemoveResolution) -> Result<()> {
        let mut db = self.connection()?;
        crate::projects::project_remove_confirm(&mut db, id, resolution)?;
        self.bump();
        Ok(())
    }
    pub fn list_filtered(&self, filter: &SnapshotFilter) -> Result<Vec<Value>> {
        let db = self.connection()?;
        crate::projects::list_filtered(&db, filter)
    }
    pub fn set_manual_locks(
        &self,
        meeting_id: i64,
        project_id: Option<Option<i64>>,
        title: Option<&str>,
        meeting_type: Option<&str>,
        audience: Option<crate::project_schema::Audience>,
    ) -> Result<MeetingOrgSummary> {
        let mut db = self.connection()?;
        let summary = crate::projects::set_manual_locks(
            &mut db,
            meeting_id,
            project_id,
            title,
            meeting_type,
            audience,
        )?;
        self.bump();
        Ok(summary)
    }
    pub fn unlock_org_field(&self, meeting_id: i64, field: &str) -> Result<()> {
        let mut db = self.connection()?;
        crate::projects::unlock_org_field(&mut db, meeting_id, field)?;
        self.bump();
        Ok(())
    }
    pub fn set_confirmed_example(&self, meeting_id: i64, project_id: Option<i64>) -> Result<()> {
        use rusqlite::{OptionalExtension, TransactionBehavior};
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(pid) = project_id {
            let version_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM versions WHERE meeting = ?1 ORDER BY id DESC LIMIT 1",
                    [meeting_id],
                    |r| r.get(0),
                )
                .optional()?;
            let now = chrono::Utc::now().to_rfc3339();
            tx.execute(
                "INSERT INTO confirmed_examples(meeting_id, project_id, transcript_version_id, confirmed_at)
                 VALUES(?1, ?2, ?3, ?4)
                 ON CONFLICT(meeting_id) DO UPDATE SET project_id = excluded.project_id, transcript_version_id = excluded.transcript_version_id, confirmed_at = excluded.confirmed_at",
                params![meeting_id, pid, version_id, now],
            )?;
        } else {
            tx.execute(
                "DELETE FROM confirmed_examples WHERE meeting_id = ?1",
                [meeting_id],
            )?;
        }
        tx.commit()?;
        self.bump();
        Ok(())
    }
    pub fn reset_learning(&self, project_id: Option<i64>) -> Result<usize> {
        let db = self.connection()?;
        let removed = if let Some(pid) = project_id {
            db.execute("DELETE FROM confirmed_examples WHERE project_id = ?1", [pid])?
        } else {
            db.execute("DELETE FROM confirmed_examples", [])?
        };
        self.bump();
        Ok(removed)
    }
    pub fn list_org_history(&self, limit: i64) -> Result<Vec<crate::projects::OrgHistoryRow>> {
        let db = self.connection()?;
        let mut stmt = db.prepare(
            "SELECT id, meeting_id, op_type AS action, confirmed_by, prev_meta_json, next_meta_json, created_at, undone_at
             FROM organization_history ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([limit.clamp(1, 200)], |r| {
                let prev_raw: String = r.get(4)?;
                let next_raw: String = r.get(5)?;
                Ok(crate::projects::OrgHistoryRow {
                    id: r.get(0)?,
                    meeting_id: r.get(1)?,
                    action: r.get(2)?,
                    confirmed_by: r.get(3)?,
                    prev_meta: serde_json::from_str(&prev_raw).unwrap_or(Value::Null),
                    next_meta: serde_json::from_str(&next_raw).unwrap_or(Value::Null),
                    created_at: r.get(6)?,
                    undone_at: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn list_org_quarantine(&self) -> Result<Vec<crate::projects::QuarantineRow>> {
        let db = self.connection()?;
        let mut stmt = db.prepare(
            "SELECT operation_id, meeting_id, phase, root, old_relative_path, new_relative_path, created_at
             FROM movement_journal WHERE phase IN ('prepared', 'moved', 'quarantined') ORDER BY created_at DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(crate::projects::QuarantineRow {
                    operation_id: r.get(0)?,
                    meeting_id: r.get(1)?,
                    phase: r.get(2)?,
                    root: r.get(3)?,
                    old_relative_path: r.get(4)?,
                    new_relative_path: r.get(5)?,
                    created_at: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn list_org_suggestions(&self) -> Result<Vec<crate::projects::OrgSuggestionItem>> {
        let db = self.connection()?;
        let mut stmt = db.prepare(
            "SELECT m.id, m.title, m.started, m.folder,
                    mo.primary_project_id, cp.name, mo.assignment_source,
                    mo.project_locked, mo.title_locked, mo.meeting_type, mo.type_locked,
                    mo.audience, mo.audience_locked, mo.organization_state,
                    mo.layout_version, mo.placement_revision,
                    cr.candidates_json, cr.suggested_title, cr.suggested_type, cr.suggested_audience,
                    cr.evidence_json, cr.outcome,
                    EXISTS(SELECT 1 FROM confirmed_examples ce WHERE ce.meeting_id = m.id)
             FROM meetings m
             JOIN meeting_organization mo ON mo.meeting_id = m.id
             LEFT JOIN projects cp ON cp.id = mo.primary_project_id
             LEFT JOIN classification_results cr ON cr.meeting_id = m.id
             WHERE mo.organization_state IN ('needs_review', 'proposed', 'deferred', 'failed')
             ORDER BY m.started DESC, m.id DESC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let meeting_id: i64 = r.get(0)?;
                let title: String = r.get(1)?;
                let created_at: String = r.get(2)?;
                let folder: String = r.get(3)?;
                let current_project_id: Option<i64> = r.get(4)?;
                let current_project_name: Option<String> = r.get(5)?;
                let assignment_source: String = r.get(6)?;
                let project_locked: i64 = r.get(7)?;
                let title_locked: i64 = r.get(8)?;
                let meeting_type: String = r.get(9)?;
                let type_locked: i64 = r.get(10)?;
                let audience_str: String = r.get(11)?;
                let audience_locked: i64 = r.get(12)?;
                let organization_state: String = r.get(13)?;
                let layout_version: i64 = r.get(14)?;
                let placement_revision: i64 = r.get(15)?;
                let candidates_raw: Option<String> = r.get(16)?;
                let suggested_title: String = r.get::<_, Option<String>>(17)?.unwrap_or_default();
                let suggested_type: String = r.get::<_, Option<String>>(18)?.unwrap_or_default();
                let suggested_aud_raw: Option<String> = r.get(19)?;
                let evidence_raw: Option<String> = r.get(20)?;
                let _outcome: Option<String> = r.get(21)?;
                let confirmed_example: i64 = r.get(22)?;

                let candidates: Value = candidates_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| json!([]));
                let evidence: Value = evidence_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_else(|| json!({}));
                let cand_arr = candidates.as_array();
                let top = cand_arr.and_then(|a| a.first());
                let second = cand_arr.and_then(|a| a.get(1));
                let suggested_project_id = top.and_then(|c| c.get("projectId").and_then(Value::as_i64));
                let suggested_project_name = top
                    .and_then(|c| c.get("projectName").and_then(Value::as_str))
                    .map(str::to_string);
                let confidence = top
                    .and_then(|c| c.get("combined").and_then(Value::as_f64))
                    .unwrap_or(0.0);
                let competing_project_id = second.and_then(|c| c.get("projectId").and_then(Value::as_i64));
                let competing_project_name = second
                    .and_then(|c| c.get("projectName").and_then(Value::as_str))
                    .map(str::to_string);
                let conflict_detected = evidence
                    .get("conflictDetected")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let reason_codes: Vec<String> = evidence
                    .get("reasonCodes")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default();

                let org = MeetingOrgSummary {
                    meeting_id,
                    primary_project_id: current_project_id,
                    primary_project_name: current_project_name.clone(),
                    assignment_source,
                    project_locked: project_locked != 0,
                    title_locked: title_locked != 0,
                    meeting_type,
                    type_locked: type_locked != 0,
                    audience: crate::project_schema::Audience::parse(&audience_str),
                    audience_locked: audience_locked != 0,
                    organization_state: organization_state.clone(),
                    layout_version,
                    placement_revision,
                };
                Ok(crate::projects::OrgSuggestionItem {
                    meeting_id,
                    title,
                    created_at,
                    folder,
                    current_project_id,
                    current_project_name,
                    suggested_project_id,
                    suggested_project_name,
                    competing_project_id,
                    competing_project_name,
                    suggested_type,
                    suggested_title,
                    suggested_audience: suggested_aud_raw
                        .as_deref()
                        .map(crate::project_schema::Audience::parse)
                        .unwrap_or(crate::project_schema::Audience::Unknown),
                    confidence,
                    state: organization_state,
                    conflict_detected,
                    reason_codes,
                    evidence,
                    candidates,
                    confirmed_example: confirmed_example != 0,
                    org,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn dir(&self, id: i64) -> Result<PathBuf> {
        let (root, folder, layout_version): (String, String, i64) = self.connection()?.query_row(
            "SELECT m.root, m.folder, COALESCE(o.layout_version, 0)
             FROM meetings m
             LEFT JOIN meeting_organization o ON o.meeting_id = m.id
             WHERE m.id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let path = PathBuf::from(root);
        let base = valid_root(&path)?;
        match layout_version {
            0 => {
                ensure!(
                    folder.split('/').count() == 2
                        && folder
                            .chars()
                            .all(|c| c.is_ascii_digit() || c == '/' || c == '-')
                );
                // SQLite stores a portable date/time key. Explorer expects native components.
                let (date, time) = folder
                    .split_once('/')
                    .ok_or_else(|| notice("Invalid meeting folder."))?;
                ensure!(!date.is_empty() && !time.is_empty());
                let dir = path.join(date).join(time);
                ensure!(dir.canonicalize()?.parent().and_then(Path::parent) == Some(base.as_path()));
                for name in crate::meeting_paths::MANAGED_MEETING_FILES {
                    if let Ok(metadata) = dir.join(name).symlink_metadata() {
                        ensure!(!metadata.file_type().is_symlink() && metadata.is_file())
                    }
                }
                Ok(dir)
            }
            1 => {
                let (first, second) = crate::meeting_paths::validate_v1_folder_key(&folder)?;
                let dir = path.join(first).join(second);
                crate::meeting_paths::verify_no_reparse_or_escape(&path, &dir)?;
                let manifest = dir.join("Metadata.json");
                if manifest.try_exists()? {
                    let meta: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
                    ensure!(meta["id"] == id, notice("Invalid meeting metadata."));
                }
                Ok(dir)
            }
            _ => anyhow::bail!(notice("Unsupported meeting layout version.")),
        }
    }
    pub fn today_folders(&self) -> Result<Vec<PathBuf>> {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let ids: Vec<i64> = {
            let db = self.connection()?;
            let mut stmt = db.prepare(
                "SELECT id FROM meetings
                 WHERE substr(started, 1, 10) = ?1 AND state != 'deleting'
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map([today], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut seen = std::collections::BTreeSet::new();
        for id in ids {
            if let Ok(dir) = self.dir(id) {
                if let Some(parent) = dir.parent() {
                    if parent.try_exists().unwrap_or(false) {
                        seen.insert(parent.to_path_buf());
                    }
                }
            }
        }
        Ok(seen.into_iter().collect())
    }
    pub fn open_project_folders(&self, project_id: i64) -> Result<Vec<PathBuf>> {
        use rusqlite::OptionalExtension;
        let (folder_key, roots): (String, Vec<String>) = {
            let db = self.connection()?;
            let folder_key: String = db
                .query_row(
                    "SELECT folder_key FROM projects WHERE id = ?1",
                    [project_id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
            let mut stmt = db.prepare(
                "SELECT DISTINCT m.root
                 FROM meeting_organization mo
                 JOIN meetings m ON m.id = mo.meeting_id
                 WHERE mo.primary_project_id = ?1 AND m.state != 'deleting'
                 ORDER BY m.root ASC",
            )?;
            let rows = stmt.query_map([project_id], |r| r.get(0))?;
            (folder_key, rows.collect::<rusqlite::Result<_>>()?)
        };
        let mut out = std::collections::BTreeSet::new();
        for root in roots {
            let root_path = PathBuf::from(&root);
            if valid_root(&root_path).is_err() {
                continue;
            }
            let candidate = root_path.join(&folder_key);
            if let Ok(meta) = candidate.symlink_metadata() {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        if (meta.file_attributes() & 0x0400) != 0 {
                            continue;
                        }
                    }
                    out.insert(candidate);
                }
            }
        }
        Ok(out.into_iter().collect())
    }
    pub fn finish(&self, id: i64, duration: u64, auto: bool) -> Result<()> {
        let file = self.dir(id)?.join("Metadata.json");
        let mut meta: Value = serde_json::from_slice(&fs::read(&file)?)?;
        ensure!(
            meta.is_object() && meta["id"] == id,
            "Invalid meeting metadata"
        );
        meta["durationMs"] = json!(duration);
        atomic(&file, &serde_json::to_vec_pretty(&meta)?)?;
        self.connection()?.execute(
            "UPDATE meetings SET duration=?,state=? WHERE id=?",
            params![
                i64::try_from(duration)?,
                if auto { "queued" } else { "saved" },
                id
            ],
        )?;
        self.bump();
        Ok(())
    }
    pub fn warn(&self, id: i64, msg: &str) -> Result<()> {
        self.connection()?
            .execute("UPDATE meetings SET warning=? WHERE id=?", params![msg, id])?;
        self.bump();
        Ok(())
    }
    pub fn recover(&self) -> Result<()> {
        crate::organization::reconcile_startup(self)?;
        let pending = {
            let db = self.connection()?;
            let mut q = db.prepare(
                "SELECT id,state='archiving' FROM meetings WHERE state IN ('deleting','archiving')",
            )?;
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (id, audio_only) in pending {
            if audio_only {
                let manual = self
                    .job_options(id)
                    .ok()
                    .is_some_and(|o| o["manualArchive"] == true);
                if manual {
                    if self.delete(id, true, false).is_err() {
                        self.warn(
                            id,
                            "Removal incomplete. Check storage access and restart to retry.",
                        )?;
                    }
                    continue;
                }
                let wav_exists = match self.dir(id).and_then(|d| Ok(d.join("Audio.wav").try_exists()?))
                {
                    Ok(exists) => exists,
                    Err(_) => {
                        self.warn(
                            id,
                            "Removal incomplete. Check storage access and restart to retry.",
                        )?;
                        continue;
                    }
                };
                if !wav_exists {
                    self.connection()?.execute(
                        "UPDATE meetings SET state='archived' WHERE id=? AND state='archiving'",
                        [id],
                    )?;
                    continue;
                }
                let verified = {
                    let db = self.connection()?;
                    verified_speech_for_archive(&db, id).unwrap_or(false)
                };
                if verified {
                    if self
                        .delete_inner(id, true, false, SpeechCheck::ArchivingVerified)
                        .is_err()
                    {
                        self.warn(
                            id,
                            "Removal incomplete. Check storage access and restart to retry.",
                        )?;
                    }
                } else {
                    let mut db = self.connection()?;
                    let tx = db.transaction()?;
                    let has_failure: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM job_failures WHERE meeting=?)",
                        [id],
                        |r| r.get(0),
                    )?;
                    let restored_state = if has_failure { "failed" } else { "ready" };
                    tx.execute(
                        "UPDATE meetings SET state=?,has_speech=0,warning=? WHERE id=? AND state='archiving'",
                        params![
                            restored_state,
                            "Protected audio preserved; interrupted automatic removal was cancelled.",
                            id
                        ],
                    )?;
                    tx.commit()?;
                }
            } else if self.delete(id, false, false).is_err() {
                self.warn(
                    id,
                    "Removal incomplete. Check storage access and restart to retry.",
                )?;
            }
        }
        let ids = {
            let db = self.connection()?;
            db.execute(
                "UPDATE meetings SET state='queued',
                 progress=CASE WHEN EXISTS(SELECT 1 FROM job_chunks WHERE meeting=meetings.id)
                            THEN progress ELSE 0 END
                 WHERE state='working'",
                [],
            )?;
            let mut q =
                db.prepare("SELECT id FROM meetings WHERE state IN ('recording','interrupted')")?;
            q.query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in ids {
            if self
                .dir(id)
                .and_then(|p| repair(&p))
                .and_then(|ms| self.finish(id, ms, false))
                .is_ok()
            {
                self.warn(
                    id,
                    "Interrupted recording recovered. Review audio before transcription.",
                )?
            } else {
                self.state(id, "interrupted", 0)?;
                self.warn(
                    id,
                    "Interrupted recording. Reconnect storage or check folder.",
                )?;
            }
        }
        self.bump();
        Ok(())
    }
    pub fn list(&self, query: &str) -> Result<Vec<Value>> {
        self.list_filtered(&SnapshotFilter {
            query: query.to_string(),
            include_archived: true,
            ..Default::default()
        })
    }
    pub fn rename(&self, id: i64, title: &str) -> Result<()> {
        ensure!(title.len() < 512);
        let trimmed = title.trim();
        let locked = i64::from(!trimmed.is_empty());
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE meetings SET title=? WHERE id=?",
            params![trimmed, id],
        )?;
        tx.execute(
            "UPDATE meeting_organization
             SET title_locked=?, placement_revision = placement_revision + 1, updated_at=?
             WHERE meeting_id=?",
            params![locked, chrono::Utc::now().to_rfc3339(), id],
        )?;
        tx.commit()?;
        self.bump();
        Ok(())
    }
    pub fn state(&self, id: i64, state: &str, progress: u64) -> Result<()> {
        self.connection()?.execute(
            "UPDATE meetings SET state=?,progress=? WHERE id=?",
            params![state, i64::try_from(progress)?, id],
        )?;
        self.bump();
        Ok(())
    }
    pub fn job_options(&self, id: i64) -> Result<Value> {
        let raw: String = self.connection()?.query_row(
            "SELECT options FROM meetings WHERE id=?",
            [id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&raw).unwrap_or(json!({})))
    }
    pub fn set_disable_vocab(&self, id: i64, disable: bool) -> Result<()> {
        let mut opts = self.job_options(id)?;
        if !opts.is_object() {
            opts = json!({});
        }
        opts["disableVocab"] = json!(disable);
        self.connection()?.execute(
            "UPDATE meetings SET options=? WHERE id=?",
            params![serde_json::to_string(&opts)?, id],
        )?;
        self.bump();
        Ok(())
    }
    pub fn enqueue(&self, id: i64) -> Result<()> {
        self.enqueue_with_options(id, None)
    }
    pub fn enqueue_with_options(&self, id: i64, disable_vocab: Option<bool>) -> Result<()> {
        ensure!(self.dir(id)?.join("Audio.wav").is_file());
        if let Some(disable) = disable_vocab {
            self.set_disable_vocab(id, disable)?;
        }
        ensure!(self.connection()?.execute("UPDATE meetings SET state='queued',progress=CASE WHEN state='failed' THEN progress ELSE 0 END WHERE id=? AND state IN ('saved','ready','failed')",[id])?==1);
        self.bump();
        Ok(())
    }
    pub fn claim(&self) -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        let claimed = self
            .connection()?
            .query_row(
                "UPDATE meetings SET state='working'
                 WHERE id=(
                     SELECT id FROM meetings
                     WHERE state='queued'
                       AND NOT EXISTS (
                           SELECT 1 FROM movement_journal mj
                           WHERE mj.meeting_id = meetings.id
                             AND mj.phase IN ('prepared','moved','quarantined')
                       )
                     ORDER BY id LIMIT 1
                 )
                 RETURNING id",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if claimed.is_some() {
            self.bump();
        }
        Ok(claimed)
    }
    pub(crate) fn requeue(&self, id: i64) -> Result<()> {
        ensure!(
            self.connection()?.execute(
                "UPDATE meetings SET state='queued' WHERE id=? AND state='working'",
                [id]
            )? == 1
        );
        self.bump();
        Ok(())
    }
    pub(crate) fn chunks(&self, id: i64) -> Result<Vec<JobChunk>> {
        let db = self.connection()?;
        let mut query =
            db.prepare("SELECT done,digest,content FROM job_chunks WHERE meeting=? ORDER BY done")?;
        let rows = query.query_map([id], |row| {
            Ok(JobChunk {
                done: u64::from(row.get::<_, u32>(0)?),
                digest: row.get(1)?,
                content: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn checkpoint(&self, id: i64, len: u64, chunk: Option<JobChunk>) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let done = if let Some(chunk) = chunk {
            tx.execute(
                "INSERT INTO job_chunks(meeting,done,digest,content) VALUES(?,?,?,?)",
                params![id, i64::try_from(chunk.done)?, chunk.digest, chunk.content],
            )?;
            chunk.done
        } else {
            tx.execute("DELETE FROM job_chunks WHERE meeting=?", [id])?;
            0
        };
        ensure!(
            tx.execute(
                "UPDATE meetings SET progress=? WHERE id=? AND state='working'",
                params![i64::try_from(100 * done / len)?, id]
            )? == 1
        );
        tx.commit()?;
        self.bump();
        Ok(())
    }
    pub fn segments(&self, id: i64, original: bool) -> Result<Value> {
        let sql = if original {
            "SELECT content FROM versions WHERE meeting=? ORDER BY id LIMIT 1"
        } else {
            "SELECT content FROM versions WHERE meeting=? ORDER BY id DESC LIMIT 1"
        };
        let text: String = self.connection()?.query_row(sql, [id], |r| r.get(0))?;
        Ok(serde_json::from_str(&text)?)
    }
    pub fn publish(&self, id: i64, lines: &Value, edited: bool) -> Result<()> {
        use rusqlite::OptionalExtension;
        let dir = self.dir(id)?;
        let text = render(lines, false)?;
        let raw = serde_json::to_string_pretty(lines)?;
        ensure!(raw.len() < 32_000_000);
        let has_speech: i64 = if has_speech_text(lines) { 1 } else { 0 };
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        if !edited && has_speech == 0 {
            let latest: Option<String> = tx
                .query_row(
                    "SELECT content FROM versions WHERE meeting=? ORDER BY id DESC LIMIT 1",
                    [id],
                    |r| r.get(0),
                )
                .optional()?;
            if latest
                .and_then(|prev| serde_json::from_str::<Value>(&prev).ok())
                .is_some_and(|prev_val| has_speech_text(&prev_val))
            {
                anyhow::bail!(notice(
                    "Retranscription returned no speech. Kept the existing transcript; check language, model, or audio settings."
                ));
            }
        }
        if edited {
            ensure!(tx.query_row(
                "SELECT state IN ('ready','failed','archived') FROM meetings WHERE id=?",
                [id],
                |r| r.get::<_, bool>(0)
            )?);
        }
        tx.execute(
            "INSERT INTO versions(meeting,content,edited) VALUES(?,?,?)",
            params![id, raw, edited],
        )?;
        tx.execute("DELETE FROM searchable WHERE rowid=?", [id])?;
        tx.execute(
            "INSERT INTO searchable(rowid,body) VALUES(?,?)",
            params![id, text],
        )?;
        tx.execute(
            "UPDATE meetings SET state=CASE WHEN state='archived' THEN 'archived' ELSE 'ready' END,progress=100,has_text=1,has_speech=? WHERE id=?",
            params![has_speech, id],
        )?;
        tx.execute(
            "UPDATE meeting_organization SET placement_revision = placement_revision + 1, updated_at = ? WHERE meeting_id = ?",
            params![chrono::Utc::now().to_rfc3339(), id],
        )?;
        if has_speech == 1 {
            let settings = self.settings();
            let model_key = crate::project_jobs::effective_model_key(&settings);
            if let Some(input_key) = crate::project_jobs::compute_meeting_input_key(
                &tx,
                id,
                &settings,
                &model_key,
                crate::project_jobs::ALGO_VERSION,
            )? {
                let now_iso = chrono::Utc::now()
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
                crate::project_jobs::enqueue_org_job_tx(&tx, id, "classify", &input_key, &now_iso)?;
            }
        }
        atomic(&dir.join("Transcript.json"), raw.as_bytes())?;
        atomic(&dir.join("Transcript.txt"), text.as_bytes())?;
        tx.commit()?;
        self.bump();
        Ok(())
    }
    pub fn delete(&self, id: i64, audio_only: bool, discard: bool) -> Result<()> {
        self.delete_inner(id, audio_only, discard, SpeechCheck::None)
    }
    pub fn delete_auto_retained(&self, id: i64) -> Result<()> {
        self.delete_inner(id, true, false, SpeechCheck::ReadyVerified)
    }
    fn delete_inner(
        &self,
        id: i64,
        audio_only: bool,
        discard: bool,
        speech_check: SpeechCheck,
    ) -> Result<()> {
        let dir = self.dir(id)?;
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        ensure!(
            !crate::organization::has_active_movement_journal(&tx, id)?,
            notice("Meeting has an unresolved or quarantined folder move.")
        );
        let (state, opts_raw): (String, String) =
            tx.query_row("SELECT state,options FROM meetings WHERE id=?", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        match speech_check {
            SpeechCheck::None => {}
            SpeechCheck::ReadyVerified => {
                ensure!(
                    state == "ready" && verified_speech_for_archive(&tx, id)?,
                    notice("Recording protected: no verified speech transcript.")
                );
            }
            SpeechCheck::ArchivingVerified => {
                ensure!(
                    state == "archiving" && verified_speech_for_archive(&tx, id)?,
                    notice("Recording protected: no verified speech transcript.")
                );
            }
        }
        let has_active_move: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM movement_journal WHERE meeting_id = ?1 AND phase IN ('prepared','moved','quarantined'))",
            [id],
            |r| r.get(0),
        )?;
        ensure!(
            !has_active_move,
            "Meeting has an active or quarantined folder move; resolve it before deleting."
        );
        ensure!(state != "working" && (state != "recording" || discard));
        let manifest = dir.join("Metadata.json");
        let owned = manifest.try_exists()?;
        if owned {
            let meta: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
            ensure!(meta["id"] == id);
        } else {
            // The manifest is always the final file removed. Never touch new files without it.
            ensure!(state == "deleting" && !audio_only);
        }
        if audio_only {
            ensure!(state == "ready" || state == "archiving");
            let mut opts: Value = serde_json::from_str(&opts_raw).unwrap_or(json!({}));
            if !opts.is_object() {
                opts = json!({});
            }
            if speech_check == SpeechCheck::None {
                opts["manualArchive"] = json!(true);
                tx.execute(
                    "UPDATE meetings SET state='archiving',options=? WHERE id=?",
                    params![serde_json::to_string(&opts)?, id],
                )?;
            } else {
                tx.execute("UPDATE meetings SET state='archiving' WHERE id=?", [id])?;
            }
            tx.commit()?;
            self.bump();
            let wav = dir.join("Audio.wav");
            if wav.try_exists()? {
                fs::remove_file(wav)?;
            }
            if let Some(map) = opts.as_object_mut() {
                map.remove("manualArchive");
            }
            db.execute(
                "UPDATE meetings SET state='archived',options=? WHERE id=?",
                params![serde_json::to_string(&opts)?, id],
            )?;
            self.bump();
        } else {
            // Commit the user's deletion request before any irreversible filesystem change.
            tx.execute(
                "UPDATE meetings SET state='deleting',title='' WHERE id=?",
                [id],
            )?;
            tx.execute("DELETE FROM searchable WHERE rowid=?", [id])?;
            tx.execute("DELETE FROM versions WHERE meeting=?", [id])?;
            tx.commit()?;
            self.bump();
            if owned {
                for name in [
                    "Audio.wav",
                    "Audio.wav.partial",
                    "Transcript.txt",
                    "Transcript.json",
                    "Transcript.txt.partial",
                    "Transcript.json.partial",
                    "Metadata.json.partial",
                    "Metadata.json",
                ] {
                    let p = dir.join(name);
                    if p.try_exists()? {
                        fs::remove_file(p)?
                    }
                }
            }
            db.execute("DELETE FROM meetings WHERE id=?", [id])?;
            db.execute(
                "DELETE FROM movement_journal WHERE meeting_id=?1 AND phase IN ('committed','rolled_back')",
                [id],
            )?;
            self.bump();
            let _ = fs::remove_dir(dir);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SpeechCheck {
    None,
    ReadyVerified,
    ArchivingVerified,
}

fn verified_speech_for_archive(conn: &Connection, id: i64) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let has_failure: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM job_failures WHERE meeting=?)",
        [id],
        |r| r.get(0),
    )?;
    if has_failure {
        return Ok(false);
    }
    let latest: Option<String> = conn
        .query_row(
            "SELECT content FROM versions WHERE meeting=? ORDER BY id DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(latest
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .is_some_and(|parsed| has_speech_text(&parsed)))
}

pub fn render(lines: &Value, markdown: bool) -> Result<String> {
    let mut out = String::new();
    for item in lines
        .as_array()
        .ok_or(anyhow::anyhow!("Invalid transcript"))?
    {
        let sec = item["ms"]
            .as_u64()
            .ok_or(anyhow::anyhow!("Invalid timestamp"))?
            / 1000;
        let who = item["speaker"].as_str().unwrap_or("");
        let text = item["text"].as_str().unwrap_or("");
        ensure!(!who.trim().is_empty() && who.len() < 256 && text.len() < 65536);
        let entry = format!(
            "[{:02}:{:02}:{:02}] {who}\n{text}\n\n",
            sec / 3600,
            sec / 60 % 60,
            sec % 60
        );
        if markdown {
            for line in entry.lines() {
                out.push_str("    ");
                out.push_str(line);
                out.push('\n')
            }
        } else {
            out.push_str(&entry)
        }
    }
    Ok(out)
}
