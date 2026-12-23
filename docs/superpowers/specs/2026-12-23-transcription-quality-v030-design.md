# DeskScribe v0.3.0 — Transcription Quality, Accuracy and Performance Overhaul Design

**Date:** 2026-12-23
**Baseline:** DeskScribe v0.2.0 (`755380f`, Windows 11 x64, Tauri 2 + Rust + React + `whisper-rs` 0.16 / `whisper.cpp` Vulkan + CPU fallback)
**Branch / Worktree:** `v0.3.0-transcription-quality` (`.worktrees/v0.3.0`)

## 1. Intent and Scope

Overhaul DeskScribe's local transcription pipeline, accuracy, transcript readability, performance, and processing visibility while preserving 100% local privacy, dual-channel WASAPI capture, original `Audio.wav`, SQLite checkpoints, and all existing v0.2.0 features.

**Non-goals / Anti-goals:**
- No cloud transcription, external AI APIs, telemetry, or active AI summary credentials (the AI model setup preview stays inactive).
- No Hugging Face tokens or multi-gigabyte Pyannote diarization runtime in this release.
- No parallel GPU workers by default (v0.2.0 benchmarks proved 2 Vulkan workers are 26% slower and consume 1,549 MiB more GPU memory on the target 4 GB RTX 500 Ada GPU).
- No modification or automatic deletion of original `Audio.wav` for empty/rejected transcripts.

## 2. Confirmed Root Causes in v0.2.0

1. **Coarse amplitude silence gate (`src-tauri/src/jobs.rs::silent`):** Skips a 28 s track block only if every sample has `abs(sample) < 0.0005`. A single keyboard click, mouse click, notification chime, or fan noise sends the full 28 s block to Whisper.
2. **Forced decoding on non-speech (`src-tauri/src/bin/worker.rs`):** Runs `SamplingStrategy::Greedy { best_of: 1 }`, `no_context = true`, `suppress_nst = false` on unsegmented 28 s blocks. Non-speech intervals cause Whisper to emit `[Silence]`, `[Music]`, `[BLANK_AUDIO]`, or repetitive closing hallucinations under channel 1's hardcoded `"Remote Participants"` label.
3. **Hard 28-second cuts (`src-tauri/src/queue.rs`):** Slices `Audio.wav` strictly every `64000 * 28` bytes with zero lookahead or pause awareness, splitting words across blocks.
4. **No vocabulary hints, selective retry, or confidence metadata:** No mechanism for technical terms/names (`set_tokens`), no beam/temperature fallback inspection, and no per-segment confidence (`no_speech_probability`, average token probability).
5. **Presentation & retention gaps (`src/App.tsx`, `src-tauri/src/library.rs`, `src-tauri/src/retention.rs`):** Raw segments are not grouped into readable paragraphs, channel 1 always renders `"Remote Participants"`, echo detection only checks exact same-text overlap, and `retention::preview` checks `EXISTS(SELECT 1 FROM versions ...)` without checking for non-empty speech.

## 3. Architecture & Approaches

### 3.1 Speech Detection (Silero VAD via `whisper-rs` 0.16)
- **Chosen approach:** Use `whisper-rs`'s built-in `WhisperVadContext` with pinned GGML Silero VAD (`ggml-silero-v6.2.0.bin`, 885,098 bytes, SHA-256 `2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987`), loaded once per worker and executed independently per channel (`src-tauri/src/vad.rs`).
- **Why not `FullParams::enable_vad`?** Inspecting `whisper-rs-sys-0.15.0/whisper.cpp/src/whisper.cpp` shows `state.full()` calls `whisper_full_with_state`, which bypasses `whisper_vad`, and `whisper_vad_segments_from_probs` drops segments under 250 ms and compresses timelines. Extracting raw 32 ms frame probabilities via `WhisperVadContext::detect_speech` + `probabilities()` gives deterministic Rust segmentation (`vad.rs`) that is unit-testable without GPU hardware.
- **Tunable parameters & safeguards:**
  - Onset threshold `0.50`, offset hysteresis `0.35`, uncertain quiet-speech rescue band (`0.28..0.50` when short-window RMS >= `0.002` and duration >= `96 ms`, flagged `uncertain_vad`).
  - Minimum speech duration `96 ms` (preserves short "Yes", "No", "Okay", "Hmm").
  - Speech padding `250 ms` before/after; silence merge threshold `500 ms`; max speech group `28,000 ms` (split at lowest-probability pause valley).
  - Pre-roll overlap across chunk boundaries to avoid LSTM cold-start boundary loss.
  - **Fallback:** Missing/corrupt VAD model emits a warning notice, preserves audio, and falls back to `jobs::silent(&data)`.

### 3.2 Speech-Aware Chunking & Checkpoints (`queue.rs`, `bin/worker.rs`)
- **Chosen approach:** Keep `28,000 ms` nominal checkpoint cadence in `job_chunks` for pause/resume/interruption recovery, enhanced with controlled lookahead (`2,000 ms` after boundary) so boundary-spanning words/phrases are decoded cleanly up to a natural pause (`cut_ms`), and the exact next sample offset is recorded as the checkpoint `done` byte offset.
- **Compatibility:** Upgrade checkpoint fingerprint to `chunk-v2` incorporating model hash, language, quality mode, VAD model hash (or `"none"`), decoding config, vocabulary digest, WAV length, and WAV modified timestamp. Save progress even for skipped silent blocks so restarts never re-scan silence.
- **Overlap deduplication:** Deterministic normalized word/timestamp boundary deduplication (`jobs::dedupe_boundary`) eliminates duplicate boundary words without deleting genuine repetitions.

### 3.3 Recognition Quality, Custom Vocabulary & Model Choice
- **Engine:** Retain `whisper.cpp` (`whisper-rs` 0.16 Vulkan GPU + CPU fallback). Documented evaluation against `Faster-Whisper` / CTranslate2 confirms Whisper.cpp requires zero Python/CUDA/cuDNN runtime dependencies on Windows 11, fits comfortably in 4 GB VRAM, and natively includes Silero VAD.
- **Models:** Support `Base`, `Small`, `Medium`, `Large V3 Turbo Q5` (`large-v3-turbo-q5_0`), and `Large V3 Turbo` (`large-v3-turbo`), plus pinned `ggml-silero-v6.2.0.bin` in `models.rs`. Preserve user's existing selected model on upgrade; benchmark all 5 models on identical fixtures before setting recommended defaults.
- **Decoding & Quality Modes (`Fast`, `Balanced`, `High accuracy`):**
  - Keep calibrated Whisper defaults (`no_speech_thold = 0.6`, `logprob_thold = -1.0`, `entropy_thold = 2.4`).
  - Evaluate `suppress_nst`, `Greedy { best_of: 1 }` vs `BeamSearch { beam_size: 3 }`, limited same-track previous context (reset on pauses > 3 s or repetition), and selective retry on uncertain segments (`avg_logprob < -0.7` or `no_speech_prob > 0.45` or `uncertain_vad`).
- **Custom Vocabulary:** Local list in `Settings/preferences.json` (never in Git), tokenized via `WhisperContext::tokenize` within a strict token budget (e.g. `<= 96` tokens) and applied via `FullParams::set_tokens` as soft hints, with per-meeting disable toggle.

### 3.4 Transcript Cleanup, Echo Handling & Attribution (`jobs.rs`, `library.rs`, `retention.rs`)
- **Evidence-based non-speech filtering:** Strip bracketed/parenthesized non-speech tags (`[Silence]`, `[Music]`, `[BLANK_AUDIO]`, `(applause)`, `♪♪`) and repetitive silence hallucinations (`"Thank you."`, `"Thanks for watching."`, `"Subtitles by..."` loops) **only** when corroborated by weak audio/VAD/low-confidence/loop metrics. Preserve genuine spoken `"silence"`, `"thank you"`, `"goodbye"`, `"yes"`, `"okay"`, and real repetitions.
- **Cross-channel echo / bleed:** Compare time overlap (with acoustic delay tolerance), channel RMS energy (`dB` difference), and word/bigram overlap. Mark `possibleEcho: true` when computer audio strongly explains mic capture, preserving genuine crosstalk.
- **Labels & Paragraph Merging:** Label channel 1 `"Computer audio"` by default (editable by user; backward compatible with existing saved transcripts). Merge consecutive same-source segments separated by short pauses (`<= 2.5 s`) into paragraphs while retaining sub-segment seek points (`parts: [{ ms, end, text, uncertain? }]`) for accurate click-to-seek and search/copy/export consistency.
- **Empty Transcript & Retention Protection:** When zero speech is detected, publish `[]` (no fake rows), render `"No speech detected in this recording."` once outside transcript rows, and update `retention::preview` + `library.rs` so recordings with zero spoken segments are **never** eligible for automatic audio deletion.

### 3.5 Performance, Queue Visibility & Settings UI (`queue.rs`, `main.rs`, `src/App.tsx`)
- Single Vulkan GPU worker with safe CPU fallback; keep worker process warm briefly between consecutive compatible jobs (releasing on idle timeout, recording start, or model change).
- Structured stage & progress telemetry (`stage`, `speechMs`, `processedMs`, `model`, `backend`, `elapsedMs`, `speedX`) without fabricated ETAs.
- Clean Settings UI: Quality mode selector (`Fast`, `Balanced`, `High accuracy`), Custom Vocabulary manager, and Advanced toggles (`Skip silence`, `Reduce duplicate speech`, `Highlight uncertain words`, `Transcribe while recording`, `Use GPU when available`, `CPU threads`), supporting both light and dark themes.

## 4. Verification & Packaging Plan
- TDD (Red-Green-Refactor) for every module (`vad.rs`, `jobs.rs`, `queue.rs`, `models.rs`, `library.rs`, `retention.rs`, `policy.rs`, `worker.rs`, `App.tsx`).
- Expanded automated suite covering all 35 scenarios and accelerated multi-duration runs (30 s to 120 min), plus real-speech / held-out WER/CER evaluation (`scripts/evaluation.ps1`).
- Privacy gates (`scripts/privacy.ps1`, `gitleaks`, `scripts/audit-release.mjs`) and isolated WebDriver E2E (`scripts/e2e.mjs`).
- Separate v0.3.0 release artifacts: Windows x64 NSIS installer, portable ZIP, clean source ZIP, and `SHA256SUMS.txt`.
