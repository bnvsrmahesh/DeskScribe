# Test Report — DeskScribe v0.3.0

## Summary Verification Matrix

The `v0.3.0` release candidate in `.worktrees/v0.3.0` (`v0.3.0-transcription-quality`, rebased over `755380f`) passed every automated test suite and isolated Windows desktop E2E flow after the final code changes:

| Suite | Scope | Command | Result | Notes |
|---|---|---|---|---|
| **Frontend UI / Vitest** | 31 tests (`App.test.tsx`, jsdom) | `npm.cmd test` | **31 passed, 0 failed** | Covers GPU toggle, audio retention, devices, tray/close lifecycle, quality modes, custom vocab + clear, Indian English profile (`language: "en"` sync), audio enhancement, speaker rename, opt-in correction memory, grouped seek `parts` edit cleanup, `"No speech detected in this recording."`, `"Protected · No speech detected"` |
| **Frontend TypeCheck & Bundle** | TypeScript + Vite 8.4.5 | `npm.cmd run build` | **Exit 0** | Built in `dist/` with 0 TS errors |
| **Rust Unit Tests (`lib`)** | 32 tests (`src-tauri/src/`) | `cargo test --locked --offline --lib` | **32 passed, 0 failed** | Covers `audio` (6), `devices` (2), `preprocess` (4), `profiles` (4), `queue` (7), `timeline` sinc resampler (3), `vad` hysteresis + compaction + remap (4) |
| **Rust Worker Unit Tests** | 4 tests (`src-tauri/src/bin/worker.rs`) | `cargo test --locked --offline --bin worker` | **4 passed, 0 failed** | Covers resumed offsets, quality options & vocab hints, pre-roll boundary continuation clipping (`clip_segment_to_valid_window`), missing/corrupt Silero VAD fallback |
| **Rust Integration (`audio`)** | 9 tests (`tests/audio.rs`) | `cargo test --locked --offline --test audio` | **9 passed, 0 failed** | Includes 2-hour drift & 460 MB accelerated 2-hour WAV recovery |
| **Rust Integration (`desktop`)** | 6 tests (`tests/desktop.rs`) | `cargo test --locked --offline --test desktop` | **6 passed, 0 failed** | Shortcuts, diagnostics, close lifecycle, v0.3.0 policy validation |
| **Rust Integration (`devices`)** | 1 test (`tests/devices.rs`) | `cargo test --locked --offline --test devices` | **1 passed, 0 failed** | Empty source guard |
| **Rust Integration (`inference`)** | 8 tests (`tests/inference.rs`) | `cargo test --locked --offline --test inference` | **8 passed, 0 failed** | Includes Silero VAD verification, artifact/loop filter vs spoken `"silence"`, multi-tail boundary dedupe, `dedupe_boundary_into`, cross-channel echo, and 30 s – 120 m accelerated VAD timeline simulation |
| **Rust Integration (`library`)** | 14 tests (`tests/library.rs`) | `cargo test --locked --offline --test library` | **14 passed, 0 failed** | Recoveries, FTS5 search, midnight collisions, safe paths |
| **Rust Integration (`retention`)** | 3 tests (`tests/retention.rs`) | `cargo test --locked --offline --test retention` | **3 passed, 0 failed** | Retention confirmation, empty `[]` zero-speech protection, active-queue deletion guard |
| **Desktop E2E WebDriver** | Extracted `MeetingAssistant_0.3.0_x64-setup.exe` | `scripts/e2e.mjs` (`TEST_SYNTHETIC=1`) | **15/15 PASS checkpoints (exit 0)** | Tested idle launch, all views, Medium/Small switch + restart persistence, restart recovery mid-queue across 28 s boundary, checkpoint cleanup, FTS5 search, edit/original/archive/delete, muted seek/playback, retry on repaired 2-ch WAV (`Me` + `Computer audio` + `possibleEcho`), cancel/confirm retention |
| **Benchmarks** | GPU + CPU + 16-speaker CC-BY-4.0 `MonsoonASR` | `benchmark-ablation.mjs` + `benchmark-indian-english.mjs` | **Completed** | See [MODEL_EVALUATION.md](MODEL_EVALUATION.md), [PERFORMANCE_REPORT.md](PERFORMANCE_REPORT.md), [ACCURACY_REPORT.md](ACCURACY_REPORT.md) |
| **Privacy & Release Audit** | Tree, Release, Staged, `audit-release.mjs` | `privacy.test.ps1`, `privacy.ps1`, `audit-release.mjs` | **Verified** | See [PRIVACY_AUDIT.md](PRIVACY_AUDIT.md) |

## Remaining Honest Verification Limits

- Physical live microphone/speaker hardware calls, physical USB unplug/replug, Bluetooth profile switching, real disk-full exhaustion, live Explorer `TEST_EXPLORER=1`, and clean VM install/uninstall cycles were not run against user hardware/meetings by privacy rule and remain manual user acceptance checks.
- Independent speaker diarization (Pyannote / WhisperX) and external `sorika-labs/vaani-1-asr` GGML Q5 conversion are documented as deferred post-v0.3.0 evaluations (`PRIORITY_TRACKER.md`).
