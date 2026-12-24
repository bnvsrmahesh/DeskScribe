use crate::library::valid_root;
use crate::policy::notice;
use crate::project_schema::Audience;
use anyhow::{Result, ensure};
use chrono::{DateTime, FixedOffset};
use std::fs;
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_RELATIVE_UTF16: usize = 180;
const MAX_PROJECT_COMPONENT_UTF16: usize = 64;
const MAX_TYPE_COMPONENT_UTF16: usize = 48;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

pub const MANAGED_MEETING_FILES: [&str; 8] = [
    "Audio.wav",
    "Audio.wav.partial",
    "Transcript.json",
    "Transcript.txt",
    "Metadata.json",
    "Transcript.json.partial",
    "Transcript.txt.partial",
    "Metadata.json.partial",
];

fn is_windows_reserved_device_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    matches!(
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
    )
}

fn is_separator_char(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '_' | '／' | '＼' | '\u{3000}'
        )
}

fn is_ignorable_char(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{200B}'..='\u{200F}' | '\u{FEFF}')
}

fn truncate_graphemes_utf16(input: &str, max_utf16: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for grapheme in input.graphemes(true) {
        let width = grapheme.encode_utf16().count();
        if used + width > max_utf16 {
            break;
        }
        out.push_str(grapheme);
        used += width;
    }
    out
}

pub fn sanitize_component(raw: &str, max_utf16: usize) -> String {
    if max_utf16 == 0 {
        return String::new();
    }
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_sep = false;
    for grapheme in raw.graphemes(true) {
        let mut chars = grapheme.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            if is_ignorable_char(ch) {
                continue;
            }
            if is_separator_char(ch) {
                if !prev_sep && !cleaned.is_empty() {
                    cleaned.push('_');
                }
                prev_sep = true;
                continue;
            }
        }
        let filtered: String = grapheme
            .chars()
            .filter(|c| !is_ignorable_char(*c))
            .collect();
        if filtered.is_empty() {
            continue;
        }
        cleaned.push_str(&filtered);
        prev_sep = false;
    }

    let trimmed = cleaned.trim_matches(|c: char| c == '_' || c == '.' || c.is_whitespace());
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return String::new();
    }

    let candidate = if is_windows_reserved_device_name(trimmed) {
        format!("Item_{trimmed}")
    } else {
        trimmed.to_string()
    };

    let bounded = truncate_graphemes_utf16(&candidate, max_utf16);
    let final_str = bounded.trim_matches(|c: char| c == '_' || c == '.' || c.is_whitespace());
    if final_str.is_empty() || final_str == "." || final_str == ".." {
        return String::new();
    }
    if is_windows_reserved_device_name(final_str) {
        let prefixed = format!("Item_{final_str}");
        return truncate_graphemes_utf16(&prefixed, max_utf16)
            .trim_matches(|c: char| c == '_' || c == '.' || c.is_whitespace())
            .to_string();
    }
    final_str.to_string()
}

pub fn build_folder_components(
    project_name: Option<&str>,
    meeting_type: &str,
    audience: Audience,
    topic: Option<&str>,
    started_local: DateTime<FixedOffset>,
    neutral: bool,
    collision_idx: u32,
) -> (String, String) {
    let date = started_local.format("%Y-%m-%d").to_string();
    let collision_suffix = if collision_idx <= 1 {
        String::new()
    } else {
        format!("_{collision_idx:02}")
    };

    let project_component = project_name
        .map(|p| sanitize_component(p, MAX_PROJECT_COMPONENT_UTF16))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unfiled".to_string());

    if neutral {
        let time = started_local.format("%H%M%S");
        return (
            project_component,
            format!("Meeting_{time}{collision_suffix}_{date}"),
        );
    }

    let type_component = if meeting_type.trim().eq_ignore_ascii_case("Daily Standup") {
        "Standup".to_string()
    } else {
        let sanitized = sanitize_component(meeting_type, MAX_TYPE_COMPONENT_UTF16);
        if sanitized.is_empty() {
            "Meeting".to_string()
        } else {
            sanitized
        }
    };

    let audience_component = match audience {
        Audience::Internal => Some("Internal"),
        Audience::External => Some("External"),
        Audience::Mixed => Some("Mixed"),
        Audience::Unknown => None,
    };

    let mut head_parts: Vec<String> = vec![type_component];
    if let Some(aud) = audience_component {
        head_parts.push(aud.to_string());
    }
    let head = head_parts.join("_");
    let tail = format!("{collision_suffix}_{date}");

    // Relative path is "<project>/<head>[_<topic>]<tail>"
    let fixed_utf16 = project_component.encode_utf16().count()
        + 1
        + head.encode_utf16().count()
        + tail.encode_utf16().count();

    let topic_budget = MAX_RELATIVE_UTF16.saturating_sub(fixed_utf16 + 1);
    let topic_component = topic
        .filter(|_| topic_budget >= 2)
        .map(|t| sanitize_component(t, topic_budget))
        .filter(|s| !s.is_empty());

    let meeting_component = match topic_component {
        Some(t) => format!("{head}_{t}{tail}"),
        None => format!("{head}{tail}"),
    };

    (project_component, meeting_component)
}

pub fn validate_v1_folder_key(folder: &str) -> Result<(&str, &str)> {
    let mut parts = folder.split('/');
    let first = parts
        .next()
        .ok_or_else(|| notice("Invalid meeting folder."))?;
    let second = parts
        .next()
        .ok_or_else(|| notice("Invalid meeting folder."))?;
    ensure!(parts.next().is_none(), notice("Invalid meeting folder."));

    for seg in [first, second] {
        ensure!(
            !seg.is_empty() && seg != "." && seg != "..",
            notice("Invalid meeting folder.")
        );
        ensure!(
            !seg.chars()
                .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*')),
            notice("Invalid meeting folder.")
        );
        ensure!(
            !seg.ends_with('.') && !seg.ends_with(' ') && !seg.starts_with(' '),
            notice("Invalid meeting folder.")
        );
        ensure!(
            !is_windows_reserved_device_name(seg),
            notice("Invalid meeting folder.")
        );
    }

    Ok((first, second))
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

pub fn verify_no_reparse_or_escape(root: &Path, dir: &Path) -> Result<()> {
    let base = valid_root(root)?;
    let parent = dir
        .parent()
        .ok_or_else(|| notice("Invalid meeting folder."))?;
    let parent_meta = parent.symlink_metadata()?;
    ensure!(
        !is_reparse_or_symlink(&parent_meta) && parent_meta.is_dir(),
        notice("Meeting folder cannot use links or junctions.")
    );
    let dir_meta = dir.symlink_metadata()?;
    ensure!(
        !is_reparse_or_symlink(&dir_meta) && dir_meta.is_dir(),
        notice("Meeting folder cannot use links or junctions.")
    );

    let canonical_dir = dir.canonicalize()?;
    ensure!(
        canonical_dir.parent().and_then(Path::parent) == Some(base.as_path()),
        notice("Meeting folder escapes the recordings root.")
    );

    for name in MANAGED_MEETING_FILES {
        if let Ok(meta) = dir.join(name).symlink_metadata() {
            ensure!(
                !is_reparse_or_symlink(&meta) && meta.is_file(),
                notice("Managed meeting files cannot use links.")
            );
        }
    }
    Ok(())
}

pub fn check_case_insensitive_collision(parent: &Path, component: &str) -> Result<bool> {
    if !parent.try_exists()? {
        return Ok(false);
    }
    let needle = component.to_lowercase();
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().to_lowercase() == needle {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_time() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-12-24T09:15:30+05:30").unwrap()
    }

    #[test]
    fn builds_exact_spec_folder_examples_and_unknown_omission() {
        assert_eq!(
            build_folder_components(
                Some("Phoenix"),
                "Daily Standup",
                Audience::External,
                None,
                sample_time(),
                false,
                1,
            ),
            ("Phoenix".into(), "Standup_External_2026-12-24".into())
        );

        assert_eq!(
            build_folder_components(
                Some("Phoenix"),
                "Design Review",
                Audience::External,
                Some("Azure Migration"),
                sample_time(),
                false,
                1,
            ),
            (
                "Phoenix".into(),
                "Design_Review_External_Azure_Migration_2026-12-24".into()
            )
        );

        assert_eq!(
            build_folder_components(
                Some("Atlas"),
                "Sprint Planning",
                Audience::Internal,
                None,
                sample_time(),
                false,
                1,
            ),
            ("Atlas".into(), "Sprint_Planning_Internal_2026-12-24".into())
        );

        assert_eq!(
            build_folder_components(
                Some("Phoenix"),
                "Daily Standup",
                Audience::Unknown,
                Some("UAT"),
                sample_time(),
                false,
                1,
            ),
            ("Phoenix".into(), "Standup_UAT_2026-12-24".into())
        );

        assert_eq!(
            build_folder_components(
                None,
                "Daily Standup",
                Audience::Unknown,
                Some("Ignored"),
                sample_time(),
                true,
                1,
            ),
            ("Unfiled".into(), "Meeting_091530_2026-12-24".into())
        );
    }

    #[test]
    fn collision_suffix_precedes_date_and_ntfs_case_collision_detected() {
        assert_eq!(
            build_folder_components(
                Some("Phoenix"),
                "Daily Standup",
                Audience::External,
                None,
                sample_time(),
                false,
                2,
            ),
            ("Phoenix".into(), "Standup_External_02_2026-12-24".into())
        );

        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("Standup_External_2026-12-24")).unwrap();
        assert!(
            check_case_insensitive_collision(temp.path(), "standup_external_2026-12-24").unwrap()
        );
        assert!(
            !check_case_insensitive_collision(temp.path(), "Standup_External_02_2026-12-24")
                .unwrap()
        );
    }

    #[test]
    fn sanitizes_windows_reserved_names_ads_dots_and_preserves_indic_graphemes() {
        for reserved in ["CON", "PRN.txt", "aux", "NUL", "COM1", "LPT9"] {
            let clean = sanitize_component(reserved, 64);
            assert!(
                clean.starts_with("Item_"),
                "expected reserved prefix for {reserved}, got {clean}"
            );
        }
        assert_eq!(sanitize_component("..", 64), "");
        assert_eq!(sanitize_component("foo:bar", 64), "foo_bar");
        assert_eq!(sanitize_component("foo. .", 64), "foo");

        // Devanagari & Telugu multi-codepoint grapheme clusters under tight UTF-16 truncation
        let indic_topic = "परियोजना_समीक्षा_తెలుగు_సమావేశం_".repeat(12);
        let (proj, folder) = build_folder_components(
            Some("Phoenix"),
            "Design Review",
            Audience::External,
            Some(&indic_topic),
            sample_time(),
            false,
            2,
        );
        let relative = format!("{proj}/{folder}");
        assert!(relative.encode_utf16().count() <= MAX_RELATIVE_UTF16);
        assert!(folder.ends_with("_02_2026-12-24"));
        // Must never split a combining virama/matra cluster at the truncation boundary
        let topic_part = folder
            .strip_prefix("Design_Review_External_")
            .unwrap()
            .strip_suffix("_02_2026-12-24")
            .unwrap();
        assert!(!topic_part.is_empty());
        assert!(
            !topic_part.ends_with('\u{094D}') && !topic_part.ends_with('\u{0C4D}'),
            "truncated inside Devanagari/Telugu virama cluster: {topic_part}"
        );
    }

    #[test]
    fn validate_v1_folder_key_rejects_escape_and_ads() {
        assert!(validate_v1_folder_key("Phoenix/Standup_External_2026-12-24").is_ok());
        assert!(validate_v1_folder_key("../escape").is_err());
        assert!(validate_v1_folder_key("Phoenix/foo:bar").is_err());
        assert!(validate_v1_folder_key("Phoenix/CON").is_err());
        assert!(validate_v1_folder_key("Phoenix/a/b").is_err());
    }
}
