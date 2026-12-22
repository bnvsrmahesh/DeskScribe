# MeetingAssistant Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal** — Installable, private, manual Windows meeting recording with offline transcription and searchable history.

**Architecture** — One Rust Tauri application owns files, audio and SQLite. A separate local inference worker protects the recorder from native model failures. The webview presents the library through narrow commands.

**Tech Stack** — Windows 11 x64, Rust MSVC, Tauri 2, WASAPI, whisper-rs, rusqlite, Serde, Tokio, React, TypeScript, Vite and Tailwind.

**Spec** — [Product and design](../specs/2026-12-22-meetingassistant-design.md)

## Global constraints

No live recording tests, publication, unapproved identity, credentials, paid dependency or third-party uploads. Install development tools only as needed. Use local synthetic fixtures and exclude runtime files before generating any. Work sequentially. No existing Git checkout. Keep checkpoints on disk without commits. Each task consumes the preceding relevant contracts. Use Cargo.lock and package-lock.json. Keep builds and logs excluded.

## Review focus

- Same-second collisions or repeated wall time must keep both meetings.
- Disconnected microphones must never silently switch.
- A worker crash cannot interrupt recording or remove audio.
- Renamed meetings cannot influence file paths.
- A canceled preview cannot alter the clipboard.

## Verification commands

PowerShell privacy tests use `pwsh -File scripts/privacy.test.ps1`. Rust checks use `cargo test --manifest-path src-tauri/Cargo.toml`. UI checks use `npm test` and `npm run build`. Desktop smoke tests use `node scripts/e2e.mjs` on an isolated profile without capture. For each task below, repeat the cycle for new behavior. First observe a failing assertion or missing interface. After implementation require passing assertions and record blockers separately. Review existing regression checks before continuing. Installer and external hardware validation are separate from simulated checks.

### 1. Privacy boundary

**Files** — scripts/privacy.ps1, .githooks/pre-commit, .gitignore, scripts/privacy.test.ps1

**Interface** — PowerShell -SelfTest and -Mode staged|history|tree|release

- [ ] Write failing checks that deny personal path, fake token, uppercase WAV and SQLite journal while allowing Cargo.lock.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Call local Gitleaks with redaction, inspect paths and staged bytes, fail closed. Avoid exposing matches.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 2. Library and recovery

**Files** — src-tauri/src/library.rs, src-tauri/tests/library.rs

**Interface** — Library::open(root: PathBuf), reserve(), list(query), recover(), publish()

- [ ] Write failing checks that two reservations in one second have different directories, midnight leaves the first unchanged, a partial WAV is repairable and FTS finds edited text.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Resolve LocalAppData, separate approved recording roots, use SQLite FTS5, atomic manifests and recoverable audio. Retain versions. Restrict titles and paths.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 3. Capture timeline

**Files** — src-tauri/src/audio.rs, src-tauri/tests/audio.rs

**Interface** — Timeline::push(source, timestamp, samples, rate), Recorder::start/pause/stop

- [ ] Write failing checks that 48 kHz and 44.1 kHz align within 100 ms after simulated 120 min, paused samples absent, a missing source produces silence.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Bound buffers, reconcile packet clocks, write 16 kHz 16-bit dual-channel WAV incrementally, flush every five seconds and drain on stop. Detect low space.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 4. Windows devices

**Files** — src-tauri/src/devices.rs, src-tauri/src/audio.rs

**Interface** — devices(), capture(source, endpoint, sender, state)

- [ ] Write failing checks that empty endpoint fails safely, device mismatch requires confirmation, single device loss flags gap.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Use wasapi shared-mode, device ID pinning, device-test timer, per-channel levels and interruption statuses. No development capture without explicit consent.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 5. Inference and jobs

**Files** — src-tauri/src/jobs.rs, src-tauri/src/bin/worker.rs, src-tauri/src/models.rs

**Interface** — enqueue(id), claim(), finish(), download(model), worker protocol

- [ ] Write failing checks that duplicate job rejected, crash requeues, wrong digest rejected, output labels and timestamps retain overlap, failure preserves audio.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Use verified upstream catalog with disk preflight and resumable download. One bounded whisper-rs subprocess at a time. Schedule channels in windows, pause for recording and handle retry.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 6. Desktop shell

**Files** — src-tauri/src/main.rs, src-tauri/tauri.conf.json, src-tauri/capabilities/main.json

**Interface** — invoke(command, arguments), status()

- [ ] Write failing checks that idle on launch, invalid ID and traversal rejected, repeated shortcut cannot start twice.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Validate native commands. Connect tray, startup, lock, shortcuts, guarded copy, folder and export dialogs, seekable local playback and close choices. Enforce CSP and local-only UI.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 7. Recording and library UI

**Files** — src/App.tsx, src/App.test.tsx, src/styles.css, src/main.tsx

**Interface** — App, invoke adapter, prompt(text)

- [ ] Write failing checks that no capture on render, pause and discard require explicit actions, copy requires preview and cancel does nothing, corrected text searchable.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Use responsive React, Tailwind and Lucide. Cover all seven screens, failures, keyboard, themes, transcript seek, editing, playback, copy and settings.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

### 8. Release validation

**Files** — scripts/build.ps1, scripts/e2e.mjs, TEST_REPORT.md, MODEL_EVALUATION.md, PRIVACY_AUDIT.md

**Interface** — npm test, cargo test, npm run tauri build

- [ ] Write failing checks that idle desktop launch and local navigation succeed without credentials. Report unavailable live and benchmark cases separately.
- [ ] Run the applicable command above and identify the expected failure.
- [ ] Build x64 executable, worker and NSIS. Inspect unpacked artifacts, licenses, offline operation and dependency advisories. Record evidence against all 30 cases. Deliver user, installation, security, architecture and project documentation.
- [ ] Rerun the focused checks, then regressions. Record evidence and any limitation.

