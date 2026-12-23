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
}

impl RecognitionProfile {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "indian_english" | "indian-english" | "en_in" => Self::IndianEnglish,
            "auto_detect" | "auto-detect" | "auto" => Self::AutoDetect,
            "multilingual" | "mixed" | "code_switching" => Self::Multilingual,
            _ => Self::GeneralEnglish,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::GeneralEnglish => "general_english",
            Self::IndianEnglish => "indian_english",
            Self::AutoDetect => "auto_detect",
            Self::Multilingual => "multilingual",
        }
    }

    /// Resolve the actual Whisper language token.
    /// Whisper uses "en" for English; never pass an unsupported "en-IN" token.
    pub fn whisper_language_token<'a>(&self, _requested_language: &'a str) -> &'a str {
        match self {
            Self::GeneralEnglish | Self::IndianEnglish => "en",
            Self::AutoDetect | Self::Multilingual => "auto",
        }
    }

    /// Recommended local model ID for this profile given GPU availability.
    pub fn recommended_model(&self, gpu_available: bool) -> &'static str {
        match (self, gpu_available) {
            (Self::IndianEnglish | Self::Multilingual, true) => "large-v3-turbo-q5_0",
            (Self::IndianEnglish | Self::Multilingual, false) => "medium",
            (Self::GeneralEnglish | Self::AutoDetect, true) => "large-v3-turbo-q5_0",
            (Self::GeneralEnglish | Self::AutoDetect, false) => "small",
        }
    }

    /// Non-intrusive domain-neutral recognition hint for the selected profile.
    /// Preserves original spoken words (e.g. lakh, crore) without translating or altering accent.
    pub fn prompt_hint(&self) -> &'static str {
        match self {
            Self::IndianEnglish => "Indian English business meeting; preserve terms like lakh, crore, GST, UPI, INR, and technical acronyms.",
            Self::Multilingual => "Multilingual meeting; preserve spoken words verbatim without translating.",
            Self::GeneralEnglish | Self::AutoDetect => "",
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
        assert_eq!(p.whisper_language_token("hi"), "en");
        assert_eq!(RecognitionProfile::GeneralEnglish.whisper_language_token("fr"), "en");
        assert!(!p.prompt_hint().is_empty());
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
}
