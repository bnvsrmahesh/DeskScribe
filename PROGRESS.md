# Progress — DeskScribe v0.3.1

DeskScribe `v0.3.1` is implemented, tested, benchmarked, audited for privacy, and packaged under `out/0.3.1/` from `.worktrees/v0.3.1` (`fix/v0.3.1-stabilization`, branched from `v0.3.0` commit `3011ce4`).

## Verified Status by Area

| Area | Verification Evidence | Open / Hardware Checks |
|---|---|---|
| **Audio & Resampling** | Blackman-windowed sinc `resample_to_16k` + packet-boundary measurement (`rmse=0.000183`, 4/4 Rust tests), `tests/audio.rs` (9/9) | Live physical microphone, Bluetooth headset profile switch, physical USB unplug |
| **Silero VAD, Language & Preprocessing** | `vad.rs` (4/4), `preprocess.rs` (4/4), `ExplicitLanguage` & `Auto-detect`/`Multilingual` (`worker_p0` 2/2, `MonsoonASR` `auto_detect` 10.59% WER), safe 200-term tokenization, explicit `vadState: "fallback"` | Long real-world noisy conference room soak |
| **Speech Preservation, Recovery & Retention** | Strict shared-audio boundary/intra-group dedupe, closed non-speech annotation cleanup (`"(Please pause...)"` kept), causal `echoCorr` (11/11 `inference`), identical continuous vs resumed 56 s `worker_p1` (2/2), `delete_auto_retained` (`retention` 4/4, `library` 17/17) | Physical disk-full OS shutdown during live recording |
| **Performance, Telemetry & Hardware Advisor** | `has_text`/`has_speech` DB metadata (`100` meetings in `1.85 ms`, `5,000` in `64.14 ms`), `multiJob` `WarmWorker` (`1.59x` across 5 jobs, `worker_p2` 2/2), `completedRecordingMs` speed metric, DXGI VRAM/RAM advisor (`models.rs`) | Sustained multi-hour thermal throttling comparison |
| **Desktop & UI** | `src/App.test.tsx` (**38/38**), `tests/desktop.rs` (**6/6**), `scripts/e2e.mjs` (`TEST_SYNTHETIC=1`, **15/15 PASS** on unpacked `0.3.1` installer binary) | Manual screen-reader & clean VM install/uninstall |
| **Privacy & Packaging** | `privacy.test.ps1`, `privacy.ps1` (`Tree`, `Release`, `Staged`, `History`), `audit-release.mjs`, `out/0.3.1/` packages + `SHA256SUMS.txt` | Packet-level live network capture on clean Windows VM |

## Known Limitations

- One stereo WAV per recording (recording stops safely near 18.4 hours; no multi-file rotation).
- `Computer audio` captures the selected Windows output endpoint including notifications or non-call apps. Acoustic echo detection relies on timing/energy/bigram overlap rather than kernel AEC; headphones remain recommended on speakers.
- Casual everyday MonsoonASR clips without domain jargon scored slightly better without business glossary hints (`5.59%` Medium / `10.00%` Q5 `General English`) than with `Indian English` prompt hints (`8.24%` Medium / `10.59%` Q5), so business glossary hinting remains opt-in with per-meeting disable control.
- Windows packages are unsigned; clean OS install/uninstall verification remains manual.
- AI model setup preview remains intentionally inactive with zero network or API key code.
