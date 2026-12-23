use serde_json::{Value, json};
use std::collections::HashSet;

pub fn channels(bytes: &[u8]) -> (Vec<f32>, Vec<f32>) {
    bytes
        .chunks_exact(4)
        .map(|v| {
            (
                i16::from_le_bytes([v[0], v[1]]) as f32 / 32768.,
                i16::from_le_bytes([v[2], v[3]]) as f32 / 32768.,
            )
        })
        .unzip()
}

pub fn silent(data: &[f32]) -> bool {
    data.iter().all(|v| v.abs() < 0.0005)
}

pub fn default_speaker(source: u8) -> &'static str {
    if source == 0 {
        "Me"
    } else {
        "Computer audio"
    }
}

pub fn segment(source: u8, ms: u64, end: u64, text: &str) -> Value {
    json!({
        "source": source,
        "ms": ms,
        "end": end,
        "speaker": default_speaker(source),
        "text": text.trim()
    })
}

fn is_word_separator(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || c.is_ascii_punctuation()
        || matches!(
            c,
            '♪' | '♫'
                | '♬'
                | '♩'
                | '♭'
                | '♮'
                | '♯'
                | '—'
                | '–'
                | '।'
                | '॥'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '…'
                | '•'
                | '·'
                | '¿'
                | '¡'
                | '«'
                | '»'
                | '、'
                | '。'
                | '，'
                | '！'
                | '？'
                | '：'
                | '；'
                | '（'
                | '）'
                | '「'
                | '」'
                | '『'
                | '』'
        )
}

pub fn normalized_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(is_word_separator)
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_exact_annotation_phrase(phrase: &str) -> bool {
    matches!(
        phrase,
        "silence"
            | "silent"
            | "blank audio"
            | "no speech"
            | "music"
            | "soft music"
            | "soft background music"
            | "background music"
            | "music playing"
            | "applause"
            | "noise"
            | "background noise"
            | "white noise"
            | "inaudible"
            | "unintelligible"
            | "laughter"
            | "laughing"
            | "cough"
            | "coughing"
            | "sigh"
            | "typing"
            | "keyboard typing"
            | "clicking"
            | "mouse click"
            | "static"
            | "bell"
            | "ringing"
            | "pause"
            | "crosstalk"
            | "foreign audio"
            | "foreign speech"
            | "chime"
    )
}

fn is_tag_gap_char(c: char) -> bool {
    is_word_separator(c) && !matches!(c, '[' | '(' | '*' | '<')
}

pub fn is_exact_non_speech_annotation(text: &str) -> bool {
    let mut rest = text.trim();
    if rest.is_empty() || rest.chars().all(is_word_separator) {
        return true;
    }
    let mut tag_count = 0usize;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(is_tag_gap_char);
        if rest.is_empty() {
            break;
        }
        let (close_pat, open_len) = if rest.starts_with('[') {
            ("]", 1)
        } else if rest.starts_with('(') {
            (")", 1)
        } else if rest.starts_with('*') {
            ("*", 1)
        } else if rest.starts_with("<<") {
            (">>", 2)
        } else {
            return false;
        };
        let after_open = &rest[open_len..];
        let Some(end_idx) = after_open.find(close_pat) else {
            return false;
        };
        let inner = &after_open[..end_idx];
        let cleaned = inner.to_lowercase().replace(['_', '-'], " ");
        let collapsed: String = cleaned
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = collapsed.trim_matches(is_word_separator);
        if !trimmed.is_empty() && !is_exact_annotation_phrase(trimmed) {
            return false;
        }
        tag_count += 1;
        rest = &after_open[end_idx + close_pat.len()..];
    }
    tag_count > 0
}

fn is_common_hallucination_phrase(norm: &str) -> bool {
    matches!(
        norm,
        "thank you"
            | "thanks for watching"
            | "thank you for watching"
            | "please subscribe"
            | "subscribe"
            | "subtitles by"
            | "bye"
            | "bye bye"
            | "you"
            | "mbc"
            | "amara org"
    )
}

fn has_repetition_loop(words: &[String]) -> bool {
    if words.len() < 6 {
        return false;
    }
    for n in 1..=3 {
        if words.len() >= n * 4 {
            let pattern = &words[0..n];
            let mut repeats = 0;
            for chunk in words.chunks_exact(n) {
                if chunk == pattern {
                    repeats += 1;
                }
            }
            if repeats >= 4 && repeats * n * 2 >= words.len() {
                return true;
            }
        }
    }
    false
}

/// Filters non-speech tags and low-evidence Whisper hallucinations while
/// preserving genuine spoken words ("silence", "thank you", "yes", "okay").
pub fn clean_segments(items: Vec<Value>) -> Vec<Value> {
    let mut kept = Vec::with_capacity(items.len());
    let mut last_norm_by_ch = [String::new(), String::new()];
    let mut repeat_count_by_ch = [0usize, 0usize];

    for item in items {
        let text = item["text"].as_str().unwrap_or("").trim();
        if is_exact_non_speech_annotation(text) {
            continue;
        }
        let words = normalized_words(text);
        if words.is_empty() {
            continue;
        }
        let ch = item["source"].as_u64().unwrap_or(0).min(1) as usize;
        let norm = words.join(" ");
        let no_speech = item["noSpeechProb"].as_f64().unwrap_or(0.0);
        let avg_logprob = item["avgLogProb"].as_f64().unwrap_or(0.0);
        let vad_prob = item["vadProb"].as_f64().unwrap_or(1.0);
        let weak_evidence = no_speech >= 0.55 || avg_logprob <= -0.95 || vad_prob < 0.35;

        if has_repetition_loop(&words) && (weak_evidence || no_speech >= 0.35) {
            continue;
        }

        if norm == last_norm_by_ch[ch] {
            repeat_count_by_ch[ch] += 1;
        } else {
            last_norm_by_ch[ch] = norm.clone();
            repeat_count_by_ch[ch] = 1;
        }

        if is_common_hallucination_phrase(&norm)
            && (weak_evidence || (repeat_count_by_ch[ch] >= 2 && vad_prob < 0.5))
        {
            continue;
        }

        kept.push(item);
    }
    kept
}

#[derive(Clone, Copy)]
enum OverlapMode {
    Boundary,
    IntraGroup { start_ms: u64, end_ms: u64 },
}

fn ensure_valid_bounds(item: &mut Value) -> (u64, u64) {
    let ms = item["ms"].as_u64().unwrap_or(0);
    let end = item["end"].as_u64().unwrap_or(ms).max(ms);
    if item["ms"].as_u64() != Some(ms) {
        item["ms"] = json!(ms);
    }
    if item["end"].as_u64() != Some(end) {
        item["end"] = json!(end);
    }
    (ms, end)
}

fn dedupe_into_with_mode(
    existing: &mut Vec<Value>,
    incoming: Vec<Value>,
    mode: OverlapMode,
) {
    if !existing.is_empty() && !incoming.is_empty() {
        let mut drop_indices = Vec::new();
        for item in &incoming {
            let source = item["source"].as_u64().unwrap_or(0);
            let ms = item["ms"].as_u64().unwrap_or(0);
            let end = item["end"].as_u64().unwrap_or(ms).max(ms);
            let in_words = normalized_words(item["text"].as_str().unwrap_or(""));
            if in_words.len() < 2 {
                continue;
            }
            for (idx, prev) in existing.iter().enumerate().rev() {
                let prev_src = prev["source"].as_u64().unwrap_or(0);
                if prev_src != source {
                    continue;
                }
                let prev_ms = prev["ms"].as_u64().unwrap_or(0);
                let prev_end = prev["end"].as_u64().unwrap_or(prev_ms).max(prev_ms);
                if prev_end.saturating_add(10_000) < ms {
                    break;
                }
                if ms >= prev_end {
                    continue;
                }
                if let OverlapMode::IntraGroup { start_ms, end_ms } = mode {
                    let win_lo = start_ms.saturating_sub(150);
                    let win_hi = end_ms.saturating_add(150);
                    if prev_end < win_lo || prev_ms > win_hi || end < win_lo || ms > win_hi {
                        continue;
                    }
                }
                let prev_words = normalized_words(prev["text"].as_str().unwrap_or(""));
                if !prev_words.is_empty()
                    && in_words.len() > prev_words.len()
                    && in_words[..prev_words.len()] == prev_words[..]
                {
                    drop_indices.push(idx);
                }
            }
        }
        if !drop_indices.is_empty() {
            drop_indices.sort_unstable();
            drop_indices.dedup();
            for idx in drop_indices.into_iter().rev() {
                existing.remove(idx);
            }
        }
    }
    let filtered = dedupe_with_mode(existing, incoming, mode);
    existing.extend(filtered);
}

/// Deduplicates incoming boundary segments against `existing`, replacing any
/// lookahead-truncated trailing fragment in `existing` only when `incoming` is
/// a strict full-prefix continuation sharing boundary adjacency.
pub fn dedupe_boundary_into(existing: &mut Vec<Value>, incoming: Vec<Value>) {
    dedupe_into_with_mode(existing, incoming, OverlapMode::Boundary);
}

/// Reconciles consecutive compacted VAD group segments across an explicit
/// intra-block overlap window `[overlap_start_ms..overlap_end_ms]`.
pub fn reconcile_group_overlap(
    existing: &mut Vec<Value>,
    incoming: Vec<Value>,
    overlap_start_ms: u64,
    overlap_end_ms: u64,
) {
    dedupe_into_with_mode(
        existing,
        incoming,
        OverlapMode::IntraGroup {
            start_ms: overlap_start_ms,
            end_ms: overlap_end_ms,
        },
    );
}

/// Removes duplicate words/segments introduced by boundary lookahead overlap.
pub fn dedupe_boundary(existing: &[Value], incoming: Vec<Value>) -> Vec<Value> {
    dedupe_with_mode(existing, incoming, OverlapMode::Boundary)
}

fn dedupe_with_mode(
    existing: &[Value],
    incoming: Vec<Value>,
    mode: OverlapMode,
) -> Vec<Value> {
    let mut out = Vec::with_capacity(incoming.len());
    for mut item in incoming {
        let source = item["source"].as_u64().unwrap_or(0);
        let (ms, end) = ensure_valid_bounds(&mut item);
        let text = item["text"].as_str().unwrap_or("").trim().to_string();
        let in_words = normalized_words(&text);
        if in_words.is_empty() {
            continue;
        }

        let mut drop_incoming = false;
        for prev in existing.iter().rev() {
            if prev["source"].as_u64().unwrap_or(0) != source {
                continue;
            }
            let prev_ms = prev["ms"].as_u64().unwrap_or(0);
            let prev_end = prev["end"].as_u64().unwrap_or(prev_ms).max(prev_ms);
            if prev_end.saturating_add(10_000) < ms {
                break;
            }
            if ms >= prev_end {
                continue;
            }
            if let OverlapMode::IntraGroup { start_ms, end_ms } = mode {
                let win_lo = start_ms.saturating_sub(150);
                let win_hi = end_ms.saturating_add(150);
                if prev_end < win_lo || prev_ms > win_hi || end < win_lo || ms > win_hi {
                    continue;
                }
            }
            let prev_words = normalized_words(prev["text"].as_str().unwrap_or(""));
            if prev_words.is_empty() {
                continue;
            }
            if in_words == prev_words && ms + 50 < prev_end {
                drop_incoming = true;
                break;
            }
            if in_words.len() < prev_words.len() && ms + 50 < prev_end {
                let contained = if in_words.len() >= 2 {
                    prev_words
                        .windows(in_words.len())
                        .any(|w| w == in_words.as_slice())
                } else {
                    ms >= prev_ms
                        && end <= prev_end
                        && prev_words.iter().any(|w| w == &in_words[0])
                };
                if contained {
                    drop_incoming = true;
                    break;
                }
            }
            let min_k = match mode {
                OverlapMode::Boundary => 2,
                OverlapMode::IntraGroup { start_ms, end_ms } => {
                    if prev_end > start_ms.saturating_sub(50)
                        && ms < end_ms.saturating_add(50)
                        && ms < prev_end
                    {
                        1
                    } else {
                        2
                    }
                }
            };
            let max_k = prev_words.len().min(in_words.len());
            let mut overlap_k = 0;
            if max_k >= min_k {
                for k in (min_k..=max_k).rev() {
                    if prev_words[prev_words.len() - k..] == in_words[..k] {
                        overlap_k = k;
                        break;
                    }
                }
            }
            if overlap_k > 0 {
                if overlap_k == in_words.len() {
                    drop_incoming = true;
                    break;
                }
                let trimmed = trim_leading_words(&text, overlap_k);
                if trimmed.is_empty() {
                    drop_incoming = true;
                    break;
                }
                let est_ms = ms
                    + ((end.saturating_sub(ms)) * overlap_k as u64)
                        / in_words.len().max(1) as u64;
                let new_ms = est_ms.max(prev_ms).min(end);
                if new_ms >= end {
                    drop_incoming = true;
                    break;
                }
                item["text"] = json!(trimmed);
                item["ms"] = json!(new_ms);
                item["end"] = json!(end);
                break;
            }
        }
        if drop_incoming {
            continue;
        }
        let _ = ensure_valid_bounds(&mut item);
        out.push(item);
    }
    out
}

fn trim_leading_words(text: &str, count: usize) -> String {
    let mut skipped = 0usize;
    let mut in_word = false;
    for (idx, ch) in text.char_indices() {
        if !is_word_separator(ch) {
            if !in_word {
                if skipped == count {
                    return text[idx..].trim_start().to_string();
                }
                skipped += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    String::new()
}

struct EchoSeg {
    source: Option<u64>,
    ms: u64,
    end: u64,
    words: Vec<String>,
    rms: Option<f64>,
    echo_corr: Option<f64>,
}

fn is_causal_echo_pair(mic: &EchoSeg, pc: &EchoSeg) -> bool {
    if mic.words.is_empty() || pc.words.is_empty() {
        return false;
    }

    let is_short = mic.words.len() <= 2;
    let max_lead_ms = if is_short { 40 } else { 80 };

    // Strict causality: computer playback must precede mic capture (within clock-jitter tolerance),
    // mic must not finish before playback begins, and mic must start within the 450 ms decay window.
    if mic.ms.saturating_add(max_lead_ms) < pc.ms
        || mic.end <= pc.ms.saturating_add(40)
        || mic.ms > pc.end.saturating_add(450)
    {
        return false;
    }
    if is_short && mic.end > pc.end.saturating_add(450) {
        return false;
    }

    let overlap_ms = mic
        .end
        .min(pc.end.saturating_add(450))
        .saturating_sub(mic.ms.max(pc.ms));
    let has_causal_overlap =
        overlap_ms > 0 || (!is_short && mic.ms <= pc.end.saturating_add(350));
    if !has_causal_overlap {
        return false;
    }

    if is_short {
        let strong_corr = mic.echo_corr.is_some_and(|c| c >= 0.55);
        let energy_plausible = strong_corr
            || match (mic.rms, pc.rms) {
                (Some(m), Some(p)) if p >= 0.0 && m >= 0.0 => m <= p * 0.95,
                _ => true,
            };
        if !energy_plausible {
            return false;
        }

        let exact_short_match = pc.words.len() <= 4
            && (mic.words == pc.words
                || (mic.words.len() == 2
                    && mic.words.iter().all(|w| pc.words.contains(w))));
        let bleed_corr = mic.echo_corr.is_some_and(|c| c >= 0.50);
        return exact_short_match || bleed_corr;
    }

    let corr_ok = mic.echo_corr.is_some_and(|c| c >= 0.50);
    let energy_plausible = corr_ok
        || match (mic.rms, pc.rms) {
            (Some(m), Some(p)) if p >= 0.0 && m >= 0.0 => m <= p * 1.35,
            _ => true,
        };
    if !energy_plausible {
        return false;
    }

    let pc_set: HashSet<&str> = pc.words.iter().map(String::as_str).collect();
    let matched = mic
        .words
        .iter()
        .filter(|w| pc_set.contains(w.as_str()))
        .count();
    let word_ratio = matched as f64 / mic.words.len() as f64;

    let bigram_ratio = if pc.words.len() >= 2 {
        let pc_bg: HashSet<(&str, &str)> = pc
            .words
            .windows(2)
            .map(|w| (w[0].as_str(), w[1].as_str()))
            .collect();
        let total_bg = mic.words.len() - 1;
        let matched_bg = mic
            .words
            .windows(2)
            .filter(|w| pc_bg.contains(&(w[0].as_str(), w[1].as_str())))
            .count();
        matched_bg as f64 / total_bg as f64
    } else {
        0.0
    };

    word_ratio >= 0.65 || bigram_ratio >= 0.45 || (corr_ok && word_ratio >= 0.45)
}

pub fn merge(items: &mut [Value]) {
    items.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));

    let meta: Vec<EchoSeg> = items
        .iter()
        .map(|item| {
            let ms = item["ms"].as_u64().unwrap_or(0);
            EchoSeg {
                source: item["source"].as_u64(),
                ms,
                end: item["end"].as_u64().unwrap_or(ms).max(ms),
                words: normalized_words(item["text"].as_str().unwrap_or("")),
                rms: item["rms"].as_f64(),
                echo_corr: item["echoCorr"].as_f64(),
            }
        })
        .collect();

    let mut echo_flags = vec![false; items.len()];

    for (i, mic) in meta.iter().enumerate() {
        if mic.source != Some(0) || mic.words.is_empty() {
            continue;
        }
        for pc in &meta {
            if pc.source != Some(1) || pc.words.is_empty() {
                continue;
            }
            if is_causal_echo_pair(mic, pc) {
                echo_flags[i] = true;
                break;
            }
        }
    }

    for (i, is_echo) in echo_flags.into_iter().enumerate() {
        if is_echo {
            items[i]["possibleEcho"] = json!(true);
        }
    }
}

/// Groups consecutive same-source utterances into readable paragraphs while
/// preserving individual sub-segment seek points in `parts`.
pub fn merge_paragraphs(items: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(items.len());
    for item in items {
        let source = item["source"].as_u64();
        let speaker = item["speaker"].as_str().unwrap_or("");
        let ms = item["ms"].as_u64().unwrap_or(0);
        let end = item["end"].as_u64().unwrap_or(ms);
        let text = item["text"].as_str().unwrap_or("").trim();
        let echo = item["possibleEcho"] == json!(true);
        let uncertain = item["uncertain"] == json!(true);
        if text.is_empty() {
            continue;
        }

        let can_merge = if let Some(prev) = out.last() {
            let prev_source = prev["source"].as_u64();
            let prev_speaker = prev["speaker"].as_str().unwrap_or("");
            let prev_end = prev["end"].as_u64().unwrap_or(0);
            let prev_echo = prev["possibleEcho"] == json!(true);
            let prev_len = prev["text"].as_str().map(str::len).unwrap_or(0);
            let prev_parts = prev["parts"].as_array().map(Vec::len).unwrap_or(1);
            prev_source == source
                && prev_speaker == speaker
                && prev_echo == echo
                && ms <= prev_end + 2500
                && prev_parts < 6
                && prev_len + text.len() < 600
        } else {
            false
        };

        if can_merge {
            let prev = out.last_mut().unwrap();
            let mut parts = if let Some(existing_parts) = prev["parts"].as_array() {
                existing_parts.clone()
            } else {
                vec![json!({
                    "ms": prev["ms"],
                    "end": prev["end"],
                    "text": prev["text"],
                    "uncertain": prev["uncertain"] == json!(true)
                })]
            };
            parts.push(json!({
                "ms": ms,
                "end": end,
                "text": text,
                "uncertain": uncertain
            }));
            let combined = format!("{} {}", prev["text"].as_str().unwrap_or("").trim(), text);
            prev["text"] = json!(combined);
            prev["end"] = json!(end.max(prev["end"].as_u64().unwrap_or(end)));
            if uncertain {
                prev["uncertain"] = json!(true);
            }
            prev["parts"] = json!(parts);
        } else {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_dedupe_protects_repeats_conflicting_numbers_negation_and_bounds() {
        // Case 1: Intentional short repeat across adjacent chunks must both be kept.
        let mut c1 = vec![segment(0, 27_000, 27_300, "Yes.")];
        dedupe_boundary_into(&mut c1, vec![segment(0, 28_200, 28_500, "Yes.")]);
        assert_eq!(c1.len(), 2, "intentional repeat 'Yes.' should not be dropped");

        // Case 2: Similar prefix with different trailing number must both be kept.
        let mut c2 = vec![segment(0, 26_000, 27_500, "Please book flight seven.")];
        dedupe_boundary_into(
            &mut c2,
            vec![segment(0, 28_000, 29_500, "Please book flight eight.")],
        );
        assert_eq!(c2.len(), 2, "conflicting number segment should not replace prior");

        // Case 3: Negation difference must both be kept.
        let mut c3 = vec![segment(0, 26_000, 27_500, "We approved the project.")];
        dedupe_boundary_into(
            &mut c3,
            vec![segment(0, 28_000, 29_800, "We did not approve the project.")],
        );
        assert_eq!(c3.len(), 2, "negation statement must not be merged/dropped");

        // Case 4: Conflicting numbers ("fifteen" vs "fifty") must both be kept.
        let mut c4 = vec![segment(0, 26_000, 27_600, "The budget is fifteen lakh.")];
        dedupe_boundary_into(
            &mut c4,
            vec![segment(0, 28_000, 29_600, "The budget is fifty lakh.")],
        );
        assert_eq!(c4.len(), 2, "fifteen vs fifty lakh must both be preserved");

        // Case 5: Trimming overlapping prefix must never invert segment bounds (ms <= end).
        let mut c5 = vec![segment(0, 26_000, 29_990, "we approved project alpha")];
        dedupe_boundary_into(
            &mut c5,
            vec![segment(0, 28_000, 29_000, "project alpha yesterday")],
        );
        assert!(!c5.is_empty());
        for seg in &c5 {
            let ms = seg["ms"].as_u64().unwrap();
            let end = seg["end"].as_u64().unwrap();
            assert!(
                ms <= end,
                "segment timestamp inverted after boundary dedupe: ms={ms} > end={end} ({seg:?})"
            );
        }

        // Indic Unicode check: combining vowel signs and virama must not split whole Indic words.
        assert_eq!(
            normalized_words("నమస్కారం ఈరోజు సమావేశం बजट"),
            vec!["నమస్కారం", "ఈరోజు", "సమావేశం", "बजट"]
        );
        assert_eq!(
            normalized_words("नमस्ते బజెట్"),
            vec!["नमस्ते", "బజెట్"]
        );
    }

    #[test]
    fn clean_segments_preserves_parenthetical_and_spoken_phrases() {
        let preserved = [
            "(Please pause the recording)",
            "Please pause the recording.",
            "The music team approved the request.",
            "We observed network noise.",
            "Please maintain silence.",
            "Thank you.",
            "Yes.",
            "No.",
            "Okay.",
            "Right.",
            "Sure.",
            "Go ahead.",
        ];
        let removed = ["[Silence]", "[Music]", "[BLANK_AUDIO]"];

        let mut items = Vec::new();
        let mut t = 1_000u64;
        for text in preserved.iter().chain(removed.iter()) {
            items.push(json!({
                "source": 0,
                "ms": t,
                "end": t + 900,
                "speaker": "Me",
                "text": text,
                "vadProb": 0.98,
                "noSpeechProb": 0.01,
                "avgLogProb": -0.15
            }));
            t += 1_200;
        }

        let cleaned = clean_segments(items);
        let texts: Vec<&str> = cleaned
            .iter()
            .filter_map(|v| v["text"].as_str())
            .collect();
        assert_eq!(texts, preserved);
    }

    #[test]
    fn ascii_and_exact_non_speech_annotation_behavior() {
        assert_eq!(normalized_words("hello, world!"), vec!["hello", "world"]);
        assert_eq!(normalized_words("CI/CD"), vec!["ci", "cd"]);

        assert!(is_exact_non_speech_annotation(""));
        assert!(is_exact_non_speech_annotation("♪♪"));
        assert!(is_exact_non_speech_annotation("[Silence]"));
        assert!(is_exact_non_speech_annotation("[BLANK_AUDIO]"));
        assert!(is_exact_non_speech_annotation("(soft background music)"));
        assert!(is_exact_non_speech_annotation("*coughing*"));
        assert!(is_exact_non_speech_annotation("<<inaudible>>"));
        assert!(!is_exact_non_speech_annotation("(Please pause the recording)"));
        assert!(!is_exact_non_speech_annotation("(yes)"));
        assert!(!is_exact_non_speech_annotation("Please maintain silence."));
    }

    #[test]
    fn reconcile_group_overlap_handles_split_overlap_and_preserves_outside_repeats() {
        let mut out = vec![
            segment(0, 10_000, 10_300, "Yes."),
            segment(0, 12_500, 14_150, "We should finalize the"),
        ];
        reconcile_group_overlap(
            &mut out,
            vec![
                segment(0, 13_850, 15_200, "the budget today."),
                segment(0, 15_500, 15_800, "Yes."),
            ],
            13_750,
            14_250,
        );
        assert_eq!(out.len(), 4);
        assert_eq!(out[0]["text"], "Yes.");
        assert_eq!(out[1]["text"], "We should finalize the");
        assert_eq!(out[2]["text"], "budget today.");
        assert!(out[2]["ms"].as_u64().unwrap() <= out[2]["end"].as_u64().unwrap());
        assert_eq!(out[3]["text"], "Yes.");
    }

    #[test]
    fn merge_causal_echo_gates_short_and_multiword_bleed() {
        // Short speaker bleed (pc "Yes." 1000..1350 rms 0.14 -> mic "Yes." 1060..1410 rms 0.04) is caught.
        let mut short_bleed = vec![
            json!({"source":1,"ms":1000,"end":1350,"speaker":"Computer audio","text":"Yes.","rms":0.14}),
            json!({"source":0,"ms":1060,"end":1410,"speaker":"Me","text":"Yes.","rms":0.04}),
        ];
        merge(&mut short_bleed);
        assert_eq!(short_bleed[1]["possibleEcho"], json!(true));

        // Short utterance starting > 40 ms before pc must not be flagged even with low mic RMS.
        let mut mic_leads_short = vec![
            json!({"source":0,"ms":940,"end":1240,"speaker":"Me","text":"Yes.","rms":0.04}),
            json!({"source":1,"ms":1000,"end":1350,"speaker":"Computer audio","text":"Yes.","rms":0.14}),
        ];
        merge(&mut mic_leads_short);
        assert!(mic_leads_short[0].get("possibleEcho").is_none());

        // Short utterance with high echoCorr >= 0.55 overrides RMS ratio cap.
        let mut short_corr_override = vec![
            json!({"source":1,"ms":1000,"end":1350,"speaker":"Computer audio","text":"Okay.","rms":0.10}),
            json!({"source":0,"ms":1040,"end":1390,"speaker":"Me","text":"Okay.","rms":0.11,"echoCorr":0.58}),
        ];
        merge(&mut short_corr_override);
        assert_eq!(short_corr_override[1]["possibleEcho"], json!(true));

        // Multi-word decay past 450 ms must not be flagged.
        let mut past_decay = vec![
            json!({"source":1,"ms":1000,"end":2500,"speaker":"Computer audio","text":"Deploy the release candidate now","rms":0.18}),
            json!({"source":0,"ms":2960,"end":4200,"speaker":"Me","text":"Deploy the release candidate now","rms":0.04}),
        ];
        merge(&mut past_decay);
        assert!(past_decay[1].get("possibleEcho").is_none());
    }

    #[test]
    fn review_fixes_protect_positive_gaps_parentheticals_punctuated_tags_and_max_end() {
        // Critical #1: punctuated and repeated non-speech tags are classified as non-speech.
        for tag in [
            "[Silence].",
            "[BLANK_AUDIO] [BLANK_AUDIO]",
            "[Silence] [Music] [Pause] [Silence]",
        ] {
            assert!(
                is_exact_non_speech_annotation(tag),
                "expected annotation '{tag}' to be non-speech"
            );
        }

        // Critical #2: genuine parenthetical spoken phrases stay preserved.
        for phrase in ["(No.)", "(No music.)", "(Foreign.)"] {
            assert!(
                !is_exact_non_speech_annotation(phrase),
                "genuine phrase '{phrase}' must not be classified as non-speech"
            );
            let cleaned = clean_segments(vec![json!({
                "source": 0, "ms": 0, "end": 800, "speaker": "Me",
                "text": phrase, "vadProb": 0.98, "noSpeechProb": 0.01, "avgLogProb": -0.15
            })]);
            assert_eq!(cleaned.len(), 1, "phrase '{phrase}' should be preserved");
        }

        // Critical #2: positive-gap utterances with zero shared audio must not be deduplicated.
        let mut go_ahead = vec![segment(0, 27_600, 27_950, "Go ahead.")];
        dedupe_boundary_into(
            &mut go_ahead,
            vec![segment(0, 28_000, 28_500, "Go ahead.")],
        );
        assert_eq!(go_ahead.len(), 2, "positive-gap 'Go ahead.' repeat must remain");

        let mut yes_agree = vec![segment(0, 27_600, 27_950, "Yes.")];
        dedupe_boundary_into(
            &mut yes_agree,
            vec![segment(0, 28_000, 29_000, "Yes, I agree.")],
        );
        assert_eq!(yes_agree.len(), 2, "positive-gap 'Yes.' before 'Yes, I agree.' must remain");

        // Critical #4: overlap trimming never expands `end` past original segment `end`.
        let mut group_acc = vec![segment(0, 26_000, 27_990, "we approved project alpha")];
        reconcile_group_overlap(
            &mut group_acc,
            vec![segment(0, 27_900, 28_000, "project alpha end")],
            27_500,
            28_000,
        );
        for s in &group_acc {
            let ms = s["ms"].as_u64().unwrap();
            let end = s["end"].as_u64().unwrap();
            assert!(ms <= end, "ms {ms} <= end {end}");
            assert!(end <= 28_000, "end {end} must never exceed original max_end 28000");
        }
    }

    #[test]
    fn touching_28s_boundary_consecutive_replies_preserve_first_reply() {
        // High #4: consecutive replies touching exactly at 28,000 ms (prev_end == ms)
        // share zero audio overlap, so neither reply may be dropped or merged away.
        let mut boundary = vec![segment(0, 27_600, 28_000, "Yes.")];
        dedupe_boundary_into(
            &mut boundary,
            vec![segment(0, 28_000, 29_200, "Yes, I agree.")],
        );
        assert_eq!(
            boundary.len(),
            2,
            "first reply ending at 28,000 ms must remain when next reply starts at 28,000 ms: {boundary:?}"
        );
        assert_eq!(boundary[0]["text"], "Yes.");
        assert_eq!(boundary[1]["text"], "Yes, I agree.");

        let mut touching_groups = vec![segment(0, 27_500, 28_000, "Go ahead.")];
        reconcile_group_overlap(
            &mut touching_groups,
            vec![segment(0, 28_000, 29_000, "Go ahead with deployment.")],
            28_000,
            28_000,
        );
        assert_eq!(
            touching_groups.len(),
            2,
            "touching VAD groups at 28,000 ms must preserve first reply: {touching_groups:?}"
        );
        assert_eq!(touching_groups[0]["text"], "Go ahead.");
    }
}
