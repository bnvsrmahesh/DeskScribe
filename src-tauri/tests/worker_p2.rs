use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

const MAX_FRAMED_CHUNK_BYTES: usize = 64_000 * 30;
const STDOUT_READ_TIMEOUT: Duration = Duration::from_secs(30);

fn evaluation_dir() -> Option<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")?;
    let dir = PathBuf::from(local_app_data)
        .join("MeetingAssistant")
        .join("Temp")
        .join("Evaluation");
    let required = ["synthetic.wav", "ggml-base.bin", "ggml-silero-v6.2.0.bin"];
    for name in required {
        let path = dir.join(name);
        match std::fs::File::open(&path) {
            Ok(file) => {
                if !file.metadata().map(|m| m.is_file()).unwrap_or(false) {
                    return None;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                eprintln!(
                    "skipping evaluation test: permission denied opening {:?} (sandboxed run)",
                    path
                );
                return None;
            }
            Err(_) => return None,
        }
    }
    Some(dir)
}

fn worker_binary_path() -> PathBuf {
    if let Some(bin) = option_env!("CARGO_BIN_EXE_worker") {
        let p = PathBuf::from(bin);
        if p.is_file() {
            return p;
        }
    }
    let exe = std::env::current_exe().expect("current_exe");
    let bin_name = if cfg!(windows) { "worker.exe" } else { "worker" };
    let direct = exe.with_file_name(bin_name);
    if direct.is_file() {
        return direct;
    }
    if let Some(target_dir) = exe.parent().and_then(|p| p.parent()) {
        let sibling = target_dir.join(bin_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    panic!("unable to locate worker binary next to {:?}", exe);
}

fn read_wav_mono_i16_pcm(path: &Path) -> Vec<u8> {
    let raw = std::fs::read(path).expect("read wav file");
    assert!(
        raw.len() > 44 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE",
        "invalid WAV header in {:?}",
        path
    );
    let mut pos = 12usize;
    while pos + 8 <= raw.len() {
        let id = &raw[pos..pos + 4];
        let size = u32::from_le_bytes(raw[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let data_start = pos + 8;
        if id == b"data" {
            let data_end = (data_start + size).min(raw.len());
            return raw[data_start..data_end].to_vec();
        }
        pos = data_start + size + (size % 2);
    }
    panic!("missing data chunk in {:?}", path);
}

fn mono_pcm_to_stereo_ch0(mono_pcm: &[u8]) -> Vec<u8> {
    assert_eq!(mono_pcm.len() % 2, 0);
    let mut stereo = Vec::with_capacity(mono_pcm.len() * 2);
    for sample in mono_pcm.chunks_exact(2) {
        stereo.extend_from_slice(sample);
        stereo.extend_from_slice(&[0u8, 0u8]);
    }
    stereo
}

fn scale_mono_pcm(mono_pcm: &[u8], gain: f32) -> Vec<u8> {
    assert_eq!(mono_pcm.len() % 2, 0);
    let mut scaled = Vec::with_capacity(mono_pcm.len());
    for pair in mono_pcm.chunks_exact(2) {
        let sample = i16::from_le_bytes([pair[0], pair[1]]) as f32;
        let out = (sample * gain)
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        scaled.extend_from_slice(&out.to_le_bytes());
    }
    scaled
}

fn write_framed_chunk(stdin: &mut impl Write, stereo_pcm: &[u8]) {
    assert_eq!(stereo_pcm.len() % 4, 0, "stereo PCM must align to 4-byte frames");
    assert!(
        stereo_pcm.len() <= 64_000 * 34,
        "chunk length {} exceeds worker frame limit",
        stereo_pcm.len()
    );
    let chunk_len = u32::try_from(stereo_pcm.len()).expect("chunk length fits u32");
    let pre_roll_ms: u32 = 0;
    let valid_ms = u32::try_from(stereo_pcm.len() / 64).expect("valid_ms fits u32");
    stdin
        .write_all(&chunk_len.to_le_bytes())
        .expect("write framed chunk length");
    stdin
        .write_all(&pre_roll_ms.to_le_bytes())
        .expect("write framed pre_roll_ms");
    stdin
        .write_all(&valid_ms.to_le_bytes())
        .expect("write framed valid_ms");
    stdin.write_all(stereo_pcm).expect("write framed stereo pcm");
}

fn write_framed_pcm_stream(stdin: &mut impl Write, stereo_pcm: &[u8]) {
    for chunk in stereo_pcm.chunks(MAX_FRAMED_CHUNK_BYTES) {
        write_framed_chunk(stdin, chunk);
    }
}

struct StdoutLineReader {
    rx: mpsc::Receiver<std::io::Result<Option<String>>>,
}

impl StdoutLineReader {
    fn new(stdout: ChildStdout) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(Ok(None));
                        break;
                    }
                    Ok(_) => {
                        if tx.send(Ok(Some(line))).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });
        Self { rx }
    }

    fn read_line_timeout(&self, child: &mut Child, context: &str) -> Option<String> {
        match self.rx.recv_timeout(STDOUT_READ_TIMEOUT) {
            Ok(Ok(line_opt)) => line_opt,
            Ok(Err(e)) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("failed reading json line ({context}): {e}");
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "timed out after {}s waiting for worker stdout ({context})",
                    STDOUT_READ_TIMEOUT.as_secs()
                );
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => None,
        }
    }
}

fn read_json_line(reader: &StdoutLineReader, child: &mut Child, context: &str) -> Value {
    let line = reader
        .read_line_timeout(child, context)
        .unwrap_or_else(|| panic!("unexpected EOF waiting for json line ({context})"));
    serde_json::from_str::<Value>(line.trim())
        .unwrap_or_else(|e| panic!("invalid JSON line ({context}): {e}; line={line:?}"))
}

fn collect_segments_until_job_done(
    reader: &StdoutLineReader,
    child: &mut Child,
    job_label: &str,
) -> Vec<Value> {
    let mut segments = Vec::new();
    loop {
        let msg = read_json_line(reader, child, job_label);
        if msg.get("jobDone").and_then(|v| v.as_bool()) == Some(true) {
            break;
        }
        if let Some(batch) = msg.get("segments").and_then(|v| v.as_array()) {
            segments.extend(batch.iter().cloned());
        }
    }
    segments
}

fn assert_valid_segments(segments: &[Value], label: &str) {
    assert!(
        !segments.is_empty(),
        "expected non-empty segments for {label}"
    );
    for seg in segments {
        let ms = seg["ms"].as_u64().expect("segment ms");
        let end = seg["end"].as_u64().expect("segment end");
        assert!(
            ms < end,
            "expected valid segment bounds ms < end for {label}, got {ms}..{end}"
        );
    }
}

fn combine_transcript(segments: &[Value]) -> String {
    segments
        .iter()
        .filter_map(|s| s["text"].as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn run_cold_structured_framed_worker(
    worker_bin: &Path,
    config: &Value,
    chunks: &[&[u8]],
) -> Vec<Value> {
    let mut child = Command::new(worker_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cold worker binary");

    let mut stdin = child.stdin.take().expect("cold worker stdin");
    let stdout = child.stdout.take().expect("cold worker stdout");

    writeln!(stdin, "{config}").expect("write cold worker config");
    for chunk in chunks {
        write_framed_pcm_stream(&mut stdin, chunk);
    }
    stdin
        .write_all(&0u32.to_le_bytes())
        .expect("write cold worker eof sentinel");
    stdin.flush().expect("flush cold worker stdin");
    drop(stdin);

    let reader = StdoutLineReader::new(stdout);
    let mut segments = Vec::new();
    while let Some(line) = reader.read_line_timeout(&mut child, "cold worker output") {
        let val: Value = serde_json::from_str(line.trim()).expect("parse cold worker output");
        if let Some(batch) = val.get("segments").and_then(|v| v.as_array()) {
            segments.extend(batch.iter().cloned());
        }
    }

    let output = child.wait_with_output().expect("wait for cold worker");
    assert!(
        output.status.success(),
        "cold worker exited with {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    segments
}

#[test]
fn worker_always_emits_uncertain_metadata_even_when_highlight_uncertain_disabled() {
    let Some(eval_dir) = evaluation_dir() else {
        eprintln!(
            "skipping worker_always_emits_uncertain_metadata_even_when_highlight_uncertain_disabled: evaluation assets missing"
        );
        return;
    };

    let worker_bin = worker_binary_path();
    let mono_pcm = read_wav_mono_i16_pcm(&eval_dir.join("synthetic.wav"));
    // Low-SNR noisy + attenuated speech elicits real Whisper/VAD low-confidence segments (`uncertain: true`).
    let mut noisy_mono_pcm = scale_mono_pcm(&mono_pcm, 0.08);
    let mut seed = 0x51a7_29f3_u32;
    for chunk in noisy_mono_pcm.chunks_exact_mut(2) {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (((seed >> 16) as i32) - 32768) / 36; // ~ +/- 910 i16 noise (~0.016 RMS)
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as i32 + noise;
        let clamped = s.clamp(-32767, 32767) as i16;
        chunk.copy_from_slice(&clamped.to_le_bytes());
    }
    let noisy_stereo_pcm = mono_pcm_to_stereo_ch0(&noisy_mono_pcm);

    let config_off = json!({
        "models": eval_dir.to_string_lossy(),
        "id": "base",
        "threads": 4,
        "recognitionProfile": "general_english",
        "language": "en",
        "quality": "fast",
        "skipSilence": true,
        "suppressNst": true,
        "highlightUncertain": false,
        "adaptiveNoiseReduction": "off",
        "autoGain": "off",
        "vadId": "silero-v6.2.0",
        "framed": true,
        "structured": true,
        "offsetMs": 0
    });
    let mut config_on = config_off.clone();
    config_on["highlightUncertain"] = json!(true);

    let segments_off = run_cold_structured_framed_worker(&worker_bin, &config_off, &[&noisy_stereo_pcm]);
    let segments_on = run_cold_structured_framed_worker(&worker_bin, &config_on, &[&noisy_stereo_pcm]);
    assert_valid_segments(&segments_off, "low-SNR noisy speech (highlight off)");
    assert_eq!(
        segments_off, segments_on,
        "highlightUncertain UI toggle must not alter emitted worker segments or uncertain flags"
    );
    assert!(
        segments_off
            .iter()
            .any(|seg| seg.get("uncertain").and_then(|v| v.as_bool()) == Some(true)),
        "expected worker to emit `uncertain: true` metadata on low-SNR noisy speech even when `highlightUncertain` is false, got: {segments_off:?}"
    );
}

#[test]
fn multi_job_warm_worker_handles_consecutive_jobs_and_isolates_vocab_and_context() {
    let Some(eval_dir) = evaluation_dir() else {
        eprintln!(
            "skipping multi_job_warm_worker_handles_consecutive_jobs_and_isolates_vocab_and_context: evaluation assets missing"
        );
        return;
    };

    let worker_bin = worker_binary_path();
    let mono_pcm = read_wav_mono_i16_pcm(&eval_dir.join("synthetic.wav"));
    let stereo_pcm = mono_pcm_to_stereo_ch0(&mono_pcm);
    let silence_2s = vec![0u8; 64_000 * 2];

    let mut child = Command::new(&worker_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn warm multi-job worker binary");

    let mut stdin = child.stdin.take().expect("warm worker stdin");
    let stdout = child.stdout.take().expect("warm worker stdout");
    let reader = StdoutLineReader::new(stdout);

    let startup_config = json!({
        "models": eval_dir.to_string_lossy(),
        "id": "base",
        "vadId": "silero-v6.2.0",
        "threads": 4,
        "multiJob": true
    });
    writeln!(stdin, "{startup_config}").expect("write warm worker startup config");
    stdin.flush().expect("flush startup config");

    let ready = read_json_line(&reader, &mut child, "initial ready handshake");
    assert_eq!(
        ready.get("ready").and_then(|v| v.as_bool()),
        Some(true),
        "expected warm worker to emit {{\"ready\":true}}, got: {ready}"
    );

    // Job 1: non-empty custom vocab, single framed chunk of synthetic.wav.
    let job1_config = json!({
        "jobId": 1,
        "language": "en",
        "recognitionProfile": "general_english",
        "quality": "balanced",
        "skipSilence": true,
        "suppressNst": true,
        "vocab": ["UniqueTokenAlpha"],
        "disableVocab": false,
        "framed": true,
        "structured": true,
        "offsetMs": 0
    });
    writeln!(stdin, "{job1_config}").expect("write job 1 config");
    write_framed_pcm_stream(&mut stdin, &stereo_pcm);
    stdin
        .write_all(&0u32.to_le_bytes())
        .expect("write job 1 end-of-job sentinel");
    stdin.flush().expect("flush job 1");

    let job1_segments = collect_segments_until_job_done(&reader, &mut child, "job 1");
    assert_valid_segments(&job1_segments, "warm worker job 1");

    // Job 2: empty/disabled vocab and cleared initialContext, preceded by silence.
    let job2_config = json!({
        "jobId": 2,
        "language": "en",
        "recognitionProfile": "general_english",
        "quality": "balanced",
        "skipSilence": true,
        "suppressNst": true,
        "vocab": [],
        "disableVocab": true,
        "initialContext": [],
        "framed": true,
        "structured": true,
        "offsetMs": 0
    });
    writeln!(stdin, "{job2_config}").expect("write job 2 config");
    write_framed_pcm_stream(&mut stdin, &silence_2s);
    write_framed_pcm_stream(&mut stdin, &stereo_pcm);
    stdin
        .write_all(&0u32.to_le_bytes())
        .expect("write job 2 end-of-job sentinel");
    stdin.flush().expect("flush job 2");

    let job2_segments = collect_segments_until_job_done(&reader, &mut child, "job 2");
    assert_valid_segments(&job2_segments, "warm worker job 2");

    drop(stdin);
    assert!(
        reader.read_line_timeout(&mut child, "warm worker EOF").is_none(),
        "expected warm worker to close stdout cleanly on EOF"
    );
    let output = child.wait_with_output().expect("wait for warm worker");
    assert!(
        output.status.success(),
        "warm worker exited with {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let job2_transcript = combine_transcript(&job2_segments);
    assert!(
        !job2_transcript
            .to_lowercase()
            .contains("uniquetokenalpha"),
        "Job 1 vocab leaked into Job 2 transcript: {job2_transcript:?}"
    );

    let cold_config = json!({
        "models": eval_dir.to_string_lossy(),
        "id": "base",
        "vadId": "silero-v6.2.0",
        "threads": 4,
        "language": "en",
        "recognitionProfile": "general_english",
        "quality": "balanced",
        "skipSilence": true,
        "suppressNst": true,
        "vocab": [],
        "disableVocab": true,
        "initialContext": [],
        "framed": true,
        "structured": true,
        "offsetMs": 0
    });
    let cold_segments =
        run_cold_structured_framed_worker(&worker_bin, &cold_config, &[&silence_2s, &stereo_pcm]);
    assert_valid_segments(&cold_segments, "cold baseline for job 2");
    let cold_transcript = combine_transcript(&cold_segments);

    assert_eq!(
        job2_transcript, cold_transcript,
        "warm worker Job 2 transcript diverged from fresh cold worker"
    );
}
