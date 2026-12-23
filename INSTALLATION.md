# Install MeetingAssistant (DeskScribe) 0.3.1

Use a Windows 11 x64 PC. This local release is unsigned. Only run a build from a trusted source, and follow your organization's software policies. Keep an independent backup of critical meetings if evaluating new hardware or driver configurations.

## Install for the current Windows user

1. Finish any active recording, wait for saving to complete, and quit MeetingAssistant from the tray. Existing library data, recordings, transcripts, and model files under `%LOCALAPPDATA%\MeetingAssistant` are preserved across upgrades automatically (`PRAGMA` schema migration adds `options`, `has_text`, and `has_speech` metadata safely without altering historical transcript rows).
2. Run **MeetingAssistant_0.3.1_x64-setup.exe** from `out/0.3.1/`. (Internal binary name `meeting-assistant.exe` is preserved so user shortcuts and data remain seamless.)
3. Follow the setup wizard. It bundles the desktop app, CPU recognition worker (`worker.exe`), Vulkan GPU worker (`worker-gpu.exe`), Visual C++ runtime libraries, and the offline WebView2 installer. Launch from the Start menu.
4. Open **Models** (shows live DXGI VRAM & system RAM recommendation):
   - Download **Silero VAD v6.2.0** (~0.89 MB) if missing, so silence skipping can filter non-speech clicks and fan noise before Whisper runs.
   - Choose a local Whisper model:
     - **Small** (~488 MB): Fast default for lightweight laptops or CPU-only PCs.
     - **Large V3 Turbo Q5** (~574 MB): Recommended accuracy-to-VRAM balance (~1.07–1.12 GB peak GPU memory on 4 GB GPUs) for technical meetings, Indian business acronyms, and fast Turbo decoding.
     - **Medium** (~1.53 GB): Highest raw accuracy measured on general conversational speech when GPU latency (~2.0–2.26 GB VRAM) is acceptable.
     - **Base** (~148 MB) or **Large V3 Turbo FP16** (~1.62 GB): Also available.
   - All downloads are SHA-256 and size-verified over HTTPS; after setup, transcription runs 100% offline.
5. Open **Settings** to confirm your microphone, computer audio output, recognition profile (**General English**, **Indian English**, **Specific language**, **Auto-detect**, or **Multilingual**), quality mode (**Balanced** recommended), optional **Custom Vocabulary**, opt-in **Remember approved corrections**, and **Use GPU when available**.

## Portable option

If Microsoft Edge WebView2 Runtime is already installed (standard on Windows 11), extract **MeetingAssistant-0.3.1-portable-x64.zip** from `out/0.3.1/` and launch `meeting-assistant.exe` from the extracted folder. Keep `worker.exe`, `worker-gpu.exe`, and bundled Visual C++ runtime DLLs alongside the executable. Both portable and installer builds share `%LOCALAPPDATA%\MeetingAssistant`.

## Disk space, rollback, and removal

- Reserve at least 1.5 GB free for the app and verified models (~0.89 MB VAD + ~574 MB Large V3 Turbo Q5 or ~488 MB Small), plus ~230 MB per hour of recorded stereo WAV audio.
- **Rollback to v0.3.0 or v0.2.0**: Quit MeetingAssistant from the tray and re-run **MeetingAssistant_0.3.0_x64-setup.exe** from `out/0.3.0/` or **MeetingAssistant_0.2.0_x64-setup.exe** from `out/0.2.0/`. Additive SQLite columns (`options`, `has_text`, `has_speech`) in `meetings` remain backward-compatible with earlier read queries; existing recordings and transcripts remain intact.
- Remove installed builds via Windows **Settings → Apps → Installed apps**; your local `%LOCALAPPDATA%\MeetingAssistant` library, exports, and downloaded models remain untouched unless deleted separately.
