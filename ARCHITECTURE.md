# Architecture

Read the [design and tradeoffs](docs/superpowers/specs/2026-12-22-meetingassistant-design.md) for the target. The application code is split into these boundaries.

| Component | Implementation |
|---|---|
| Presentation | React and TypeScript in src. Tailwind and local CSS, Lucide icons, local Tauri commands and events. |
| Native shell | src-tauri/src/main.rs registers one dispatcher for a local main window, tray, global shortcuts, single-instance handling and lock or power notifications. |
| Audio | devices.rs polls Windows shared audio clients. timeline.rs uses packet time, sample positions and a finite sample window. audio.rs controls sessions, pause, writer flush and failure reporting. |
| Storage | library.rs uses SQLite FTS5 and a current text index. Versions remain in the local database. Audio and current transcript files live in per-meeting folders. A partial WAV can be repaired from complete frames. |
| Recognition | queue.rs claims one job at a time. Private child-process pipes carry channel data and results. bin/worker.rs checks model integrity and invokes whisper-rs separately per channel. jobs.rs orders lines and flags possible duplicate speech. |
| Distribution | models.rs pins model metadata and limits download destinations. The NSIS package includes the release worker beside the desktop executable. |

The current worker reads independent 28-second blocks. Interrupted jobs restart from audio. SQLite is required to recover historical edits. The main recording folder alone is not a backup of every revision. Consult [limitations](PROGRESS.md) for differences from the target architecture.

The native close handler hides the window when a meeting is starting, recording, paused or saving. A recording runs on its own thread. Tray Quit requests explicit confirmation during a session. A recording failure marks the reservation interrupted without overriding a pending deletion. Per-job errors are stored separately from capture warnings and cleared when the job leaves the failed state.

The default root is resolved on each new reservation. Existing rows retain their own root and relative meeting folder. Queue opens the current recording folder through a separate command that accepts no path from the webview.

