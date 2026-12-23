# Audio Preprocessing & Resampling Pipeline — DeskScribe v0.3.1

## Non-Destructive Invariant

Original dual-channel 16 kHz WAV recordings (`Audio.wav`) are **never** overwritten or modified by preprocessing. All adaptive enhancement runs exclusively on temporary in-memory buffers inside the transcription worker (`src-tauri/src/bin/worker.rs`) right before VAD/Whisper inference.

## 1. Anti-Aliasing Resampler (`src-tauri/src/timeline.rs`)

### Defect in v0.2.0
`timeline.rs` previously downsampled 44.1 kHz / 48 kHz WASAPI capture streams to 16 kHz using simple boxcar averaging. Boxcar averaging has poor stopband attenuation above the 8 kHz Nyquist limit, folding high-frequency sibilants and noise back into the speech band.

### v0.3.0–v0.3.1 Implementation & Packet vs Streaming Evaluation (`P3.4`)
- Implemented a pure zero-dependency Rust **Blackman-windowed sinc anti-aliasing resampler** (`resample_to_16k`) preserving exact sample-clock alignment across multi-hour recordings.
- Evaluated per-packet 20 ms WASAPI boundary clamping vs continuous full-stream sinc resampling (`timeline::tests::packet_boundary_resampling_vs_continuous_sinc_measurement` on 48 kHz -> 16 kHz 1 kHz audio): measured **RMSE = 0.000183 (-74.7 dB)** and maximum boundary step difference **0.002295 (-52.8 dB)**, justifying retaining the zero-state lock-free packet architecture.
- Zero external crate dependencies keep `cargo test --locked --offline` clean.
- Covered by 4 unit tests in `src-tauri/src/timeline.rs`:
  1. DC preservation and exact output frame counts for 44.1 kHz and 48 kHz inputs.
  2. Strong stopband attenuation of a 12 kHz out-of-band tone (anti-aliasing verification).
  3. Passband fidelity for a 1 kHz in-band speech tone.
  4. 20 ms packet vs continuous sinc RMSE / step measurement (`rmse = 0.000183`).

## 2. Selective Adaptive Microphone Preprocessing (`src-tauri/src/preprocess.rs`)

### Channel Scope
- **Channel 0 (`Me` / Microphone)**: Eligible for adaptive preprocessing (`adaptiveNoiseReduction`, `autoGain`).
- **Channel 1 (`Computer audio` / Loopback)**: Bypassed completely — remote meeting audio is already processed by the conferencing client (Teams/Zoom/Meet), and additional filtering risks degrading remote voices.

### Processing Stages
1. **Quality Analysis (`analyze_quality`)**: Measures RMS, peak level, noise floor estimate (10th-percentile frame RMS), and estimated SNR (dB).
2. **Clean-Track Auto Bypass**: In `auto` mode (default), tracks with clean SNR and healthy speech levels bypass noise reduction and/or AGC so clean studio/headset audio is never over-processed.
3. **80 Hz Butterworth High-Pass Filter**: Removes low-frequency AC hum, desk rumble, and plosive sub-bass without touching fundamental voice frequencies.
4. **Gentle Soft-Expander Noise Reduction**: Smoothly attenuates stationary background noise below the estimated noise floor without musical artifacts or aggressive speech clipping.
5. **Soft-Knee AGC + 0.92 Peak Limiter**: Brings quiet microphone recordings into Whisper's optimal dynamic range while preventing digital clipping (`|x| <= 0.92`).

### User Controls & Checkpoints
- Exposed in **Settings**: `Adaptive noise reduction` (`Off` / `Auto (recommended)` / `Always on`) and `Automatic volume adjustment` (`Off` / `Auto (recommended)` / `Always on`).
- Both settings are bound into the `chunk-v3` checkpoint fingerprint (`src-tauri/src/queue.rs`), so changing preprocessing settings cleanly invalidates stale chunks on retranscription.
- Covered by 4 unit tests in `src-tauri/src/preprocess.rs` (clean-track bypass, 50 Hz hum attenuation, quiet-speech gain boost with peak limiting, and `Off` mode bit-exact passthrough).
