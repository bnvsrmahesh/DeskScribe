# Progress — DeskScribe v0.3.0

DeskScribe `v0.3.0` is implemented, tested, benchmarked, independently code-reviewed, audited for privacy, and packaged under `out/0.3.0/` from `.worktrees/v0.3.0` (`v0.3.0-transcription-quality`, forked from `755380f`).

## Verified Status by Area

| Area | Verification Evidence | Open / Hardware Checks |
|---|---|---|
| **Audio & Resampling** | Blackman-windowed sinc `resample_to_16k` (3 Rust unit tests), `tests/audio.rs` (9/9 including 2-hour drift & 460 MB WAV), measured `-0.88` pp WER gain on real `44.1 kHz` MonsoonASR clips | Live physical microphone, Bluetooth headset profile switch, physical USB unplug |
| **Silero VAD & Preprocessing** | `vad.rs` (4/4 unit tests), `preprocess.rs` (4/4 unit tests), missing/corrupt VAD fallback (`worker.rs`), `0` false lines & `0` Whisper calls on `28 s` click/noise tracks | Long real-world noisy conference room soak |
| **Recognition, Profiles & Vocabulary** | `profiles.rs` (4/4 unit tests), 5-model GPU + CPU fallback benchmarks, 16-speaker held-out `MonsoonASR` run, Indian business/number terms, `0` invented vocab words on unrelated speech | Disjoint held-out `vaani-1-asr` evaluation after future GGML conversion approval |
| **Pipeline, Recovery & Retention** | `chunk-v3` checkpoints, `dedupe_boundary_into`, `tests/inference.rs` (8/8), `tests/library.rs` (14/14), `tests/retention.rs` (3/3 including empty `[]` & queued protection) | Physical disk-full OS shutdown during live recording |
| **Desktop & UI** | `src/App.test.tsx` (**31/31**), `tests/desktop.rs` (**6/6**), `scripts/e2e.mjs` (`TEST_SYNTHETIC=1`, **all 15 desktop checkpoints passing** on unpacked installer binary) | Manual screen-reader & clean VM install/uninstall |
| **Privacy & Packaging** | `privacy.test.ps1`, `privacy.ps1` (`Tree`/`Release`/`Staged`), `gitleaks`, `audit-release.mjs` (`27` files clean), `out/0.3.0/` NSIS setup + portable ZIP + clean source ZIP + `SHA256SUMS.txt` | Packet-level live network capture on clean Windows VM |

## Known Limitations

- One stereo WAV per recording (recording stops safely near 18.4 hours; no multi-file rotation).
- `Computer audio` captures the selected Windows output endpoint including notifications or non-call apps. Acoustic echo detection relies on timing/energy/bigram overlap rather than kernel AEC; headphones remain recommended on speakers.
- Casual everyday MonsoonASR clips without domain jargon scored slightly better without business glossary hints (`5.59%` Medium / `10.00%` Q5 `General English`) than with `Indian English` prompt hints (`8.24%` Medium / `10.59%` Q5), so business glossary hinting remains opt-in with per-meeting disable control.
- Windows packages are unsigned; clean OS install/uninstall verification remains manual.
- AI model setup preview remains intentionally inactive with zero network or API key code.
