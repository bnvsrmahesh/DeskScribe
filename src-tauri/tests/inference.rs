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

    // Lookahead-truncated chunk tail ("budget under" [27960..29960]) must be superseded
    // by the full continuation ("budget on Monday." [28000..31500]) cleanly.
    let mut existing = vec![segment(0, 27_960, 29_960, "The team approved the revised budget under")];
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
                assert!(s_ms >= prev_ms || s_ms < e_ms);
                assert!(e_ms <= total_ms);
                prev_ms = prev_ms.max(e_ms);
            }
        }
        assert!(speech_blocks >= 1);
    }
}
