use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

use crate::policy::notice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecognitionProfile {
    GeneralEnglish,
    IndianEnglish,
    AutoDetect,
    Multilingual,
    ExplicitLanguage,
}

pub fn canonical_language_code(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Some("auto"),
        "en" | "en-in" | "en_in" | "en-us" | "en_us" | "en-gb" | "en_gb" => Some("en"),
        "hi" => Some("hi"),
        "te" => Some("te"),
        "ta" => Some("ta"),
        "kn" => Some("kn"),
        "ml" => Some("ml"),
        "mr" => Some("mr"),
        "bn" => Some("bn"),
        "gu" => Some("gu"),
        "fr" => Some("fr"),
        "es" => Some("es"),
        "de" => Some("de"),
        "ja" => Some("ja"),
        "zh" => Some("zh"),
        "pt" => Some("pt"),
        "ar" => Some("ar"),
        _ => None,
    }
}

impl RecognitionProfile {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "indian_english" | "indian-english" | "en_in" => Self::IndianEnglish,
            "auto_detect" | "auto-detect" | "auto" => Self::AutoDetect,
            "multilingual" | "mixed" | "code_switching" => Self::Multilingual,
            "explicit_language" | "explicit" | "custom" => Self::ExplicitLanguage,
            _ => Self::GeneralEnglish,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GeneralEnglish => "general_english",
            Self::IndianEnglish => "indian_english",
            Self::AutoDetect => "auto_detect",
            Self::Multilingual => "multilingual",
            Self::ExplicitLanguage => "explicit_language",
        }
    }

    /// Resolve the actual Whisper language token.
    /// Explicit non-English/non-auto requested languages always take precedence;
    /// English variants normalize to "en" (never passing "en-IN").
    pub fn whisper_language_token(&self, requested_language: &str) -> &'static str {
        if let Some(code) = canonical_language_code(requested_language) {
            if code != "en" && code != "auto" {
                return code;
            }
        }
        match self {
            Self::AutoDetect | Self::Multilingual => "auto",
            Self::GeneralEnglish | Self::IndianEnglish | Self::ExplicitLanguage => "en",
        }
    }

    /// Recommended local model ID for this profile given GPU availability.
    pub fn recommended_model(&self, gpu_available: bool) -> &'static str {
        match (self, gpu_available) {
            (Self::IndianEnglish | Self::Multilingual, true) => "large-v3-turbo-q5_0",
            (Self::IndianEnglish | Self::Multilingual, false) => "medium",
            (Self::GeneralEnglish | Self::AutoDetect | Self::ExplicitLanguage, true) => {
                "large-v3-turbo-q5_0"
            }
            (Self::GeneralEnglish | Self::AutoDetect | Self::ExplicitLanguage, false) => "small",
        }
    }

    /// Non-intrusive domain-neutral recognition hint for the selected profile.
    /// Preserves original spoken words (e.g. lakh, crore) without translating or altering accent.
    pub fn prompt_hint(&self) -> &'static str {
        match self {
            Self::IndianEnglish => "Indian English business meeting; preserve terms like lakh, crore, GST, UPI, INR, and technical acronyms.",
            Self::Multilingual => "Multilingual meeting; preserve spoken words verbatim without translating.",
            Self::GeneralEnglish | Self::AutoDetect | Self::ExplicitLanguage => "",
        }
    }
}

/// Reconciles legacy/missing `recognitionProfile` settings with `language`
/// for deterministic v0.2.0/v0.3.0 migration and resolution.
pub fn reconcile_profile_and_language(
    profile_raw: Option<&str>,
    requested_language: &str,
) -> (RecognitionProfile, &'static str) {
    match profile_raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => match canonical_language_code(requested_language) {
            Some("auto") => (RecognitionProfile::AutoDetect, "auto"),
            Some(code) if code != "en" => (RecognitionProfile::ExplicitLanguage, code),
            _ => (RecognitionProfile::GeneralEnglish, "en"),
        },
        Some(raw) => {
            let profile = RecognitionProfile::parse(raw);
            let token = profile.whisper_language_token(requested_language);
            (profile, token)
        }
    }
}

pub const VOCABULARY_PROFILES: [(&str, &str, &[&str]); 8] = [
    ("general", "General", &[]),
    (
        "data_engineering",
        "Data Engineering",
        &[
            "Snowflake",
            "Databricks",
            "PostgreSQL",
            "Power BI",
            "Microsoft Fabric",
            "ETL",
            "ELT",
            "CDC",
            "dbt",
            "Airflow",
            "Data Lake",
            "Data Warehouse",
            "SQL",
            "Python",
        ],
    ),
    (
        "cloud_infrastructure",
        "Cloud Infrastructure",
        &[
            "Azure",
            "AWS",
            "Kubernetes",
            "OpenShift",
            "Docker",
            "Terraform",
            "CI/CD",
            "VPC",
            "IAM",
            "Helm",
        ],
    ),
    (
        "ai",
        "Artificial Intelligence",
        &[
            "LLM",
            "RAG",
            "Whisper",
            "PyTorch",
            "ONNX",
            "Vulkan",
            "CUDA",
            "Embeddings",
            "Fine-tuning",
            "Tokenization",
        ],
    ),
    (
        "software_development",
        "Software Development",
        &[
            "API",
            "REST API",
            "GraphQL",
            "TypeScript",
            "Rust",
            "React",
            "Tauri",
            "SQLite",
            "Git",
            "CI/CD",
        ],
    ),
    (
        "project_management",
        "Project Management",
        &[
            "Jira",
            "Confluence",
            "Sprint",
            "Standup",
            "KPI",
            "OKR",
            "SLA",
            "RCA",
            "UAT",
            "Go-live",
        ],
    ),
    (
        "indian_business",
        "Indian Business Terminology",
        &[
            "Lakh",
            "Crore",
            "GST",
            "PAN",
            "TDS",
            "UPI",
            "INR",
            "Aadhaar",
            "SEBI",
            "RBI",
            "FY",
            "Q1",
            "Q2",
            "Q3",
            "Q4",
        ],
    ),
    ("custom", "Custom", &[]),
];

pub fn is_valid_vocabulary_profile(id: &str) -> bool {
    VOCABULARY_PROFILES.iter().any(|(k, _, _)| *k == id)
}

pub fn preset_terms(profile_id: &str) -> &'static [&'static str] {
    VOCABULARY_PROFILES
        .iter()
        .find(|(k, _, _)| *k == profile_id)
        .map(|(_, _, terms)| *terms)
        .unwrap_or(&[])
}

/// Merge user custom vocabulary with an optional named vocabulary profile,
/// deduplicating case-insensitively and bounding to `max_terms`.
pub fn merged_vocabulary(
    profile_id: &str,
    custom_terms: &[String],
    max_terms: usize,
) -> Vec<String> {
    if max_terms == 0 {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    // User custom terms take priority over preset starter terms.
    for raw in custom_terms
        .iter()
        .map(String::as_str)
        .chain(preset_terms(profile_id).iter().copied())
    {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
            continue;
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
            if out.len() >= max_terms {
                break;
            }
        }
    }
    out
}

/// Build the bounded list of active vocabulary and correction hints for transcription.
/// Custom/preset vocabulary is included only when `vocab_enabled && !disable_vocab`,
/// while remembered corrections are appended independently when `remember_corrections && !disable_vocab`.
pub fn build_active_hints(
    vocab_profile: &str,
    custom_vocab: &[String],
    vocab_enabled: bool,
    corrections: &[String],
    remember_corrections: bool,
    disable_vocab: bool,
    limit: usize,
) -> Vec<String> {
    if disable_vocab || limit == 0 {
        return Vec::new();
    }
    let mut out = if vocab_enabled {
        merged_vocabulary(vocab_profile, custom_vocab, limit)
    } else {
        Vec::new()
    };
    if remember_corrections {
        let mut seen: HashSet<String> = out.iter().map(|s| s.to_ascii_lowercase()).collect();
        for raw in corrections {
            if out.len() >= limit {
                break;
            }
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
                continue;
            }
            if seen.insert(trimmed.to_ascii_lowercase()) {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

pub fn validate_corrections(value: &Value) -> Result<()> {
    let list = value
        .as_array()
        .ok_or_else(|| notice("Remembered corrections must be a list."))?;
    ensure!(
        list.len() <= 200,
        notice("Keep remembered corrections to 200 entries or fewer.")
    );
    for item in list {
        let from = item["heard"]
            .as_str()
            .or_else(|| item["from"].as_str())
            .ok_or_else(|| notice("Each correction needs recognized text."))?
            .trim();
        let to = item["preferred"]
            .as_str()
            .or_else(|| item["to"].as_str())
            .ok_or_else(|| notice("Each correction needs replacement text."))?
            .trim();
        ensure!(
            !from.is_empty()
                && !to.is_empty()
                && from.len() <= 64
                && to.len() <= 64
                && !from.chars().any(char::is_control)
                && !to.chars().any(char::is_control),
            notice("Correction entries must be short single-line terms.")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn indian_english_profile_uses_en_never_en_in() {
        let p = RecognitionProfile::parse("indian_english");
        assert_eq!(p, RecognitionProfile::IndianEnglish);
        assert_eq!(p.whisper_language_token("en"), "en");
        assert_eq!(p.whisper_language_token("en-IN"), "en");
        assert_eq!(p.whisper_language_token("auto"), "en");
        assert!(!p.prompt_hint().is_empty());
    }

    #[test]
    fn explicit_non_english_language_is_honored_not_overridden_to_en() {
        assert_eq!(
            RecognitionProfile::GeneralEnglish.whisper_language_token("fr"),
            "fr"
        );
        assert_eq!(
            RecognitionProfile::GeneralEnglish.whisper_language_token("hi"),
            "hi"
        );
        assert_eq!(
            RecognitionProfile::IndianEnglish.whisper_language_token("te"),
            "te"
        );
        assert_eq!(
            RecognitionProfile::IndianEnglish.whisper_language_token("en-IN"),
            "en"
        );
        assert_eq!(
            RecognitionProfile::IndianEnglish.whisper_language_token("en"),
            "en"
        );
    }

    #[test]
    fn multilingual_and_auto_profiles_resolve_to_auto() {
        assert_eq!(
            RecognitionProfile::AutoDetect.whisper_language_token("en"),
            "auto"
        );
        assert_eq!(
            RecognitionProfile::Multilingual.whisper_language_token("en"),
            "auto"
        );
    }

    #[test]
    fn reconcile_profile_and_language_migrates_legacy_and_honors_explicit() {
        assert_eq!(
            reconcile_profile_and_language(None, "hi"),
            (RecognitionProfile::ExplicitLanguage, "hi")
        );
        assert_eq!(
            reconcile_profile_and_language(None, "fr"),
            (RecognitionProfile::ExplicitLanguage, "fr")
        );
        assert_eq!(
            reconcile_profile_and_language(None, "auto"),
            (RecognitionProfile::AutoDetect, "auto")
        );
        assert_eq!(
            reconcile_profile_and_language(None, "en"),
            (RecognitionProfile::GeneralEnglish, "en")
        );
        assert_eq!(
            reconcile_profile_and_language(None, "en-IN"),
            (RecognitionProfile::GeneralEnglish, "en")
        );
        assert_eq!(
            reconcile_profile_and_language(Some(""), "hi"),
            (RecognitionProfile::ExplicitLanguage, "hi")
        );
        assert_eq!(
            reconcile_profile_and_language(Some("explicit_language"), "te"),
            (RecognitionProfile::ExplicitLanguage, "te")
        );
        assert_eq!(
            reconcile_profile_and_language(Some("indian_english"), "en-IN"),
            (RecognitionProfile::IndianEnglish, "en")
        );
        assert_eq!(
            RecognitionProfile::parse("explicit").as_str(),
            "explicit_language"
        );
        assert_eq!(
            RecognitionProfile::parse("custom").as_str(),
            "explicit_language"
        );
        assert_eq!(canonical_language_code("en-US"), Some("en"));
        assert_eq!(canonical_language_code("en_GB"), Some("en"));
        assert_eq!(canonical_language_code("xx"), None);
    }

    #[test]
    fn merged_vocabulary_prioritizes_custom_and_deduplicates() {
        let custom = vec!["databricks".to_string(), "DeskScribe".to_string()];
        let merged = merged_vocabulary("data_engineering", &custom, 40);
        assert_eq!(merged[0], "databricks");
        assert_eq!(merged[1], "DeskScribe");
        assert!(merged.iter().any(|t| t == "Snowflake"));
        assert_eq!(
            merged
                .iter()
                .filter(|t| t.eq_ignore_ascii_case("databricks"))
                .count(),
            1
        );
    }

    #[test]
    fn validate_corrections_accepts_valid_and_rejects_oversized() {
        assert!(
            validate_corrections(&json!([
                {"heard": "Data breaks", "preferred": "Databricks"},
                {"from": "sequel", "to": "SQL", "profile": "data_engineering"}
            ]))
            .is_ok()
        );
        assert!(validate_corrections(&json!([{"heard": "", "preferred": "Databricks"}])).is_err());
    }

    #[test]
    fn legacy_language_without_profile_reconciles_to_explicit_language() {
        for (raw_profile, raw_lang) in [(None, "hi"), (Some(""), "hi"), (Some("  "), "HI")] {
            let (profile, token) = reconcile_profile_and_language(raw_profile, raw_lang);
            assert_eq!(profile, RecognitionProfile::ExplicitLanguage);
            assert_eq!(profile.as_str(), "explicit_language");
            assert_eq!(token, "hi");
            assert_ne!(profile, RecognitionProfile::GeneralEnglish);
        }
    }

    #[test]
    fn merged_vocabulary_respects_custom_vs_correction_term_filtering() {
        let base_only = vec!["Snowflake".to_string()];
        let without_corrections = merged_vocabulary("general", &base_only, 40);
        assert_eq!(without_corrections, vec!["Snowflake".to_string()]);
        assert!(!without_corrections.iter().any(|t| t == "Databricks"));

        let with_corrections = vec!["Snowflake".to_string(), "Databricks".to_string()];
        let merged = merged_vocabulary("general", &with_corrections, 40);
        assert_eq!(
            merged,
            vec!["Snowflake".to_string(), "Databricks".to_string()]
        );
    }

    #[test]
    fn build_active_hints_respects_toggles_deduplication_and_limit() {
        let custom = vec!["databricks".to_string(), "DeskScribe".to_string()];
        let corrections = vec!["Databricks".to_string(), "PostgreSQL".to_string(), "AcmeCorp".to_string()];

        assert!(
            build_active_hints("data_engineering", &custom, true, &corrections, true, true, 40)
                .is_empty()
        );

        let vocab_only =
            build_active_hints("general", &custom, true, &corrections, false, false, 40);
        assert_eq!(
            vocab_only,
            vec!["databricks".to_string(), "DeskScribe".to_string()]
        );

        let corrections_only =
            build_active_hints("data_engineering", &custom, false, &corrections, true, false, 40);
        assert_eq!(
            corrections_only,
            vec![
                "Databricks".to_string(),
                "PostgreSQL".to_string(),
                "AcmeCorp".to_string()
            ]
        );

        let combined =
            build_active_hints("general", &custom, true, &corrections, true, false, 4);
        assert_eq!(
            combined,
            vec![
                "databricks".to_string(),
                "DeskScribe".to_string(),
                "PostgreSQL".to_string(),
                "AcmeCorp".to_string()
            ]
        );
        assert_eq!(
            build_active_hints("general", &custom, true, &corrections, true, false, 2).len(),
            2
        );
    }
}
