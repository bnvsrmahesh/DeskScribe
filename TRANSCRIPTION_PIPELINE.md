# DeskScribe v0.3.0 Transcription Pipeline

This document specifies the local speech detection, preprocessing, resampling, segmentation, recognition, cleanup, and checkpoint pipeline in DeskScribe `v0.3.0`.

## End-to-End Stage Flow

```text
WASAPI Capture (44.1 / 48 kHz) ─► Blackman-Windowed Sinc Resampler (timeline.rs -> 16 kHz PCM, Audio.wav)
  │
  ├─► Queue framing (queue.rs): 28 s block + 2 s pre-roll + 2 s lookahead
  │
  ├─► Selective Microphone Preprocessing (preprocess.rs, ch0 only, in-memory)
  │     ├─► Channel 1 (Computer audio) always bypasses preprocessing
  │     └─► Channel 0 (Me): quality analysis -> clean-track Auto bypass OR 80 Hz HPF + soft-expander NR + soft-knee AGC (0.92 peak limit)
  │
  ├─► Per-channel digital silence fast gate (jobs::silent)
  │     └─► All samples < 0.0005 → skip immediately (0 VAD, 0 Whisper calls)
  │
  ├─► Per-channel Silero VAD (ggml-silero-v6.2.0.bin, 512-sample / 32 ms frames)
  │     ├─► Loaded once per worker (n_threads = 1, CPU, verified SHA-256)
  │     ├─► Missing / corrupted VAD model → graceful full-block fallback (vadFallback = true)
  │     └─► Span planner (vad::plan_speech_spans):
  │           • Hysteresis speech gate: start >= 0.50, exit < 0.35
  │           • Minimum speech duration: 96 ms (filters transient clicks/taps)
  │           • Quiet-speech rescue: [0.28, 0.50) backed by RMS >= 0.002 (flagged uncertain)
  │           • Edge padding: 250 ms leading/trailing; silence gaps <= 500 ms merged; > 28 s split at valley
  │
  ├─► Compact Speech Grouping (vad::compact_spans)
  │     └─► Concatenates discontiguous spans with 320 ms silence separators up to 26 s per Whisper pass
  │
  ├─► Whisper Inference & Adaptive Decoding (bin/worker.rs, profiles.rs)
  │     ├─► RecognitionProfile::whisper_language_token enforces "en" (never "en-IN") for English/Indian English
  │     ├─► suppress_nst + suppress_blank + merged vocabulary & profile hints via set_tokens (<= 96 tokens)
  │     ├─► Fast (greedy) / Balanced (greedy + selective BeamSearch(3) retry) / High (BeamSearch(3) + selective BeamSearch(5))
  │     └─► remap_segment + clip_segment_to_valid_window (carries forward segments extending past pre-roll)
  │
  └─► Cleanup, Echo Detection & Checkpoint Persistence (jobs.rs, queue.rs, library.rs)
        ├─► Suppresses non-speech bracket tags ([Silence], [Music], [BLANK_AUDIO], ♪♪) and low-evidence loops
        ├─► Preserves genuine short replies (Yes, Okay, Thank you) and spoken "silence" backed by speech evidence
        ├─► dedupe_boundary strips 2 s boundary overlap across matching tail segments
        ├─► merge flags probable bleed/echo within 1500 ms using pre-AGC normalized mic RMS & bigram overlap
        ├─► merge_paragraphs groups adjacent same-speaker lines preserving clickable seek parts[]
        └─► SQLite job_chunks `chunk-v3` fingerprint binds model, VAD, profile, preprocessing, quality, vocab & timing
```

## Empty Speech & Retention Protection

- `library::segments` / `versions` dynamically tracks `has_speech_text` (`hasSpeech: false` when cleaned segments equal `[]`).
- The viewer renders `"No speech detected in this recording."` and **Audio files** displays `"Protected · No speech detected"`.
- `retention::preview` and `retention::maintain` strictly exclude recordings with `hasSpeech == false`, never auto-deleting empty recordings.
