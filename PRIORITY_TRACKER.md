# DeskScribe v0.3.0 Priority Tracker

Status legend:
- **Verified**: Implemented and verified via automated tests, builds, E2E desktop tests, and/or controlled benchmarks in `.worktrees/v0.3.0`.
- **Evaluated and Rejected**: Evaluated with evidence; intentionally not adopted in v0.3.0.
- **Deferred with Justification**: Researched and documented; gated behind explicit approval (large downloads / new runtime / future milestone).

## P0 — Critical Foundation

| ID | Requirement | Status | Implementation & Evidence |
| :--- | :--- | :--- | :--- |
| P0.1 | Baseline accuracy and performance benchmarking | Verified | v0.2.0 baselines vs v0.3.0 measured across 5 GGML models, `noisy_clicks_silence_28s`, `sparse`, and 16-speaker `MonsoonASR` (`MODEL_EVALUATION.md`, `PERFORMANCE_REPORT.md`) |
| P0.2 | Indian English recognition architecture (no accent conversion) | Verified | `src-tauri/src/profiles.rs` (`RecognitionProfile`), forced `"en"` token hygiene (never `"en-IN"`), UI disclosure in `App.tsx`, zero accent conversion |
| P0.3 | Intelligent local Silero VAD per channel | Verified | `ggml-silero-v6.2.0.bin` (SHA-256 verified) + `vad::plan_speech_spans`, hysteresis `[0.35, 0.50]`, `96 ms` min speech, quiet RMS rescue, graceful fallback (`worker.rs` + `tests/inference.rs`) |
| P0.4 | High-quality anti-aliasing audio resampling | Verified | Pure-Rust Blackman-windowed sinc resampler (`timeline::resample_to_16k`), 3 Rust unit tests + measured `-0.88` pp WER improvement on real `44.1 kHz` MonsoonASR clips |
| P0.5 | Speech-aware segmentation & boundary chunking | Verified | `vad::compact_spans` + `remap_segment`, `2 s` pre-roll/lookahead, `clip_segment_to_valid_window`, `dedupe_boundary_into`, `chunk-v3` SQLite checkpoints |
| P0.6 | Silence elimination from inference processing | Verified | `28 s` noise+clicks dropped from `2` calls / `56,000 ms` / `2` false lines to **`0` calls / `0 ms` / `0` lines** (`3.37 s` cold) |
| P0.7 | Non-speech artifact and hallucination reduction | Verified | `suppress_nst`, `clean_segments` evidence gate removing `[Silence]`/`[Music]`/`[BLANK_AUDIO]`/loops while keeping genuine `"silence"`, `"Yes"`, `"Okay"`, `"Thank you"` |
| P0.8 | Timestamp preservation & checkpoint compatibility | Verified | `remap_segment`, `chunk-v3` fingerprint, 30 s–120 m accelerated VAD timeline test, and `scripts/e2e.mjs` restart recovery across 28 s boundary |
| P0.9 | Protection of genuine short & quiet speech | Verified | `[0.28, 0.50)` quiet RMS rescue + short replies (`Yes`, `No`, `Okay`, `Right`, `Sure`, `Go ahead`) verified in Rust & benchmark runs |
| P0.10 | Protection of existing recordings & user data | Verified | Schema `PRAGMA` migration in `library.rs`, zero-speech `[]` exclusion in `retention.rs` (`tests/retention.rs`), active-queue delete protection |

## P1 — Recognition Accuracy

| ID | Requirement | Status | Implementation & Evidence |
| :--- | :--- | :--- | :--- |
| P1.1 | Whisper Large V3 Turbo Q5 evaluation | Verified | Benchmarked across synthetic & MonsoonASR (`1,074–1,115 MiB` VRAM, 0 term errors on Indian business clip, recommended for technical/4 GB GPU) |
| P1.2 | Vaani-1 Indian English ASR evaluation | Deferred with Justification | Researched (`RESEARCH_FINDINGS.md`); confirmed training overlap with Svarah/Monsoon and no pre-built GGML Q5 weight; deferred behind weight conversion/approval |
| P1.3 | Improved Whisper decoding | Verified | `suppress_nst`, `set_tokens` hints without CString leak, bounded per-channel context, selective BeamSearch retry (`Balanced` / `High`) |
| P1.4 | Adaptive microphone preprocessing | Verified | `src-tauri/src/preprocess.rs` (clean-track `Auto` bypass, `80 Hz` HPF, soft-expander NR, AGC, `0.92` limiter, ch0 only, 4 Rust tests + noisy-hum benchmark) |
| P1.5 | WebRTC / RNNoise audio processing evaluation | Evaluated and Rejected | Pure-Rust zero-dependency `preprocess.rs` chosen over WebRTC C++ / RNNoise to keep `--locked` offline builds simple without degrading clean tracks |
| P1.6 | Echo detection & microphone bleed reduction | Verified | Cross-channel `1500 ms` timing, pre-AGC normalized RMS, and bigram overlap flagging (`possibleEcho`) verified in `tests/inference.rs` and `e2e.mjs` |
| P1.7 | Custom vocabulary & domain profiles | Verified | 8 presets (`VOCABULARY_PROFILES`), local terms + clear dialog + per-meeting `Disable vocabulary for this meeting` + 0 false insertions on unrelated audio |
| P1.8 | Selective second-pass recognition | Verified | Conditional `BeamSearch(3)`/`BeamSearch(5)` retry in `worker.rs` keeping higher `mean_logprob` candidate without unconditionally decoding twice |
| P1.9 | Transcript cleanup & paragraph grouping | Verified | Adjacent same-speaker utterances merged preserving seekable `parts[]`, stale `parts` cleared cleanly upon manual editing (`App.test.tsx`) |
| P1.10 | Honest source & speaker attribution | Verified | `"Computer audio"` output default + `"Me"` mic label across viewer, copy, search, export, and `e2e.mjs` |

## P2 — Intelligent Optimization & Usability

| ID | Requirement | Status | Implementation & Evidence |
| :--- | :--- | :--- | :--- |
| P2.1 | User-approved correction learning | Verified | Opt-in `"Remember this correction?"` banner and local Settings correction list (`App.test.tsx`, `profiles.rs`) |
| P2.2 | Intelligent model recommendations | Verified | `Model::metadata()` & hardware RAM/VRAM estimates + `Recommended` badge in Models (`App.test.tsx`) |
| P2.3 | Fast, Balanced & High Accuracy modes | Verified | Distinct greedy, selective-retry, and beam-search configs verified in `worker.rs` and benchmarked in `ablation-final.json` |
| P2.4 | Faster-Whisper & CUDA evaluation | Evaluated and Rejected | `RESEARCH_FINDINGS.md`: requires Python + multi-GB CUDA/cuDNN bundling; retained native `whisper.cpp` Vulkan + AVX2 CPU fallback |
| P2.5 | GPU initialization & CPU AVX2 optimization | Verified | Fixed CMake `GGML_NATIVE=OFF` + `/O2` + `GGML_AVX2=ON` + `vad_threads=1` + `compact_spans` (`32.32 s` CPU fallback on Turbo Q5 vs `143 s` pre-optimization) |
| P2.6 | Single GPU worker retained safely | Verified | Single Vulkan GPU worker retained (`67.09 s` / `2,063 MiB` vs 2 workers `84.75 s` / `3,612 MiB` in `compare-workers.mjs`) |
| P2.7 | Advanced queue & stage visibility | Verified | Stage, speech duration, model, backend (`GPU (Vulkan)` / `CPU`), and speed card in Queue (`App.test.tsx`) |
| P2.8 | Recognition uncertainty highlighting | Verified | Low-confidence spans flagged `Uncertain · Replay to verify` with toggleable highlight in Settings |
| P2.9 | Hardware-aware configuration docs | Verified | GPU & CPU defaults and model recommendations documented in `MODEL_EVALUATION.md` & `INSTALLATION.md` |
| P2.10 | Performance analytics reports | Verified | Full before/after ablation reported in `PERFORMANCE_REPORT.md` & `ACCURACY_REPORT.md` |

## P3 — Advanced Capabilities & Release Delivery

| ID | Requirement | Status | Implementation & Evidence |
| :--- | :--- | :--- | :--- |
| P3.1 | Local speaker diarization evaluation | Deferred with Justification | `pyannote-rs` / `sherpa-onnx` documented in `RESEARCH_FINDINGS.md`; deferred behind optional ONNX model-pack approval |
| P3.2 | Individual remote speaker ID | Deferred with Justification | Deferred with P3.1 until reliable overlap-safe diarization weights are approved |
| P3.3 | Manual speaker renaming | Verified | Consistent per-meeting speaker rename (`rename_speaker` IPC) preserving original version 1 (`App.test.tsx`) |
| P3.4 | Consistent speaker labels | Verified | `"Me"` & `"Computer audio"` / renamed speaker persisted in DB `versions`, search & exports |
| P3.5 | Neural speech enhancement (DeepFilterNet) | Deferred with Justification | Evaluated in `RESEARCH_FINDINGS.md`; deferred behind model licensing/runtime size check |
| P3.6 | Multilingual & code-switching profiles | Verified | Separate `auto_detect` and `multilingual` profiles resolving to Whisper `"auto"` without silent translation |
| P3.7 | Offline `v0.3.0` packaging (`out/0.3.0/`) | Verified | NSIS setup, portable ZIP, clean source ZIP, `SHA256SUMS.txt`, `audit-release.mjs`, `privacy.ps1`, and `e2e.mjs` verified |
