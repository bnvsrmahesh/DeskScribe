use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

const BYTES_PER_MS: usize = 64; // 16 kHz * 2 channels * 2 bytes per i16 sample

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

fn place_stereo_at(timeline: &mut [u8], offset_ms: usize, stereo_pcm: &[u8]) {
    let start = offset_ms * BYTES_PER_MS;
    assert!(start < timeline.len(), "offset_ms {offset_ms} exceeds timeline");
    let copy_len = stereo_pcm.len().min(timeline.len() - start);
    timeline[start..start + copy_len].copy_from_slice(&stereo_pcm[..copy_len]);
}

struct WorkerSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    framed: bool,
}

impl WorkerSession {
    fn spawn(worker_bin: &Path, config: &Value) -> Self {
        let mut child = Command::new(worker_bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn worker binary");

        let mut stdin = child.stdin.take().expect("worker stdin");
        let stdout = BufReader::new(child.stdout.take().expect("worker stdout"));
        writeln!(stdin, "{config}").expect("write worker config");
        stdin.flush().expect("flush worker config");

        Self {
            child,
            stdin,
            stdout,
            framed: config["framed"].as_bool().unwrap_or(false),
        }
    }

    fn send_chunk(&mut self, pre_roll_ms: u32, valid_ms: u32, stereo_pcm: &[u8]) -> Value {
        let chunk_len = u32::try_from(stereo_pcm.len()).expect("chunk length fits u32");
        self.stdin
            .write_all(&chunk_len.to_le_bytes())
            .expect("write chunk length");
        if self.framed {
            self.stdin
                .write_all(&pre_roll_ms.to_le_bytes())
                .expect("write preRollMs");
            self.stdin
                .write_all(&valid_ms.to_le_bytes())
                .expect("write validMs");
        }
        self.stdin
            .write_all(stereo_pcm)
            .expect("write stereo pcm chunk");
        self.stdin.flush().expect("flush worker chunk");

        let mut line = String::new();
        let bytes_read = self
            .stdout
            .read_line(&mut line)
            .expect("read worker chunk output");
        assert!(bytes_read > 0, "worker produced no output line for chunk");
        serde_json::from_str::<Value>(&line).expect("parse structured worker output")
    }

    fn finish(mut self) {
        self.stdin
            .write_all(&0u32.to_le_bytes())
            .expect("write eof sentinel");
        self.stdin.flush().expect("flush worker eof");
        drop(self.stdin);
        drop(self.stdout);

        let output = self.child.wait_with_output().expect("wait for worker");
        assert!(
            output.status.success(),
            "worker exited with {:?}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn uninterrupted_and_resumed_worker_runs_produce_identical_second_block_with_context() {
    let Some(eval_dir) = evaluation_dir() else {
        eprintln!(
            "skipping uninterrupted_and_resumed_worker_runs_produce_identical_second_block_with_context: evaluation assets missing"
        );
        return;
    };

    let worker_bin = worker_binary_path();
    let mono_pcm = read_wav_mono_i16_pcm(&eval_dir.join("synthetic.wav"));
    let stereo_sentence = mono_pcm_to_stereo_ch0(&mono_pcm);

    // Build a 56-second stereo timeline with two sentences in Chunk 0 [0..28000ms]
    // and two sentences in Chunk 1 [28000..56000ms].
    let mut timeline = vec![0u8; 56_000 * BYTES_PER_MS];
    place_stereo_at(&mut timeline, 0, &stereo_sentence);
    place_stereo_at(&mut timeline, 14_000, &stereo_sentence);
    place_stereo_at(&mut timeline, 28_200, &stereo_sentence);
    place_stereo_at(&mut timeline, 42_500, &stereo_sentence);

    let chunk0_pcm = &timeline[0..28_000 * BYTES_PER_MS];
    let chunk1_pcm = &timeline[26_000 * BYTES_PER_MS..56_000 * BYTES_PER_MS];

    let base_config = json!({
        "models": eval_dir.to_string_lossy(),
        "id": "base",
        "threads": 4,
        "recognitionProfile": "general_english",
        "language": "en",
        "quality": "balanced",
        "skipSilence": true,
        "vadId": "silero-v6.2.0",
        "vocab": [],
        "disableVocab": false,
        "framed": true,
        "structured": true,
        "offsetMs": 0
    });

    // Run 1: continuous two-chunk execution starting at offsetMs = 0.
    let mut continuous = WorkerSession::spawn(&worker_bin, &base_config);
    let chunk0_out = continuous.send_chunk(0, 28_000, chunk0_pcm);
    let chunk1_run1 = continuous.send_chunk(2_000, 30_000, chunk1_pcm);
    continuous.finish();

    assert_eq!(
        chunk1_run1["stats"]["vadState"],
        json!("silero"),
        "expected stats.vadState == 'silero' on Run 1 Chunk 1, got: {}",
        chunk1_run1["stats"]
    );

    let chunk0_context = chunk0_out["context"]
        .as_array()
        .expect("expected Run 1 Chunk 0 output to include 'context' array");
    assert_eq!(
        chunk0_context.len(),
        2,
        "expected Chunk 0 'context' array to contain 2 channel strings"
    );
    assert!(
        chunk0_context.iter().all(|v| v.is_string()),
        "expected Chunk 0 'context' entries to be strings, got: {:?}",
        chunk0_context
    );

    let chunk1_run1_context = chunk1_run1["context"]
        .as_array()
        .expect("expected Run 1 Chunk 1 output to include 'context' array");
    assert_eq!(
        chunk1_run1_context.len(),
        2,
        "expected Chunk 1 'context' array to contain 2 channel strings"
    );
    assert!(
        chunk1_run1_context.iter().all(|v| v.is_string()),
        "expected Chunk 1 'context' entries to be strings, got: {:?}",
        chunk1_run1_context
    );

    // Run 2: fresh worker resumed at offsetMs = 28000 with Chunk 0's exported initialContext.
    let mut resumed_config = base_config.clone();
    resumed_config["offsetMs"] = json!(28_000);
    resumed_config["initialContext"] = chunk0_out["context"].clone();

    let mut resumed = WorkerSession::spawn(&worker_bin, &resumed_config);
    let chunk1_run2 = resumed.send_chunk(2_000, 30_000, chunk1_pcm);
    resumed.finish();

    let segs1 = chunk1_run1["segments"]
        .as_array()
        .expect("Run 1 Chunk 1 segments array");
    let segs2 = chunk1_run2["segments"]
        .as_array()
        .expect("Run 2 Chunk 1 segments array");

    assert!(
        !segs1.is_empty(),
        "expected non-empty segments in Run 1 Chunk 1"
    );
    assert_eq!(
        segs1.len(),
        segs2.len(),
        "continuous vs resumed Chunk 1 segment counts must match: {} vs {}",
        segs1.len(),
        segs2.len()
    );

    for (idx, (s1, s2)) in segs1.iter().zip(segs2.iter()).enumerate() {
        assert_eq!(
            s1["text"], s2["text"],
            "segment {idx} text mismatch between continuous and resumed runs"
        );
        assert_eq!(
            s1["ms"], s2["ms"],
            "segment {idx} start ms mismatch between continuous and resumed runs"
        );
        assert_eq!(
            s1["end"], s2["end"],
            "segment {idx} end ms mismatch between continuous and resumed runs"
        );
    }
}

#[test]
fn corrupt_silero_vad_reports_fallback_state_explicitly() {
    let Some(eval_dir) = evaluation_dir() else {
        eprintln!(
            "skipping corrupt_silero_vad_reports_fallback_state_explicitly: evaluation assets missing"
        );
        return;
    };

    let worker_bin = worker_binary_path();
    let mono_pcm = read_wav_mono_i16_pcm(&eval_dir.join("synthetic.wav"));
    let stereo_pcm = mono_pcm_to_stereo_ch0(&mono_pcm);

    let config = json!({
        "models": eval_dir.to_string_lossy(),
        "id": "base",
        "threads": 4,
        "recognitionProfile": "general_english",
        "language": "en",
        "quality": "balanced",
        "skipSilence": true,
        "vadId": "missing-silero-id",
        "vocab": [],
        "disableVocab": false,
        "framed": false,
        "structured": true,
        "offsetMs": 0
    });

    let mut session = WorkerSession::spawn(&worker_bin, &config);
    let out = session.send_chunk(0, 0, &stereo_pcm);
    session.finish();

    assert_eq!(
        out["stats"]["vadFallback"],
        json!(true),
        "expected stats.vadFallback == true, got: {}",
        out["stats"]
    );
    assert_eq!(
        out["stats"]["vadState"],
        json!("fallback"),
        "expected stats.vadState == 'fallback', got: {}",
        out["stats"]
    );

    let segments = out["segments"]
        .as_array()
        .expect("expected segments array in structured output");
    assert!(
        !segments.is_empty(),
        "expected non-empty segments decoded cleanly via amplitude fallback"
    );

    let mut combined = String::new();
    for seg in segments {
        let ms = seg["ms"].as_u64().expect("segment ms");
        let end = seg["end"].as_u64().expect("segment end");
        assert!(ms < end, "expected valid ms < end, got {ms}..{end}");
        if let Some(text) = seg["text"].as_str() {
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(text);
        }
    }
    let lower = combined.to_lowercase();
    assert!(
        lower.contains("budget") && lower.contains("database"),
        "expected fallback transcript to contain 'budget' and 'database', got: {combined:?}"
    );
}
