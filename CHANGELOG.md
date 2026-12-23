# Changelog

## 0.3.1 — Stabilization, Language Accuracy & Performance Release

- **Auto-detect, Multilingual & Explicit Language Precedence**: Fixed `whisper.cpp` `detect_language` early exit so `Auto-detect` and `Multilingual` transcribe full speech (`set_detect_language(false)`), added `ExplicitLanguage` (`explicit_language`) and `reconcile_profile_and_language` so non-English languages (Hindi, Telugu, Tamil, French, etc.) and upgraded `v0.2.0` settings are preserved cleanly across UI and worker configs.
- **Speech & Timestamp Protection**: Tightened `dedupe_boundary_into` and added intra-block `reconcile_group_overlap` requiring shared audio overlap and exact full-prefix matching (`ms <= end`), preserving genuine repeats (`"Yes."`/`"Yes."`), conflicting numbers (`15`/`50`, `seven`/`eight`), negations (`"approved"`/`"did not approve"`), and Indic Unicode vowel signs/matras. Replaced substring tag matching with closed `is_exact_non_speech_annotation` keeping real parenthetical speech (`"(Please pause the recording)"`).
- **Memory-Safe Tokenization & Conservative Auto-Retention**: Added bounded `safe_tokenize` avoiding negative-return FFI length issues up to 200+ glossary terms and Indic scripts. Tightened `has_speech_text` and added transactional `Library::delete_auto_retained` protecting legacy `[Silence]`/`[BLANK_AUDIO]`/corrupted/non-`ready` audio while keeping legacy transcript text intact.
- **Deterministic Resume, Silero Fallback Tracking, Corrections & Echo**: Saved `v2` checkpoint context (`initialContext`) so resumed runs match uninterrupted segments/timestamps identically; separated runtime fallback digests (`"vad:fallback"`) and UI fallback notices; kept opt-in remembered corrections separate from `custom vocabulary`; and added causal waveform correlation (`echoCorr`) + short-utterance gating in `jobs::merge`.
- **Performance, Speed Stats & DXGI Hardware Advisor**: Persisted `has_text`/`has_speech` metadata (`library.rs`) + `sinceRevision`/`modelsInfo` polling (`1.85 ms` at 100 meetings vs 136–149 ms); implemented idle-timed `multiJob` `WarmWorker` reuse (`46.69 s -> 29.41 s`, `1.59x` across 5 jobs); decoupled `highlightUncertain` from checkpoints; fixed unique `completedRecordingMs` speed telemetry; and added DXGI VRAM + RAM hardware model recommendations (`models.rs`).

## 0.3.0 — Transcription Quality, Indian English Recognition & VAD Overhaul

- **Per-Channel Silero VAD (`silero-v6.2.0`)**: Added offline SHA-256-verified Silero VAD per channel with hysteresis `[0.35, 0.50]`, `96 ms` minimum speech gate, `250 ms` edge padding, `500 ms` silence merging, `28 s` pause-valley splitting, quiet-speech RMS rescue (`[0.28, 0.50)`), missing/corrupt VAD fallback, and `"No speech detected in this recording."` empty state.
- **Speech Compaction & Boundary Continuity**: Added compacted speech grouping (`compact_spans` + bijective `remap_segment`) to avoid re-running Whisper's 30 s encoder per short reply, paired with `2 s` pre-roll/lookahead framing, `clip_segment_to_valid_window`, and `dedupe_boundary_into` to supersede lookahead-truncated fragments.
- **Anti-Aliasing Resampling & Selective Mic Preprocessing**: Replaced boxcar averaging with a pure-Rust Blackman-windowed sinc resampler (`44.1 / 48 kHz -> 16 kHz`) and added in-memory channel-0 adaptive noise reduction (`80 Hz` HPF + soft expander) and AGC (`0.92` limiter) with automatic clean-track bypass while keeping `Audio.wav` and channel 1 (`Computer audio`) untouched.
- **Accent-Aware Indian English & Custom Vocabulary**: Added `RecognitionProfile` (`General English`, `Indian English` enforcing Whisper `"en"` token, `Auto-detect`, `Multilingual`), 8 domain & Indian-business presets, local Custom Vocabulary management, per-meeting vocabulary opt-out, and opt-in `"Remember this correction?"` memory.
- **Quality Modes, Cleanup, Attribution & Queue UI**: Added `Fast` / `Balanced` / `High accuracy` modes with `suppress_nst` and selective Beam Search retries, evidence-gated hallucination cleanup, pre-AGC RMS echo detection, grouped paragraph rendering with inline clickable timestamps, consistent speaker renaming, Queue stage/speed/backend visibility, richer Models metadata, and zero-speech audio retention protection.
- **Build & CPU Optimization**: Enforced `/O2`, `GGML_AVX=ON`, `GGML_AVX2=ON`, `GGML_NATIVE=OFF` across release workers, accelerating `large-v3-turbo-q5_0` CPU fallback by ~4.4x (`32.32 s`).

## 0.2.0 preview

- Buffer each audio input independently, measure gaps, and switch devices during live or paused capture.
- Resume transcription at completed 28-second chunks. Allow concurrent recording and transcription as an opt-in setting.
- Add a Vulkan worker option with CPU fallback and a lighter Base model.
- Review stored audio and delete completed WAV files individually or through a confirmed age policy. Existing review reminders stay manual.
- Preview AI model setup in Models. This preview has no network or credential handling.

## 0.1.2 preview

- Added visible Open recording and folder actions on meeting rows. Timestamp and title links still work.
- Open meeting folders using native Windows path components and the Windows shell. Show an error for unavailable destinations.

## 0.1.1 preview

- Window close now hides active recordings in the system tray. tray Quit still prompts during recording.
- Queue distinguishes the current recording location from a meeting's original folder.
- Shortcut registration clears partial sets and reports conflicts cleanly.

## 0.1.0 preview

Initial Windows 11 x64 desktop recorder, separate microphone and output channels, local Whisper worker, recoverable SQLite queue, transcript history and editing, model manager, keyboard shortcuts, settings and manual copy preview.
