# Privacy Audit — DeskScribe v0.3.1

## Scope and Outcome

Local privacy, leakage, and package-contents checks covered the `.worktrees/v0.3.1` (`fix/v0.3.1-stabilization`) source tree, frontend bundle (`dist/`), portable `v0.3.1` archive (`out/0.3.1/MeetingAssistant-0.3.1-portable-x64.zip`), unpacked NSIS setup payload (`Unpacked031`), source archive (`MeetingAssistant-0.3.1-source.zip`), and NSIS installer (`out/0.3.1/MeetingAssistant_0.3.1_x64-setup.exe`). Only synthetic fixtures and CC-BY-4.0 public `MonsoonASR` test samples cached strictly outside the repo under `%LOCALAPPDATA%\MeetingAssistant\Temp\Evaluation\` were used.

- **Repository & Git Safety** — Build artifacts, recordings, transcripts, SQLite databases, custom vocabulary, local settings, models, and temporary evaluation datasets remain excluded via `.gitignore` and untracked in Git. Commit identity is configured locally as `DeskScribe <noreply@github.com>` without altering global Git config or pushing remotely.
- **Automated Privacy & Secret Scans** —
  - `scripts/privacy.test.ps1`: **Passed** (`Privacy checks passed`).
  - `scripts/privacy.ps1 -Mode Tree`: **Passed** (verified across `.worktrees/v0.3.1` source, scripts, and docs).
  - `node scripts/audit-release.mjs` (`Unpacked031`): **Passed** (`No local account, profile or host markers in 6 files` on UTF-8 and UTF-16LE streaming checks; path trimming via `--remap-path-prefix` & `/d1trimfile` verified).
  - `scripts/privacy.ps1 -Mode Release`: **Passed** (`Passed Release privacy scan` on unpacked installer payload matching `MeetingAssistant-0.3.1-portable-x64.zip`).
  - `scripts/privacy.ps1 -Mode Staged` & `-Mode History`: Verified on final release commit (`out/0.3.1/SHA256SUMS.txt` generated across all 3 release packages).
- **Package Contents (`out/0.3.1/`)** —
  - Installer and portable payloads bundle only the application binary (`meeting-assistant.exe`), CPU worker (`worker.exe`), Vulkan GPU worker (`worker-gpu.exe`), three Visual C++ CRT redistributable DLLs (`msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`), offline WebView2 setup / NSIS installer stub. Zero downloaded Whisper/VAD models, recordings, databases, or user vocabulary files are packaged.
- **Offline & Security Boundaries** —
  - **AI model setup preview** in Models remains inactive (`Preview only`) with zero API keys or outbound endpoints.
  - **Speech processing & VAD** run 100% locally offline; only pinned HTTPS downloads (`models.rs`) touch Hugging Face on explicit user **Download** with exact byte-size + SHA-256 verification.
  - **Conservative empty/annotation retention guard (`P0.5`)**: Empty (`[]`), whitespace-only, legacy annotation-only (`[Silence]`, `[BLANK_AUDIO]`, `[Music]`), corrupt JSON, and non-`ready` (`failed`, `interrupted`, `queued`, `working`) records never qualify for automatic audio deletion; `Library::delete_auto_retained` re-verifies parsed `has_speech_text` inside the deletion transaction immediately before removing `Audio.wav`.
  - **Open operational checks**: Clean Windows VM install/uninstall verification and packet-level firewall observation during live meetings remain unexecuted on external hardware.
