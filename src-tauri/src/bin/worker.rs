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
    language: String,
    quality: QualityMode,
    skip_silence: bool,
    suppress_nst: bool,
    dedupe_echo: bool,
    preprocess: PreprocessConfig,
    vocab: Vec<String>,
    disable_vocab: bool,
    vad_id: String,
    framed: bool,
    structured: bool,
    initial_context: [String; 2],
    initial_context_end_ms: [Option<u64>; 2],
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
            language: config["language"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("en")
                .to_string(),
            quality: QualityMode::parse(config["quality"].as_str().unwrap_or("balanced")),
            skip_silence: config["skipSilence"].as_bool().unwrap_or(true),
            suppress_nst: config["suppressNst"].as_bool().unwrap_or(true),
            dedupe_echo: config["dedupeEcho"].as_bool().unwrap_or(true),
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
            initial_context: [
                config["initialContext"][0]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                config["initialContext"][1]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            ],
            initial_context_end_ms: [
                config["initialContextEndMs"][0].as_u64(),
                config["initialContextEndMs"][1].as_u64(),
            ],
        }
    }

    fn effective_language(&self) -> &str {
        self.profile.whisper_language_token(&self.language)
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

fn clamp_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn safe_tokenize_buffer_cap(clamped_len: usize) -> usize {
    clamped_len.saturating_add(64).max(128)
}

fn safe_tokenize(engine: &WhisperContext, text: &str, max_tokens: usize) -> Vec<WhisperTokenId> {
    if max_tokens == 0 || text.is_empty() {
        return Vec::new();
    }
    let cleaned: String = text.chars().filter(|&c| c != '\0').collect();
    let clamped = clamp_utf8_bytes(&cleaned, 4096);
    if clamped.is_empty() {
        return Vec::new();
    }
    let safe_cap = safe_tokenize_buffer_cap(clamped.len());
    let tokens = engine.tokenize(clamped, safe_cap).unwrap_or_default();
    cap_tokens(&tokens, max_tokens).to_vec()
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
        p.set_language(Some("auto"));
        p.set_detect_language(false);
    } else {
        p.set_language(Some(lang));
        p.set_detect_language(false);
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

fn full_block_span(data: &[f32]) -> Vec<vad::SpeechSpan> {
    vec![vad::SpeechSpan {
        start_sample: 0,
        end_sample: data.len(),
        max_prob: 1.0,
        mean_rms: vad::rms(data),
        uncertain: false,
    }]
}

fn resolve_vad_state(
    skip_silence: bool,
    vad_loaded: bool,
    runtime_failed: bool,
) -> (&'static str, bool) {
    if !skip_silence {
        ("disabled", false)
    } else if !vad_loaded || runtime_failed {
        ("fallback", true)
    } else {
        ("silero", false)
    }
}

fn normalized_pearson_abs(x: &[f32], y: &[f32], min_len: usize) -> f32 {
    let n = x.len().min(y.len());
    if n < min_len {
        return 0.0;
    }
    let mut sum_x = 0.0f64;
    let mut sum_y = 0.0f64;
    let mut sum_xx = 0.0f64;
    let mut sum_yy = 0.0f64;
    let mut sum_xy = 0.0f64;
    for (&a, &b) in x[..n].iter().zip(y[..n].iter()) {
        let a = a as f64;
        let b = b as f64;
        sum_x += a;
        sum_y += b;
        sum_xx += a * a;
        sum_yy += b * b;
        sum_xy += a * b;
    }
    let nf = n as f64;
    let var_x = sum_xx - (sum_x * sum_x) / nf;
    let var_y = sum_yy - (sum_y * sum_y) / nf;
    if var_x <= 1e-12 || var_y <= 1e-12 {
        return 0.0;
    }
    let cov = sum_xy - (sum_x * sum_y) / nf;
    (cov.abs() / (var_x * var_y).sqrt()).clamp(0.0, 1.0) as f32
}

fn loudest_window_start(env: &[f32], win: usize) -> usize {
    if env.len() <= win || win == 0 {
        return 0;
    }
    let mut cur: f32 = env[..win].iter().sum();
    let mut best = cur;
    let mut best_idx = 0usize;
    for i in win..env.len() {
        cur += env[i] - env[i - win];
        if cur > best {
            best = cur;
            best_idx = i + 1 - win;
        }
    }
    best_idx
}

fn eval_lag_corr(ch0: &[f32], ch1: &[f32], seg_start: usize, seg_end: usize, lag: usize) -> f32 {
    let s = seg_start.max(lag);
    let e = seg_end.min(ch0.len()).min(ch1.len().saturating_add(lag));
    if e.saturating_sub(s) < 160 {
        return 0.0;
    }
    normalized_pearson_abs(&ch0[s..e], &ch1[s - lag..e - lag], 160)
}

/// Computes peak normalized cross-correlation in `[0.0..=1.0]` between `ch0[seg_start..seg_end]`
/// and causal lagged `ch1` over `[0..=350]` ms (at 16 kHz).
fn cross_channel_echo_corr(ch0: &[f32], ch1: &[f32], seg_start: usize, seg_end: usize) -> f32 {
    const MAX_LAG_MS: usize = 350;
    const MAX_LAG: usize = MAX_LAG_MS * 16;

    let seg_s = seg_start.min(ch0.len());
    let seg_e = seg_end.min(ch0.len());
    if seg_e <= seg_s + 160 || ch1.len() < 160 {
        return 0.0;
    }

    let ch1_base = seg_s.saturating_sub(MAX_LAG);
    let ch1_end = seg_e.min(ch1.len());
    if ch1_end <= ch1_base + 160 {
        return 0.0;
    }

    let env0: Vec<f32> = ch0[seg_s..seg_e]
        .chunks_exact(16)
        .map(|c| c.iter().map(|v| v.abs()).sum::<f32>() / 16.0)
        .collect();
    let env1: Vec<f32> = ch1[ch1_base..ch1_end]
        .chunks_exact(16)
        .map(|c| c.iter().map(|v| v.abs()).sum::<f32>() / 16.0)
        .collect();

    let mut candidate_lags: Vec<usize> = Vec::with_capacity(96);
    for lag in 0..=16usize {
        candidate_lags.push(lag);
    }

    // Stage 1A: Coarse 1 ms envelope correlation across [0..=350] ms (step 2 ms).
    if env0.len() >= 10 && env1.len() >= 10 {
        let win_frames = env0.len().min(2000);
        let peak_frame = loudest_window_start(&env0, win_frames);
        let e0_slice = &env0[peak_frame..peak_frame + win_frames];
        let e0_abs_sample = seg_s + peak_frame * 16;

        let mut env_scores: Vec<(f32, usize)> = Vec::new();
        for lag_ms in (0..=MAX_LAG_MS).step_by(2) {
            let lag_samples = lag_ms * 16;
            let s_sample = e0_abs_sample.max(lag_samples);
            let e_sample = (e0_abs_sample + win_frames * 16).min(ch1.len().saturating_add(lag_samples));
            if e_sample <= s_sample + 160 {
                continue;
            }
            let off0 = (s_sample - e0_abs_sample) / 16;
            let off1 = (s_sample - lag_samples).saturating_sub(ch1_base) / 16;
            let len = ((e_sample - s_sample) / 16)
                .min(e0_slice.len().saturating_sub(off0))
                .min(env1.len().saturating_sub(off1));
            if len < 10 {
                continue;
            }
            let c = normalized_pearson_abs(&e0_slice[off0..off0 + len], &env1[off1..off1 + len], 10);
            env_scores.push((c, lag_samples));
        }
        env_scores.sort_by(|a, b| b.0.total_cmp(&a.0));
        for &(_, lag_center) in env_scores.iter().take(4) {
            let lo = lag_center.saturating_sub(24);
            let hi = (lag_center + 24).min(MAX_LAG);
            for lag in (lo..=hi).step_by(2) {
                candidate_lags.push(lag);
            }
        }
    }

    // Stage 1B: Loudest 60 ms (960-sample) stride-2 waveform scan for steady-state tones / fine phase.
    let sub_len = (seg_e - seg_s).min(960);
    if sub_len >= 160 {
        let mut best_ws = seg_s;
        if seg_e - seg_s > sub_len && !env0.is_empty() {
            let sub_frames = (sub_len / 16).min(env0.len()).max(1);
            let best_f = loudest_window_start(&env0, sub_frames);
            best_ws = (seg_s + best_f * 16).min(seg_e - sub_len);
        }
        let best_we = best_ws + sub_len;
        let x_stride: Vec<f32> = ch0[best_ws..best_we].iter().step_by(2).copied().collect();
        let mut wave_scores: Vec<(f32, usize)> = Vec::new();
        for lag in (0..=MAX_LAG).step_by(2) {
            let s = best_ws.max(lag);
            let e = best_we.min(ch1.len().saturating_add(lag));
            if e <= s + 160 {
                continue;
            }
            let k_start = (s - best_ws).div_ceil(2);
            let x_pos = best_ws + k_start * 2;
            if x_pos >= e {
                continue;
            }
            let y_start = x_pos - lag;
            let y_end = e - lag;
            let mut sum_x = 0.0f32;
            let mut sum_y = 0.0f32;
            let mut sum_xx = 0.0f32;
            let mut sum_yy = 0.0f32;
            let mut sum_xy = 0.0f32;
            let mut cnt = 0usize;
            for (&a, &b) in x_stride[k_start..].iter().zip(ch1[y_start..y_end].iter().step_by(2)) {
                sum_x += a;
                sum_y += b;
                sum_xx += a * a;
                sum_yy += b * b;
                sum_xy += a * b;
                cnt += 1;
            }
            if cnt >= 80 {
                let nf = cnt as f32;
                let vx = sum_xx - (sum_x * sum_x) / nf;
                let vy = sum_yy - (sum_y * sum_y) / nf;
                if vx > 1e-9 && vy > 1e-9 {
                    let c = ((sum_xy - (sum_x * sum_y) / nf).abs() / (vx * vy).sqrt()).clamp(0.0, 1.0);
                    wave_scores.push((c, lag));
                }
            }
        }
        wave_scores.sort_by(|a, b| b.0.total_cmp(&a.0));
        for &(_, lag_center) in wave_scores.iter().take(4) {
            let lo = lag_center.saturating_sub(2);
            let hi = (lag_center + 2).min(MAX_LAG);
            for lag in lo..=hi {
                candidate_lags.push(lag);
            }
        }
    }

    candidate_lags.sort_unstable();
    candidate_lags.dedup();

    // Stage 2: Exact full-segment normalized cross-correlation + +/-1 sample polish.
    let mut best_corr = 0.0f32;
    let mut best_lag = 0usize;
    for &lag in &candidate_lags {
        let c = eval_lag_corr(ch0, ch1, seg_s, seg_e, lag);
        if c > best_corr {
            best_corr = c;
            best_lag = lag;
        }
    }
    for lag in best_lag.saturating_sub(1)..=(best_lag + 1).min(MAX_LAG) {
        let c = eval_lag_corr(ch0, ch1, seg_s, seg_e, lag);
        if c > best_corr {
            best_corr = c;
        }
    }
    best_corr
}

fn merge_job_config(init_cfg: &Value, job_cfg: &Value) -> Value {
    let mut merged = match job_cfg {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    for key in ["models", "id", "vadId"] {
        if let Some(val) = init_cfg.get(key).filter(|v| !v.is_null()) {
            merged.insert(key.to_string(), val.clone());
        }
    }
    if merged.get("threads").map_or(true, |v| v.is_null()) {
        if let Some(val) = init_cfg.get("threads").filter(|v| !v.is_null()) {
            merged.insert("threads".to_string(), val.clone());
        }
    }
    Value::Object(merged)
}

fn run() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let init_cfg: Value = serde_json::from_str(&line)?;
    let models_dir = PathBuf::from(init_cfg["models"].as_str().unwrap_or(""));
    let m = model(init_cfg["id"].as_str().unwrap_or(""))?;
    let file = models_dir.join(m.file());
    ensure!(verify(&file, &m)?);

    let mut cp = WhisperContextParameters::default();
    cp.use_gpu(cfg!(feature = "gpu"));
    #[cfg(feature = "gpu")]
    cp.gpu_device(select_adapter()?);
    let engine = WhisperContext::new_with_params(file.to_str().unwrap(), cp)?;
    let eot_id = engine.token_eot();
    let vad_threads = init_cfg["vadThreads"].as_i64().unwrap_or(1).clamp(1, 8) as i32;

    if init_cfg["multiJob"].as_bool() == Some(true) {
        let init_vad_id = init_cfg["vadId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(VAD_MODEL.id);
        let mut vad_ctx = try_load_vad(&models_dir, init_vad_id, vad_threads);
        println!(r#"{{"ready":true}}"#);
        io::stdout().flush()?;

        loop {
            line.clear();
            let bytes_read = input.read_line(&mut line)?;
            if bytes_read == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let job_cfg: Value = serde_json::from_str(trimmed)?;
            if job_cfg["quit"].as_bool() == Some(true) {
                break;
            }
            let merged_cfg = merge_job_config(&init_cfg, &job_cfg);
            run_job(&mut input, &engine, eot_id, &mut vad_ctx, &merged_cfg)?;
            println!(r#"{{"jobDone":true}}"#);
            io::stdout().flush()?;
        }
        Ok(())
    } else {
        let opts = WorkerOptions::from_config(&init_cfg);
        let mut vad_ctx = if opts.skip_silence {
            try_load_vad(&models_dir, &opts.vad_id, vad_threads)
        } else {
            None
        };
        run_job(&mut input, &engine, eot_id, &mut vad_ctx, &init_cfg)
    }
}

fn run_job(
    input: &mut impl Read,
    engine: &WhisperContext,
    eot_id: WhisperTokenId,
    vad_ctx: &mut Option<WhisperVadContext>,
    config: &Value,
) -> Result<()> {
    let opts = WorkerOptions::from_config(config);
    let mut state = engine.create_state()?;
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
        safe_tokenize(engine, &combined_hint, 96)
    };

    let lang = opts.effective_language();
    let threads = config["threads"].as_i64().unwrap_or(4).clamp(1, 8) as i32;
    let mut offset = initial_offset(config);
    let mut channel_context = opts.initial_context.clone();
    let mut last_end_ms = [
        opts.initial_context_end_ms[0].unwrap_or_else(|| {
            if channel_context[0].is_empty() { 0 } else { offset }
        }),
        opts.initial_context_end_ms[1].unwrap_or_else(|| {
            if channel_context[1].is_empty() { 0 } else { offset }
        }),
    ];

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
        let ch1_silent = silent(&b);

        let mut raw_out = Vec::new();
        let mut speech_ms = 0u64;
        let mut decoded_ms = 0u64;
        let mut whisper_calls = 0u64;
        let mut block_vad_runtime_failed = false;

        for ch in 0..2usize {
            let raw_data = if ch == 0 { &a } else { &b };
            if silent(raw_data) {
                continue;
            }
            // Selective microphone preprocessing on derived buffer only; leave Computer audio (ch=1) clean.
            let (owned_data, ch_gain) = if ch == 0 {
                let (buf, report) = process_mic_buffer(raw_data, &opts.preprocess);
                (Some(buf), report.gain_applied.max(1.0))
            } else {
                (None, 1.0)
            };
            let data: &[f32] = owned_data.as_deref().unwrap_or(raw_data);
            let spans = if !opts.skip_silence {
                full_block_span(data)
            } else if let Some(vctx) = vad_ctx.as_mut() {
                if vctx.detect_speech(data).is_ok() {
                    vad::plan_speech_spans(data, vctx.probabilities(), &vad_cfg)
                } else {
                    block_vad_runtime_failed = true;
                    full_block_span(data)
                }
            } else {
                full_block_span(data)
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

            let groups = vad::compact_spans(data, &active_spans, 26_000, 320);
            let mut channel_out: Vec<Value> = Vec::new();
            for (gi, group) in groups.iter().enumerate() {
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
                    let ctx_toks = safe_tokenize(engine, &channel_context[ch], 256);
                    let keep = ctx_toks.len().min(48);
                    prompt.extend_from_slice(&ctx_toks[ctx_toks.len() - keep..]);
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

                let mut group_segments = Vec::new();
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
                    if ch == 0 && !ch1_silent {
                        let s_idx = (clipped_s as usize).saturating_mul(16);
                        let e_idx = (clipped_e as usize).saturating_mul(16);
                        let corr = cross_channel_echo_corr(&a, &b, s_idx, e_idx);
                        if corr >= 0.20 {
                            item["echoCorr"] = json!((corr * 1000.0).round() / 1000.0);
                        }
                    }
                    let uncertain =
                        remapped.uncertain || s.avg_logprob < -0.75 || s.no_speech_prob >= 0.45;
                    if uncertain {
                        item["uncertain"] = json!(true);
                    }
                    if !uncertain && s.no_speech_prob < 0.45 {
                        channel_context[ch] = s.text.clone();
                        last_end_ms[ch] = abs_e;
                    }
                    group_segments.push(item);
                }

                if gi > 0 {
                    let prev_end = groups[gi - 1]
                        .map
                        .last()
                        .map(|s| base_ms + s.orig_end_ms);
                    let curr_start = group.map.first().map(|s| base_ms + s.orig_start_ms);
                    match (prev_end, curr_start) {
                        (Some(pe), Some(cs)) if cs < pe => {
                            reconcile_group_overlap(&mut channel_out, group_segments, cs, pe);
                        }
                        (Some(pe), Some(cs)) if cs == pe => {
                            reconcile_group_overlap(&mut channel_out, group_segments, pe, cs);
                        }
                        _ => {
                            channel_out.extend(group_segments);
                        }
                    }
                } else {
                    channel_out.extend(group_segments);
                }
            }
            raw_out.extend(channel_out);
        }

        let mut cleaned = clean_segments(raw_out);
        if opts.dedupe_echo {
            merge(&mut cleaned);
        } else {
            cleaned.sort_by_key(|v| (v["ms"].as_u64(), v["source"].as_u64()));
        }

        let next_offset = offset + valid_ms.saturating_sub(pre_roll_ms);
        for ch in 0..2 {
            if !channel_context[ch].is_empty()
                && last_end_ms[ch].saturating_add(3500) < next_offset
            {
                channel_context[ch].clear();
            }
        }
        let (vad_state, block_vad_fallback) =
            resolve_vad_state(opts.skip_silence, vad_ctx.is_some(), block_vad_runtime_failed);

        if opts.structured {
            println!(
                "{}",
                json!({
                    "segments": cleaned,
                    "context": [&channel_context[0], &channel_context[1]],
                    "lastEndMs": last_end_ms,
                    "stats": {
                        "vadState": vad_state,
                        "vadFallback": block_vad_fallback,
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
        offset = next_offset;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_detect_does_not_enable_detect_only_short_circuit() {
        let auto_opts = WorkerOptions::from_config(&json!({
            "recognitionProfile": "auto_detect",
            "language": "auto"
        }));
        assert_eq!(auto_opts.profile, RecognitionProfile::AutoDetect);
        assert_eq!(auto_opts.language, "auto");
        assert_eq!(auto_opts.effective_language(), "auto");

        let multi_opts = WorkerOptions::from_config(&json!({
            "recognitionProfile": "multilingual",
            "language": "auto"
        }));
        assert_eq!(multi_opts.profile, RecognitionProfile::Multilingual);
        assert_eq!(multi_opts.language, "auto");
        assert_eq!(multi_opts.effective_language(), "auto");

        let _auto_params = build_params(
            SamplingStrategy::Greedy { best_of: 1 },
            4,
            auto_opts.effective_language(),
            &auto_opts,
            &[],
        );
        let _multi_params = build_params(
            SamplingStrategy::Greedy { best_of: 1 },
            4,
            multi_opts.effective_language(),
            &multi_opts,
            &[],
        );
    }

    #[test]
    fn oversized_vocab_and_unicode_context_tokenize_safely_within_budget() {
        let mut vocab = vec![
            "Snowflake".to_string(),
            "नमस्ते".to_string(),
            "నమస్కారం".to_string(),
            "   ".to_string(),
            "x".repeat(65),
            "bad\0term".to_string(),
        ];
        for i in 0..200 {
            vocab.push(format!("Term{:03}_{}", i, "A".repeat(52)));
        }

        let opts = WorkerOptions::from_config(&json!({
            "vocab": vocab,
            "disableVocab": false
        }));
        assert_eq!(opts.vocab.len(), 206);

        let hint = format_vocab_hint(&opts.vocab, opts.disable_vocab);
        assert!(hint.starts_with("Glossary: "));
        assert!(hint.contains("Snowflake"));
        assert!(hint.contains("नमस्ते"));
        assert!(hint.contains("నమస్కారం"));
        assert!(!hint.contains(&"x".repeat(65)));
        assert!(hint.split(',').count() <= 40);
        assert_eq!(format_vocab_hint(&opts.vocab, true), "");

        let hindi_long = "नमस्ते ".repeat(800);
        let telugu_long = "నమస్కారం ".repeat(800);
        let joined_200 = opts.vocab.join(", ");
        for sample in [hindi_long.as_str(), telugu_long.as_str(), joined_200.as_str(), hint.as_str()] {
            for limit in [1usize, 2, 3, 4, 5, 17, 64, 512, 4096] {
                let clamped = clamp_utf8_bytes(sample, limit);
                assert!(clamped.len() <= limit);
                assert!(sample.is_char_boundary(clamped.len()));
                let safe_cap = safe_tokenize_buffer_cap(clamped.len());
                assert!(safe_cap > clamped.len(), "safe_cap={safe_cap} must exceed clamped.len()={}", clamped.len());
            }
        }

        let raw_tokens = vec![42 as WhisperTokenId; 150];
        assert_eq!(cap_tokens(&raw_tokens, 96).len(), 96);
        assert!(cap_tokens(&[], 96).is_empty());
    }

    #[test]
    fn worker_options_parses_initial_context_and_resolves_vad_state() {
        let default_opts = WorkerOptions::from_config(&json!({}));
        assert_eq!(default_opts.initial_context, [String::new(), String::new()]);

        let resumed_opts = WorkerOptions::from_config(&json!({
            "initialContext": ["mic context", "pc context"]
        }));
        assert_eq!(
            resumed_opts.initial_context,
            ["mic context".to_string(), "pc context".to_string()]
        );

        let partial_opts = WorkerOptions::from_config(&json!({
            "initialContext": ["only mic"]
        }));
        assert_eq!(
            partial_opts.initial_context,
            ["only mic".to_string(), String::new()]
        );

        assert_eq!(resolve_vad_state(false, false, false), ("disabled", false));
        assert_eq!(resolve_vad_state(false, true, true), ("disabled", false));
        assert_eq!(resolve_vad_state(true, false, false), ("fallback", true));
        assert_eq!(resolve_vad_state(true, true, true), ("fallback", true));
        assert_eq!(resolve_vad_state(true, true, false), ("silero", false));
    }

    #[test]
    fn cross_channel_echo_corr_detects_causal_delayed_and_inverted_echo() {
        let len = 48_000; // 3 seconds at 16 kHz
        let mut ch1 = vec![0.0f32; len];
        // Non-periodic broadband speech-like waveform in ch1 from 0.5s to 2.5s
        let mut seed = 0x1357_9bdf_u32;
        for i in 8_000..40_000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((seed >> 16) as f32 / 32768.0) - 1.0;
            let t = i as f32 / 16_000.0;
            let env = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 3.5 * t).sin();
            ch1[i] = env * (0.6 * noise + 0.4 * (2.0 * std::f32::consts::PI * (180.0 + 95.0 * t) * t).sin());
        }

        // Causal delayed echo at 137 ms + 5 samples = 2197 samples, attenuated & inverted
        let lag = 2197usize;
        let mut ch0_echo = vec![0.0f32; len];
        for i in lag..len {
            ch0_echo[i] = -0.35 * ch1[i - lag];
        }
        let corr = cross_channel_echo_corr(&ch0_echo, &ch1, 10_000, 38_000);
        assert!(corr > 0.95, "expected high echo correlation, got {corr}");

        // Non-causal (ch0 speaks 200 ms BEFORE ch1) should not trigger
        let mut ch0_early = vec![0.0f32; len];
        for i in 0..(len - 3_200) {
            ch0_early[i] = ch1[i + 3_200];
        }
        let early_corr = cross_channel_echo_corr(&ch0_early, &ch1, 4_800, 12_000);
        assert!(
            early_corr < 0.20,
            "expected non-causal signal corr < 0.20, got {early_corr}"
        );

        // Unrelated frequency content in ch0 vs ch1 should remain < 0.20
        let mut ch0_other = vec![0.0f32; len];
        for i in 8_000..40_000 {
            let t = i as f32 / 16_000.0;
            ch0_other[i] = 0.5 * (2.0 * std::f32::consts::PI * 413.0 * t).sin();
        }
        let uncorr = cross_channel_echo_corr(&ch0_other, &ch1, 10_000, 38_000);
        assert!(
            uncorr < 0.20,
            "expected uncorrelated signal corr < 0.20, got {uncorr}"
        );
    }
}
