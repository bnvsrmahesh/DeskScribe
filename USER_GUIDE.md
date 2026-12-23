# User guide (DeskScribe v0.3.1)

## Before the first meeting

1. Open **Models** (shows live DXGI VRAM & system RAM diagnosis) and ensure **Silero VAD v6.2.0** (~0.89 MB) is installed alongside your chosen Whisper speech model (**Large V3 Turbo Q5** ~574 MB recommended on 2–6 GB Vulkan GPUs; **Small** ~488 MB for lighter/CPU systems; **Base** ~148 MB for quick CPU runs). Model downloads are size- and SHA-256-verified once over HTTPS; all transcription runs offline thereafter.
2. Open **Settings** and select your microphone, output device, **Recognition profile** (**General English**, **Indian English**, **Specific language**, **Auto-detect**, or **Multilingual**), and explicit **Language**. Changing Language syncs cleanly with your profile and displays the exact Whisper token used.
3. Choose your **Transcription quality** mode:
   - **Fast**: Prioritizes turnaround with single-pass greedy decoding and no retries.
   - **Balanced** *(Recommended)*: Uses Silero VAD, 2 s boundary overlap handling, bounded same-track context, vocabulary hints, and selective beam-search retries on low-confidence spans.
   - **High accuracy**: Runs Beam Search (`beam_size=3`) upfront with deeper retries (`beam_size=5`) when confidence drops.

## Custom vocabulary & correction memory

Under **Settings → Custom Vocabulary**:
- Add technical terms, product names, acronyms, or participant names individually, or paste comma-/newline-separated lists in bulk.
- Opt-in **Remember approved transcript corrections** stays completely separate from manually entered custom vocabulary: removing a remembered correction or disabling correction memory immediately stops it from influencing future hints without affecting your saved custom vocabulary.
- To disable vocabulary/correction hints for a specific meeting, open that meeting in **History**, check **Disable vocabulary for this meeting**, and click **Retranscribe**.

## Advanced transcription & queue settings

- **Use GPU when available**: Uses local Vulkan acceleration (`worker-gpu.exe`) when present and falls back to CPU (`worker.exe`) automatically on failure. Persistent warm worker reuse accelerates consecutive meetings and releases GPU memory after idle timeout or when starting capture.
- **Skip silence**: Enables Silero VAD filtering per channel before Whisper inference. Quiet speech in `[0.28, 0.50)` backed by sustained audio RMS and short replies (`Yes`, `Okay`, `Thank you`) are preserved; missing or damaged VAD files fall back safely with explicit status reporting without losing audio.
- **Reduce duplicate speech**: Uses causal timing, RMS energy, cross-channel correlation, and text overlap to flag probable speaker bleed (`Possible echo · Check against audio`) while preserving genuine independent short replies.
- **Highlight uncertain words**: Toggles highlighting of stored low-probability spans (`Uncertain · Replay to verify`) live across existing and new transcripts without invalidating active checkpoints.
- **AI model setup preview**: Remains inactive in this release and makes no external requests.

## Queue visibility & checkpoint recovery

The **Queue** tab displays live processing stages, detected speech duration vs total recording duration, honest meeting processing speed (`completedRecordingMs / elapsedMs`), active model, and actual backend (`GPU (Vulkan)` or `CPU`). Recordings resume deterministically from compatible `v2` checkpoints (`chunk-v3`) restoring per-channel context across interruptions; any Silero runtime fallback marks chunks so verified Silero runs never reuse degraded fallback state.

## Review, playback, edit, and empty transcripts

- Microphone turns are labeled **Me** and output audio turns default to **Computer audio**. Both can be renamed consistently per meeting.
- Consecutive utterances on the same channel are grouped into readable paragraphs; embedded timestamp pills jump the audio player directly to any sub-segment start. Manual transcript edits are never modified by automatic cleanup.
- If a recording contains zero verified speech (or only non-speech tags such as `[Silence]`/`[BLANK_AUDIO]`), DeskScribe displays **"No speech detected in this recording."** and blocks automatic retention cleanup (`Protected · No speech detected`).

## Record, shortcuts, and storage management

All recording controls, tray backgrounding, live device switching, gap warnings, global keyboard shortcuts (`Ctrl+Alt+R/P/M/O/T`), history search, TXT/Markdown export, local-only copy prompts, manual WAV removal, and opt-in audio retention policies work identically to `v0.2.0`. See [INSTALLATION.md](INSTALLATION.md) and [PRIVACY.md](PRIVACY.md) for storage and security details.
