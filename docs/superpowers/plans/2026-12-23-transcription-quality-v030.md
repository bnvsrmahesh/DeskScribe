# DeskScribe v0.3.0 Transcription Quality Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement local Silero VAD speech detection, speech-aware chunking, decoding & vocabulary optimization, evidence-based transcript cleanup & echo attribution, queue telemetry, settings/UI overhaul, full validation, and separate v0.3.0 Windows x64 packaging.

**Architecture:** `WhisperVadContext` runs `ggml-silero-v6.2.0.bin` per channel inside `worker.rs` / `vad.rs`, emitting speech/uncertain intervals with 250 ms padding and 500 ms merge thresholds before `WhisperState::full`. `queue.rs` passes 2 s lookahead boundaries with `chunk-v2` checkpoint fingerprinting; `jobs.rs` handles overlap deduplication, non-speech evidence filtering, cross-channel bleed/echo scoring, and paragraph merging; `library.rs` and `retention.rs` protect empty transcripts; `App.tsx` exposes Quality Modes, Custom Vocabulary, Queue visibility, and grouped seekable transcripts.

**Tech Stack:** Rust (Tauri 2, `whisper-rs` 0.16, `wasapi`, `rusqlite` FTS5, `sha2`, `tokio`), React 19, TypeScript, Tailwind CSS 4, Vitest, Windows PowerShell + Gitleaks + NSIS.

**Spec:** `docs/superpowers/specs/2026-12-23-transcription-quality-v030-design.md`

## Global Constraints
- 100% local offline processing after model setup; zero cloud AI, external APIs, telemetry, or credentials.
- Keep single Vulkan GPU worker with CPU fallback (no concurrent GPU workers).
- Preserve original `Audio.wav`, original timeline timestamps, user edits, and backward compatibility with v0.2.0 recordings/DB/settings.
- Never delete original `Audio.wav` automatically when transcript has zero spoken speech (`[]` or empty).
- No private paths, recordings, transcripts, models, or user vocabulary committed to Git; pass `scripts/privacy.ps1` and `gitleaks`.
- Preserve inactive AI model setup preview.
- Default output source label: `"Computer audio"` (microphone: `"Me"`).

## Review Focus
1. Missing or corrupted `ggml-silero-v6.2.0.bin` -> worker warns once, falls back to amplitude `silent(&data)`, preserves WAV, never fails job.
2. Quiet short replies ("Yes", "No", "Okay", "Hmm") and spoken `"silence"` -> preserved via `96 ms` min speech + uncertain-band RMS rescue and evidence-gated cleanup.
3. Words crossing 28-second checkpoint boundary -> decoded cleanly via 2 s lookahead and emitted once, consistent across restart/resume.
4. Empty/non-speech recordings -> publish `[]`, display `"No speech detected in this recording."` once outside rows, block `retention::preview` auto-deletion.
5. Long custom vocabulary (> 224 tokens) -> capped safely to token budget via `WhisperContext::tokenize` so decoding never truncates prompts catastrophically or invents unseen words.

---

### Task 1: Pin Silero VAD Model & Catalog Updates (`models.rs`)
**Files:**
- Modify: `src-tauri/src/models.rs`
- Test: `src-tauri/tests/inference.rs`

**Interfaces:**
- Produces: `pub const VAD_MODEL: Model`, `pub fn is_vad(id: &str) -> bool`, `pub fn model_or_vad(id: &str) -> Result<Model>`, updated `Model::file(&self) -> String`, `Model::url(&self) -> String`.

- [ ] **Step 1:** Write failing tests in `src-tauri/tests/inference.rs` verifying `VAD_MODEL` ID (`"silero-v6.2.0"`), exact byte length (`885098`), exact SHA-256 (`2aa269b785eeb53a82983a20501ddf7c1d9c48e33ab63a41391ac6c9f7fb6987`), `file()` == `"ggml-silero-v6.2.0.bin"`, and `verify()` rejection on corrupt file.
- [ ] **Step 2:** Run `cargo test --locked --manifest-path src-tauri/Cargo.toml --test inference` (expect FAIL).
- [ ] **Step 3:** Implement `VAD_MODEL`, `model_or_vad`, `Model::file`, and `Model::url` in `src-tauri/src/models.rs` supporting pinned Hugging Face `ggml-org/whisper-vad` URL alongside `ggerganov/whisper.cpp` models.
- [ ] **Step 4:** Run `cargo test --locked --manifest-path src-tauri/Cargo.toml --test inference` (expect PASS).
- [ ] **Step 5:** Commit.

### Task 2: Deterministic Speech Segmentation Engine (`vad.rs`)
**Files:**
- Create: `src-tauri/src/vad.rs`
- Modify: `src-tauri/src/lib.rs`
- Test: `src-tauri/src/vad.rs` (unit tests) and `src-tauri/tests/inference.rs`

**Interfaces:**
- Consumes: 16 kHz `f32` audio slice `&[f32]`, frame probability slice `&[f32]` (512 samples = 32 ms per frame), `VadConfig`.
- Produces: `pub struct VadConfig`, `pub struct SpeechSpan { pub start_sample: usize, pub end_sample: usize, pub max_prob: f32, pub mean_rms: f32, pub uncertain: bool }`, `pub fn plan_speech_spans(samples: &[f32], probs: &[f32], cfg: &VadConfig) -> Vec<SpeechSpan>`.

- [ ] **Step 1:** Write failing TDD tests covering: pure silence (0 spans), impulse click (< 96 ms, 0 spans), short reply (128 ms, 1 span with 250 ms padding), two replies 400 ms apart (merged into 1 span), two replies 700 ms apart (2 spans), continuous 45 s speech (split <= 28 s at lowest-prob valley with 250 ms overlap), quiet speech in uncertain band (`0.28..0.50` with RMS >= `0.002`) flagged `uncertain = true` and preserved.
- [ ] **Step 2:** Run `cargo test` (expect FAIL).
- [ ] **Step 3:** Implement `src-tauri/src/vad.rs` and export `pub mod vad;` in `lib.rs`.
- [ ] **Step 4:** Run `cargo test` (expect PASS).
- [ ] **Step 5:** Commit.

### Task 3: Transcript Cleanup, Echo/Bleed Attribution, Paragraph Merging & Deduplication (`jobs.rs`)
**Files:**
- Modify: `src-tauri/src/jobs.rs`
- Test: `src-tauri/tests/inference.rs`

**Interfaces:**
- Produces: `pub struct SegmentMeta`, `pub fn clean_segments(items: Vec<Value>, mic: &[f32], pc: &[f32], cfg: &CleanupConfig) -> Vec<Value>`, `pub fn dedupe_boundary(existing: &[Value], incoming: Vec<Value>) -> Vec<Value>`, `pub fn merge_paragraphs(items: Vec<Value>) -> Vec<Value>`, updated `segment(...)` using `"Computer audio"` for source 1 by default.

- [ ] **Step 1:** Write failing TDD tests for: `[Silence]`/`[Music]`/`[BLANK_AUDIO]`/`♪♪` suppression with weak evidence; preservation of spoken `"silence"`, `"thank you"`, `"goodbye"`, `"yes"`, `"okay"`, and genuine repeated phrases; repetitive closing hallucination loop removal; cross-channel echo/bleed scoring (delay window + dB RMS + word/bigram overlap) marking `possibleEcho: true` while preserving crosstalk; boundary overlap word deduplication; paragraph grouping preserving sub-segment `parts` seek timestamps.
- [ ] **Step 2:** Run `cargo test` (expect FAIL).
- [ ] **Step 3:** Implement cleanup, dedupe, echo/bleed scoring, and paragraph merging in `src-tauri/src/jobs.rs`.
- [ ] **Step 4:** Run `cargo test` (expect PASS).
- [ ] **Step 5:** Commit.

### Task 4: Worker Pipeline with Silero VAD, Decoding Modes, Vocabulary Prompts & Selective Retry (`bin/worker.rs`)
**Files:**
- Modify: `src-tauri/src/bin/worker.rs`
- Test: `src-tauri/src/bin/worker.rs`, `src-tauri/tests/inference.rs`

**Interfaces:**
- Consumes: JSON line config (`models`, `id`, `vadId`, `threads`, `language`, `quality`, `skipSilence`, `suppressNst`, `vocab`, `disableVocab`, `offsetMs`, `highlightUncertain`), binary frames (`len`, `validMs`, `pcm_bytes`).
- Produces: JSON response per block `{"segments": [...], "stats": {"vadFallback": bool, "speechMs": u64, "decodedMs": u64, "whisperCalls": u64}}`.

- [ ] **Step 1:** Write failing tests for config parsing, vocabulary token budget capping, quality-mode parameter mapping (`fast`, `balanced`, `high`), segment confidence extraction (`no_speech_probability`, avg token prob, `uncertain`), boundary clipping with lookahead (`validMs`), and missing/corrupt VAD fallback.
- [ ] **Step 2:** Run `cargo test` (expect FAIL).
- [ ] **Step 3:** Implement `WhisperVadContext` per-worker initialization (graceful fallback on missing/invalid VAD), per-channel VAD + `vad::plan_speech_spans`, `FullParams` tuning (`suppress_nst`, `BeamSearch` / selective retry on uncertain speech, safe bounded same-track context, `set_tokens` vocabulary hints), and structured response in `src-tauri/src/bin/worker.rs`.
- [ ] **Step 4:** Run `cargo test` (expect PASS).
- [ ] **Step 5:** Commit.

### Task 5: Speech-Aware Lookahead Queue, `chunk-v2` Checkpoints, Warm Worker Reuse & Telemetry (`queue.rs`, `library.rs`, `retention.rs`, `policy.rs`, `main.rs`)
**Files:**
- Modify: `src-tauri/src/queue.rs`, `src-tauri/src/library.rs`, `src-tauri/src/retention.rs`, `src-tauri/src/policy.rs`, `src-tauri/src/main.rs`
- Test: `src-tauri/src/queue.rs`, `src-tauri/tests/library.rs`, `src-tauri/tests/retention.rs`, `src-tauri/tests/desktop.rs`

**Interfaces:**
- Produces: `Runtime::progress` snapshot (`stage`, `speechMs`, `decodedMs`, `model`, `backend`, `elapsedMs`, `speedX`), `chunk-v2` fingerprint in `queue.rs`, `library::has_speech_text`, `retention::preview` protection for empty transcripts, `policy::validate` support for `quality`, `skipSilence`, `dedupeEcho`, `highlightUncertain`, `vocabulary`, `vocabularyEnabled`, `vadAutoDownload`.

- [ ] **Step 1:** Write failing tests for: `chunk-v2` fingerprint invalidation on quality/VAD/vocabulary changes; checkpoint recovery across interrupted boundary lookahead with zero duplicate/missing words; empty transcript (`[]`) blocked from `retention::preview` auto-deletion; `policy::validate` validation for new settings; per-meeting `disableVocab` / retranscribe support.
- [ ] **Step 2:** Run `cargo test` (expect FAIL).
- [ ] **Step 3:** Implement queue lookahead, stage telemetry, warm compatible worker reuse (with idle release), `library.rs` / `retention.rs` empty-transcript protection, `policy.rs` validation, and `main.rs` IPC actions (`snapshot`, `segments`, `export`, `download` for VAD model, `enqueue` options).
- [ ] **Step 4:** Run `cargo test` (expect PASS).
- [ ] **Step 5:** Commit.

### Task 6: Frontend UI — Quality Modes, Custom Vocabulary, Queue Visibility & Grouped Transcript Viewer (`src/App.tsx`, `src/styles.css`, `src/App.test.tsx`)
**Files:**
- Modify: `src/App.tsx`, `src/styles.css`, `src/App.test.tsx`

- [ ] **Step 1:** Write failing Vitest tests for: Quality Mode selector (`Fast`, `Balanced`, `High accuracy`) + Advanced settings; Custom Vocabulary add/edit/paste-bulk/remove/enable-disable/confirmed-clear; per-meeting vocabulary toggle; Queue stage + speech duration + backend + speed display; Transcript viewer grouped paragraphs with clickable sub-timestamps, `"Computer audio"` label, uncertain word badge, `"No speech detected in this recording."` empty state outside rows, and consistent `asText` / `copy` / `find`.
- [ ] **Step 2:** Run `npm test` (expect FAIL).
- [ ] **Step 3:** Implement UI updates in `src/App.tsx` and `src/styles.css` preserving light/dark themes, keyboard navigation, and inactive AI setup preview.
- [ ] **Step 4:** Run `npm test` and `npm run build` (expect PASS).
- [ ] **Step 5:** Commit.

### Task 7: Benchmark Suite, Model Evaluation, Independent Review & Packaging
**Files:**
- Modify/Create: `scripts/evaluation.ps1`, `scripts/e2e.mjs`, `scripts/privacy.ps1`, all 14 project markdown deliverables, separate v0.3.0 release artifacts.

- [ ] **Step 1:** Expand `scripts/evaluation.ps1` with multi-scenario synthetic test fixtures (silence, clicks, fan noise, music, faint speech, short replies, spoken "silence", Indian English / technical vocab, echo, overlap, 28s boundary words) and run controlled ablation comparing v0.2.0 vs v0.3.0 across all 5 Whisper models (`base`, `small`, `medium`, `large-v3-turbo-q5_0`, `large-v3-turbo`).
- [ ] **Step 2:** Run full Rust test suite, Vitest suite, WebDriver E2E tests (`scripts/e2e.mjs`), privacy checks (`scripts/privacy.ps1`, `gitleaks`), and independent code review subagent.
- [ ] **Step 3:** Update all 14 required documentation files with actual observed measurements.
- [ ] **Step 4:** Build v0.3.0 GPU + CPU Windows x64 NSIS installer, portable ZIP, clean source ZIP, and `SHA256SUMS.txt` in a separate `dist/v0.3.0` / `out/v0.3.0` output without overwriting v0.2.0 artifacts; verify with `audit-release.mjs` and `e2e.mjs`.
