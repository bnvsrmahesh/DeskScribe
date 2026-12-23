use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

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

fn run_worker_on_stereo_pcm(
    worker_bin: &Path,
    eval_dir: &Path,
    recognition_profile: &str,
    stereo_pcm: &[u8],
) -> Vec<Value> {
    run_worker_on_stereo_pcm_with_vocab(worker_bin, eval_dir, recognition_profile, &[], stereo_pcm)
}

fn run_worker_on_stereo_pcm_with_vocab(
    worker_bin: &Path,
    eval_dir: &Path,
    recognition_profile: &str,
    vocab: &[String],
    stereo_pcm: &[u8],
) -> Vec<Value> {
    let mut child = Command::new(worker_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn worker binary");

    let mut stdin = child.stdin.take().expect("worker stdin");
    let stdout = child.stdout.take().expect("worker stdout");

    let config = json!({
        "models": eval_dir.to_string_lossy(),
        "id": "base",
        "threads": 4,
        "recognitionProfile": recognition_profile,
        "language": "auto",
        "quality": "balanced",
        "skipSilence": true,
        "vadId": "silero-v6.2.0",
        "vocab": vocab,
        "disableVocab": false,
        "framed": false,
        "structured": false,
        "offsetMs": 0
    });
    writeln!(stdin, "{config}").expect("write worker config");

    let chunk_len = u32::try_from(stereo_pcm.len()).expect("chunk length fits u32");
    stdin
        .write_all(&chunk_len.to_le_bytes())
        .expect("write chunk length");
    stdin
        .write_all(stereo_pcm)
        .expect("write stereo pcm chunk");
    stdin
        .write_all(&0u32.to_le_bytes())
        .expect("write eof sentinel");
    stdin.flush().expect("flush worker stdin");
    drop(stdin);

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let bytes_read = reader.read_line(&mut line).expect("read worker output");
    let output = child.wait_with_output().expect("wait for worker");
    assert!(
        output.status.success(),
        "worker exited with {:?} for profile {}: {}",
        output.status,
        recognition_profile,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        bytes_read > 0,
        "worker produced no output line for profile {}",
        recognition_profile
    );
    serde_json::from_str::<Vec<Value>>(&line).expect("parse worker segments json")
}

#[test]
fn auto_detect_and_multilingual_transcribe_real_speech_using_worker_bin() {
    let Some(eval_dir) = evaluation_dir() else {
        eprintln!(
            "skipping auto_detect_and_multilingual_transcribe_real_speech_using_worker_bin: evaluation assets missing"
        );
        return;
    };

    let worker_bin = worker_binary_path();
    let mono_pcm = read_wav_mono_i16_pcm(&eval_dir.join("synthetic.wav"));
    let stereo_pcm = mono_pcm_to_stereo_ch0(&mono_pcm);

    for profile in ["auto_detect", "multilingual"] {
        let segments = run_worker_on_stereo_pcm(&worker_bin, &eval_dir, profile, &stereo_pcm);
        assert!(
            !segments.is_empty(),
            "expected non-empty segments for profile '{profile}', got 0 segments"
        );

        let mut combined = String::new();
        for seg in &segments {
            let ms = seg["ms"].as_u64().expect("segment ms");
            let end = seg["end"].as_u64().expect("segment end");
            assert!(
                ms < end,
                "expected valid timestamp range 0 <= ms < end for profile '{profile}', got {ms}..{end}"
            );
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
            "expected transcript for profile '{profile}' to contain 'budget' and 'database', got: {combined:?}"
        );
    }
}

#[test]
fn multilingual_200_term_vocab_with_unicode_does_not_crash_worker() {
    let Some(eval_dir) = evaluation_dir() else {
        eprintln!(
            "skipping multilingual_200_term_vocab_with_unicode_does_not_crash_worker: evaluation assets missing"
        );
        return;
    };

    let worker_bin = worker_binary_path();
    let mono_pcm = read_wav_mono_i16_pcm(&eval_dir.join("synthetic.wav"));
    let stereo_pcm = mono_pcm_to_stereo_ch0(&mono_pcm);

    let mut vocab = vec![
        "नमस्ते".to_string(),
        "నమస్కారం".to_string(),
        "X".repeat(64),
        "Y".repeat(64),
    ];
    for i in 0..196 {
        vocab.push(format!("Term{:03}_{}", i, "A".repeat(56)));
    }
    assert_eq!(vocab.len(), 200);

    let segments = run_worker_on_stereo_pcm_with_vocab(
        &worker_bin,
        &eval_dir,
        "auto_detect",
        &vocab,
        &stereo_pcm,
    );
    assert!(
        !segments.is_empty(),
        "expected non-empty segments with 200-term Unicode vocab in auto_detect mode"
    );

    let mut combined = String::new();
    for seg in &segments {
        let ms = seg["ms"].as_u64().expect("segment ms");
        let end = seg["end"].as_u64().expect("segment end");
        assert!(ms < end, "expected valid segment bounds ms < end, got {ms}..{end}");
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
        "expected transcript with 200-term Unicode vocab to contain 'budget' and 'database', got: {combined:?}"
    );

    // Clean digital silence (4 seconds stereo 16kHz i16 PCM) must produce 0 segments.
    let silence_pcm = vec![0u8; 64_000 * 4];
    let silence_segments = run_worker_on_stereo_pcm_with_vocab(
        &worker_bin,
        &eval_dir,
        "auto_detect",
        &vocab,
        &silence_pcm,
    );
    assert!(
        silence_segments.is_empty(),
        "expected 0 segments for clean digital silence, got: {silence_segments:?}"
    );
}
