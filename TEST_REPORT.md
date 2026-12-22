# Test report | 0.2.0 preview

The 0.2.0 Windows run passed 53 Rust tests and 25 frontend tests. New cases cover simulated live and paused source changes, a delayed writer, source-specific gap timing, GPU fallback, job recovery and retention eligibility. The isolated desktop run processed synthetic speech across a restart after the first 28 seconds. It checked the merged timestamps, cleared checkpoints, canceled an audio deletion and applied confirmed retention to an old completed file while preserving its transcript.

## Earlier 0.1.2 baseline

The statuses apply only to the method and scope in each row. A simulated pass does not certify physical devices. No live microphone, real call, screen recording or confidential meeting was used. All media fixtures were generated outside the source tree.

## Reproduction

- Run `cargo test --locked --manifest-path src-tauri/Cargo.toml` in the documented developer environment. The 35 Rust tests include an accelerated two-hour temporary WAV. Allow at least 500 MB of free temporary space.
- Run `npm test` for 15 Vitest and React Testing Library checks. JSDOM substitutes the native dialog opening method and the Tauri bridge.
- Run `pwsh -File scripts/privacy.test.ps1` and the [privacy checks](SECURITY.md). No credentials or user data should appear in output.
- For a disposable desktop test use a matching Microsoft Edge WebDriver, set EDGE_DRIVER to its executable, close other app instances and run `node scripts/e2e.mjs` against the release build. Use TEST_BINARY for a packaged executable path. Optional TEST_SYNTHETIC=1 requires the verified Small and Medium models and generated fixture in the evaluation directory. The test uses a temporary profile. For a separate internet-enabled model retry test set TEST_MODEL_TRANSFER=1 instead. It uses a private copy of Small truncated by 64 KiB.
- See the [model evaluation](MODEL_EVALUATION.md) for observed timings and limitations.

## Build evidence

All 35 Rust tests and 15 UI tests passed. The 30 acceptance scenarios below are a separate checklist. Twelve passed within the stated scope, eleven are partial, six are unexecuted and one has no Git history to examine.

### Opening a recording and its folder

The Windows desktop test used a generated meeting under Today’s recordings. Open folder launched Explorer. The test checked the displayed directory against the exact folder containing Audio.wav and closed that test window. Open recording opened the transcript and audio player. Repeat with TEST_SYNTHETIC=1 and TEST_EXPLORER=1. A Rust regression check covers paths with spaces, punctuation and non-ASCII characters.

### Background recording and folder changes

A separate Windows development build substituted synthetic audio sources for WASAPI. The test used the desktop controls to start a two-channel session, issued a native window close request, verified the window was hidden, checked the same session advanced for over one second while hidden, restored the window and clicked Stop and save. The WAV contained samples during the hidden interval and its length matched the 3,585 ms library duration. This test used an instrumented build. Hardware capture and operating system sleep were excluded.

Settings and Queue tests verify immediate display, picker cancellation and separate actions for the current root and a specific meeting. A temporary library test confirms that a new folder persists after restart and older meetings still resolve to their original directories. The Windows test exposed an overly strict check on canonical local drive paths. Tests now allow extended drive paths and reject UNC, device and relative paths. The native folder picker still requires manual confirmation.

Other regressions cover a failed recording file creation, a poisoned database lock, interrupted recording cleanup, discarded buffers, a rejected shortcut registration, failed rollback reporting and preservation of audio warnings during transcription failures.

The portable app and the executable extracted from setup passed the same desktop test. Both launched idle, navigated the app, switched to Medium, kept it after restart, switched back to Small and restarted during transcription. The test inserted generated audio into an isolated library and checked WAV repair, one completed transcript, full-text search, preview cancellation, muted playback and seeking. It saved corrections, checked the original, removed audio, edited the archive and verified deletion across restart. A damaged WAV failed without data loss. Retry with a repaired two-channel file produced both source labels and an echo warning. This bypasses live capture and the setup wizard.

An initial interrupted deletion left a search entry after the files disappeared. A deterministic database failure reproduced the problem. Confirmed removals now persist their intent before removing files, and startup finishes interrupted work. Regression checks include a forced failure at the last database delete and a desktop restart immediately after file removal.

The separate model transfer check passed in a disposable profile. The Models screen retried a partial Small file, the completed file matched the catalog SHA-256, cancel kept the model and confirmation removed it. The test did not measure whether the server returned a range or the entire file.

## Mandatory scenarios

| ID | Case | Preconditions | Steps | Expected | Status | Actual result and limitation | Evidence |
|---|---|---|---|---|---|---|---|
| 01 | Laptop speakers | Authorized devices | Record a call with both voices | Two tracks, echo reviewed | Unexecuted | No observation | None |
| 02 | Wired headphones | Authorized headset | Route call to headset and record | Both channels present | Unexecuted | No observation | None |
| 03 | Bluetooth | Authorized headset | Switch profiles during call | Stable capture or warning | Unexecuted | No observation | None |
| 04 | Background recording | Generated samples | Close, restore and stop | Continuous audio | Partial | Native window hidden and restored, synthetic WAV contained audio while hidden. Real hardware pending | Windows development test and background_recording_continues_until_manual_stop |
| 05 | Global shortcuts | Simulated registration failure | Try duplicate and failed bindings | No partial registration | Partial | Cleanup and failed rollback reporting passed. System-wide activation still open | src-tauri/tests/desktop.rs |
| 06 | Pause and resume | Synthetic buffered samples | Cut at frame four and clear remaining samples | No private tail in next segment | Pass | Simulated cutoff only | cutoff_drops_buffered_private_speech |
| 07 | Multiple same-day meetings | Temporary library | Reserve twice in same second | Distinct stable directories | Pass | Automated | collisions_midnight_recovery_and_search |
| 08 | Cross midnight | Synthetic 23:59:59 start | Recover one second of audio | Start folder retained | Pass | Simulated | collisions_midnight_recovery_and_search |
| 09 | 60-minute recording | Synthetic timeline | Check file size and sample markers at one hour | Complete audio at checkpoint | Partial | 230,400,044 bytes including header. Hardware and memory soak pending | accelerated_two_hour_wav_writes_every_frame_and_repairs_header |
| 10 | 120-minute recording | Synthetic timeline | Write every frame, repair and read both channels | Complete audio and stable synchronization | Partial | 460,800,044 bytes and 7,200 seconds verified at accelerated speed | accelerated_two_hour_wav_writes_every_frame_and_repairs_header |
| 11 | Offline recognition | Pinned models and synthetic audio | Run worker locally | Transcript without account | Pass | Local inference, network isolation pending | MODEL_EVALUATION.md |
| 12 | Capture during inference | Authorized devices and queued job | Start a second recording | No audio drop and interrupted job requeues | Unexecuted | No observation | None |
| 13 | Microphone unplug | Synthetic recorder input | Signal lost input, pause, resume and stop | Output retained and gap flagged | Partial | Actual writer retained other channel and flagged gap. Physical reconnect pending | simulated_disconnect_pause_resume_and_stop |
| 14 | Output switch | Selected endpoint | Change Windows default | No silent rerouting | Partial | Changed ID rejected in validation test | cannot_capture_without_visible_sources |
| 15 | Crash recovery | Partial file and incomplete database row | Reopen recovery path with truncated frame and corrupted metadata | Recover aligned samples without blocking library | Pass | Simulated, no process kill | collisions_midnight_recovery_and_search and corrupted_partial_does_not_block_other_meetings |
| 16 | Failed transcription | Isolated desktop | Queue invalid WAV, check preservation, repair and click Retry | Retry possible and WAV preserved | Pass | Rejected invalid format and processed replacement on both builds | scripts/e2e.mjs |
| 17 | Storage exhaustion | Simulated free space | Check normal, warning and stop thresholds | Alert and preserve partial audio | Partial | Threshold checks passed. No physical disk filled | storage_thresholds_protect_partial_audio |
| 18 | Audio synchronization | Simulated drifting devices | Advance 7,200 markers per rate | Residual error below 100 ms | Pass | Simulated, no physical clocks | different_rates_keep_alignment_over_two_hours |
| 19 | Restart | Synthetic desktop session | Restart during recognition with a second partial WAV | No duplicate job | Pass | One transcript version and one recovered recording after relaunch | scripts/e2e.mjs |
| 20 | Active shutdown | Simulated active session | Close via X, then exercise tray Quit choices | X hides and Quit prompts | Partial | Windows close flow with generated samples. Dialog choices tested with mocked bridge | src/App.test.tsx |
| 21 | Clean installation | Fresh Windows 11 VM | Install without development tools | Launch and operate offline | Unexecuted | No observation | None |
| 22 | Capture stop | Authorized devices | Stop and inspect device use | Both clients released | Unexecuted | No observation | None |
| 23 | Tracked privacy | Repository content | Inspect sources and run privacy gate | No private data | Partial | Working files and temporary staged index scanned, no commit | PRIVACY_AUDIT.md |
| 24 | History credentials | Git history | Scan all commits | Redacted clean result | Not applicable | No commits exist | PRIVACY_AUDIT.md |
| 25 | Package contents | Windows release | Unpack and check files and strings | No recording or model payload | Pass | Manifest and binary checks on portable and rebuilt installer contents | PRIVACY_AUDIT.md |
| 26 | Network behavior | Synthetic desktop test | Sample established external TCP connections for native app and worker | No unauthorized transfer | Partial | Zero observed in 18 snapshots, 13 with worker. WebView2, short connections, UDP and packet capture excluded | PRIVACY_AUDIT.md |
| 27 | ChatGPT boundary | Synthetic excerpt | Cancel preview and verify no managed copy | Nothing copied or submitted | Pass | UI test with native calls substituted, packet capture pending | preview cancel never writes the clipboard |
| 28 | Hardcoded directories | Source and binaries | Scan for private paths | No personal directories | Partial | Local checks | PRIVACY_AUDIT.md |
| 29 | Deliberate initiation | Idle app | Open and browse screens | No start command issued | Pass | UI automated and desktop navigation | opening home does not start capture or device tests |
| 30 | No API credentials | Local fixture | Launch and transcribe | No key required | Pass | Native worker and desktop tested | MODEL_EVALUATION.md |
