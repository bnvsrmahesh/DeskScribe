# Changelog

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
