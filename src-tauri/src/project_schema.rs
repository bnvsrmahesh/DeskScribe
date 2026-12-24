use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

pub const CURRENT_SCHEMA_VERSION: i64 = 1;
const SCHEMA_VERSION_KEY: &str = "project_schema_version";
const EXPECTED_TABLES: &[&str] = &[
    "projects",
    "project_terms",
    "meeting_organization",
    "meeting_project_links",
    "classification_results",
    "confirmed_examples",
    "meeting_vectors",
    "project_vectors",
    "organization_jobs",
    "movement_journal",
    "organization_history",
];

const SCHEMA_DDL: &str = "
CREATE TABLE IF NOT EXISTS schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    normalized_name TEXT NOT NULL UNIQUE,
    folder_key TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    client TEXT NOT NULL DEFAULT '',
    code TEXT NOT NULL DEFAULT '',
    color TEXT NOT NULL DEFAULT '',
    default_audience TEXT NOT NULL DEFAULT 'Unknown' CHECK(default_audience IN ('Internal','External','Mixed','Unknown')),
    archived_at TEXT,
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    CHECK(lower(trim(normalized_name)) != 'unfiled')
);

CREATE TABLE IF NOT EXISTS project_terms (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('alias','ticket_prefix','keyword','person','recurring_title','vocabulary','exclusion','transcription_variant')),
    value TEXT NOT NULL,
    normalized_value TEXT NOT NULL,
    UNIQUE(project_id, kind, normalized_value)
);
CREATE INDEX IF NOT EXISTS idx_project_terms_project ON project_terms(project_id, kind);

CREATE TABLE IF NOT EXISTS meeting_organization (
    meeting_id INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,
    primary_project_id INTEGER REFERENCES projects(id) ON DELETE RESTRICT,
    assignment_source TEXT NOT NULL DEFAULT 'unassigned' CHECK(assignment_source IN ('auto','manual','rule','unassigned')),
    project_locked INTEGER NOT NULL DEFAULT 0 CHECK(project_locked IN (0,1)),
    title_locked INTEGER NOT NULL DEFAULT 0 CHECK(title_locked IN (0,1)),
    meeting_type TEXT NOT NULL DEFAULT '',
    type_locked INTEGER NOT NULL DEFAULT 0 CHECK(type_locked IN (0,1)),
    audience TEXT NOT NULL DEFAULT 'Unknown' CHECK(audience IN ('Internal','External','Mixed','Unknown')),
    audience_locked INTEGER NOT NULL DEFAULT 0 CHECK(audience_locked IN (0,1)),
    organization_state TEXT NOT NULL DEFAULT 'complete' CHECK(organization_state IN ('pending','running','needs_review','proposed','ready_to_move','moving','complete','deferred','failed')),
    layout_version INTEGER NOT NULL DEFAULT 0,
    placement_revision INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_meeting_org_project ON meeting_organization(primary_project_id);
CREATE INDEX IF NOT EXISTS idx_meeting_org_state ON meeting_organization(organization_state);

CREATE TABLE IF NOT EXISTS meeting_project_links (
    meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
    confirmed_at TEXT NOT NULL,
    PRIMARY KEY(meeting_id, project_id)
);
CREATE INDEX IF NOT EXISTS idx_meeting_links_project ON meeting_project_links(project_id);

CREATE TABLE IF NOT EXISTS classification_results (
    meeting_id INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,
    transcript_version_id INTEGER REFERENCES versions(id) ON DELETE CASCADE,
    input_key TEXT NOT NULL,
    algorithm_version TEXT NOT NULL,
    model_key TEXT NOT NULL,
    candidates_json TEXT NOT NULL,
    suggested_title TEXT NOT NULL DEFAULT '',
    suggested_type TEXT NOT NULL DEFAULT '',
    suggested_audience TEXT NOT NULL DEFAULT 'Unknown' CHECK(suggested_audience IN ('Internal','External','Mixed','Unknown')),
    evidence_json TEXT NOT NULL DEFAULT '{}',
    outcome TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS confirmed_examples (
    meeting_id INTEGER PRIMARY KEY REFERENCES meetings(id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE RESTRICT,
    transcript_version_id INTEGER REFERENCES versions(id) ON DELETE CASCADE,
    confirmed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_confirmed_examples_project ON confirmed_examples(project_id);

CREATE TABLE IF NOT EXISTS meeting_vectors (
    meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    version_id INTEGER NOT NULL REFERENCES versions(id) ON DELETE CASCADE,
    section_idx INTEGER NOT NULL,
    model_key TEXT NOT NULL,
    dimensions INTEGER NOT NULL,
    vec BLOB NOT NULL,
    PRIMARY KEY(meeting_id, version_id, section_idx, model_key)
);

CREATE TABLE IF NOT EXISTS project_vectors (
    project_id INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    project_revision INTEGER NOT NULL,
    section_kind TEXT NOT NULL,
    model_key TEXT NOT NULL,
    dimensions INTEGER NOT NULL,
    vec BLOB NOT NULL,
    PRIMARY KEY(project_id, project_revision, section_kind, model_key)
);

CREATE TABLE IF NOT EXISTS organization_jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    input_key TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT NOT NULL,
    lease_until TEXT NOT NULL DEFAULT '',
    safe_error TEXT NOT NULL DEFAULT '',
    UNIQUE(meeting_id, kind, input_key)
);
CREATE INDEX IF NOT EXISTS idx_org_jobs_due ON organization_jobs(status, next_attempt_at);

CREATE TABLE IF NOT EXISTS movement_journal (
    operation_id TEXT PRIMARY KEY,
    meeting_id INTEGER NOT NULL,
    expected_revision INTEGER NOT NULL,
    root TEXT NOT NULL,
    old_relative_path TEXT NOT NULL,
    new_relative_path TEXT NOT NULL,
    prev_meta_json TEXT NOT NULL,
    next_meta_json TEXT NOT NULL,
    phase TEXT NOT NULL CHECK(phase IN ('prepared','moved','committed','quarantined','rolled_back')),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_movement_active ON movement_journal(meeting_id) WHERE phase IN ('prepared','moved','quarantined');

CREATE TABLE IF NOT EXISTS organization_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_id TEXT NOT NULL,
    meeting_id INTEGER NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
    op_type TEXT NOT NULL,
    prev_meta_json TEXT NOT NULL,
    next_meta_json TEXT NOT NULL,
    confirmed_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    undone_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_org_history_meeting ON organization_history(meeting_id, created_at);
CREATE INDEX IF NOT EXISTS idx_org_history_batch ON organization_history(batch_id);
";

const BACKFILL_SQL: &str = "
INSERT INTO meeting_organization (
    meeting_id,
    primary_project_id,
    assignment_source,
    project_locked,
    title_locked,
    meeting_type,
    type_locked,
    audience,
    audience_locked,
    organization_state,
    layout_version,
    placement_revision,
    updated_at
)
SELECT
    m.id,
    NULL,
    'unassigned',
    0,
    CASE WHEN trim(m.title) != '' THEN 1 ELSE 0 END,
    '',
    0,
    'Unknown',
    0,
    'complete',
    0,
    1,
    m.started
FROM meetings m
WHERE NOT EXISTS (
    SELECT 1 FROM meeting_organization mo WHERE mo.meeting_id = m.id
);
";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Audience {
    Internal,
    External,
    Mixed,
    #[default]
    Unknown,
}

impl Audience {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "Internal",
            Self::External => "External",
            Self::Mixed => "Mixed",
            Self::Unknown => "Unknown",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "Internal" | "internal" => Self::Internal,
            "External" | "external" => Self::External,
            "Mixed" | "mixed" => Self::Mixed,
            _ => Self::Unknown,
        }
    }
}

fn fold_fullwidth_ascii(input: &str) -> String {
    input
        .chars()
        .filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{FEFF}'))
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

fn normalize_folded(folded: &str) -> String {
    folded
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub fn normalize_project_key(name: &str) -> String {
    let folded = fold_fullwidth_ascii(name);
    normalize_folded(&folded)
}

pub fn validate_project_name(name: &str) -> Result<()> {
    ensure!(
        !name.chars().any(char::is_control),
        "Project name cannot contain control characters."
    );
    let folded = fold_fullwidth_ascii(name);
    ensure!(
        !folded.chars().any(|c| matches!(c, '/' | '\\')),
        "Project name cannot contain path separators."
    );
    let normalized = normalize_folded(&folded);
    ensure!(!normalized.is_empty(), "Project name cannot be empty.");
    if matches!(normalized.as_str(), "." | "..") {
        bail!("Project name cannot be '.' or '..'.");
    }
    if normalized == "unfiled" {
        bail!("Project name 'Unfiled' is reserved.");
    }
    let stem = normalized
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    if matches!(
        stem,
        "con"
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
    ) {
        bail!("Project name is reserved on Windows.");
    }
    Ok(())
}

fn read_schema_version(db: &Connection) -> Result<Option<String>> {
    let has_meta: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_meta')",
        [],
        |r| r.get(0),
    )?;
    if !has_meta {
        return Ok(None);
    }
    let version: Option<String> = db
        .query_row(
            "SELECT value FROM schema_meta WHERE key = ?1",
            [SCHEMA_VERSION_KEY],
            |r| r.get(0),
        )
        .optional()?;
    Ok(version)
}

fn has_all_expected_tables(db: &Connection) -> Result<bool> {
    let mut stmt = db.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
    let existing: std::collections::HashSet<String> = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(EXPECTED_TABLES.iter().all(|name| existing.contains(*name)))
}

pub fn migrate(db: &mut Connection) -> Result<()> {
    let fk_enabled: i64 = db.query_row("PRAGMA foreign_keys", [], |r| r.get(0))?;
    ensure!(
        fk_enabled == 1,
        "PRAGMA foreign_keys must be enabled before project schema migration."
    );
    let stored_version = match read_schema_version(db)? {
        Some(raw) => {
            let parsed = raw.parse::<i64>().map_err(|_| {
                anyhow::anyhow!(
                    "Unsupported project schema version {raw}; expected <= {CURRENT_SCHEMA_VERSION}."
                )
            })?;
            if parsed > CURRENT_SCHEMA_VERSION {
                bail!(
                    "Unsupported project schema version {raw}; expected <= {CURRENT_SCHEMA_VERSION}."
                );
            }
            Some(parsed)
        }
        None => None,
    };
    if stored_version == Some(CURRENT_SCHEMA_VERSION) && has_all_expected_tables(db)? {
        // Idempotent privacy cleanup: purge orphaned resolved movement_journal rows whose
        // meeting was previously deleted, while preserving any unresolved recovery rows.
        db.execute(
            "DELETE FROM movement_journal
             WHERE phase IN ('committed', 'rolled_back')
               AND meeting_id NOT IN (SELECT id FROM meetings)",
            [],
        )?;
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(SCHEMA_DDL)?;
    tx.execute_batch(BACKFILL_SQL)?;
    if stored_version != Some(CURRENT_SCHEMA_VERSION) {
        let version = CURRENT_SCHEMA_VERSION.to_string();
        tx.execute(
            "INSERT INTO schema_meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value
             WHERE value != excluded.value",
            [SCHEMA_VERSION_KEY, version.as_str()],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audience_roundtrip_and_parse_fallbacks() {
        assert_eq!(Audience::default(), Audience::Unknown);
        for (variant, text) in [
            (Audience::Internal, "Internal"),
            (Audience::External, "External"),
            (Audience::Mixed, "Mixed"),
            (Audience::Unknown, "Unknown"),
        ] {
            assert_eq!(variant.as_str(), text);
            assert_eq!(Audience::parse(text), variant);
            assert_eq!(Audience::parse(&text.to_lowercase()), variant);
            assert_eq!(Audience::parse(&format!("  {text}  ")), variant);
        }
        assert_eq!(Audience::parse(""), Audience::Unknown);
        assert_eq!(Audience::parse("other"), Audience::Unknown);
    }

    #[test]
    fn normalize_project_key_folds_fullwidth_and_collapses_whitespace() {
        assert_eq!(normalize_project_key("  Alpha\t\nBeta  "), "alpha beta");
        assert_eq!(normalize_project_key("ＡＬＰＨＡ\u{3000}Project"), "alpha project");
        assert_eq!(normalize_project_key("  Ｕｎｆｉｌｅｄ  "), "unfiled");
        assert_eq!(normalize_project_key("un\u{200B}filed"), "unfiled");
        assert_eq!(normalize_project_key("   \u{00A0}\t "), "");
    }

    #[test]
    fn validate_project_name_rejects_reserved_separators_controls_and_windows_names() {
        for valid in ["Alpha", "Client - Q4 Launch", "COM10", "Project 2026"] {
            assert!(validate_project_name(valid).is_ok(), "should accept {valid:?}");
        }
        for invalid in [
            "",
            "   ",
            ".",
            "..",
            " .. ",
            "Unfiled",
            "unfiled",
            "  UNFILED  ",
            "Ｕｎｆｉｌｅｄ",
            "un\u{200B}filed",
            "a/b",
            "a\\b",
            "a／b",
            "a＼b",
            "bad\nname",
            "bad\0name",
            "bad\tname",
            "CON",
            "con.txt",
            "PRN",
            "AUX",
            "NUL",
            "nul.",
            "COM1",
            "com9",
            "LPT1",
            "lpt9.log",
        ] {
            assert!(
                validate_project_name(invalid).is_err(),
                "should reject {invalid:?}"
            );
        }
    }

    #[test]
    fn migrate_rejects_connection_with_foreign_keys_disabled() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
        let err = migrate(&mut conn).unwrap_err();
        assert!(err.to_string().contains("foreign_keys"));
    }

    #[test]
    fn migrate_creates_all_tables_and_is_noop_when_reapplied() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE meetings(id INTEGER PRIMARY KEY AUTOINCREMENT, root TEXT NOT NULL, folder TEXT NOT NULL, started TEXT NOT NULL, title TEXT NOT NULL DEFAULT '', duration INTEGER DEFAULT 0, state TEXT DEFAULT 'recording', progress INTEGER DEFAULT 0, warning TEXT DEFAULT '', options TEXT NOT NULL DEFAULT '{}', has_text INTEGER NOT NULL DEFAULT 0, has_speech INTEGER NOT NULL DEFAULT 0, UNIQUE(root,folder));
             CREATE TABLE versions(id INTEGER PRIMARY KEY, meeting INTEGER REFERENCES meetings(id) ON DELETE CASCADE, content TEXT NOT NULL, edited INTEGER NOT NULL);
             INSERT INTO meetings(id,root,folder,started,title) VALUES(1,'rec','2026-01-01/09-00-00','2026-01-01T09:00:00+00:00','Quarterly Sync');
             INSERT INTO meetings(id,root,folder,started,title) VALUES(2,'rec','2026-01-01/10-00-00','2026-01-01T10:00:00+00:00','   ');",
        )
        .unwrap();

        migrate(&mut conn).unwrap();
        let changes_before = conn.total_changes();
        assert!(has_all_expected_tables(&conn).unwrap());

        let version: String = conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key='project_schema_version'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION.to_string());

        let (t1, l1, s1): (i64, i64, String) = conn
            .query_row(
                "SELECT title_locked, layout_version, organization_state FROM meeting_organization WHERE meeting_id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((t1, l1, s1.as_str()), (1, 0, "complete"));

        let (t2, l2, s2): (i64, i64, String) = conn
            .query_row(
                "SELECT title_locked, layout_version, organization_state FROM meeting_organization WHERE meeting_id=2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((t2, l2, s2.as_str()), (0, 0, "complete"));

        migrate(&mut conn).unwrap();
        assert_eq!(
            conn.total_changes(),
            changes_before,
            "second migrate() call must perform zero writes"
        );
    }

    #[test]
    fn migrate_rejects_newer_or_unparseable_schema_version_without_downgrading() {
        for raw in ["2", "abc"] {
            let mut conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "PRAGMA foreign_keys=ON;
                 CREATE TABLE schema_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO schema_meta(key, value) VALUES(?1, ?2)",
                [SCHEMA_VERSION_KEY, raw],
            )
            .unwrap();
            let err = migrate(&mut conn).unwrap_err();
            assert!(
                err.to_string().contains("Unsupported project schema version"),
                "expected unsupported version error for {raw:?}, got: {err}"
            );
            let stored: String = conn
                .query_row(
                    "SELECT value FROM schema_meta WHERE key = ?1",
                    [SCHEMA_VERSION_KEY],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(stored, raw, "schema_meta must remain untouched for {raw:?}");
        }
    }
}
