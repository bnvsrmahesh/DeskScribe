use anyhow::{Result, ensure};
use meeting_assistant::{
    jobs::*,
    models::*,
    preprocess::{PreprocessConfig, PreprocessMode, process_mic_buffer},
    profiles::RecognitionProfile,
    vad::{self, VadConfig},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{self, BufRead, Read, Write},
    path::PathBuf,
};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    WhisperTokenId, WhisperVadContext, WhisperVadContextParams,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("worker error: {e:#}");
        std::process::exit(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QualityMode {
    Fast,
    Balanced,
    HighAccuracy,
}

impl QualityMode {
    fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fast" => Self::Fast,
            "high" | "high_accuracy" | "high-accuracy" => Self::HighAccuracy,
            _ => Self::Balanced,
        }
    }
}

#[derive(Clone, Debug)]
struct WorkerOptions {
    profile: RecognitionProfile,
    quality: QualityMode,
    skip_silence: bool,
    suppress_nst: bool,
    dedupe_echo: bool,
    highlight_uncertain: bool,
    preprocess: PreprocessConfig,
    vocab: Vec<String>,
    disable_vocab: bool,
    vad_id: String,
    framed: bool,
    structured: bool,
}

impl WorkerOptions {
    fn from_config(config: &Value) -> Self {
        let vocab = config["vocab"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            profile: RecognitionProfile::parse(
                config["recognitionProfile"].as_str().unwrap_or("general_english"),
            ),
            quality: QualityMode::parse(config["quality"].as_str().unwrap_or("balanced")),
            skip_silence: config["skipSilence"].as_bool().unwrap_or(true),
            suppress_nst: config["suppressNst"].as_bool().unwrap_or(true),
            dedupe_echo: config["dedupeEcho"].as_bool().unwrap_or(true),
            highlight_uncertain: config["highlightUncertain"].as_bool().unwrap_or(true),
            preprocess: PreprocessConfig {
                noise_reduction: PreprocessMode::parse(
                    config["adaptiveNoiseReduction"].as_str().unwrap_or("auto"),
                ),
                auto_gain: PreprocessMode::parse(
                    config["autoGain"].as_str().unwrap_or("auto"),
                ),
                high_pass_hz: 80.0,
            },
            vocab,
            disable_vocab: config["disableVocab"].as_bool().unwrap_or(false),
            vad_id: config["vadId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(VAD_MODEL.id)
                .to_string(),
            framed: config["framed"].as_bool().unwrap_or(false),
            structured: config["structured"].as_bool().unwrap_or(false),
        }
    }
}

fn format_vocab_hint(vocab: &[String], disable_vocab: bool) -> String {
    if disable_vocab || vocab.is_empty() {
        return String::new();
    }
    let mut seen = HashSet::new();
    let mut clean = Vec::new();
    for entry in vocab {
        let trimmed = entry.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            clean.push(trimmed);
            if clean.len() >= 40 {
                break;
            }
        }
    }
    if clean.is_empty() {
        String::new()
    } else {
        format!("Glossary: {}.", clean.join(", "))
    }
}

fn cap_tokens(tokens: &[WhisperTokenId], max_tokens: usize) -> &[WhisperTokenId] {
    &tokens[..tokens.len().min(max_tokens)]
}

fn clip_segment_to_valid_window(
    pre_roll_ms: u64,
    valid_ms: u64,
    start_ms: u64,
    end_ms: u64,
) -> Option<(u64, u64)> {
    if start_ms >= valid_ms || end_ms <= pre_roll_ms {
        return None;
    }
    if start_ms >= pre_roll_ms {
        Some((start_ms, end_ms))
    } else if end_ms > pre_roll_ms.saturating_add(250) {
        Some((pre_roll_ms, end_ms))
    } else {
        None
    }
}

#[cfg(feature = "gpu")]
fn select_adapter() -> Result<i32> {
    use whisper_rs::whisper_rs_sys::{
        ggml_backend_vk_get_device_count, ggml_backend_vk_get_device_description,
    };
    // SAFETY: the Vulkan backend provides the count, and the output array is
    // writable for the advertised byte count. Keep adapter names out of logs.
    let count = unsafe { ggml_backend_vk_get_device_count() };
    ensure!(count > 0);
    for index in 0..count {
        let mut name = [0u8; 256];
        unsafe {
            ggml_backend_vk_get_device_description(index, name.as_mut_ptr().cast(), name.len())
        };
        if String::from_utf8_lossy(&name)
            .to_ascii_lowercase()
            .contains("nvidia")
        {
            return Ok(index);
        }
    }
    Ok(0)
}

fn initial_offset(config: &Value) -> u64 {
    config["offsetMs"].as_u64().unwrap_or(0)
}

#[cfg(test)]
fn timed_segment(
    channel: u8,
    offset: u64,
    duration: u64,
    start: i64,
    end: i64,
    text: &str,
) -> Option<Value> {
    let start = start.max(0) as u64 * 10;
    if text.trim().is_empty() || start >= duration {
        return None;
    }
    let end = (end.max(0) as u64 * 10).clamp(start, duration);
    Some(segment(channel, offset + start, offset + end, text))
}

#[derive(Clone, Debug)]
struct DecodedSegment {
    rel_start_ms: u64,
    rel_end_ms: u64,
    text: String,
    no_speech_prob: f32,
    avg_logprob: f32,
}

fn build_params<'a, 'b>(
    strategy: SamplingStrategy,
    threads: i32,
    lang: &'a str,
    opts: &WorkerOptions,
    prompt_tokens: &'b [WhisperTokenId],
) -> FullParams<'a, 'b> {
    let mut p = FullParams::new(strategy);
    p.set_n_threads(threads);
    if lang == "auto" {
        p.set_language(None);
        p.set_detect_language(true);
    } else {
        p.set_language(Some(lang));
    }
    p.set_translate(false);
    p.set_no_context(true);
    p.set_suppress_blank(true);
    p.set_suppress_nst(opts.suppress_nst);
    if opts.quality == QualityMode::Fast {
        p.set_temperature_inc(0.0);
    }
    if !prompt_tokens.is_empty() {
        p.set_tokens(prompt_tokens);
    }
    p.set_print_progress(false);
    p.set_print_realtime(false);
    p.set_print_special(false);
    p.set_print_timestamps(false);
    p
}

fn decode_span(
    state: &mut WhisperState,
    eot_id: WhisperTokenId,
    slice: &[f32],
    span_start_ms: u64,
    span_end_ms: u64,
    strategy: SamplingStrategy,
    threads: i32,
    lang: &str,
    opts: &WorkerOptions,
    prompt_tokens: &[WhisperTokenId],
) -> Result<Vec<DecodedSegment>> {
    let mut padded;
    let audio = if slice.len() < 16000 {
        padded = slice.to_vec();
        padded.resize(16000, 0.0);
        &padded[..]
    } else {
        slice
    };
    let params = build_params(strategy, threads, lang, opts, prompt_tokens);
    state.full(params, audio)?;

    let span_duration_ms = span_end_ms.saturating_sub(span_start_ms);
    let mut out = Vec::new();
    for seg in state.as_iter() {
        let text = seg.to_str_lossy()?.trim().to_string();
        let rel_s = seg.start_timestamp().max(0) as u64 * 10;
        if text.is_empty() || rel_s >= span_duration_ms {
            continue;
        }
        let rel_e = (seg.end_timestamp().max(0) as u64 * 10).clamp(rel_s, span_duration_ms);
        let no_speech_prob = seg.no_speech_probability();
        let mut sum_lp = 0.0f64;
        let mut tok_count = 0usize;
        for ti in 0..seg.n_tokens() {
            if let Some(tok) = seg.get_token(ti) {
                if tok.token_id() < eot_id {
                    sum_lp += (tok.token_probability().max(1e-6) as f64).ln();
                    tok_count += 1;
                }
            }
        }
        let avg_logprob = if tok_count > 0 {
            (sum_lp / tok_count as f64) as f32
        } else {
            0.0
        };
        out.push(DecodedSegment {
            rel_start_ms: span_start_ms + rel_s,
            rel_end_ms: span_start_ms + rel_e,
            text,
            no_speech_prob,
            avg_logprob,
        });
    }
    Ok(out)
}

fn mean_logprob(segs: &[DecodedSegment]) -> f32 {
    if segs.is_empty() {
        return f32::NEG_INFINITY;
    }
    segs.iter().map(|s| s.avg_logprob).sum::<f32>() / segs.len() as f32
}

fn try_load_vad(models_dir: &PathBuf, vad_id: &str, vad_threads: i32) -> Option<WhisperVadContext> {
    let m = model_or_vad(vad_id).ok()?;
    let path = models_dir.join(m.file());
    if !path.is_file() || !verify(&path, &m).unwrap_or(false) {
        return None;
    }
    let mut vp = WhisperVadContextParams::default();
    vp.set_n_threads(vad_threads.clamp(1, 8));
    vp.set_use_gpu(false);
    WhisperVadContext::new(path.to_str()?, vp).ok()
}

fn run() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let config: Value = serde_json::from_str(&line)?;
    let models_dir = PathBuf::from(config["models"].as_str().unwrap_or(""));
    let m = model(config["id"].as_str().unwrap_or(""))?;
    let file = models_dir.join(m.file());
    ensure!(verify(&file, &m)?);

    let opts = WorkerOptions::from_config(&config);
    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(cfg!(feature = "gpu"));
    #[cfg(feature = "gpu")]
    cp.gpu_device(select_adapter()?);
    let engine = WhisperContext::new_with_params(file.to_str().unwrap(), cp)?;
    let mut state = engine.create_state()?;
    let eot_id = engine.token_eot();

    let vad_threads = config["vadThreads"].as_i64().unwrap_or(1).clamp(1, 8) as i32;
    let mut vad_ctx = if opts.skip_silence {
        try_load_vad(&models_dir, &opts.vad_id, vad_threads)
    } else {
        None
    };
    let vad_fallback = opts.skip_silence && vad_ctx.is_none();
    let vad_cfg = VadConfig::default();

    let profile_hint = opts.profile.prompt_hint();
    let vocab_hint = format_vocab_hint(&opts.vocab, opts.disable_vocab);
    let combined_hint = match (profile_hint.is_empty(), vocab_hint.is_empty()) {
        (true, true) => String::new(),
        (false, true) => profile_hint.to_string(),
        (true, false) => vocab_hint,
        (false, false) => format!("{profile_hint} {vocab_hint}"),
    };
    let vocab_tokens: Vec<WhisperTokenId> = if combined_hint.is_empty() {
        Vec::new()
    } else {
        engine
            .tokenize(&combined_hint, 256)
            .map(|t| cap_tokens(&t, 96).to_vec())
            .unwrap_or_default()
    };

    let requested_lang = config["language"].as_str().unwrap_or("en");
    let lang = opts.profile.whisper_language_token(requested_lang);
    let threads = config["threads"].as_i64().unwrap_or(4).clamp(1, 8) as i32;
    let mut offset = initial_offset(&config);
    let mut channel_context = [String::new(), String::new()];
    let mut last_end_ms = [0u64, 0u64];

    loop {
        let mut size = [0; 4];
        input.read_exact(&mut size)?;
        let len = u32::from_le_bytes(size) as usize;
        if len == 0 {
            break;
        }
        let (pre_roll_ms, valid_ms) = if opts.framed {
            let mut hdr = [0u8; 8];
            input.read_exact(&mut hdr)?;
            (
                u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as u64,
                u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as u64,
            )
        } else {
            (0u64, len as u64 / 64)
        };
        ensure!(len <= 64000 * 34 && len % 4 == 0);
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes)?;
        let total_ms = len as u64 / 64;
        let base_ms = offset.saturating_sub(pre_roll_ms);
        let (a, b) = channels(&bytes);

        let mut raw_out = Vec::new();
        let mut speech_ms = 0u64;
        let mut decoded_ms = 0u64;
        let mut whisper_calls = 0u64;

        for (ch, raw_data) in [a, b].into_iter().enumerate() {
            if silent(&raw_data) {
                continue;
            }
            // Selective microphone preprocessing on derived buffer only; leave Computer audio (ch=1) clean.
            let (data, ch_gain) = if ch == 0 {
                let (buf, report) = process_mic_buffer(&raw_data, &opts.preprocess);
                (buf, report.gain_applied.max(1.0))
            } else {
                (raw_data, 1.0)
            };
            let spans = if opts.skip_silence {
                if let Some(vctx) = vad_ctx.as_mut() {
                    if vctx.detect_speech(&data).is_ok() {
                        vad::plan_speech_spans(&data, vctx.probabilities(), &vad_cfg)
                    } else {
                        vec![vad::SpeechSpan {
                            start_sample: 0,
                            end_sample: data.len(),
                            max_prob: 1.0,
                            mean_rms: vad::rms(&data),
                            uncertain: false,
                        }]
                    }
                } else {
                    vec![vad::SpeechSpan {
                        start_sample: 0,
                        end_sample: data.len(),
                        max_prob: 1.0,
                        mean_rms: vad::rms(&data),
                        uncertain: false,
                    }]
                }
            } else {
                vec![vad::SpeechSpan {
                    start_sample: 0,
                    end_sample: data.len(),
                    max_prob: 1.0,
                    mean_rms: vad::rms(&data),
                    uncertain: false,
                }]
            };

            let active_spans: Vec<vad::SpeechSpan> = spans
                .into_iter()
                .filter(|span| {
                    let s_ms = span.start_sample as u64 / 16;
                    let e_ms = (span.end_sample as u64 / 16).min(total_ms);
                    e_ms > s_ms && s_ms < valid_ms && e_ms > pre_roll_ms
                })
                .collect();

            for span in &active_spans {
                let s_ms = span.start_sample as u64 / 16;
                let e_ms = (span.end_sample as u64 / 16).min(total_ms);
                speech_ms += e_ms.min(valid_ms).saturating_sub(s_ms.max(pre_roll_ms));
            }

            let groups = vad::compact_spans(&data, &active_spans, 26_000, 320);
            for group in groups {
                let group_first_ms = group.map.first().map(|m| m.orig_start_ms).unwrap_or(0);
                let group_ms = group.audio.len() as u64 / 16;
                if group_ms == 0 {
                    continue;
                }

                // Build per-channel prompt: pinned vocabulary + bounded recent same-track context.
                let mut prompt = vocab_tokens.clone();
                if opts.quality != QualityMode::Fast
                    && !channel_context[ch].is_empty()
                    && base_ms + group_first_ms <= last_end_ms[ch].saturating_add(3500)
                {
                    if let Ok(ctx_toks) = engine.tokenize(&channel_context[ch], 96) {
                        let keep = ctx_toks.len().min(48);
                        prompt.extend_from_slice(&ctx_toks[ctx_toks.len() - keep..]);
                    }
                }

                let primary = match opts.quality {
                    QualityMode::HighAccuracy => SamplingStrategy::BeamSearch {
                        beam_size: 3,
                        patience: -1.0,
                    },
                    _ => SamplingStrategy::Greedy { best_of: 1 },
                };
                whisper_calls += 1;
                decoded_ms += group_ms;
                let mut segs = decode_span(
                    &mut state,
                    eot_id,
                    &group.audio,
                    0,
                    group_ms,
                    primary,
                    threads,
                    lang,
                    &opts,
                    &prompt,
                )?;

                let group_uncertain = group.map.iter().any(|m| m.uncertain);
                let needs_retry = match opts.quality {
                    QualityMode::Fast => false,
                    QualityMode::Balanced => {
                        !segs.is_empty()
                            && (group_uncertain
                                || segs.iter().any(|s| {
                                    s.avg_logprob < -0.85 || s.no_speech_prob >= 0.45
                                }))
                    }
                    QualityMode::HighAccuracy => {
                        !segs.is_empty()
                            && (group_uncertain
                                || segs.iter().any(|s| {
                                    s.avg_logprob < -0.70 || s.no_speech_prob >= 0.40
                                }))
                    }
                };

                if needs_retry {
                    let retry_strategy = SamplingStrategy::BeamSearch {
                        beam_size: if opts.quality == QualityMode::HighAccuracy {
                            5
                        } else {
                            3
                        },
                        patience: -1.0,
                    };
                    whisper_calls += 1;
                    decoded_ms += group_ms;
                    if let Ok(retry_segs) = decode_span(
                        &mut state,
                        eot_id,
                        &group.audio,
                        0,
                        group_ms,
                        retry_strategy,
                        threads,
                        lang,
                        &opts,
                        &prompt,
                    ) {
                        if !retry_segs.is_empty() && mean_logprob(&retry_segs) > mean_logprob(&segs) {
                            segs = retry_segs;
                        }
                    }
                }

                for s in segs {
                    let Some(remapped) = vad::remap_segment(&group.map, s.rel_start_ms, s.rel_end_ms) else {
                        continue;
                    };
                    let Some((clipped_s, clipped_e)) = clip_segment_to_valid_window(
                        pre_roll_ms,
                        valid_ms,
                        remapped.orig_start_ms,
                        remapped.orig_end_ms,
                    ) else {
                        continue;
                    };
                    let abs_s = base_ms + clipped_s;
                    let abs_e = base_ms + clipped_e;
                    let mut item = segment(ch as u8, abs_s, abs_e, &s.text);
                    item["noSpeechProb"] = json!(s.no_speech_prob);
                    item["avgLogProb"] = json!(s.avg_logprob);
                    item["vadProb"] = json!(remapped.max_prob);
                    item["rms"] = json!(remapped.mean_rms / ch_gain);
                    let uncertain =
                        remapped.uncertain || s.avg_logprob < -0.75 || s.no_speech_prob >= 0.45;
                    if uncertain && opts.highlight_uncertain {
                        item["uncertain"] = json!(true);
                    }
                    if !uncertain && s.no_speech_prob < 0.45 {
                        channel_context[ch] = s.text.clone();
                        last_end_ms[ch] = abs_e;
                    }
                    raw_out.push(item);
                }
            }
        }

        let mut cleaned = clean_segments(raw_out);
        if opts.dedupe_echo {
            merge(&mut cleaned);
        } else {
            cleaned.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));
        }

        if opts.structured {
            println!(
                "{}",
                json!({
                    "segments": cleaned,
                    "stats": {
                        "vadFallback": vad_fallback,
                        "speechMs": speech_ms,
                        "decodedMs": decoded_ms,
                        "whisperCalls": whisper_calls
                    }
                })
            );
        } else {
            println!("{}", json!(cleaned));
        }
        io::stdout().flush()?;
        offset += valid_ms.saturating_sub(pre_roll_ms);
    }
    Ok(())
}

#[test]
fn resumed_worker_offsets_and_clips_both_channel_timestamps() {
    let config = json!({"offsetMs":56000});
    let mut offset = initial_offset(&config);
    assert_eq!(
        timed_segment(1, offset, 1000, 37, 130, "remote"),
        Some(segment(1, 56370, 57000, "remote"))
    );
    offset += 1000;
    assert_eq!(
        timed_segment(0, offset, 1000, 0, 55, "local"),
        Some(segment(0, 57000, 57550, "local"))
    );
    assert_eq!(initial_offset(&json!({})), 0);
    assert_eq!(timed_segment(0, offset, 1000, 101, 110, "padding"), None);
}

#[test]
fn worker_options_parse_quality_modes_and_format_vocab_hints() {
    let fast = WorkerOptions::from_config(&json!({"quality":"fast","skipSilence":false}));
    assert_eq!(fast.quality, QualityMode::Fast);
    assert!(!fast.skip_silence);

    let balanced = WorkerOptions::from_config(&json!({}));
    assert_eq!(balanced.quality, QualityMode::Balanced);
    assert!(balanced.skip_silence);
    assert!(balanced.suppress_nst);

    let high = WorkerOptions::from_config(&json!({"quality":"high","vocab":["Snowflake","snowflake","Databricks","  "],"disableVocab":false}));
    assert_eq!(high.quality, QualityMode::HighAccuracy);
    assert_eq!(
        format_vocab_hint(&high.vocab, high.disable_vocab),
        "Glossary: Snowflake, Databricks."
    );
    assert_eq!(format_vocab_hint(&high.vocab, true), "");
}

#[test]
fn boundary_filter_accepts_crossing_segments_extending_past_lookahead() {
    // Window starts at 2000ms pre-roll and valid window ends at 30000ms (total slice 32000ms).
    assert_eq!(clip_segment_to_valid_window(2000, 30000, 27800, 28350), Some((27800, 28350)));
    assert_eq!(clip_segment_to_valid_window(2000, 30000, 30000, 30900), None);
    assert_eq!(clip_segment_to_valid_window(2000, 30000, 1500, 2200), None);
    assert_eq!(clip_segment_to_valid_window(2000, 30000, 1500, 6500), Some((2000, 6500)));
    assert_eq!(cap_tokens(&[1, 2, 3, 4, 5], 3), &[1, 2, 3]);
}

#[test]
fn missing_or_corrupt_vad_model_falls_back_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    assert!(try_load_vad(&dir.path().to_path_buf(), "silero-v6.2.0", 1).is_none());
    std::fs::write(dir.path().join("ggml-silero-v6.2.0.bin"), b"corrupt-vad").unwrap();
    assert!(try_load_vad(&dir.path().to_path_buf(), "silero-v6.2.0", 1).is_none());
    assert!(try_load_vad(&dir.path().to_path_buf(), "../bad", 1).is_none());
}
