# Test Report — DeskScribe v0.3.1

## Summary Verification Matrix

The `v0.3.1` stabilization release in `.worktrees/v0.3.1` (`fix/v0.3.1-stabilization` branched from `3011ce4`) expanded automated verification to **154 unit/integration checks** (`38` Vitest + `116` Rust) and **15/15 WebDriver E2E checkpoints** across isolated Windows builds:

| Suite | Scope | Command | Result | Notes |
|---|---|---|---|---|
| **Frontend UI / Vitest** | 38 tests (`App.test.tsx`, jsdom) | `npm.cmd test` | **38 passed, 0 failed** | Added explicit language sync (`ExplicitLanguage` avoiding stale `auto`), legacy `auto`/`hi` migration, isolated corrections vs vocabulary, `sessionCompletedMs`/`completedRecordingMs` speed display, hardware advisor UI, and `modelsInfo` snapshot tests |
| **Frontend TypeCheck & Bundle** | TypeScript + Vite 8.4.5 | `npm.cmd run build` | **Exit 0** | Built in `dist/` with 0 TS errors |
| **Rust Unit Tests (`lib`)** | 54 tests (`src-tauri/src/`) | `cargo test --locked --offline --lib` | **54 passed, 0 failed** | Added `profiles` reconciliation/hints, `jobs` P0.3/P0.4/P0.7/P1.4 + review fixes (positive-gap/parenthetical protection, exact punctuated/multi-tag stripping, `end` bound clamp), `queue` P1/P2 + review fixes (`sessionCompletedMs`, `lastEndMs` checkpoint restore, empty-decode warning), `models` DXGI hardware advisor, `timeline` packet-boundary RMSE check |
| **Rust Worker Unit Tests** | 8 tests (`src-tauri/src/bin/worker.rs`) | `cargo test --locked --offline --bin worker` | **8 passed, 0 failed** | Added `auto_detect` param checks, `safe_tokenize` UTF-8/200-term safety, `initialContext` + `vadState`, and causal `cross_channel_echo_corr` |
| **Rust Integration (`audio`)** | 9 tests (`tests/audio.rs`) | `cargo test --locked --offline --test audio` | **9 passed, 0 failed** | Includes 2-hour drift & 460 MB accelerated 2-hour WAV recovery |
| **Rust Integration (`desktop`)** | 6 tests (`tests/desktop.rs`) | `cargo test --locked --offline --test desktop` | **6 passed, 0 failed** | Shortcuts, diagnostics, close lifecycle, `explicit_language` validation |
| **Rust Integration (`devices`)** | 1 test (`tests/devices.rs`) | `cargo test --locked --offline --test devices` | **1 passed, 0 failed** | Empty source guard |
| **Rust Integration (`inference`)** | 11 tests (`tests/inference.rs`) | `cargo test --locked --offline --test inference` | **11 passed, 0 failed** | Added strict independent monotonic/duration checks, 30s–30m VAD continuity, intra-block `reconcile_group_overlap`, and 8-scenario causal echo tests |
| **Rust Integration (`library`)** | 17 tests (`tests/library.rs`) | `cargo test --locked --offline --test library` | **17 passed, 0 failed** | Added `delete_auto_retained` safety, legacy schema migration/backfill without live JSON reads, and 10–5,000 meeting scale benchmark (`100` in `1.85 ms`) |
| **Rust Integration (`retention`)** | 4 tests (`tests/retention.rs`) | `cargo test --locked --offline --test retention` | **4 passed, 0 failed** | Verified legacy `[Silence]`/`[BLANK_AUDIO]`/`[Music]`/whitespace/corrupt/non-ready audio protection across 30/90/180-day policies |
| **Rust Real Inference (`worker_p0` / `p1` / `p2`)** | 6 tests (`tests/worker_p{0,1,2}.rs`) | `cargo test --locked --offline --test worker_p0 --test worker_p1 --test worker_p2` | **6 passed, 0 failed** | Verified live `auto_detect` + `multilingual` transcripts, 200-term Unicode vocab safety, identical continuous vs resumed 56 s segments/seeks, explicit Silero fallback status, unconditional `uncertain` metadata, and isolated `multiJob` warm worker reuse |
| **Desktop E2E WebDriver** | Extracted `MeetingAssistant_0.3.1_x64-setup.exe` | `scripts/e2e.mjs` (`TEST_SYNTHETIC=1`) | **15/15 PASS checkpoints (exit 0)** | Strengthened to assert monotonic `ms <= end`, exact 2 `database` utterances across blocks, and sub-segment `parts[]` seek ranges across 28 s restart |
| **Benchmarks** | GPU + CPU + 16-speaker `MonsoonASR` + 5-job warm | `benchmark-{phases,indian-english,ablation}.mjs` | **Completed** | Reported in [MODEL_EVALUATION.md](MODEL_EVALUATION.md), [PERFORMANCE_REPORT.md](PERFORMANCE_REPORT.md), [ACCURACY_REPORT.md](ACCURACY_REPORT.md) |
| **Privacy & Release Audit** | Tree, Release, Staged, History, `audit-release.mjs` | `privacy.test.ps1`, `privacy.ps1`, `audit-release.mjs` | **Verified** | See [PRIVACY_AUDIT.md](PRIVACY_AUDIT.md) |

## Remaining Honest Verification Limits

- Physical live microphone/speaker hardware calls, physical USB unplug/replug, Bluetooth profile switching, real disk-full exhaustion, live Explorer `TEST_EXPLORER=1`, and clean VM install/uninstall cycles were not run against user hardware/meetings by privacy rule and remain manual user acceptance checks.
- Independent speaker diarization (Pyannote / WhisperX) and external `sorika-labs/vaani-1-asr` GGML Q5 conversion remain deferred pending explicit approval (`PRIORITY_TRACKER.md`).
