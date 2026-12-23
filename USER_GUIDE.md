# User guide (DeskScribe v0.3.0)

## Before the first meeting

1. Open **Models** and ensure **Silero VAD v6.2.0** (~0.89 MB) is installed alongside your chosen Whisper speech model (**Large V3 Turbo Q5** ~574 MB recommended on 4 GB GPUs; **Small** ~488 MB for lighter systems; **Base** ~148 MB for quick CPU runs). Model downloads are size- and SHA-256-verified once over HTTPS; all transcription runs offline thereafter.
2. Open **Settings** and select your microphone and the computer output device used by your meeting app. Run **Test devices** (with permission) to confirm both live level meters before recording.
3. Choose your **Transcription quality** mode:
   - **Fast**: Prioritizes turnaround with single-pass greedy decoding and no retries.
   - **Balanced** *(Recommended)*: Uses Silero VAD, 2 s boundary overlap handling, bounded same-track context, vocabulary hints, and selective beam-search retries on low-confidence spans.
   - **High accuracy**: Runs Beam Search (`beam_size=3`) upfront with deeper retries (`beam_size=5`) when confidence drops.

## Custom vocabulary

Under **Settings → Custom Vocabulary**:
- Add technical terms, product names, acronyms, or participant names individually, or paste comma-/newline-separated lists in bulk.
- Edit, remove, temporarily disable globally, or clear the list (requires confirmation).
- Terms stay local in your application settings and hint Whisper without forcing invented words onto unrelated silence.
- To disable vocabulary hints for a specific meeting (e.g., noisy off-topic calls), open that meeting in **History**, check **Disable vocabulary for this meeting**, and click **Retranscribe**.

## Advanced transcription & queue settings

- **Use GPU when available**: Uses local Vulkan acceleration (`worker-gpu.exe`) when present and falls back to CPU (`worker.exe`) automatically on failure.
- **Skip silence**: Enables Silero VAD filtering per channel before Whisper inference. Quiet speech in `[0.28, 0.50)` backed by sustained audio RMS and short replies (`Yes`, `Okay`, `Thank you`) are preserved; missing or damaged VAD files fall back safely without losing audio.
- **Reduce duplicate speech**: Compares timing, RMS energy, and text overlap across microphone and computer audio to flag probable speaker bleed (`Possible echo · Check against audio`) instead of silently deleting spoken turns.
- **Highlight uncertain words**: Marks low-probability spans (`Uncertain · Replay to verify`) so you can click their timestamps to verify against audio.
- **AI model setup preview**: Remains inactive in this release and makes no external requests.

## Queue visibility & checkpoint recovery

The **Queue** tab displays live processing stage telemetry (for example, *Detecting speech & transcribing*), detected speech duration vs total recording duration, elapsed processing time, active model, and actual backend (`GPU (Vulkan)` or `CPU`). Recordings resume from compatible `chunk-v3` checkpoints in `job_chunks` after app restarts or interruptions; changing model, language, recognition profile, preprocessing, quality, VAD flags, or vocabulary safely invalidates stale checkpoints on the affected job.

## Review, playback, edit, and empty transcripts

- Microphone turns are labeled **Me** and output audio turns default to **Computer audio**. Both can be renamed during transcript editing.
- Consecutive utterances on the same channel are grouped into readable paragraphs; embedded timestamp pills jump the audio player directly to any sub-segment start.
- If a recording contains zero speech, DeskScribe shows **"No speech detected in this recording."** and protects its WAV file from automatic retention cleanup (**Audio files** shows `Protected · No speech detected`).

## Record, shortcuts, and storage management

All recording controls, tray backgrounding, live device switching, gap warnings, global keyboard shortcuts (`Ctrl+Alt+R/P/M/O/T`), history search, TXT/Markdown export, local-only copy prompts, manual WAV removal, and opt-in audio retention policies work identically to `v0.2.0`. See [INSTALLATION.md](INSTALLATION.md) and [PRIVACY.md](PRIVACY.md) for storage and security details.
