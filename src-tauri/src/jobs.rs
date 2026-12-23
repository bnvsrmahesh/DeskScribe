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

pub fn normalized_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_bracketed_non_speech(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    let stripped: String = t
        .chars()
        .filter(|c| !matches!(c, '♪' | '♫' | '♬' | '♩' | '♭' | '♮' | '♯' | '*' | '-' | '.' | ' '))
        .collect();
    if stripped.is_empty() {
        return true;
    }
    let is_tag = (t.starts_with('[') && t.ends_with(']'))
        || (t.starts_with('(') && t.ends_with(')'))
        || (t.starts_with('*') && t.ends_with('*') && t.len() > 2);
    if !is_tag {
        return false;
    }
    let inner = t[1..t.len() - 1].to_lowercase();
    [
        "silence",
        "silent",
        "blank_audio",
        "blank audio",
        "music",
        "applause",
        "noise",
        "background noise",
        "inaudible",
        "laughter",
        "cough",
        "sigh",
        "typing",
        "clicking",
        "static",
        "bell",
        "ringing",
        "pause",
        "no speech",
    ]
    .iter()
    .any(|kw| inner.contains(kw))
        || inner.trim().is_empty()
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
        if is_bracketed_non_speech(text) {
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

/// Deduplicates incoming boundary segments against `existing`, replacing any
/// lookahead-truncated trailing fragment in `existing` that shares a leading
/// multi-word prefix with a longer untruncated continuation in `incoming`.
pub fn dedupe_boundary_into(existing: &mut Vec<Value>, incoming: Vec<Value>) {
    if !existing.is_empty() && !incoming.is_empty() {
        let mut drop_indices = Vec::new();
        for item in &incoming {
            let source = item["source"].as_u64().unwrap_or(0);
            let ms = item["ms"].as_u64().unwrap_or(0);
            let end = item["end"].as_u64().unwrap_or(ms);
            let in_words = normalized_words(item["text"].as_str().unwrap_or(""));
            if in_words.len() < 3 {
                continue;
            }
            for (idx, prev) in existing.iter().enumerate().rev() {
                let prev_src = prev["source"].as_u64().unwrap_or(0);
                let prev_ms = prev["ms"].as_u64().unwrap_or(0);
                let prev_end = prev["end"].as_u64().unwrap_or(prev_ms);
                if prev_end + 2500 < ms {
                    break;
                }
                if prev_src != source || prev_ms > end + 500 || end <= prev_end {
                    continue;
                }
                let prev_words = normalized_words(prev["text"].as_str().unwrap_or(""));
                if prev_words.len() < 3 || in_words.len() < prev_words.len() {
                    continue;
                }
                let prefix_len = prev_words
                    .iter()
                    .zip(&in_words)
                    .take_while(|(a, b)| a == b)
                    .count();
                if prefix_len >= 3 && prefix_len + 1 >= prev_words.len() {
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
    let filtered = dedupe_boundary(existing, incoming);
    existing.extend(filtered);
}

/// Removes duplicate words/segments introduced by boundary lookahead overlap.
pub fn dedupe_boundary(existing: &[Value], incoming: Vec<Value>) -> Vec<Value> {
    let mut out = Vec::with_capacity(incoming.len());
    for mut item in incoming {
        let source = item["source"].as_u64().unwrap_or(0);
        let ms = item["ms"].as_u64().unwrap_or(0);
        let end = item["end"].as_u64().unwrap_or(ms);
        let text = item["text"].as_str().unwrap_or("").trim().to_string();
        let in_words = normalized_words(&text);
        if in_words.is_empty() {
            continue;
        }

        let tails: Vec<&Value> = existing
            .iter()
            .rev()
            .filter(|prev| {
                prev["source"].as_u64().unwrap_or(0) == source
                    && prev["end"].as_u64().unwrap_or(0) + 2500 >= ms
                    && prev["ms"].as_u64().unwrap_or(0) <= end + 500
            })
            .collect();

        let mut drop_incoming = false;
        for prev in tails {
            let prev_end = prev["end"].as_u64().unwrap_or(0);
            let prev_words = normalized_words(prev["text"].as_str().unwrap_or(""));
            if prev_words.is_empty() {
                continue;
            }
            if in_words == prev_words && ms <= prev_end + 1500 {
                drop_incoming = true;
                break;
            }
            if ms < prev_end && in_words.len() <= prev_words.len() {
                let contained = prev_words
                    .windows(in_words.len())
                    .any(|w| w == in_words.as_slice());
                if contained {
                    drop_incoming = true;
                    break;
                }
            }
            // Check suffix-of-prev == prefix-of-incoming (at least 2 words).
            let max_k = prev_words.len().min(in_words.len());
            let mut overlap_k = 0;
            for k in (2..=max_k).rev() {
                if prev_words[prev_words.len() - k..] == in_words[..k] {
                    overlap_k = k;
                    break;
                }
            }
            if overlap_k > 0 && ms <= prev_end + 1200 {
                if overlap_k == in_words.len() {
                    drop_incoming = true;
                    break;
                }
                let trimmed = trim_leading_words(&text, overlap_k);
                if trimmed.is_empty() {
                    drop_incoming = true;
                    break;
                }
                item["text"] = json!(trimmed);
                item["ms"] = json!(ms.max(prev_end));
                break;
            }
        }
        if drop_incoming {
            continue;
        }
        out.push(item);
    }
    out
}

fn trim_leading_words(text: &str, count: usize) -> String {
    let mut skipped = 0usize;
    let mut in_word = false;
    for (idx, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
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

pub fn merge(items: &mut [Value]) {
    items.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));

    // Check pairwise exact overlap as well as delayed cross-channel acoustic echo.
    let len = items.len();
    let mut echo_flags = vec![false; len];

    for i in 0..len {
        if items[i]["source"].as_u64() != Some(0) {
            continue;
        }
        let mic_ms = items[i]["ms"].as_u64().unwrap_or(0);
        let mic_end = items[i]["end"].as_u64().unwrap_or(mic_ms);
        let mic_text = items[i]["text"].as_str().unwrap_or("");
        let mic_words = normalized_words(mic_text);
        if mic_words.is_empty() {
            continue;
        }
        let mic_rms = items[i]["rms"].as_f64();

        for j in 0..len {
            if items[j]["source"].as_u64() != Some(1) {
                continue;
            }
            let pc_ms = items[j]["ms"].as_u64().unwrap_or(0);
            let pc_end = items[j]["end"].as_u64().unwrap_or(pc_ms);
            // Allow up to 1500 ms acoustic/codec delay window around the computer audio span.
            if mic_end + 1500 < pc_ms || pc_end + 1500 < mic_ms {
                continue;
            }
            let pc_text = items[j]["text"].as_str().unwrap_or("");
            if mic_text == pc_text && pc_end > mic_ms && mic_end > pc_ms {
                echo_flags[i] = true;
                break;
            }
            let pc_words = normalized_words(pc_text);
            if pc_words.is_empty() {
                continue;
            }
            let pc_set: HashSet<&str> = pc_words.iter().map(String::as_str).collect();
            let matched = mic_words
                .iter()
                .filter(|w| pc_set.contains(w.as_str()))
                .count();
            let word_ratio = matched as f64 / mic_words.len() as f64;

            let bigram_ratio = if mic_words.len() >= 2 && pc_words.len() >= 2 {
                let pc_bg: HashSet<(&str, &str)> = pc_words
                    .windows(2)
                    .map(|w| (w[0].as_str(), w[1].as_str()))
                    .collect();
                let total_bg = mic_words.len() - 1;
                let matched_bg = mic_words
                    .windows(2)
                    .filter(|w| pc_bg.contains(&(w[0].as_str(), w[1].as_str())))
                    .count();
                matched_bg as f64 / total_bg as f64
            } else {
                word_ratio
            };

            let pc_rms = items[j]["rms"].as_f64();
            let energy_plausible = match (mic_rms, pc_rms) {
                (Some(m), Some(p)) if p > 0.0 => m <= p * 1.5,
                _ => true,
            };

            if energy_plausible
                && (word_ratio >= 0.65 || (mic_words.len() >= 3 && bigram_ratio >= 0.45))
            {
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
