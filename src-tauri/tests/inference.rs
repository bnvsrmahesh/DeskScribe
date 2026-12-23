use meeting_assistant::{jobs::*, models::*};
use serde_json::json;
#[test]
fn reject_untrusted_download() {
    assert!(model("../bad").is_err());
    assert!(model("small").is_ok());
    assert_eq!(model("base").unwrap().size, 147951465);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("file");
    std::fs::write(&p, b"bad").unwrap();
    assert!(!verify(&p, &model("small").unwrap()).unwrap());
}

#[test]
fn silero_vad_model_is_pinned_and_verified() {
    assert_eq!(VAD_MODEL.id, "silero-v6.2.0");
    assert_eq!(VAD_MODEL.size, 885098);
    assert_eq!(
        VAD_MODEL.hash,
        "2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987"
    );
    assert_eq!(VAD_MODEL.file(), "ggml-silero-v6.2.0.bin");
    assert!(is_vad("silero-v6.2.0"));
    assert!(!is_vad("small"));
    assert_eq!(model_or_vad("silero-v6.2.0").unwrap().id, "silero-v6.2.0");
    assert_eq!(model_or_vad("small").unwrap().id, "small");
    assert!(model("silero-v6.2.0").is_err());
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("ggml-silero-v6.2.0.bin");
    std::fs::write(&bad, b"corrupt").unwrap();
    assert!(!verify(&bad, &VAD_MODEL).unwrap());
}
#[test]
fn segment_merge_keeps_overlapping_speech() {
    let mut a = vec![
        segment(1, 350, 400, "Hello"),
        segment(0, 350, 500, "Hello"),
        segment(0, 550, 800, "Another"),
    ];
    merge(&mut a);
    assert_eq!(a.len(), 3);
    assert_eq!(a[0]["speaker"], "Me");
    assert_eq!(a[1]["speaker"], "Computer audio");
    assert_eq!(a[0]["possibleEcho"], true);
    assert_eq!(a[2]["ms"], 550);
}
#[test]
fn silence_and_split() {
    assert!(silent(&[0.; 16000]));
    assert!(!silent(&[0.2; 16000]));
    let (mic, pc) = channels(&[0, 64, 0, 0, 0, 0, 0, 192]);
    assert_eq!(mic, [0.5, 0.]);
    assert_eq!(pc, [0., -0.5]);
}
#[test]
fn filters_non_speech_artifacts_and_hallucinations_while_preserving_real_words() {
    let low_conf_silence = json!({"source":1,"ms":1000,"end":2000,"speaker":"Computer audio","text":"[Silence]","noSpeechProb":0.85,"avgLogProb":-1.4});
    let music_tag = json!({"source":1,"ms":2100,"end":3000,"speaker":"Computer audio","text":"[Music]","noSpeechProb":0.7,"avgLogProb":-1.1});
    let blank_tag = json!({"source":1,"ms":3100,"end":4000,"speaker":"Computer audio","text":"[BLANK_AUDIO]","noSpeechProb":0.9,"avgLogProb":-1.5});
    let notes = json!({"source":1,"ms":4100,"end":5000,"speaker":"Computer audio","text":"♪♪","noSpeechProb":0.75,"avgLogProb":-1.2});
    let spoken_silence = json!({"source":0,"ms":5500,"end":6200,"speaker":"Me","text":"silence","noSpeechProb":0.05,"avgLogProb":-0.25,"vadProb":0.92});
    let spoken_thanks = json!({"source":0,"ms":6500,"end":7200,"speaker":"Me","text":"Thank you.","noSpeechProb":0.04,"avgLogProb":-0.2,"vadProb":0.91});
    let loop_1 = json!({"source":1,"ms":8000,"end":9000,"speaker":"Computer audio","text":"Thank you.","noSpeechProb":0.65,"avgLogProb":-1.1,"vadProb":0.2});
    let loop_2 = json!({"source":1,"ms":9100,"end":10100,"speaker":"Computer audio","text":"Thank you.","noSpeechProb":0.68,"avgLogProb":-1.15,"vadProb":0.15});
    let loop_3 = json!({"source":1,"ms":10200,"end":11200,"speaker":"Computer audio","text":"Thank you.","noSpeechProb":0.72,"avgLogProb":-1.2,"vadProb":0.12});

    let cleaned = clean_segments(vec![
        low_conf_silence,
        music_tag,
        blank_tag,
        notes,
        spoken_silence.clone(),
        spoken_thanks.clone(),
        loop_1,
        loop_2,
        loop_3,
    ]);
    assert_eq!(cleaned.len(), 2);
    assert_eq!(cleaned[0]["text"], "silence");
    assert_eq!(cleaned[1]["text"], "Thank you.");
}

#[test]
fn deduplicates_boundary_overlap_and_merges_paragraphs_preserving_seek_parts() {
    let existing = vec![segment(0, 27400, 28100, "We should plan the migration.")];
    let incoming = vec![
        segment(0, 27450, 28120, "We should plan the migration."),
        segment(0, 28200, 29000, "Let us proceed."),
    ];
    let deduped = dedupe_boundary(&existing, incoming);
    assert_eq!(deduped.len(), 1);
    assert_eq!(deduped[0]["text"], "Let us proceed.");

    let mut all = existing;
    all.extend(deduped);
    all.push(segment(1, 30000, 31000, "Agreed."));
    let merged = merge_paragraphs(all);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0]["text"], "We should plan the migration. Let us proceed.");
    assert_eq!(merged[0]["parts"].as_array().unwrap().len(), 2);
    assert_eq!(merged[0]["parts"][1]["ms"], 28200);
    assert_eq!(merged[1]["speaker"], "Computer audio");
}

#[test]
fn detects_acoustic_echo_using_timing_energy_and_text_similarity() {
    let mut items = vec![
        json!({"source":1,"ms":1000,"end":3000,"speaker":"Computer audio","text":"Please share the migration schedule today","rms":0.18}),
        json!({"source":0,"ms":1120,"end":3100,"speaker":"Me","text":"Please share migration schedule today","rms":0.03}),
        json!({"source":0,"ms":5000,"end":6500,"speaker":"Me","text":"I will send it after lunch","rms":0.12}),
    ];
    merge(&mut items);
    assert_eq!(items[0]["source"], json!(1));
    assert_eq!(items[1]["source"], json!(0));
    assert_eq!(items[1]["possibleEcho"], json!(true));
    assert!(items[2].get("possibleEcho").is_none());
}

#[test]
fn accelerated_multiduration_timeline_and_boundary_segments_preserve_monotonic_timestamps() {
    use meeting_assistant::vad::{plan_speech_spans, VadConfig, VAD_WINDOW_SAMPLES};

    let cfg = VadConfig::default();
    // Simulate 28s chunk boundary with 2s lookahead + controlled overlap deduplication.
    let block0 = vec![
        segment(0, 26_500, 27_900, "We are migrating"),
        segment(0, 27_900, 28_300, "PostgreSQL clusters"),
    ];
    let block1_raw = vec![
        segment(0, 27_920, 28_320, "PostgreSQL clusters"),
        segment(0, 28_320, 29_400, "tonight."),
    ];
    let block1 = dedupe_boundary(&block0, block1_raw);
    assert_eq!(block1.len(), 1);
    assert_eq!(block1[0]["text"], "tonight.");
    // Both earlier and latest overlapping tail segments must be checked for duplicates.
    let multi_tail = dedupe_boundary(
        &block0,
        vec![
            segment(0, 26_520, 27_890, "We are migrating"),
            segment(0, 27_910, 28_310, "PostgreSQL clusters"),
            segment(0, 28_320, 29_400, "tonight."),
        ],
    );
    assert_eq!(multi_tail.len(), 1);
    assert_eq!(multi_tail[0]["text"], "tonight.");
    let mut combined = block0;
    combined.extend(block1);
    let paragraphs = merge_paragraphs(combined);
    assert_eq!(paragraphs.len(), 1);
    assert_eq!(
        paragraphs[0]["text"],
        "We are migrating PostgreSQL clusters tonight."
    );
    assert_eq!(paragraphs[0]["parts"].as_array().unwrap().len(), 3);

    // Lookahead-truncated chunk tail ("revised budget" [27960..29960]) must be superseded
    // by the full continuation ("revised budget on Monday." [28000..31500]) cleanly.
    let mut existing = vec![segment(0, 27_960, 29_960, "The team approved the revised budget")];
    dedupe_boundary_into(
        &mut existing,
        vec![segment(0, 28_000, 31_500, "The team approved the revised budget on Monday.")],
    );
    assert_eq!(existing.len(), 1);
    assert_eq!(existing[0]["ms"], 28_000);
    assert_eq!(
        existing[0]["text"],
        "The team approved the revised budget on Monday."
    );

    // Accelerated multi-duration timeline sweep: 30s, 5m, 15m, 30m, 60m, 120m (28s blocks).
    for total_ms in [
        30_000u64,
        300_000,
        900_000,
        1_800_000,
        3_600_000,
        7_200_000,
    ] {
        let block_ms = 28_000u64;
        let samples = vec![0.04f32; block_ms as usize * 16];
        let frames = (samples.len()).div_ceil(VAD_WINDOW_SAMPLES);
        let mut prev_ms = 0u64;
        let mut speech_blocks = 0usize;
        for (idx, offset) in (0..total_ms).step_by(block_ms as usize).enumerate() {
            let valid_ms = (total_ms - offset).min(block_ms);
            let active_len = valid_ms as usize * 16;
            let mut probs = vec![0.01f32; frames.min(active_len.div_ceil(VAD_WINDOW_SAMPLES))];
            // Every 3rd block contains an utterance; others remain non-speech silence.
            if idx % 3 == 0 && probs.len() > 20 {
                for p in &mut probs[5..18] {
                    *p = 0.88;
                }
                speech_blocks += 1;
            }
            let spans = plan_speech_spans(&samples[..active_len], &probs, &cfg);
            for span in spans {
                let s_ms = offset + (span.start_sample as u64 / 16);
                let e_ms = offset + (span.end_sample as u64 / 16).min(valid_ms);
                assert!(
                    s_ms >= prev_ms,
                    "non-monotonic span start: s_ms={s_ms} < prev_ms={prev_ms} at total_ms={total_ms}, offset={offset}"
                );
                assert!(
                    e_ms > s_ms,
                    "non-positive span duration: e_ms={e_ms} <= s_ms={s_ms} at total_ms={total_ms}, offset={offset}"
                );
                assert!(e_ms <= total_ms);
                prev_ms = prev_ms.max(e_ms);
            }
        }
        assert!(speech_blocks >= 1);
    }
}

#[test]
fn vad_compact_spans_covers_long_continuous_speech_up_to_30_minutes() {
    use meeting_assistant::vad::{
        compact_spans, plan_speech_spans, remap_segment, VadConfig, VAD_WINDOW_SAMPLES,
    };

    let cfg = VadConfig::default();
    let max_ms = 1_800_000u64;
    let max_samples = vec![0.05f32; max_ms as usize * 16];
    let max_probs = vec![0.92f32; max_samples.len().div_ceil(VAD_WINDOW_SAMPLES)];

    for total_ms in [30_000u64, 60_000, 300_000, 900_000, 1_800_000] {
        let active_samples = &max_samples[..total_ms as usize * 16];
        let active_frames = active_samples.len().div_ceil(VAD_WINDOW_SAMPLES);
        let active_probs = &max_probs[..active_frames];

        let spans = plan_speech_spans(active_samples, active_probs, &cfg);
        assert!(
            !spans.is_empty(),
            "expected continuous speech spans for {total_ms}ms"
        );
        assert_eq!(spans[0].start_sample, 0);
        assert_eq!(spans.last().unwrap().end_sample, active_samples.len());

        let mut covered_samples = 0usize;
        for span in &spans {
            assert!(span.end_sample > span.start_sample);
            assert!(
                span.start_sample <= covered_samples,
                "gap in raw spans at {total_ms}ms: start={} > covered={covered_samples}",
                span.start_sample
            );
            covered_samples = covered_samples.max(span.end_sample);
        }
        assert_eq!(covered_samples, active_samples.len());

        let groups = compact_spans(active_samples, &spans, 26_000, 320);
        assert!(
            !groups.is_empty(),
            "expected non-empty compact groups for {total_ms}ms"
        );

        let mut covered_ms = 0u64;
        for group in &groups {
            assert!(!group.audio.is_empty());
            let dur_ms = group.audio.len() as u64 / 16;
            let remapped = remap_segment(&group.map, 0, dur_ms)
                .expect("compact group should remap full audio range");
            assert!(
                remapped.orig_end_ms > remapped.orig_start_ms,
                "non-positive remapped span at {total_ms}ms: {remapped:?}"
            );
            assert!(
                remapped.orig_start_ms <= covered_ms,
                "gap in compacted remapped timeline at {total_ms}ms: start={} > covered={covered_ms}",
                remapped.orig_start_ms
            );
            covered_ms = covered_ms.max(remapped.orig_end_ms);
        }
        assert_eq!(covered_ms, total_ms);
    }
}

#[test]
fn reconcile_group_overlap_deduplicates_split_word_while_preserving_repeats() {
    // Simulated 500 ms intra-block VAD cut at [13_750..14_250]:
    // Group 0 ends with split word "budget" overlapping Group 1, while
    // intentional repeated "Yes." outside the overlap window stays intact.
    let mut merged = vec![
        segment(0, 8_000, 8_300, "Yes."),
        segment(0, 12_000, 14_100, "We approved the budget"),
    ];
    reconcile_group_overlap(
        &mut merged,
        vec![
            segment(0, 13_800, 15_300, "budget on Monday."),
            segment(0, 16_000, 16_300, "Yes."),
        ],
        13_750,
        14_250,
    );
    assert_eq!(merged.len(), 4);
    assert_eq!(merged[0]["text"], "Yes.");
    assert_eq!(merged[1]["text"], "We approved the budget");
    assert_eq!(merged[2]["text"], "on Monday.");
    assert_eq!(merged[3]["text"], "Yes.");
    for seg in &merged {
        let ms = seg["ms"].as_u64().unwrap();
        let end = seg["end"].as_u64().unwrap();
        assert!(ms <= end, "inverted bounds in {seg:?}");
    }

    // End-to-end Case 1-5 boundary protection across chunks.
    let mut c1 = vec![segment(0, 27_000, 27_300, "Yes.")];
    dedupe_boundary_into(&mut c1, vec![segment(0, 28_200, 28_500, "Yes.")]);
    assert_eq!(c1.len(), 2);

    let mut c2 = vec![segment(0, 26_000, 28_500, "Please book flight seven.")];
    dedupe_boundary_into(
        &mut c2,
        vec![segment(0, 28_000, 29_800, "Please book flight eight tomorrow.")],
    );
    assert_eq!(c2.len(), 2);

    let mut c3 = vec![segment(0, 26_000, 28_500, "We approved the project.")];
    dedupe_boundary_into(
        &mut c3,
        vec![segment(0, 28_000, 29_800, "We did not approve the project.")],
    );
    assert_eq!(c3.len(), 2);

    let mut c4 = vec![segment(0, 26_000, 28_500, "The budget is fifteen lakh.")];
    dedupe_boundary_into(
        &mut c4,
        vec![segment(0, 28_000, 29_600, "The budget is fifty lakh.")],
    );
    assert_eq!(c4.len(), 2);

    let mut c5 = vec![segment(0, 26_000, 29_990, "we approved project alpha")];
    dedupe_boundary_into(
        &mut c5,
        vec![segment(0, 28_000, 29_000, "project alpha yesterday")],
    );
    assert_eq!(c5.len(), 2);
    assert_eq!(c5[1]["text"], "yesterday");
    assert!(c5[1]["ms"].as_u64().unwrap() <= c5[1]["end"].as_u64().unwrap());
}

#[test]
fn causal_echo_detection_covers_all_p1_4_scenarios() {
    let mic_echo_flagged = |items: &[serde_json::Value]| -> bool {
        items
            .iter()
            .any(|s| s["source"] == json!(0) && s["possibleEcho"] == json!(true))
    };

    // 1. Headphones (clean isolation / distinct text) -> possibleEcho != true.
    let mut s1 = vec![
        json!({"source":1,"ms":1000,"end":4500,"speaker":"Computer audio","text":"Please review the deployment checklist today","rms":0.14}),
        json!({"source":0,"ms":1100,"end":3400,"speaker":"Me","text":"I already verified the staging cluster","rms":0.11}),
    ];
    merge(&mut s1);
    assert!(
        !mic_echo_flagged(&s1),
        "Scenario 1 (headphones isolation) must not flag possibleEcho: {s1:?}"
    );

    // 2. Laptop speaker bleed (delayed mic capture at attenuated RMS) -> possibleEcho == true.
    let mut s2 = vec![
        json!({"source":1,"ms":5000,"end":8500,"speaker":"Computer audio","text":"Please review the deployment checklist today","rms":0.14}),
        json!({"source":0,"ms":5120,"end":8620,"speaker":"Me","text":"Please review the deployment checklist today","rms":0.05}),
    ];
    merge(&mut s2);
    assert!(
        mic_echo_flagged(&s2),
        "Scenario 2 (laptop speaker bleed) must flag possibleEcho: {s2:?}"
    );

    // 3. Both speakers saying "Yes." with healthy mic RMS and no bleed correlation -> possibleEcho != true.
    for (mic_ms, mic_end) in [(980u64, 1350u64), (1000, 1400)] {
        let mut s3 = vec![
            json!({"source":1,"ms":1000,"end":1400,"speaker":"Computer audio","text":"Yes.","rms":0.08}),
            json!({"source":0,"ms":mic_ms,"end":mic_end,"speaker":"Me","text":"Yes.","rms":0.12}),
        ];
        merge(&mut s3);
        assert!(
            !mic_echo_flagged(&s3),
            "Scenario 3 (both speakers 'Yes.' at {mic_ms}..{mic_end}) must not flag possibleEcho: {s3:?}"
        );
    }

    // 4. Mic "Yes." (1000..1300) starting BEFORE computer audio "Yes, I agree" (1500..2800) -> possibleEcho != true.
    let mut s4 = vec![
        json!({"source":0,"ms":1000,"end":1300,"speaker":"Me","text":"Yes.","rms":0.10}),
        json!({"source":1,"ms":1500,"end":2800,"speaker":"Computer audio","text":"Yes, I agree","rms":0.12}),
    ];
    merge(&mut s4);
    assert!(
        !mic_echo_flagged(&s4),
        "Scenario 4 (mic before pc) must not flag possibleEcho: {s4:?}"
    );

    // 5. Delayed computer audio starting after mic (mic 1000..2400 before pc 3000..4400) -> possibleEcho != true.
    let mut s5 = vec![
        json!({"source":0,"ms":1000,"end":2400,"speaker":"Me","text":"The pipeline finished","rms":0.11}),
        json!({"source":1,"ms":3000,"end":4400,"speaker":"Computer audio","text":"The pipeline finished","rms":0.14}),
    ];
    merge(&mut s5);
    assert!(
        !mic_echo_flagged(&s5),
        "Scenario 5 (delayed pc after mic) must not flag possibleEcho: {s5:?}"
    );

    // 6. Simultaneous overlapping independent speech -> possibleEcho != true.
    let mut s6 = vec![
        json!({"source":1,"ms":2000,"end":4200,"speaker":"Computer audio","text":"Revenue grew twenty percent","rms":0.13}),
        json!({"source":0,"ms":2100,"end":4100,"speaker":"Me","text":"Can you share the slide deck","rms":0.11}),
    ];
    merge(&mut s6);
    assert!(
        !mic_echo_flagged(&s6),
        "Scenario 6 (simultaneous independent speech) must not flag possibleEcho: {s6:?}"
    );

    // 7. Background notification chime on pc + mic short "Okay." -> possibleEcho != true.
    let mut s7 = vec![
        json!({"source":1,"ms":4000,"end":4300,"speaker":"Computer audio","text":"[Chime]","rms":0.02}),
        json!({"source":0,"ms":4050,"end":4450,"speaker":"Me","text":"Okay.","rms":0.10}),
    ];
    merge(&mut s7);
    assert!(
        !mic_echo_flagged(&s7),
        "Scenario 7 (pc chime + mic 'Okay.') must not flag possibleEcho: {s7:?}"
    );

    // 8. Mic gain change where mic "Yes." / "Yes" (rms: 0.15) overlaps different pc phrasing (rms: 0.12)
    // without matching full utterance or bleed correlation -> possibleEcho != true.
    let mut s8a = vec![
        json!({"source":1,"ms":6000,"end":7400,"speaker":"Computer audio","text":"Yes, I agree","rms":0.12}),
        json!({"source":0,"ms":6050,"end":6350,"speaker":"Me","text":"Yes.","rms":0.15}),
    ];
    merge(&mut s8a);
    assert!(
        !mic_echo_flagged(&s8a),
        "Scenario 8a (mic gain boost + short 'Yes.' vs 'Yes, I agree') must not flag possibleEcho: {s8a:?}"
    );

    let mut s8b = vec![
        json!({"source":1,"ms":6000,"end":8800,"speaker":"Computer audio","text":"Yes, let us proceed with Kubernetes","rms":0.12}),
        json!({"source":0,"ms":6050,"end":6350,"speaker":"Me","text":"Yes","rms":0.15}),
    ];
    merge(&mut s8b);
    assert!(
        !mic_echo_flagged(&s8b),
        "Scenario 8b (mic gain boost + 'Yes' vs longer pc utterance) must not flag possibleEcho: {s8b:?}"
    );
}
