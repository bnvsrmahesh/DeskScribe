# Changelog

## 0.2.0 preview

- Buffer each audio input independently, measure gaps, and switch devices during live or paused capture.
- Resume transcription at completed 28-second chunks. Allow concurrent recording and transcription as an opt-in setting.
- Add a Vulkan worker option with CPU fallback and a lighter Base model.
- Review stored audio and delete completed WAV files individually or through a confirmed age policy. Existing review reminders stay manual.
- Preview AI model setup in Models. This preview has no network or credential handling.

## 0.1.2 preview

- Added visible Open recording and folder actions on meeting rows. Timestamp and title links still work.
- Open meeting folders using native Windows path components and the Windows shell. Show an error for unavailable destinations.

## 0.1.1 preview

- Window close now hides active recordings in the system tray. The tray icon indicates recording or pause. Tray Quit still offers recording controls when a dialog is open.
- Queue distinguishes the current recording location from a meeting’s original folder. Settings shows saved changes immediately. Extended Windows drive paths are recognized.
- Recording startup and write failures mark interrupted sessions for recovery. Discard skips writing pending samples.
- Shortcut registration clears a partial set and reports conflicts and restoration failures. Library lock failures and unavailable windows return errors.
- Queue failures now carry specific, path-free reasons that clear on retry. Recording warnings remain separate.
- Source checks include new folders. Git history checks stop on a failed tree listing and preserve line breaks.

## Preview verification update

- Clarified when changing the Whisper model takes effect. Saving a model choice no longer re-registers unrelated shortcuts or changes Windows startup.
- Kept archived transcripts editable and added recovery for interrupted deletions. Cleaned up managed temporary files during deletion.
- Added checks for malformed metadata and WAV headers. Kept interrupted jobs eligible for retry even after a brief recording.
- Expanded automated coverage for audio, controls, model selection and desktop restarts.

## 0.1.0 preview

Initial Windows 11 x64 desktop recorder, separate microphone and output channels, local Whisper worker, recoverable SQLite queue, transcript history and editing, model manager, keyboard shortcuts, settings and manual copy preview. Synthetic test evidence and known gaps are tracked in the test report. No public release or signing identity has been established.

