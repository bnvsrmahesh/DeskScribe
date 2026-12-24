use crate::jobs::is_exact_non_speech_annotation;
use crate::projects::{ProjectRecord, TermKind};
use aho_corasick::{AhoCorasickBuilder, MatchKind};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use strsim::jaro_winkler;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptChunk {
    pub section_idx: usize,
    pub text: String,
    pub segment_indices: Vec<usize>,
    pub token_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LexicalEvidence {
    pub kind: String,
    pub term: String,
    pub points: f64,
    pub segment_indices: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LexicalScore {
    pub project_id: i64,
    pub project_name: String,
    pub raw_points: f64,
    pub normalized: f64,
    pub fuzzy_only: bool,
    pub has_ticket_match: bool,
    pub has_exclusion_hit: bool,
    pub evidence: Vec<LexicalEvidence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClassificationOutcome {
    Unassigned,
    NeedsReview,
    Proposed,
    AutoAssigned,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCandidate {
    pub project_id: i64,
    pub project_name: String,
    pub lexical: f64,
    pub semantic: Option<f64>,
    pub historical: Option<f64>,
    pub combined: f64,
    pub fuzzy_only: bool,
    pub reasons: Vec<String>,
    pub segment_indices: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thresholds {
    pub needs_review_min: f64,
    pub proposed_min: f64,
    pub auto_file_min: f64,
    pub auto_file_margin: f64,
    pub min_margin: f64,
    pub allow_auto_file: bool,
}

pub const DEFAULT_RECOMMENDED_EMBEDDING_MODEL: &str = "multilingual-e5-small";
pub const CALIBRATED_HYBRID_WEIGHTS: [f64; 3] = [0.50, 0.30, 0.20];
pub const CALIBRATED_NO_HISTORY_WEIGHTS: [f64; 3] = [0.50, 0.50, 0.00];

/// Returns the benchmark-calibrated `[w_lex, w_sem, w_hist]` weights for a specific model and history mode.
pub fn calibrated_weights_for_model(model_id: &str, use_history: bool) -> [f64; 3] {
    match (model_id, use_history) {
        ("multilingual-e5-small", false) => [0.50, 0.50, 0.00],
        ("multilingual-e5-small", true) => [0.50, 0.30, 0.20],
        ("bge-small-en-v1.5", false) => [0.50, 0.50, 0.00],
        ("bge-small-en-v1.5", true) => [0.35, 0.40, 0.25],
        (_, true) => CALIBRATED_HYBRID_WEIGHTS,
        (_, false) => CALIBRATED_NO_HISTORY_WEIGHTS,
    }
}

/// Exact model + configuration descriptor checked before automatic filing can be unlocked.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoFileConfig<'a> {
    pub model_id: &'a str,
    pub revision: &'a str,
    pub algorithm_version: &'a str,
    pub weights: [f64; 3],
    pub use_history: bool,
}

#[derive(Clone, Copy, Debug)]
struct VerifiedAutoFileEntry {
    model_id: &'static str,
    revision: &'static str,
    algorithm_version: &'static str,
    weights: [f64; 3],
    use_history: bool,
}

/// Verified configurations that passed the duplicate-free (`dupes=0`), series-separated,
/// 62-minute (`43..44` chunks) offline CPU ONNX benchmark gate (>=98% precision, >=50% coverage,
/// >=100 held-out auto decisions, 0 safety violations). Populated ONLY from observed clean runs.
const VERIFIED_AUTO_FILE_CONFIGS: &[VerifiedAutoFileEntry] = &[
    VerifiedAutoFileEntry {
        model_id: "multilingual-e5-small",
        revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
        algorithm_version: "algo-v1",
        weights: [0.50, 0.50, 0.00],
        use_history: false,
    },
    VerifiedAutoFileEntry {
        model_id: "multilingual-e5-small",
        revision: "614241f622f53c4eeff9890bdc4f31cfecc418b3",
        algorithm_version: "algo-v1",
        weights: [0.50, 0.30, 0.20],
        use_history: true,
    },
    VerifiedAutoFileEntry {
        model_id: "bge-small-en-v1.5",
        revision: "ea104dacec62c0de699686887e3f920caeb4f3e3",
        algorithm_version: "algo-v1",
        weights: [0.50, 0.50, 0.00],
        use_history: false,
    },
    VerifiedAutoFileEntry {
        model_id: "bge-small-en-v1.5",
        revision: "ea104dacec62c0de699686887e3f920caeb4f3e3",
        algorithm_version: "algo-v1",
        weights: [0.35, 0.40, 0.25],
        use_history: true,
    },
];

pub fn is_auto_file_eligible(cfg: &AutoFileConfig<'_>) -> bool {
    VERIFIED_AUTO_FILE_CONFIGS.iter().any(|entry| {
        entry.model_id == cfg.model_id
            && entry.revision == cfg.revision
            && entry.algorithm_version == cfg.algorithm_version
            && entry.use_history == cfg.use_history
            && (entry.weights[0] - cfg.weights[0]).abs() < 1e-6
            && (entry.weights[1] - cfg.weights[1]).abs() < 1e-6
            && (entry.weights[2] - cfg.weights[2]).abs() < 1e-6
    })
}

impl Thresholds {
    /// Calibrated thresholds for verified hybrid semantic models.
    /// `allow_auto_file` is enabled ONLY when the user explicitly opts in AND the active
    /// model/revision/algorithm/weights/history configuration is verified eligible.
    pub fn calibrated_for_config(cfg: &AutoFileConfig<'_>, user_opted_in_auto_file: bool) -> Self {
        Self {
            needs_review_min: 0.30,
            proposed_min: 0.48,
            auto_file_min: 0.68,
            auto_file_margin: 0.12,
            min_margin: 0.10,
            allow_auto_file: user_opted_in_auto_file && is_auto_file_eligible(cfg),
        }
    }
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            needs_review_min: 0.30,
            proposed_min: 0.48,
            auto_file_min: 0.80,
            auto_file_margin: 0.18,
            min_margin: 0.10,
            allow_auto_file: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassificationDecision {
    pub outcome: ClassificationOutcome,
    pub selected_project_id: Option<i64>,
    pub candidates: Vec<ProjectCandidate>,
    pub conflict_detected: bool,
    pub reason_codes: Vec<String>,
}

pub trait SuggestionProvider: Send + Sync {
    fn suggest(
        &self,
        chunks: &[TranscriptChunk],
        title_hint: Option<&str>,
        projects: &[ProjectRecord],
        thresholds: &Thresholds,
    ) -> ClassificationDecision;
}

pub struct LexicalSuggestionEngine;

impl SuggestionProvider for LexicalSuggestionEngine {
    fn suggest(
        &self,
        chunks: &[TranscriptChunk],
        title_hint: Option<&str>,
        projects: &[ProjectRecord],
        thresholds: &Thresholds,
    ) -> ClassificationDecision {
        let lex = score_lexical(chunks, title_hint, projects);
        combine_hybrid_scores(&lex, None, None, [0.45, 0.35, 0.20], thresholds)
    }
}

fn estimate_token_units(word: &str) -> usize {
    // Conservative subword estimate: ASCII words ~1 token per <=6 chars; non-ASCII / Indic scripts ~1 token per 2-3 chars.
    let char_count = word.chars().count();
    if word.is_ascii() {
        (char_count.max(1) + 5) / 6
    } else {
        (char_count.max(1) + 1) / 2
    }
}

pub fn clean_and_chunk_segments(
    lines: &[Value],
    max_tokens: usize,
    overlap: usize,
) -> Vec<TranscriptChunk> {
    let cap = max_tokens.max(1);
    let ov = overlap.min(cap.saturating_sub(1));

    // Flatten into (segment_index, word, token_units) so even a single very long segment is cleanly split <= cap.
    let mut flat_words: Vec<(usize, String, usize)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let raw = line
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw.is_empty() || is_exact_non_speech_annotation(raw) {
            continue;
        }
        for word in raw.split_whitespace() {
            let units = estimate_token_units(word).min(cap);
            flat_words.push((idx, word.to_string(), units));
        }
    }

    if flat_words.is_empty() {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let mut i = 0usize;
    while i < flat_words.len() {
        let mut texts = Vec::new();
        let mut seg_indices = Vec::new();
        let mut token_count = 0usize;
        let start_i = i;

        while i < flat_words.len() {
            let w_units = flat_words[i].2;
            if token_count > 0 && token_count + w_units > cap {
                break;
            }
            if seg_indices.last().copied() != Some(flat_words[i].0) {
                seg_indices.push(flat_words[i].0);
            }
            texts.push(flat_words[i].1.clone());
            token_count += w_units;
            i += 1;
            if token_count >= cap {
                break;
            }
        }

        chunks.push(TranscriptChunk {
            section_idx: chunks.len(),
            text: texts.join(" "),
            segment_indices: seg_indices,
            token_count,
        });

        if i >= flat_words.len() {
            break;
        }

        if ov > 0 {
            let mut back_tokens = 0usize;
            let mut next_i = i;
            while next_i > start_i + 1 && back_tokens < ov {
                next_i -= 1;
                back_tokens += flat_words[next_i].2;
            }
            if next_i > start_i && next_i < i {
                i = next_i;
            }
        }
    }

    chunks
}

fn is_unicode_word_char(c: char) -> bool {
    if c.is_alphanumeric() || c == '_' {
        return true;
    }
    // Combining marks and Indic matras/viramas/anusvara/visarga/nukta are part of words, never boundaries.
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957
            | 0x0962..=0x0963
            | 0x0C00..=0x0C04
            | 0x0C3E..=0x0C56
            | 0x0C62..=0x0C63
            | 0x0981..=0x0983
            | 0x09BC..=0x09CD
            | 0x0A01..=0x0A03
            | 0x0A3C..=0x0A4D
            | 0x0B82..=0x0BCD
            | 0x0C80..=0x0CD6
            | 0x0D00..=0x0D4D
            | 0x200C..=0x200D
    )
}

fn is_word_boundary_match(haystack: &str, start: usize, end: usize) -> bool {
    let left_ok = if start == 0 {
        true
    } else {
        haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_unicode_word_char(c))
    };
    let right_ok = if end >= haystack.len() {
        true
    } else {
        haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_unicode_word_char(c))
    };
    left_ok && right_ok
}

fn build_ticket_regex(prefix_raw: &str) -> Option<Regex> {
    let trimmed = prefix_raw.trim().trim_end_matches('-').trim();
    if trimmed.is_empty() {
        return None;
    }
    let escaped = regex::escape(trimmed);
    let pattern = format!(r"(?i)\b{escaped}(?:-|\s+)\d+\b");
    Regex::new(&pattern).ok()
}

pub fn score_lexical(
    chunks: &[TranscriptChunk],
    title_hint: Option<&str>,
    projects: &[ProjectRecord],
) -> Vec<LexicalScore> {
    // Deduplicate segment texts across overlapping chunks so overlap never double-counts.
    let mut corpus_units: Vec<(Option<usize>, String, bool)> = Vec::new();
    if let Some(title) = title_hint.map(str::trim).filter(|s| !s.is_empty()) {
        corpus_units.push((None, title.to_lowercase(), true));
    }
    let mut seen_segments: HashSet<usize> = HashSet::new();
    for chunk in chunks {
        let novel: Vec<usize> = chunk
            .segment_indices
            .iter()
            .copied()
            .filter(|idx| seen_segments.insert(*idx))
            .collect();
        if novel.is_empty() && !chunk.segment_indices.is_empty() {
            continue;
        }
        let rep = novel.first().copied();
        corpus_units.push((rep, chunk.text.to_lowercase(), false));
    }

    let mut scores = Vec::new();

    for project in projects {
        if project.archived_at.is_some() {
            continue;
        }

        #[derive(Clone)]
        struct PatternEntry {
            kind: &'static str,
            term: String,
            pattern_lower: String,
            points: f64,
            is_exclusion: bool,
        }

        let mut patterns: Vec<PatternEntry> = Vec::new();
        let mut ticket_regexes: Vec<(String, Regex)> = Vec::new();
        let mut fuzzy_targets: Vec<(String, String)> = Vec::new();

        let proj_name_trim = project.name.trim();
        if !proj_name_trim.is_empty() {
            let lower = proj_name_trim.to_lowercase();
            patterns.push(PatternEntry {
                kind: "exact_name",
                term: proj_name_trim.to_string(),
                pattern_lower: lower.clone(),
                points: 4.5,
                is_exclusion: false,
            });
            if proj_name_trim.chars().count() >= 6 {
                fuzzy_targets.push((proj_name_trim.to_string(), lower));
            }
        }

        let code_trim = project.code.trim();
        if code_trim.len() >= 2 {
            patterns.push(PatternEntry {
                kind: "code",
                term: code_trim.to_string(),
                pattern_lower: code_trim.to_lowercase(),
                points: 4.0,
                is_exclusion: false,
            });
        }

        for term in &project.terms {
            let val = term.value.trim();
            if val.is_empty() {
                continue;
            }
            let lower = val.to_lowercase();
            match term.kind {
                TermKind::TicketPrefix => {
                    if let Some(re) = build_ticket_regex(val) {
                        ticket_regexes.push((val.to_string(), re));
                    }
                }
                TermKind::Alias => {
                    patterns.push(PatternEntry {
                        kind: "alias",
                        term: val.to_string(),
                        pattern_lower: lower.clone(),
                        points: 4.5,
                        is_exclusion: false,
                    });
                    if val.chars().count() >= 6 {
                        fuzzy_targets.push((val.to_string(), lower));
                    }
                }
                TermKind::RecurringTitle => {
                    patterns.push(PatternEntry {
                        kind: "recurring_title",
                        term: val.to_string(),
                        pattern_lower: lower,
                        points: 4.0,
                        is_exclusion: false,
                    });
                }
                TermKind::TranscriptionVariant => {
                    patterns.push(PatternEntry {
                        kind: "transcription_variant",
                        term: val.to_string(),
                        pattern_lower: lower,
                        points: 4.0,
                        is_exclusion: false,
                    });
                }
                TermKind::Vocabulary => {
                    patterns.push(PatternEntry {
                        kind: "vocabulary",
                        term: val.to_string(),
                        pattern_lower: lower,
                        points: 2.5,
                        is_exclusion: false,
                    });
                }
                TermKind::Keyword => {
                    patterns.push(PatternEntry {
                        kind: "keyword",
                        term: val.to_string(),
                        pattern_lower: lower,
                        points: 2.0,
                        is_exclusion: false,
                    });
                }
                TermKind::Person => {
                    patterns.push(PatternEntry {
                        kind: "person",
                        term: val.to_string(),
                        pattern_lower: lower,
                        points: 1.5,
                        is_exclusion: false,
                    });
                }
                TermKind::Exclusion => {
                    patterns.push(PatternEntry {
                        kind: "exclusion",
                        term: val.to_string(),
                        pattern_lower: lower,
                        points: -5.0,
                        is_exclusion: true,
                    });
                }
            }
        }

        let mut evidence_map: HashMap<(String, String), (f64, BTreeSet<usize>)> = HashMap::new();
        let mut has_ticket_match = false;
        let mut has_exclusion_hit = false;
        let mut has_non_fuzzy = false;

        // 1. Ticket prefix regex matches.
        for (term, re) in &ticket_regexes {
            let mut matched_spans: HashSet<String> = HashSet::new();
            let mut segs: BTreeSet<usize> = BTreeSet::new();
            for (seg_opt, text, is_title) in &corpus_units {
                for m in re.find_iter(text) {
                    let span = m.as_str().to_lowercase();
                    if matched_spans.insert(span) {
                        if let Some(s) = seg_opt {
                            segs.insert(*s);
                        }
                        let pts = if *is_title { 7.0 } else { 6.0 };
                        let entry = evidence_map
                            .entry(("ticket_prefix".to_string(), term.clone()))
                            .or_insert_with(|| (0.0, BTreeSet::new()));
                        entry.0 = (entry.0 + pts).min(12.0);
                        entry.1.extend(segs.iter().copied());
                        has_ticket_match = true;
                        has_non_fuzzy = true;
                    }
                }
            }
        }

        // 2. Aho-Corasick exact/case-insensitive word-boundary matches.
        if !patterns.is_empty() {
            let ac_patterns: Vec<&str> = patterns.iter().map(|p| p.pattern_lower.as_str()).collect();
            if let Ok(ac) = AhoCorasickBuilder::new()
                .match_kind(MatchKind::LeftmostLongest)
                .build(&ac_patterns)
            {
                for (seg_opt, text, is_title) in &corpus_units {
                    let mut hit_in_unit: HashSet<usize> = HashSet::new();
                    for mat in ac.find_iter(text) {
                        let pidx = mat.pattern().as_usize();
                        if !is_word_boundary_match(text, mat.start(), mat.end()) {
                            continue;
                        }
                        if !hit_in_unit.insert(pidx) {
                            continue;
                        }
                        let p = &patterns[pidx];
                        let title_mult = if *is_title && !p.is_exclusion { 1.35 } else { 1.0 };
                        let delta = p.points * title_mult;
                        let key = (p.kind.to_string(), p.term.clone());
                        let entry = evidence_map
                            .entry(key)
                            .or_insert_with(|| (0.0, BTreeSet::new()));
                        if p.is_exclusion {
                            entry.0 = entry.0.min(delta);
                            has_exclusion_hit = true;
                        } else {
                            // Cap repeat accumulation per term cleanly.
                            entry.0 = (entry.0 + delta).min(p.points * 1.6);
                            has_non_fuzzy = true;
                        }
                        if let Some(s) = seg_opt {
                            entry.1.insert(*s);
                        }
                    }
                }
            }
        }

        // 3. Cautious Jaro-Winkler (>= 0.90) ONLY on project names/aliases >= 6 chars when no exact match occurred.
        if !has_non_fuzzy && !fuzzy_targets.is_empty() {
            let mut best_fuzzy: Option<(String, f64, Option<usize>)> = None;
            for (seg_opt, text, _) in &corpus_units {
                for raw_tok in text.split(|c: char| !c.is_alphanumeric()) {
                    if raw_tok.chars().count() < 6 {
                        continue;
                    }
                    for (orig_target, target_lower) in &fuzzy_targets {
                        if target_lower.contains(' ') {
                            continue;
                        }
                        let sim = jaro_winkler(raw_tok, target_lower);
                        if sim >= 0.90
                            && best_fuzzy.as_ref().is_none_or(|(_, best_sim, _)| sim > *best_sim)
                        {
                            best_fuzzy = Some((orig_target.clone(), sim, *seg_opt));
                        }
                    }
                }
            }
            if let Some((term, _, seg_opt)) = best_fuzzy {
                let mut segs = BTreeSet::new();
                if let Some(s) = seg_opt {
                    segs.insert(s);
                }
                evidence_map.insert(("fuzzy".to_string(), term), (2.0, segs));
            }
        }

        let mut evidence: Vec<LexicalEvidence> = evidence_map
            .into_iter()
            .map(|((kind, term), (points, segs))| LexicalEvidence {
                kind,
                term,
                points,
                segment_indices: segs.into_iter().collect(),
            })
            .collect();
        evidence.sort_by(|a, b| {
            b.points
                .abs()
                .partial_cmp(&a.points.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.term.cmp(&b.term))
        });

        let raw_points: f64 = evidence.iter().map(|e| e.points).sum();
        let normalized = (raw_points / 12.0).clamp(0.0, 1.0);
        let fuzzy_only = !has_non_fuzzy && evidence.iter().any(|e| e.kind == "fuzzy");

        scores.push(LexicalScore {
            project_id: project.id,
            project_name: project.name.clone(),
            raw_points,
            normalized,
            fuzzy_only,
            has_ticket_match,
            has_exclusion_hit,
            evidence,
        });
    }

    scores.sort_by(|a, b| {
        b.normalized
            .partial_cmp(&a.normalized)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.project_id.cmp(&b.project_id))
    });
    scores
}

pub fn combine_hybrid_scores(
    lex: &[LexicalScore],
    sem: Option<&[f64]>,
    hist: Option<&[f64]>,
    weights: [f64; 3],
    thresholds: &Thresholds,
) -> ClassificationDecision {
    if lex.is_empty() {
        return ClassificationDecision {
            outcome: ClassificationOutcome::Unassigned,
            selected_project_id: None,
            candidates: Vec::new(),
            conflict_detected: false,
            reason_codes: vec!["no_projects".to_string()],
        };
    }

    let w_lex = weights[0].max(0.0);
    let w_sem = if sem.is_some() { weights[1].max(0.0) } else { 0.0 };
    let w_hist = if hist.is_some() { weights[2].max(0.0) } else { 0.0 };
    let w_sum = (w_lex + w_sem + w_hist).max(1e-9);

    let mut ranked: Vec<(ProjectCandidate, bool, f64)> = Vec::with_capacity(lex.len());
    for (idx, item) in lex.iter().enumerate() {
        let sem_val = sem.and_then(|s| s.get(idx).copied()).map(|v| v.clamp(0.0, 1.0));
        let hist_val = hist.and_then(|h| h.get(idx).copied()).map(|v| v.clamp(0.0, 1.0));

        let combined = (item.normalized * w_lex
            + sem_val.unwrap_or(0.0) * w_sem
            + hist_val.unwrap_or(0.0) * w_hist)
            / w_sum;

        let mut reasons: Vec<String> = item
            .evidence
            .iter()
            .take(5)
            .map(|e| format!("{}:{}", e.kind, e.term))
            .collect();
        if let Some(sv) = sem_val {
            reasons.push(format!("semantic:{sv:.2}"));
        }
        if let Some(hv) = hist_val {
            reasons.push(format!("historical:{hv:.2}"));
        }

        let mut segs = BTreeSet::new();
        for ev in &item.evidence {
            segs.extend(ev.segment_indices.iter().copied());
        }

        ranked.push((
            ProjectCandidate {
                project_id: item.project_id,
                project_name: item.project_name.clone(),
                lexical: item.normalized,
                semantic: sem_val,
                historical: hist_val,
                combined,
                fuzzy_only: item.fuzzy_only,
                reasons,
                segment_indices: segs.into_iter().collect(),
            },
            item.has_ticket_match && item.raw_points >= 4.0,
            item.raw_points,
        ));
    }

    ranked.sort_by(|a, b| {
        b.0.combined
            .partial_cmp(&a.0.combined)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.project_id.cmp(&b.0.project_id))
    });

    let strong_ticket_projects = ranked.iter().filter(|(_, strong_ticket, _)| *strong_ticket).count();
    let top = &ranked[0].0;
    let second_score = ranked.get(1).map(|r| r.0.combined).unwrap_or(0.0);
    let margin = top.combined - second_score;

    let mut reason_codes = Vec::new();
    let mut conflict_detected = false;

    if strong_ticket_projects >= 2 {
        conflict_detected = true;
        reason_codes.push("conflicting_project_signals".to_string());
    } else if ranked.len() >= 2
        && top.combined >= thresholds.needs_review_min
        && margin < thresholds.min_margin
    {
        conflict_detected = true;
        reason_codes.push("conflicting_project_signals".to_string());
    }

    if sem.is_none() {
        reason_codes.push("lexical_only_mode".to_string());
    }
    if top.fuzzy_only {
        reason_codes.push("fuzzy_only_evidence".to_string());
    }

    let (outcome, selected_project_id) = if conflict_detected {
        (ClassificationOutcome::NeedsReview, Some(top.project_id))
    } else if top.combined < thresholds.needs_review_min {
        reason_codes.push("below_threshold".to_string());
        (ClassificationOutcome::Unassigned, None)
    } else if thresholds.allow_auto_file
        && sem.is_some()
        && !top.fuzzy_only
        && top.combined >= thresholds.auto_file_min
        && margin >= thresholds.auto_file_margin
    {
        reason_codes.push("high_confidence_auto".to_string());
        (ClassificationOutcome::AutoAssigned, Some(top.project_id))
    } else if top.combined >= thresholds.proposed_min {
        reason_codes.push("proposed_match".to_string());
        (ClassificationOutcome::Proposed, Some(top.project_id))
    } else {
        reason_codes.push("low_confidence_review".to_string());
        (ClassificationOutcome::NeedsReview, Some(top.project_id))
    };

    let candidates = ranked.into_iter().take(3).map(|(c, _, _)| c).collect();

    ClassificationDecision {
        outcome,
        selected_project_id,
        candidates,
        conflict_detected,
        reason_codes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_schema::Audience;
    use crate::projects::ProjectTerm;
    use serde_json::json;

    fn make_project(id: i64, name: &str, code: &str, terms: Vec<(TermKind, &str)>) -> ProjectRecord {
        ProjectRecord {
            id,
            name: name.to_string(),
            normalized_name: name.to_lowercase(),
            folder_key: name.to_string(),
            description: String::new(),
            client: String::new(),
            code: code.to_string(),
            color: String::new(),
            default_audience: Audience::Unknown,
            archived_at: None,
            revision: 1,
            created_at: "2026-12-24T00:00:00Z".into(),
            updated_at: "2026-12-24T00:00:00Z".into(),
            terms: terms
                .into_iter()
                .enumerate()
                .map(|(i, (kind, v))| ProjectTerm {
                    id: (i + 1) as i64,
                    project_id: id,
                    kind,
                    value: v.to_string(),
                    normalized_value: v.to_lowercase(),
                })
                .collect(),
        }
    }

    #[test]
    fn shared_person_alone_stays_unassigned() {
        let projects = vec![
            make_project(1, "Phoenix", "PHX", vec![(TermKind::Person, "Ravi")]),
            make_project(2, "Atlas", "ATL", vec![(TermKind::Person, "Ravi")]),
        ];
        let chunks = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "Ravi has an update"})],
            256,
            32,
        );
        let lex = score_lexical(&chunks, None, &projects);
        let decision = combine_hybrid_scores(&lex, None, None, [0.45, 0.35, 0.20], &Thresholds::default());
        assert_eq!(decision.outcome, ClassificationOutcome::Unassigned);
        assert_eq!(decision.selected_project_id, None);
    }

    #[test]
    fn ticket_match_identifies_phoenix_and_conflicting_tickets_trigger_review() {
        let projects = vec![
            make_project(1, "Phoenix", "PHX", vec![(TermKind::TicketPrefix, "PHX-")]),
            make_project(2, "Atlas", "ATL", vec![(TermKind::TicketPrefix, "ATL-")]),
        ];

        let chunks_ok = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "Yesterday we completed PHX-482. Today we deploy UAT. No blockers."})],
            256,
            32,
        );
        let lex_ok = score_lexical(&chunks_ok, None, &projects);
        let decision_ok = combine_hybrid_scores(&lex_ok, None, None, [0.45, 0.35, 0.20], &Thresholds::default());
        assert_eq!(decision_ok.selected_project_id, Some(1));
        assert_eq!(decision_ok.outcome, ClassificationOutcome::Proposed);
        assert!(!decision_ok.conflict_detected);

        let chunks_conflict = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "Atlas is waiting for PHX-482 and ATL-91"})],
            256,
            32,
        );
        let lex_conflict = score_lexical(&chunks_conflict, None, &projects);
        let decision_conflict =
            combine_hybrid_scores(&lex_conflict, None, None, [0.45, 0.35, 0.20], &Thresholds::default());
        assert_eq!(decision_conflict.outcome, ClassificationOutcome::NeedsReview);
        assert!(decision_conflict.conflict_detected);
        assert!(
            decision_conflict
                .reason_codes
                .contains(&"conflicting_project_signals".to_string())
        );
    }

    #[test]
    fn exclusion_suppresses_false_match_and_transcription_variant_matches() {
        let projects = vec![make_project(
            1,
            "Phoenix",
            "PHX",
            vec![
                (TermKind::Exclusion, "Phoenix Arizona"),
                (TermKind::TranscriptionVariant, "Feenix"),
            ],
        )];

        let excluded = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "My flight to Phoenix Arizona is tomorrow."})],
            256,
            32,
        );
        let lex_ex = score_lexical(&excluded, None, &projects);
        assert!(lex_ex[0].has_exclusion_hit);
        assert_eq!(lex_ex[0].normalized, 0.0);

        let variant = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "The Feenix deployment is ready for review."})],
            256,
            32,
        );
        let lex_var = score_lexical(&variant, None, &projects);
        assert!(lex_var[0].normalized >= 0.30);
    }

    #[test]
    fn fuzzy_never_auto_files_and_skips_short_acronyms() {
        let projects = vec![make_project(1, "Phoenix", "PHX", vec![])];
        let short_typo = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "PHZ is unrelated"})],
            256,
            32,
        );
        assert_eq!(score_lexical(&short_typo, None, &projects)[0].normalized, 0.0);

        let long_typo = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "Phoenex rollout"})],
            256,
            32,
        );
        let lex = score_lexical(&long_typo, None, &projects);
        assert!(lex[0].fuzzy_only);
        let thresholds = Thresholds {
            allow_auto_file: true,
            auto_file_min: 0.10,
            auto_file_margin: 0.05,
            ..Default::default()
        };
        let decision = combine_hybrid_scores(&lex, Some(&[0.95]), None, [0.45, 0.35, 0.20], &thresholds);
        assert_ne!(decision.outcome, ClassificationOutcome::AutoAssigned);
    }

    #[test]
    fn non_speech_stripped_and_lexical_only_never_auto_files() {
        let chunks = clean_and_chunk_segments(
            &[
                json!({"ms": 0, "speaker": "Me", "text": "[Silence]"}),
                json!({"ms": 1000, "speaker": "Me", "text": "[BLANK_AUDIO]"}),
                json!({"ms": 2000, "speaker": "Me", "text": "Yes."}),
                json!({"ms": 3000, "speaker": "Me", "text": "Please pause the recording."}),
            ],
            256,
            32,
        );
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].text, "Yes. Please pause the recording.");
        assert_eq!(chunks[0].segment_indices, vec![2, 3]);

        let projects = vec![make_project(
            1,
            "Phoenix",
            "PHX",
            vec![(TermKind::TicketPrefix, "PHX-")],
        )];
        let strong = clean_and_chunk_segments(
            &[json!({"ms": 0, "speaker": "Me", "text": "Phoenix PHX-101 PHX-102"})],
            256,
            32,
        );
        let lex = score_lexical(&strong, Some("Phoenix"), &projects);
        let thresholds = Thresholds {
            allow_auto_file: true,
            ..Default::default()
        };
        // Lexical-only (sem = None) MUST NEVER auto-file even when allow_auto_file = true!
        let lex_only = combine_hybrid_scores(&lex, None, None, [0.45, 0.35, 0.20], &thresholds);
        assert_ne!(lex_only.outcome, ClassificationOutcome::AutoAssigned);

        // With semantic signal present and high score + margin, auto-file IS permitted.
        let hybrid = combine_hybrid_scores(&lex, Some(&[0.95]), None, [0.45, 0.35, 0.20], &thresholds);
        assert_eq!(hybrid.outcome, ClassificationOutcome::AutoAssigned);
    }
}
