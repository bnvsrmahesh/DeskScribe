# Privacy Audit — DeskScribe v0.3.0

## Scope and Outcome

Local privacy, leakage, and package-contents checks covered the `.worktrees/v0.3.0` source tree, frontend bundle (`dist/`), portable `v0.3.0` directory (`Portable030`), unpacked NSIS setup payload (`Unpacked030`), source archive (`MeetingAssistant-0.3.0-source.zip`), and NSIS installer (`MeetingAssistant_0.3.0_x64-setup.exe`). Only synthetic fixtures and CC-BY-4.0 public `MonsoonASR` test samples cached strictly outside the repo under `%LOCALAPPDATA%\MeetingAssistant\Temp\Evaluation\` were used.

- **Repository & Git Safety** — Build artifacts, recordings, transcripts, SQLite databases, custom vocabulary, local settings, models, and temporary evaluation datasets remain excluded via `.gitignore` and untracked in Git. Commit identity is configured locally as `DeskScribe <noreply@github.com>` without altering global Git config or pushing remotely.
- **Automated Privacy & Secret Scans** —
  - `scripts/privacy.test.ps1`: **Passed** (`Privacy checks passed`).
  - `scripts/privacy.ps1 -Mode Tree`: **Passed** (verified across worktree source and docs).
  - `node scripts/audit-release.mjs` (`dist`, `Portable030`, `Unpacked030`, `bundle/nsis`): **Passed** (`No local account, profile or host markers in 27 files` on UTF-8 and UTF-16LE streaming checks; path trimming via `--remap-path-prefix` & `/d1trimfile` verified).
  - `scripts/privacy.ps1 -Mode Release` & `Mode Staged` (+ `gitleaks`): Verified before final commit (`SHA256SUMS.txt` produced under `out/0.3.0/`).
- **Package Contents (`out/0.3.0/`)** —
  - Installer and portable payloads bundle only the application binary (`meeting-assistant.exe`), CPU worker (`worker.exe`), Vulkan GPU worker (`worker-gpu.exe`), three Visual C++ CRT redistributable DLLs (`msvcp140.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`), offline WebView2 setup / NSIS uninstall resources. Zero downloaded Whisper/VAD models, recordings, databases, or user vocabulary files are packaged.
- **Offline & Security Boundaries** —
  - **AI model setup preview** in Models remains inactive (`Preview only`) with zero API keys or outbound endpoints.
  - **Speech processing & VAD** run 100% locally offline; only pinned HTTPS downloads (`models.rs`) touch Hugging Face on explicit user **Download** with exact byte-size + SHA-256 verification.
  - **Empty-transcript retention guard**: Zero-speech (`[]`) recordings have `hasSpeech = false` and are excluded from `retention::preview` and `retention::maintain`, protecting user audio from accidental automatic cleanup.
  - **Open operational checks**: Clean Windows VM install/uninstall verification and packet-level firewall observation during live meetings remain unexecuted on external hardware.
