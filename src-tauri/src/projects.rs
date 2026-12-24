use crate::project_schema::{Audience, normalize_project_key, validate_project_name};
use anyhow::{Result, bail, ensure};
use chrono::{DateTime, FixedOffset, Utc};
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params, params_from_iter,
    types::Value as SqlValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

const MAX_FOLDER_KEY_UTF16: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermKind {
    Alias,
    TicketPrefix,
    Keyword,
    Person,
    RecurringTitle,
    Vocabulary,
    Exclusion,
    TranscriptionVariant,
}

impl TermKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alias => "alias",
            Self::TicketPrefix => "ticket_prefix",
            Self::Keyword => "keyword",
            Self::Person => "person",
            Self::RecurringTitle => "recurring_title",
            Self::Vocabulary => "vocabulary",
            Self::Exclusion => "exclusion",
            Self::TranscriptionVariant => "transcription_variant",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "alias" => Ok(Self::Alias),
            "ticket_prefix" => Ok(Self::TicketPrefix),
            "keyword" => Ok(Self::Keyword),
            "person" => Ok(Self::Person),
            "recurring_title" => Ok(Self::RecurringTitle),
            "vocabulary" => Ok(Self::Vocabulary),
            "exclusion" => Ok(Self::Exclusion),
            "transcription_variant" => Ok(Self::TranscriptionVariant),
            other => bail!("Unknown term kind: {other}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTermInput {
    pub kind: TermKind,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTerm {
    pub id: i64,
    pub project_id: i64,
    pub kind: TermKind,
    pub value: String,
    pub normalized_value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInput {
    pub id: Option<i64>,
    pub name: String,
    pub description: String,
    pub client: String,
    pub code: String,
    pub color: String,
    pub default_audience: Audience,
    pub terms: Vec<ProjectTermInput>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRecord {
    pub id: i64,
    pub name: String,
    pub normalized_name: String,
    pub folder_key: String,
    pub description: String,
    pub client: String,
    pub code: String,
    pub color: String,
    pub default_audience: Audience,
    pub archived_at: Option<String>,
    pub revision: i64,
    pub created_at: String,
    pub updated_at: String,
    pub terms: Vec<ProjectTerm>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub project: ProjectRecord,
    pub meeting_count: i64,
    pub total_duration_ms: i64,
    pub last_meeting_at: Option<String>,
    pub pending_transcription_count: i64,
    pub needs_review_count: i64,
    pub root_paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRemovePreview {
    pub project_id: i64,
    pub project_name: String,
    pub primary_meeting_count: i64,
    pub secondary_link_count: i64,
    pub confirmed_example_count: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemoveResolution {
    #[default]
    Unassign,
    Reassign(i64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IntentMode {
    #[default]
    Auto,
    ExplicitProject,
    ExplicitUnassigned,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartOrgIntent {
    pub mode: IntentMode,
    pub project_id: Option<i64>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingOrgSummary {
    pub meeting_id: i64,
    pub primary_project_id: Option<i64>,
    pub primary_project_name: Option<String>,
    pub assignment_source: String,
    pub project_locked: bool,
    pub title_locked: bool,
    pub meeting_type: String,
    pub type_locked: bool,
    pub audience: Audience,
    pub audience_locked: bool,
    pub organization_state: String,
    pub layout_version: i64,
    pub placement_revision: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SnapshotFilter {
    pub query: String,
    pub project_id: Option<i64>,
    pub unassigned_only: bool,
    pub review_only: bool,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub meeting_type: Option<String>,
    pub audience: Option<Audience>,
    pub include_archived: bool,
    pub sort: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgSuggestionItem {
    pub meeting_id: i64,
    pub title: String,
    pub created_at: String,
    pub folder: String,
    pub current_project_id: Option<i64>,
    pub current_project_name: Option<String>,
    pub suggested_project_id: Option<i64>,
    pub suggested_project_name: Option<String>,
    pub competing_project_id: Option<i64>,
    pub competing_project_name: Option<String>,
    pub suggested_type: String,
    pub suggested_title: String,
    pub suggested_audience: Audience,
    pub confidence: f64,
    pub state: String,
    pub conflict_detected: bool,
    pub reason_codes: Vec<String>,
    pub evidence: serde_json::Value,
    pub candidates: serde_json::Value,
    pub confirmed_example: bool,
    pub org: MeetingOrgSummary,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrgHistoryRow {
    pub id: i64,
    pub meeting_id: i64,
    pub action: String,
    pub confirmed_by: String,
    pub prev_meta: serde_json::Value,
    pub next_meta: serde_json::Value,
    pub created_at: String,
    pub undone_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineRow {
    pub operation_id: String,
    pub meeting_id: i64,
    pub phase: String,
    pub root: String,
    pub old_relative_path: String,
    pub new_relative_path: String,
    pub created_at: String,
}

fn is_reserved_stem(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let stem = lower
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    matches!(
        stem,
        "unfiled"
            | "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

pub fn derive_folder_key(name: &str) -> String {
    let mut raw = String::with_capacity(name.len());
    let mut prev_sep = false;
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '\u{200B}'..='\u{200F}' | '\u{FEFF}') {
            continue;
        }
        let is_sep = ch.is_whitespace()
            || matches!(
                ch,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '_' | '／' | '＼' | '\u{3000}'
            );
        if is_sep {
            if !prev_sep && !raw.is_empty() {
                raw.push('_');
            }
            prev_sep = true;
        } else {
            raw.push(ch);
            prev_sep = false;
        }
    }
    let trimmed = raw.trim_matches(|c: char| c == '_' || c == '.' || c.is_whitespace());
    let mut bounded = String::new();
    let mut utf16_len = 0usize;
    for ch in trimmed.chars() {
        let width = ch.len_utf16();
        if utf16_len + width > MAX_FOLDER_KEY_UTF16 {
            break;
        }
        bounded.push(ch);
        utf16_len += width;
    }
    let cleaned = bounded.trim_matches(|c: char| c == '_' || c == '.' || c.is_whitespace());
    if cleaned.is_empty() {
        "Project".to_string()
    } else if is_reserved_stem(cleaned) {
        format!("Project_{cleaned}")
    } else {
        cleaned.to_string()
    }
}

fn unique_folder_key(tx: &Transaction<'_>, base: &str, exclude_id: Option<i64>) -> Result<String> {
    let exists = |candidate: &str| -> Result<bool> {
        let taken: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM projects
                WHERE lower(folder_key) = lower(?1) AND (?2 IS NULL OR id != ?2)
            )",
            params![candidate, exclude_id],
            |r| r.get(0),
        )?;
        Ok(taken)
    };
    if !exists(base)? {
        return Ok(base.to_string());
    }
    for idx in 2..10_000 {
        let candidate = format!("{base}_{idx}");
        if !exists(&candidate)? {
            return Ok(candidate);
        }
    }
    bail!("Unable to allocate a unique project folder key.");
}

pub fn deduplicate_terms(terms: &[ProjectTermInput]) -> Vec<(TermKind, String, String)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for term in terms {
        let trimmed = term.value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = normalize_project_key(trimmed);
        if normalized.is_empty() {
            continue;
        }
        if seen.insert((term.kind, normalized.clone())) {
            out.push((term.kind, trimmed.to_string(), normalized));
        }
    }
    out
}

/// Returns ONLY `vocabulary` and `alias` terms for Whisper prompt biasing.
/// Never returns `transcription_variant`, `exclusion`, or other lexical-only terms.
pub fn whisper_hints_for_project(db: &Connection, project_id: i64) -> Result<Vec<String>> {
    let archived_at: Option<String> = db
        .query_row(
            "SELECT archived_at FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
    if archived_at.is_some() {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT value FROM project_terms
         WHERE project_id = ?1 AND kind IN ('vocabulary', 'alias')
         ORDER BY CASE kind WHEN 'vocabulary' THEN 0 ELSE 1 END, id ASC",
    )?;
    let rows = stmt.query_map([project_id], |r| r.get::<_, String>(0))?;
    let mut seen = HashSet::new();
    let mut hints = Vec::new();
    for row in rows {
        let value = row?;
        let trimmed = value.trim();
        let norm = normalize_project_key(trimmed);
        if !norm.is_empty() && seen.insert(norm) {
            hints.push(trimmed.to_string());
        }
    }
    Ok(hints)
}

fn load_terms_for_project(db: &Connection, project_id: i64) -> Result<Vec<ProjectTerm>> {
    let mut stmt = db.prepare(
        "SELECT id, project_id, kind, value, normalized_value
         FROM project_terms WHERE project_id = ?1 ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([project_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut terms = Vec::new();
    for row in rows {
        let (id, pid, kind_raw, value, normalized_value) = row?;
        terms.push(ProjectTerm {
            id,
            project_id: pid,
            kind: TermKind::parse(&kind_raw)?,
            value,
            normalized_value,
        });
    }
    Ok(terms)
}

fn load_all_terms(db: &Connection) -> Result<HashMap<i64, Vec<ProjectTerm>>> {
    let mut stmt = db.prepare(
        "SELECT id, project_id, kind, value, normalized_value
         FROM project_terms ORDER BY project_id ASC, id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut grouped: HashMap<i64, Vec<ProjectTerm>> = HashMap::new();
    for row in rows {
        let (id, project_id, kind_raw, value, normalized_value) = row?;
        grouped.entry(project_id).or_default().push(ProjectTerm {
            id,
            project_id,
            kind: TermKind::parse(&kind_raw)?,
            value,
            normalized_value,
        });
    }
    Ok(grouped)
}

fn project_from_row(r: &rusqlite::Row<'_>, terms: Vec<ProjectTerm>) -> rusqlite::Result<ProjectRecord> {
    let audience_raw: String = r.get(8)?;
    Ok(ProjectRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        normalized_name: r.get(2)?,
        folder_key: r.get(3)?,
        description: r.get(4)?,
        client: r.get(5)?,
        code: r.get(6)?,
        color: r.get(7)?,
        default_audience: Audience::parse(&audience_raw),
        archived_at: r.get(9)?,
        revision: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
        terms,
    })
}

pub(crate) fn get_project(db: &Connection, id: i64) -> Result<ProjectRecord> {
    let terms = load_terms_for_project(db, id)?;
    let project = db
        .query_row(
            "SELECT id, name, normalized_name, folder_key, description, client, code, color,
                    default_audience, archived_at, revision, created_at, updated_at
             FROM projects WHERE id = ?1",
            [id],
            |r| project_from_row(r, terms),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
    Ok(project)
}

pub(crate) fn save_project(db: &mut Connection, input: &ProjectInput) -> Result<ProjectRecord> {
    validate_project_name(&input.name)?;
    let name = input.name.trim();
    let normalized_name = normalize_project_key(name);
    ensure!(!normalized_name.is_empty(), "Project name cannot be empty.");
    let description = input.description.trim();
    let client = input.client.trim();
    let code = input.code.trim();
    let color = input.color.trim();
    let default_audience = input.default_audience.as_str();
    let terms = deduplicate_terms(&input.terms);
    let now = Utc::now().to_rfc3339();

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let project_id = match input.id {
        None => {
            let clash: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE normalized_name = ?1)",
                [normalized_name.as_str()],
                |r| r.get(0),
            )?;
            if clash {
                bail!("A project with that name already exists.");
            }
            let folder_key = unique_folder_key(&tx, &derive_folder_key(name), None)?;
            tx.execute(
                "INSERT INTO projects(
                    name, normalized_name, folder_key, description, client, code, color,
                    default_audience, archived_at, revision, created_at, updated_at
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, 1, ?9, ?9)",
                params![
                    name,
                    normalized_name,
                    folder_key,
                    description,
                    client,
                    code,
                    color,
                    default_audience,
                    now
                ],
            )?;
            tx.last_insert_rowid()
        }
        Some(id) => {
            let existing: (String, String) = tx
                .query_row(
                    "SELECT normalized_name, folder_key FROM projects WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
            let clash: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE normalized_name = ?1 AND id != ?2)",
                params![normalized_name, id],
                |r| r.get(0),
            )?;
            if clash {
                bail!("A project with that name already exists.");
            }
            let folder_key = if existing.0 == normalized_name {
                existing.1
            } else {
                unique_folder_key(&tx, &derive_folder_key(name), Some(id))?
            };
            tx.execute(
                "UPDATE projects
                 SET name = ?1, normalized_name = ?2, folder_key = ?3, description = ?4,
                     client = ?5, code = ?6, color = ?7, default_audience = ?8,
                     revision = revision + 1, updated_at = ?9
                 WHERE id = ?10",
                params![
                    name,
                    normalized_name,
                    folder_key,
                    description,
                    client,
                    code,
                    color,
                    default_audience,
                    now,
                    id
                ],
            )?;
            tx.execute("DELETE FROM project_terms WHERE project_id = ?1", [id])?;
            id
        }
    };

    for (kind, value, normalized_value) in terms {
        tx.execute(
            "INSERT INTO project_terms(project_id, kind, value, normalized_value)
             VALUES(?1, ?2, ?3, ?4)",
            params![project_id, kind.as_str(), value, normalized_value],
        )?;
    }

    let record = get_project(&tx, project_id)?;
    tx.commit()?;
    Ok(record)
}

#[derive(Default)]
struct ProjectAggregate {
    meeting_count: i64,
    total_duration_ms: i64,
    last_meeting_at: Option<String>,
    pending_transcription_count: i64,
    needs_review_count: i64,
    roots: BTreeSet<String>,
}

pub(crate) fn list_projects(
    db: &Connection,
    include_archived: bool,
) -> Result<Vec<ProjectSummary>> {
    let mut terms_by_project = load_all_terms(db)?;
    let mut stats: HashMap<i64, ProjectAggregate> = HashMap::new();
    {
        let mut stmt = db.prepare(
            "SELECT mo.primary_project_id, m.duration, m.started, m.state, mo.organization_state, m.root
             FROM meeting_organization mo
             JOIN meetings m ON m.id = mo.meeting_id
             JOIN projects p ON p.id = mo.primary_project_id
             WHERE (?1 OR p.archived_at IS NULL)
             ORDER BY mo.primary_project_id ASC, julianday(m.started) DESC, m.id DESC",
        )?;
        let rows = stmt.query_map([include_archived], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (project_id, duration, started, state, org_state, root) = row?;
            let entry = stats.entry(project_id).or_default();
            entry.meeting_count += 1;
            entry.total_duration_ms += duration.max(0);
            if entry.last_meeting_at.is_none() {
                entry.last_meeting_at = Some(started);
            }
            if matches!(state.as_str(), "queued" | "working") {
                entry.pending_transcription_count += 1;
            }
            if matches!(org_state.as_str(), "needs_review" | "proposed") {
                entry.needs_review_count += 1;
            }
            if !root.is_empty() {
                entry.roots.insert(root);
            }
        }
    }

    let mut stmt = db.prepare(
        "SELECT id, name, normalized_name, folder_key, description, client, code, color,
                default_audience, archived_at, revision, created_at, updated_at
         FROM projects
         WHERE (?1 OR archived_at IS NULL)
         ORDER BY lower(name) ASC, id ASC",
    )?;
    let rows = stmt.query_map([include_archived], |r| {
        let id: i64 = r.get(0)?;
        let terms = terms_by_project.remove(&id).unwrap_or_default();
        project_from_row(r, terms)
    })?;
    let mut summaries = Vec::new();
    for row in rows {
        let project = row?;
        let agg = stats.remove(&project.id).unwrap_or_default();
        summaries.push(ProjectSummary {
            project,
            meeting_count: agg.meeting_count,
            total_duration_ms: agg.total_duration_ms,
            last_meeting_at: agg.last_meeting_at,
            pending_transcription_count: agg.pending_transcription_count,
            needs_review_count: agg.needs_review_count,
            root_paths: agg.roots.into_iter().collect(),
        });
    }
    Ok(summaries)
}

pub(crate) fn archive_project(db: &mut Connection, id: i64) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let archived_at: Option<String> = tx
        .query_row("SELECT archived_at FROM projects WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
    if archived_at.is_some() {
        return Ok(false);
    }
    let active_moves: i64 = tx.query_row(
        "SELECT COUNT(*) FROM movement_journal
         WHERE phase IN ('prepared','moved','quarantined')
           AND (json_extract(next_meta_json, '$.projectId') = ?1
                OR json_extract(prev_meta_json, '$.projectId') = ?1)",
        [id],
        |r| r.get(0),
    )?;
    ensure!(
        active_moves == 0,
        "Cannot archive project while an active or quarantined folder move references it."
    );
    let now = Utc::now().to_rfc3339();
    tx.execute(
        "UPDATE projects SET archived_at = ?1, revision = revision + 1, updated_at = ?1 WHERE id = ?2",
        params![now, id],
    )?;
    tx.commit()?;
    Ok(true)
}

pub(crate) fn restore_project(db: &mut Connection, id: i64) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let archived_at: Option<String> = tx
        .query_row("SELECT archived_at FROM projects WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
    if archived_at.is_none() {
        return Ok(false);
    }
    let now = Utc::now().to_rfc3339();
    tx.execute(
        "UPDATE projects SET archived_at = NULL, revision = revision + 1, updated_at = ?1 WHERE id = ?2",
        params![now, id],
    )?;
    tx.commit()?;
    Ok(true)
}

pub(crate) fn project_remove_preview(db: &Connection, id: i64) -> Result<ProjectRemovePreview> {
    let project_name: String = db
        .query_row("SELECT name FROM projects WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
    let primary_meeting_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM meeting_organization WHERE primary_project_id = ?1",
        [id],
        |r| r.get(0),
    )?;
    let secondary_link_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM meeting_project_links WHERE project_id = ?1",
        [id],
        |r| r.get(0),
    )?;
    let confirmed_example_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM confirmed_examples WHERE project_id = ?1",
        [id],
        |r| r.get(0),
    )?;
    Ok(ProjectRemovePreview {
        project_id: id,
        project_name,
        primary_meeting_count,
        secondary_link_count,
        confirmed_example_count,
    })
}

pub(crate) fn ensure_assignable_project(db: &Connection, project_id: i64) -> Result<()> {
    let archived_at: Option<String> = db
        .query_row(
            "SELECT archived_at FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Project not found."))?;
    ensure!(
        archived_at.is_none(),
        "Archived projects cannot receive new assignments. Restore the project first."
    );
    Ok(())
}

pub(crate) fn project_remove_confirm(
    db: &mut Connection,
    id: i64,
    resolution: RemoveResolution,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
        [id],
        |r| r.get(0),
    )?;
    ensure!(exists, "Project not found.");

    match resolution {
        RemoveResolution::Unassign => {
            tx.execute(
                "UPDATE meeting_organization
                 SET primary_project_id = NULL, assignment_source = 'unassigned', project_locked = 0,
                     placement_revision = placement_revision + 1, updated_at = ?1
                 WHERE primary_project_id = ?2",
                params![now, id],
            )?;
            tx.execute(
                "DELETE FROM meeting_project_links WHERE project_id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM confirmed_examples WHERE project_id = ?1", [id])?;
        }
        RemoveResolution::Reassign(target_id) => {
            ensure!(target_id != id, "Cannot reassign a project to itself.");
            ensure_assignable_project(&tx, target_id)?;
            tx.execute(
                "UPDATE meeting_organization
                 SET primary_project_id = ?1, assignment_source = 'manual', project_locked = 1,
                     placement_revision = placement_revision + 1, updated_at = ?2
                 WHERE primary_project_id = ?3",
                params![target_id, now, id],
            )?;
            tx.execute(
                "DELETE FROM meeting_project_links
                 WHERE project_id = ?1 AND meeting_id IN (
                     SELECT meeting_id FROM meeting_project_links WHERE project_id = ?2
                 )",
                params![id, target_id],
            )?;
            tx.execute(
                "UPDATE meeting_project_links SET project_id = ?1 WHERE project_id = ?2",
                params![target_id, id],
            )?;
            tx.execute(
                "UPDATE confirmed_examples SET project_id = ?1 WHERE project_id = ?2",
                params![target_id, id],
            )?;
        }
    }

    tx.execute("DELETE FROM projects WHERE id = ?1", [id])?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn insert_reserved_org(
    tx: &Transaction<'_>,
    meeting_id: i64,
    time: DateTime<FixedOffset>,
    intent: &StartOrgIntent,
    title_locked: bool,
) -> Result<()> {
    let (primary_project_id, assignment_source, project_locked) = match intent.mode {
        IntentMode::Auto => (None, "unassigned", 0i64),
        IntentMode::ExplicitProject => {
            let pid = intent
                .project_id
                .ok_or_else(|| anyhow::anyhow!("Select a project before starting."))?;
            ensure_assignable_project(tx, pid)?;
            (Some(pid), "manual", 1i64)
        }
        IntentMode::ExplicitUnassigned => (None, "unassigned", 1i64),
    };
    tx.execute(
        "INSERT INTO meeting_organization(
            meeting_id, primary_project_id, assignment_source, project_locked, title_locked,
            meeting_type, type_locked, audience, audience_locked, organization_state,
            layout_version, placement_revision, updated_at
         ) VALUES(?1, ?2, ?3, ?4, ?5, '', 0, 'Unknown', 0, 'pending', 0, 1, ?6)",
        params![
            meeting_id,
            primary_project_id,
            assignment_source,
            project_locked,
            i64::from(title_locked),
            time.to_rfc3339()
        ],
    )?;
    Ok(())
}

fn is_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

pub(crate) fn list_filtered(db: &Connection, filter: &SnapshotFilter) -> Result<Vec<Value>> {
    let query = filter.query.trim();
    ensure!(query.len() <= 512);
    let order_by = match filter.sort.trim().to_ascii_lowercase().as_str() {
        "" | "newest" => "julianday(m.started) DESC, m.id DESC",
        "oldest" => "julianday(m.started) ASC, m.id ASC",
        "duration" => "m.duration DESC, m.id DESC",
        other => bail!("Unsupported sort order: {other}"),
    };

    let mut clauses: Vec<String> = Vec::new();
    let mut args: Vec<SqlValue> = Vec::new();

    if !query.is_empty() {
        let pattern = format!("\"{}\"", query.replace('"', "\"\""));
        clauses.push(
            "(instr(lower(m.title), lower(?)) OR m.id IN (SELECT rowid FROM searchable WHERE searchable MATCH ?))"
                .to_string(),
        );
        args.push(SqlValue::Text(query.to_string()));
        args.push(SqlValue::Text(pattern));
    }
    if let Some(pid) = filter.project_id {
        clauses.push(
            "(mo.primary_project_id = ? OR EXISTS (SELECT 1 FROM meeting_project_links mpl JOIN projects p2 ON p2.id = mpl.project_id WHERE mpl.meeting_id = m.id AND mpl.project_id = ? AND (? OR p2.archived_at IS NULL)))"
                .to_string(),
        );
        args.push(SqlValue::Integer(pid));
        args.push(SqlValue::Integer(pid));
        args.push(SqlValue::Integer(i64::from(filter.include_archived)));
    }
    if filter.unassigned_only {
        clauses.push("mo.primary_project_id IS NULL".to_string());
    }
    if filter.review_only {
        clauses.push("mo.organization_state IN ('needs_review', 'proposed')".to_string());
    }
    if !filter.include_archived {
        clauses.push("(p.id IS NULL OR p.archived_at IS NULL)".to_string());
    }
    if let Some(from) = filter.date_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if is_iso_date(from) {
            clauses.push("substr(m.started, 1, 10) >= ?".to_string());
        } else {
            clauses.push("julianday(m.started) >= julianday(?)".to_string());
        }
        args.push(SqlValue::Text(from.to_string()));
    }
    if let Some(to) = filter.date_to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if is_iso_date(to) {
            clauses.push("substr(m.started, 1, 10) <= ?".to_string());
        } else {
            clauses.push("julianday(m.started) <= julianday(?)".to_string());
        }
        args.push(SqlValue::Text(to.to_string()));
    }
    if let Some(mt) = filter
        .meeting_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        clauses.push("lower(COALESCE(mo.meeting_type, '')) = lower(?)".to_string());
        args.push(SqlValue::Text(mt.to_string()));
    }
    if let Some(aud) = filter.audience {
        clauses.push("COALESCE(mo.audience, 'Unknown') = ?".to_string());
        args.push(SqlValue::Text(aud.as_str().to_string()));
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    let sql = format!(
        "SELECT m.id, m.started, m.title, m.duration, m.state, m.progress, m.warning,
                m.has_text,
                coalesce((SELECT reason FROM job_failures WHERE meeting = m.id), ''),
                coalesce((SELECT max(done) / 64 FROM job_chunks WHERE meeting = m.id), 0),
                m.has_speech,
                m.options,
                mo.primary_project_id,
                p.name,
                COALESCE(mo.assignment_source, 'unassigned'),
                COALESCE(mo.project_locked, 0),
                COALESCE(mo.title_locked, CASE WHEN trim(m.title) != '' THEN 1 ELSE 0 END),
                COALESCE(mo.meeting_type, ''),
                COALESCE(mo.type_locked, 0),
                COALESCE(mo.audience, 'Unknown'),
                COALESCE(mo.audience_locked, 0),
                COALESCE(mo.organization_state, 'complete'),
                COALESCE(mo.layout_version, 0),
                COALESCE(mo.placement_revision, 1)
         FROM meetings m
         LEFT JOIN meeting_organization mo ON mo.meeting_id = m.id
         LEFT JOIN projects p ON p.id = mo.primary_project_id{where_sql}
         ORDER BY {order_by}"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(args.iter()), |r| {
        let id: i64 = r.get(0)?;
        let opts: Value = serde_json::from_str(&r.get::<_, String>(11)?).unwrap_or(json!({}));
        let audience_raw: String = r.get(19)?;
        let org = MeetingOrgSummary {
            meeting_id: id,
            primary_project_id: r.get(12)?,
            primary_project_name: r.get(13)?,
            assignment_source: r.get(14)?,
            project_locked: r.get::<_, i64>(15)? != 0,
            title_locked: r.get::<_, i64>(16)? != 0,
            meeting_type: r.get(17)?,
            type_locked: r.get::<_, i64>(18)? != 0,
            audience: Audience::parse(&audience_raw),
            audience_locked: r.get::<_, i64>(20)? != 0,
            organization_state: r.get(21)?,
            layout_version: r.get(22)?,
            placement_revision: r.get(23)?,
        };
        Ok(json!({
            "id": id,
            "started": r.get::<_, String>(1)?,
            "title": r.get::<_, String>(2)?,
            "duration": r.get::<_, i64>(3)?,
            "state": r.get::<_, String>(4)?,
            "progress": r.get::<_, i32>(5)?,
            "warning": r.get::<_, String>(6)?,
            "text": r.get::<_, i64>(7)? != 0,
            "failure": r.get::<_, String>(8)?,
            "processedMs": r.get::<_, i64>(9)?,
            "hasSpeech": r.get::<_, i64>(10)? != 0,
            "disableVocab": opts["disableVocab"] == true,
            "org": org
        }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn load_org_summary(db: &Connection, meeting_id: i64) -> Result<MeetingOrgSummary> {
    let summary = db
        .query_row(
            "SELECT mo.meeting_id, mo.primary_project_id, p.name, mo.assignment_source,
                    mo.project_locked, mo.title_locked, mo.meeting_type, mo.type_locked,
                    mo.audience, mo.audience_locked, mo.organization_state,
                    mo.layout_version, mo.placement_revision
             FROM meeting_organization mo
             LEFT JOIN projects p ON p.id = mo.primary_project_id
             WHERE mo.meeting_id = ?1",
            [meeting_id],
            |r| {
                let audience_raw: String = r.get(8)?;
                Ok(MeetingOrgSummary {
                    meeting_id: r.get(0)?,
                    primary_project_id: r.get(1)?,
                    primary_project_name: r.get(2)?,
                    assignment_source: r.get(3)?,
                    project_locked: r.get::<_, i64>(4)? != 0,
                    title_locked: r.get::<_, i64>(5)? != 0,
                    meeting_type: r.get(6)?,
                    type_locked: r.get::<_, i64>(7)? != 0,
                    audience: Audience::parse(&audience_raw),
                    audience_locked: r.get::<_, i64>(9)? != 0,
                    organization_state: r.get(10)?,
                    layout_version: r.get(11)?,
                    placement_revision: r.get(12)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Meeting organization record not found."))?;
    Ok(summary)
}

pub(crate) fn set_manual_locks(
    db: &mut Connection,
    meeting_id: i64,
    project_id: Option<Option<i64>>,
    title: Option<&str>,
    meeting_type: Option<&str>,
    audience: Option<Audience>,
) -> Result<MeetingOrgSummary> {
    let now = Utc::now().to_rfc3339();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (started, existing_title): (String, String) = tx
        .query_row(
            "SELECT started, title FROM meetings WHERE id = ?1",
            [meeting_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| anyhow::anyhow!("Meeting not found."))?;
    tx.execute(
        "INSERT OR IGNORE INTO meeting_organization(
            meeting_id, primary_project_id, assignment_source, project_locked, title_locked,
            meeting_type, type_locked, audience, audience_locked, organization_state,
            layout_version, placement_revision, updated_at
         ) VALUES(?1, NULL, 'unassigned', 0, ?2, '', 0, 'Unknown', 0, 'complete', 0, 1, ?3)",
        params![meeting_id, i64::from(!existing_title.trim().is_empty()), started],
    )?;

    if let Some(proj) = project_id {
        match proj {
            Some(pid) => {
                ensure_assignable_project(&tx, pid)?;
                tx.execute(
                    "UPDATE meeting_organization
                     SET primary_project_id = ?1, assignment_source = 'manual', project_locked = 1,
                         placement_revision = placement_revision + 1, updated_at = ?2
                     WHERE meeting_id = ?3",
                    params![pid, now, meeting_id],
                )?;
            }
            None => {
                tx.execute(
                    "UPDATE meeting_organization
                     SET primary_project_id = NULL, assignment_source = 'unassigned', project_locked = 1,
                         placement_revision = placement_revision + 1, updated_at = ?1
                     WHERE meeting_id = ?2",
                    params![now, meeting_id],
                )?;
            }
        }
    }
    if let Some(raw_title) = title {
        ensure!(raw_title.len() < 512, "Meeting title is too long.");
        let trimmed = raw_title.trim();
        tx.execute(
            "UPDATE meetings SET title = ?1 WHERE id = ?2",
            params![trimmed, meeting_id],
        )?;
        tx.execute(
            "UPDATE meeting_organization SET title_locked = ?1, updated_at = ?2 WHERE meeting_id = ?3",
            params![i64::from(!trimmed.is_empty()), now, meeting_id],
        )?;
    }
    if let Some(raw_type) = meeting_type {
        let trimmed = raw_type.trim();
        tx.execute(
            "UPDATE meeting_organization
             SET meeting_type = ?1, type_locked = ?2, updated_at = ?3
             WHERE meeting_id = ?4",
            params![trimmed, i64::from(!trimmed.is_empty()), now, meeting_id],
        )?;
    }
    if let Some(aud) = audience {
        tx.execute(
            "UPDATE meeting_organization
             SET audience = ?1, audience_locked = 1, updated_at = ?2
             WHERE meeting_id = ?3",
            params![aud.as_str(), now, meeting_id],
        )?;
    }

    let summary = load_org_summary(&tx, meeting_id)?;
    tx.commit()?;
    Ok(summary)
}

pub(crate) fn unlock_org_field(db: &mut Connection, meeting_id: i64, field: &str) -> Result<()> {
    let column = match field {
        "project" => "project_locked",
        "title" => "title_locked",
        "type" => "type_locked",
        "audience" => "audience_locked",
        other => bail!("Unknown organization field: {other}"),
    };
    let now = Utc::now().to_rfc3339();
    let sql = format!(
        "UPDATE meeting_organization SET {column} = 0, updated_at = ?1 WHERE meeting_id = ?2"
    );
    let updated = db.execute(&sql, params![now, meeting_id])?;
    ensure!(updated == 1, "Meeting organization record not found.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Library;

    fn sample_input(name: &str, terms: Vec<ProjectTermInput>) -> ProjectInput {
        ProjectInput {
            id: None,
            name: name.to_string(),
            description: "Core delivery workstream".to_string(),
            client: "Acme".to_string(),
            code: "PHX".to_string(),
            color: "#3b82f6".to_string(),
            default_audience: Audience::External,
            terms,
        }
    }

    #[test]
    fn term_kind_roundtrips_and_rejects_unknown() {
        for (kind, text) in [
            (TermKind::Alias, "alias"),
            (TermKind::TicketPrefix, "ticket_prefix"),
            (TermKind::Keyword, "keyword"),
            (TermKind::Person, "person"),
            (TermKind::RecurringTitle, "recurring_title"),
            (TermKind::Vocabulary, "vocabulary"),
            (TermKind::Exclusion, "exclusion"),
            (TermKind::TranscriptionVariant, "transcription_variant"),
        ] {
            assert_eq!(kind.as_str(), text);
            assert_eq!(TermKind::parse(text).unwrap(), kind);
            let encoded = serde_json::to_string(&kind).unwrap();
            assert_eq!(encoded, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<TermKind>(&encoded).unwrap(), kind);
        }
        assert!(TermKind::parse("bogus").is_err());
    }

    #[test]
    fn folder_key_and_term_deduplication_are_safe() {
        assert_eq!(derive_folder_key("Phoenix Cloud"), "Phoenix_Cloud");
        assert_eq!(derive_folder_key("  Client: A*B?  "), "Client_A_B");
        assert_eq!(derive_folder_key("परियोजना 2026"), "परियोजना_2026");

        let deduped = deduplicate_terms(&[
            ProjectTermInput {
                kind: TermKind::Vocabulary,
                value: "  Databricks  ".into(),
            },
            ProjectTermInput {
                kind: TermKind::Vocabulary,
                value: "databricks".into(),
            },
            ProjectTermInput {
                kind: TermKind::Alias,
                value: "Databricks".into(),
            },
            ProjectTermInput {
                kind: TermKind::Keyword,
                value: "   ".into(),
            },
            ProjectTermInput {
                kind: TermKind::TicketPrefix,
                value: "PHX-".into(),
            },
            ProjectTermInput {
                kind: TermKind::TicketPrefix,
                value: " phx- ".into(),
            },
        ]);
        assert_eq!(deduped.len(), 3);
        assert_eq!(deduped[0].0, TermKind::Vocabulary);
        assert_eq!(deduped[0].1, "Databricks");
        assert_eq!(deduped[0].2, "databricks");
        assert_eq!(deduped[1].0, TermKind::Alias);
        assert_eq!(deduped[2].0, TermKind::TicketPrefix);
    }

    #[test]
    fn save_project_rejects_unfiled_and_normalized_collisions_and_dedups_terms() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();

        assert!(lib.save_project(&sample_input("Unfiled", vec![])).is_err());
        assert!(
            lib.save_project(&sample_input("  UNFILED ", vec![]))
                .is_err()
        );

        let created = lib
            .save_project(&sample_input(
                "Phoenix",
                vec![
                    ProjectTermInput {
                        kind: TermKind::Vocabulary,
                        value: "Kubernetes".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Vocabulary,
                        value: "  kubernetes ".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Alias,
                        value: "PHX".into(),
                    },
                ],
            ))
            .unwrap();
        assert_eq!(created.revision, 1);
        assert_eq!(created.normalized_name, "phoenix");
        assert_eq!(created.terms.len(), 2);

        for clash in ["phoenix", " phoenix ", "  PHOENIX", "Ｐｈｏｅｎｉｘ"] {
            let err = lib.save_project(&sample_input(clash, vec![])).unwrap_err();
            assert!(
                err.to_string().to_lowercase().contains("exists"),
                "expected collision error for {clash:?}, got {err}"
            );
        }

        let mut edit = sample_input("Phoenix Platform", vec![]);
        edit.id = Some(created.id);
        edit.description = "Updated description".into();
        let updated = lib.save_project(&edit).unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.revision, 2);
        assert_eq!(updated.name, "Phoenix Platform");
        assert_eq!(updated.folder_key, "Phoenix_Platform");
        assert!(updated.terms.is_empty());
    }

    #[test]
    fn whisper_hints_include_only_vocabulary_and_alias_terms() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let project = lib
            .save_project(&sample_input(
                "Phoenix",
                vec![
                    ProjectTermInput {
                        kind: TermKind::Vocabulary,
                        value: "Azure".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Alias,
                        value: "Project PHX".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Vocabulary,
                        value: "azure".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::TranscriptionVariant,
                        value: "Feenix".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Exclusion,
                        value: "Phoenix Arizona".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Keyword,
                        value: "migration".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::Person,
                        value: "Ravi".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::TicketPrefix,
                        value: "PHX-".into(),
                    },
                    ProjectTermInput {
                        kind: TermKind::RecurringTitle,
                        value: "Weekly Sync".into(),
                    },
                ],
            ))
            .unwrap();

        let conn = lib.db.lock().unwrap();
        let hints = whisper_hints_for_project(&conn, project.id).unwrap();
        assert_eq!(hints, vec!["Azure", "Project PHX"]);
        drop(conn);

        lib.archive_project(project.id).unwrap();
        let conn = lib.db.lock().unwrap();
        let archived_hints = whisper_hints_for_project(&conn, project.id).unwrap();
        assert!(archived_hints.is_empty());
        assert!(whisper_hints_for_project(&conn, 999_999).is_err());
    }

    #[test]
    fn archive_and_restore_preserve_browsing_while_hiding_from_active() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let p = lib.save_project(&sample_input("Phoenix", vec![])).unwrap();
        let t = chrono::DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap();
        let m = lib
            .reserve_with_intent(
                t,
                &StartOrgIntent {
                    mode: IntentMode::ExplicitProject,
                    project_id: Some(p.id),
                    title: Some("Kickoff".into()),
                },
            )
            .unwrap();
        lib.finish(m, 30_000, false).unwrap();

        lib.archive_project(p.id).unwrap();
        assert!(lib.get_project(p.id).unwrap().archived_at.is_some());
        assert_eq!(lib.get_project(p.id).unwrap().revision, 2);
        assert!(lib.list_projects(false).unwrap().is_empty());

        let all = lib.list_projects(true).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].meeting_count, 1);
        assert_eq!(all[0].total_duration_ms, 30_000);

        assert!(
            lib.reserve_with_intent(
                t + chrono::Duration::minutes(10),
                &StartOrgIntent {
                    mode: IntentMode::ExplicitProject,
                    project_id: Some(p.id),
                    title: None,
                },
            )
            .is_err()
        );

        lib.restore_project(p.id).unwrap();
        assert!(lib.get_project(p.id).unwrap().archived_at.is_none());
        assert_eq!(lib.get_project(p.id).unwrap().revision, 3);
        assert_eq!(lib.list_projects(false).unwrap().len(), 1);
    }

    #[test]
    fn remove_preview_and_confirm_handle_unassign_and_overlapping_reassign() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let a = lib.save_project(&sample_input("Alpha", vec![])).unwrap();
        let b = lib.save_project(&sample_input("Beta", vec![])).unwrap();
        let c = lib.save_project(&sample_input("Gamma", vec![])).unwrap();
        let t = chrono::DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap();

        let m1 = lib
            .reserve_with_intent(
                t,
                &StartOrgIntent {
                    mode: IntentMode::ExplicitProject,
                    project_id: Some(a.id),
                    title: None,
                },
            )
            .unwrap();
        let m2 = lib
            .reserve_with_intent(t + chrono::Duration::minutes(5), &StartOrgIntent::default())
            .unwrap();
        {
            let conn = lib.db.lock().unwrap();
            conn.execute(
                "INSERT INTO meeting_project_links(meeting_id, project_id, confirmed_at) VALUES(?1, ?2, ?3)",
                rusqlite::params![m2, a.id, "2026-12-24T09:05:00Z"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO meeting_project_links(meeting_id, project_id, confirmed_at) VALUES(?1, ?2, ?3)",
                rusqlite::params![m2, b.id, "2026-12-24T09:05:00Z"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO confirmed_examples(meeting_id, project_id, transcript_version_id, confirmed_at) VALUES(?1, ?2, NULL, ?3)",
                rusqlite::params![m1, a.id, "2026-12-24T09:06:00Z"],
            )
            .unwrap();
        }

        let preview = lib.project_remove_preview(a.id).unwrap();
        assert_eq!(preview.primary_meeting_count, 1);
        assert_eq!(preview.secondary_link_count, 1);
        assert_eq!(preview.confirmed_example_count, 1);

        assert!(
            lib.project_remove_confirm(a.id, RemoveResolution::Reassign(a.id))
                .is_err()
        );
        lib.project_remove_confirm(a.id, RemoveResolution::Reassign(b.id))
            .unwrap();
        assert!(lib.get_project(a.id).is_err());

        let m1_row = lib
            .list_filtered(&SnapshotFilter::default())
            .unwrap()
            .into_iter()
            .find(|r| r["id"] == m1)
            .unwrap();
        assert_eq!(m1_row["org"]["primaryProjectId"], b.id);
        assert_eq!(m1_row["org"]["assignmentSource"], "manual");
        assert_eq!(m1_row["org"]["placementRevision"], 2);

        let beta_preview = lib.project_remove_preview(b.id).unwrap();
        assert_eq!(beta_preview.primary_meeting_count, 1);
        assert_eq!(beta_preview.secondary_link_count, 1);
        assert_eq!(beta_preview.confirmed_example_count, 1);

        lib.project_remove_confirm(b.id, RemoveResolution::Unassign)
            .unwrap();
        assert!(lib.get_project(b.id).is_err());
        let m1_after = lib
            .list_filtered(&SnapshotFilter::default())
            .unwrap()
            .into_iter()
            .find(|r| r["id"] == m1)
            .unwrap();
        assert!(m1_after["org"]["primaryProjectId"].is_null());
        assert_eq!(m1_after["org"]["assignmentSource"], "unassigned");
        assert_eq!(m1_after["org"]["projectLocked"], false);
        assert_eq!(lib.project_remove_preview(c.id).unwrap().primary_meeting_count, 0);
    }

    #[test]
    fn independent_locks_and_filtered_snapshot_queries() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path().into()).unwrap();
        let phoenix = lib.save_project(&sample_input("Phoenix", vec![])).unwrap();
        let atlas = lib.save_project(&sample_input("Atlas", vec![])).unwrap();
        let t1 = chrono::DateTime::parse_from_rfc3339("2026-12-20T09:00:00+00:00").unwrap();
        let t2 = chrono::DateTime::parse_from_rfc3339("2026-12-24T09:00:00+00:00").unwrap();

        let m1 = lib
            .reserve_with_intent(
                t1,
                &StartOrgIntent {
                    mode: IntentMode::ExplicitProject,
                    project_id: Some(phoenix.id),
                    title: Some("Alpha Sync".into()),
                },
            )
            .unwrap();
        lib.finish(m1, 60_000, false).unwrap();

        let m2 = lib
            .reserve_with_intent(
                t2,
                &StartOrgIntent {
                    mode: IntentMode::ExplicitUnassigned,
                    project_id: None,
                    title: None,
                },
            )
            .unwrap();
        lib.finish(m2, 120_000, false).unwrap();
        lib.publish(
            m2,
            &serde_json::json!([{"ms": 0, "speaker": "Me", "text": "Cutover readiness"}]),
            false,
        )
        .unwrap();

        let org = lib
            .set_manual_locks(
                m1,
                Some(Some(atlas.id)),
                Some("Renamed Sync"),
                Some("Design Review"),
                Some(Audience::Internal),
            )
            .unwrap();
        assert_eq!(org.primary_project_id, Some(atlas.id));
        assert!(org.project_locked && org.title_locked && org.type_locked && org.audience_locked);
        assert_eq!(org.meeting_type, "Design Review");
        assert_eq!(org.audience, Audience::Internal);

        lib.unlock_org_field(m1, "type").unwrap();
        assert!(lib.unlock_org_field(m1, "invalid").is_err());

        let by_filter = lib
            .list_filtered(&SnapshotFilter {
                query: "Renamed".into(),
                project_id: Some(atlas.id),
                date_from: Some("2026-12-19".into()),
                date_to: Some("2026-12-21".into()),
                meeting_type: Some("Design Review".into()),
                audience: Some(Audience::Internal),
                include_archived: false,
                sort: "duration".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_filter.len(), 1);
        assert_eq!(by_filter[0]["id"], m1);
        assert_eq!(by_filter[0]["org"]["projectLocked"], true);
        assert_eq!(by_filter[0]["org"]["titleLocked"], true);
        assert_eq!(by_filter[0]["org"]["typeLocked"], false);
        assert_eq!(by_filter[0]["org"]["audienceLocked"], true);

        let unassigned = lib
            .list_filtered(&SnapshotFilter {
                unassigned_only: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(unassigned.len(), 1);
        assert_eq!(unassigned[0]["id"], m2);

        let by_dur = lib
            .list_filtered(&SnapshotFilter {
                sort: "duration".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_dur[0]["id"], m2);
        assert_eq!(by_dur[1]["id"], m1);

        let fts_match = lib
            .list_filtered(&SnapshotFilter {
                query: "Cutover".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(fts_match.len(), 1);
        assert_eq!(fts_match[0]["id"], m2);

        {
            let conn = lib.db.lock().unwrap();
            conn.execute(
                "UPDATE meeting_organization SET organization_state = 'needs_review' WHERE meeting_id = ?1",
                [m2],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO meeting_project_links(meeting_id, project_id, confirmed_at) VALUES(?1, ?2, ?3)",
                rusqlite::params![m2, phoenix.id, "2026-12-24T09:10:00Z"],
            )
            .unwrap();
        }
        let review_rows = lib
            .list_filtered(&SnapshotFilter {
                review_only: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(review_rows.len(), 1);
        assert_eq!(review_rows[0]["id"], m2);

        lib.archive_project(phoenix.id).unwrap();
        let hidden_secondary = lib
            .list_filtered(&SnapshotFilter {
                project_id: Some(phoenix.id),
                include_archived: false,
                ..Default::default()
            })
            .unwrap();
        assert!(hidden_secondary.is_empty());

        let shown_secondary = lib
            .list_filtered(&SnapshotFilter {
                project_id: Some(phoenix.id),
                include_archived: true,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(shown_secondary.len(), 1);
        assert_eq!(shown_secondary[0]["id"], m2);

        let oldest = lib
            .list_filtered(&SnapshotFilter {
                sort: "oldest".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(oldest[0]["id"], m1);
        assert_eq!(oldest[1]["id"], m2);
    }
}
