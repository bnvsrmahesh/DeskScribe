#[derive(Clone, Debug, PartialEq)]
pub struct VadConfig {
    pub threshold: f32,
    pub neg_threshold: f32,
    pub uncertain_threshold: f32,
    pub uncertain_rms_floor: f32,
    pub min_speech_ms: u64,
    pub pad_ms: u64,
    pub min_silence_merge_ms: u64,
    pub max_speech_ms: u64,
    pub overlap_ms: u64,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            threshold: 0.50,
            neg_threshold: 0.35,
            uncertain_threshold: 0.28,
            uncertain_rms_floor: 0.002,
            min_speech_ms: 96,
            pad_ms: 250,
            min_silence_merge_ms: 500,
            max_speech_ms: 28_000,
            overlap_ms: 250,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpeechSpan {
    pub start_sample: usize,
    pub end_sample: usize,
    pub max_prob: f32,
    pub mean_rms: f32,
    pub uncertain: bool,
}

pub const VAD_WINDOW_SAMPLES: usize = 512;

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&x| (x as f64) * (x as f64)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

pub fn plan_speech_spans(samples: &[f32], probs: &[f32], cfg: &VadConfig) -> Vec<SpeechSpan> {
    if samples.is_empty() || probs.is_empty() {
        return Vec::new();
    }
    let min_frames = (cfg.min_speech_ms as usize).div_ceil(32).max(1);
    let mut covered = vec![false; probs.len()];
    let mut raw: Vec<(usize, usize)> = Vec::new();

    // Pass 1: confident speech using hysteresis [neg_threshold, threshold].
    let mut start: Option<usize> = None;
    for (i, &p) in probs.iter().enumerate() {
        match start {
            None if p >= cfg.threshold => start = Some(i),
            Some(s) if p < cfg.neg_threshold => {
                if i - s >= min_frames {
                    for flag in &mut covered[s..i] {
                        *flag = true;
                    }
                    raw.push((s * VAD_WINDOW_SAMPLES, (i * VAD_WINDOW_SAMPLES).min(samples.len())));
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        if probs.len() - s >= min_frames {
            for flag in &mut covered[s..] {
                *flag = true;
            }
            raw.push((
                s * VAD_WINDOW_SAMPLES,
                (probs.len() * VAD_WINDOW_SAMPLES).min(samples.len()),
            ));
        }
    }

    // Pass 2: rescue quiet speech in uncertain band when backed by sustained RMS.
    let mut u_start: Option<usize> = None;
    for i in 0..=probs.len() {
        let active = i < probs.len() && !covered[i] && probs[i] >= cfg.uncertain_threshold;
        match (u_start, active) {
            (None, true) => u_start = Some(i),
            (Some(s), false) => {
                if i - s >= min_frames {
                    let s_idx = s * VAD_WINDOW_SAMPLES;
                    let e_idx = (i * VAD_WINDOW_SAMPLES).min(samples.len());
                    if e_idx > s_idx && rms(&samples[s_idx..e_idx]) >= cfg.uncertain_rms_floor {
                        raw.push((s_idx, e_idx));
                    }
                }
                u_start = None;
            }
            _ => {}
        }
    }

    if raw.is_empty() {
        return Vec::new();
    }
    raw.sort_by_key(|r| r.0);

    // Merge raw speech separated by less than min_silence_merge_ms.
    let merge_gap = cfg.min_silence_merge_ms as usize * 16;
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        if let Some(last) = merged.last_mut() {
            if s <= last.1.saturating_add(merge_gap) {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    // Apply padding and coalesce overlapping padded intervals.
    let pad = cfg.pad_ms as usize * 16;
    let mut padded: Vec<(usize, usize)> = Vec::with_capacity(merged.len());
    for (s, e) in merged {
        let ps = s.saturating_sub(pad);
        let pe = e.saturating_add(pad).min(samples.len());
        if let Some(last) = padded.last_mut() {
            if ps <= last.1 {
                last.1 = last.1.max(pe);
                continue;
            }
        }
        padded.push((ps, pe));
    }

    // Split overly long continuous spans at lowest-probability pause valleys.
    let max_samples = (cfg.max_speech_ms as usize * 16).max(VAD_WINDOW_SAMPLES * 4);
    let overlap = (cfg.overlap_ms as usize * 16).min(max_samples / 4);
    let mut split: Vec<(usize, usize)> = Vec::with_capacity(padded.len());
    for (mut cur_s, cur_e) in padded {
        while cur_e.saturating_sub(cur_s) > max_samples {
            let search_lo = (cur_s + max_samples / 2) / VAD_WINDOW_SAMPLES;
            let search_hi = ((cur_s + max_samples).min(cur_e) / VAD_WINDOW_SAMPLES)
                .min(probs.len().saturating_sub(1));
            let mut best_f = search_hi;
            let mut best_score = f32::MAX;
            for f in search_lo..=search_hi {
                let lo = f.saturating_sub(1);
                let hi = (f + 1).min(probs.len() - 1);
                let avg = probs[lo..=hi].iter().sum::<f32>() / (hi - lo + 1) as f32;
                if avg < best_score {
                    best_score = avg;
                    best_f = f;
                }
            }
            let cut = (best_f * VAD_WINDOW_SAMPLES)
                .clamp(cur_s + max_samples / 2, cur_s + max_samples)
                .min(cur_e);
            let piece_end = cut.saturating_add(overlap).min(cur_e);
            split.push((cur_s, piece_end));
            let next_s = cut.saturating_sub(overlap);
            cur_s = if next_s <= cur_s { cut } else { next_s };
            if cur_s >= cur_e {
                break;
            }
        }
        if cur_s < cur_e {
            split.push((cur_s, cur_e));
        }
    }

    split
        .into_iter()
        .filter(|(s, e)| e > s)
        .map(|(s, e)| {
            let f0 = (s / VAD_WINDOW_SAMPLES).min(probs.len().saturating_sub(1));
            let f1 = e.div_ceil(VAD_WINDOW_SAMPLES).min(probs.len()).max(f0 + 1);
            let max_prob = probs[f0..f1].iter().copied().fold(0.0f32, f32::max);
            let mean_rms = rms(&samples[s..e]);
            SpeechSpan {
                start_sample: s,
                end_sample: e,
                max_prob,
                mean_rms,
                uncertain: max_prob < cfg.threshold,
            }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompactedSlice {
    pub comp_start_ms: u64,
    pub comp_end_ms: u64,
    pub orig_start_ms: u64,
    pub orig_end_ms: u64,
    pub uncertain: bool,
    pub max_prob: f32,
    pub mean_rms: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompactGroup {
    pub audio: Vec<f32>,
    pub map: Vec<CompactedSlice>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemappedSpan {
    pub orig_start_ms: u64,
    pub orig_end_ms: u64,
    pub uncertain: bool,
    pub max_prob: f32,
    pub mean_rms: f32,
}

/// Concatenates nearby non-overlapping speech spans into bounded buffers (with
/// clean silence separators) so Whisper executes once per group rather than
/// running a full 30s encoder pass for every short utterance.
pub fn compact_spans(
    samples: &[f32],
    spans: &[SpeechSpan],
    max_group_ms: u64,
    gap_ms: u64,
) -> Vec<CompactGroup> {
    if samples.is_empty() || spans.is_empty() {
        return Vec::new();
    }
    let max_samples = (max_group_ms as usize) * 16;
    let gap_samples = (gap_ms as usize) * 16;

    let mut groups = Vec::new();
    let mut audio = Vec::new();
    let mut map: Vec<CompactedSlice> = Vec::new();
    let mut prev_orig_end_sample = 0usize;

    for span in spans {
        let s = span.start_sample.min(samples.len());
        let e = span.end_sample.min(samples.len());
        if e <= s {
            continue;
        }
        let span_len = e - s;
        let overlaps_prev = !map.is_empty() && s < prev_orig_end_sample;
        let added = if map.is_empty() {
            span_len
        } else {
            gap_samples + span_len
        };
        if !map.is_empty() && (overlaps_prev || audio.len() + added > max_samples) {
            groups.push(CompactGroup { audio, map });
            audio = Vec::new();
            map = Vec::new();
        }
        if !map.is_empty() {
            audio.resize(audio.len() + gap_samples, 0.0);
        }
        let comp_start_ms = audio.len() as u64 / 16;
        audio.extend_from_slice(&samples[s..e]);
        let comp_end_ms = audio.len() as u64 / 16;
        map.push(CompactedSlice {
            comp_start_ms,
            comp_end_ms,
            orig_start_ms: s as u64 / 16,
            orig_end_ms: e as u64 / 16,
            uncertain: span.uncertain,
            max_prob: span.max_prob,
            mean_rms: span.mean_rms,
        });
        prev_orig_end_sample = e;
    }
    if !map.is_empty() {
        groups.push(CompactGroup { audio, map });
    }
    groups
}

/// Maps a segment timestamp interval from a compacted group buffer back onto the
/// original uncompacted timeline, clamping inter-span silence separator bleed.
pub fn remap_segment(map: &[CompactedSlice], rel_start_ms: u64, rel_end_ms: u64) -> Option<RemappedSpan> {
    if map.is_empty() {
        return None;
    }
    let s_idx = map
        .iter()
        .position(|m| m.comp_end_ms > rel_start_ms)
        .unwrap_or(map.len() - 1);
    let e_idx = map
        .iter()
        .rposition(|m| m.comp_start_ms < rel_end_ms)
        .unwrap_or(0)
        .max(s_idx);

    let first = &map[s_idx];
    let last = &map[e_idx];
    let clamped_s = rel_start_ms.clamp(first.comp_start_ms, first.comp_end_ms);
    let clamped_e = rel_end_ms.clamp(last.comp_start_ms, last.comp_end_ms);
    let orig_start_ms = (first.orig_start_ms + (clamped_s - first.comp_start_ms)).min(first.orig_end_ms);
    let orig_end_ms = (last.orig_start_ms + (clamped_e - last.comp_start_ms))
        .min(last.orig_end_ms)
        .max(orig_start_ms);

    let slice_range = &map[s_idx..=e_idx];
    let uncertain = slice_range.iter().any(|m| m.uncertain);
    let max_prob = slice_range.iter().map(|m| m.max_prob).fold(0.0f32, f32::max);
    let mean_rms = slice_range.iter().map(|m| m.mean_rms).fold(0.0f32, f32::max);

    Some(RemappedSpan {
        orig_start_ms,
        orig_end_ms,
        uncertain,
        max_prob,
        mean_rms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probs_for_ms(ms: u64, val: f32) -> Vec<f32> {
        let frames = (ms as usize * 16).div_ceil(VAD_WINDOW_SAMPLES);
        vec![val; frames]
    }

    #[test]
    fn skips_silence_and_transient_clicks() {
        let cfg = VadConfig::default();
        let silence = vec![0.0f32; 16000 * 5];
        let mut probs = probs_for_ms(5000, 0.02);
        assert!(plan_speech_spans(&silence, &probs, &cfg).is_empty());

        // Single 32 ms click above threshold (< 96 ms min_speech_ms) should be dropped.
        probs[50] = 0.92;
        assert!(plan_speech_spans(&silence, &probs, &cfg).is_empty());
    }

    #[test]
    fn preserves_short_replies_with_padding_and_merges_close_pauses() {
        let cfg = VadConfig::default();
        let samples = vec![0.05f32; 16000 * 6];
        let mut probs = probs_for_ms(6000, 0.02);
        // Short 128 ms reply (4 frames) at ~1.0s
        for p in &mut probs[31..35] {
            *p = 0.85;
        }
        // Another short reply 350 ms later (< 500 ms merge threshold) at ~1.5s
        for p in &mut probs[46..50] {
            *p = 0.80;
        }
        // Separate reply 900 ms later (> 500 ms) at ~2.5s
        for p in &mut probs[78..83] {
            *p = 0.90;
        }
        let spans = plan_speech_spans(&samples, &probs, &cfg);
        assert_eq!(spans.len(), 2);
        assert!(!spans[0].uncertain);
        assert!(spans[0].start_sample <= 31 * 512 - 250 * 16 + 512);
        assert!(spans[0].end_sample >= 50 * 512 + 250 * 16 - 512);
        assert!(spans[1].start_sample > spans[0].end_sample);
    }

    #[test]
    fn preserves_uncertain_quiet_speech_and_splits_long_monologue_at_pause_valley() {
        let cfg = VadConfig::default();
        // Part 1: uncertain quiet speech in [0.28, 0.50) with quiet RMS 0.01
        let quiet = vec![0.01f32; 16000 * 2];
        let mut q_probs = probs_for_ms(2000, 0.05);
        for p in &mut q_probs[10..16] {
            *p = 0.36;
        }
        let q_spans = plan_speech_spans(&quiet, &q_probs, &cfg);
        assert_eq!(q_spans.len(), 1);
        assert!(q_spans[0].uncertain);

        // Part 2: 40s continuous speech with a brief dip around 22s should split <= 28s at the dip
        let long = vec![0.05f32; 16000 * 40];
        let mut l_probs = probs_for_ms(40000, 0.90);
        // Dip around 22s (frame ~687)
        for p in &mut l_probs[685..690] {
            *p = 0.42;
        }
        let l_spans = plan_speech_spans(&long, &l_probs, &cfg);
        assert!(l_spans.len() >= 2);
        for span in &l_spans {
            assert!((span.end_sample - span.start_sample) <= 28_000 * 16 + 512);
        }
        // Controlled overlap across the split
        assert!(l_spans[1].start_sample < l_spans[0].end_sample);
    }

    #[test]
    fn compacts_spans_into_bounded_groups_and_remaps_timestamps_bijectively() {
        let samples = vec![0.1f32; 16000 * 35];
        let spans = vec![
            SpeechSpan {
                start_sample: 4800 * 16,
                end_sample: 6000 * 16,
                max_prob: 0.99,
                mean_rms: 0.08,
                uncertain: false,
            },
            SpeechSpan {
                start_sample: 14800 * 16,
                end_sample: 18000 * 16,
                max_prob: 0.42,
                mean_rms: 0.02,
                uncertain: true,
            },
        ];
        let groups = compact_spans(&samples, &spans, 26_000, 320);
        assert_eq!(groups.len(), 1);
        // 1200ms + 320ms gap + 3200ms = 4720ms
        assert_eq!(groups[0].audio.len(), 4720 * 16);

        let mapped_first = remap_segment(&groups[0].map, 0, 1300).unwrap();
        assert_eq!(mapped_first.orig_start_ms, 4800);
        assert_eq!(mapped_first.orig_end_ms, 6000);
        assert!(!mapped_first.uncertain);

        let mapped_second = remap_segment(&groups[0].map, 1490, 4600).unwrap();
        assert_eq!(mapped_second.orig_start_ms, 14800);
        assert_eq!(mapped_second.orig_end_ms, 17880);
        assert!(mapped_second.uncertain);

        // Overlapping spans (28s pause-valley split) must stay in separate groups.
        let overlap_spans = vec![
            SpeechSpan {
                start_sample: 0,
                end_sample: 20_000 * 16,
                max_prob: 0.9,
                mean_rms: 0.1,
                uncertain: false,
            },
            SpeechSpan {
                start_sample: 19_750 * 16,
                end_sample: 34_000 * 16,
                max_prob: 0.9,
                mean_rms: 0.1,
                uncertain: false,
            },
        ];
        let split_groups = compact_spans(&samples, &overlap_spans, 26_000, 320);
        assert_eq!(split_groups.len(), 2);
    }
}
