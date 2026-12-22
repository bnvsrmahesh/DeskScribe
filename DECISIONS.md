# Decisions

The requested 0.1.1 close behavior supersedes the original close prompt for the window X. During an active or paused meeting, hide the window without changing recorder state. Keep the explicit prompt for tray Quit. Maintain existing lock, sleep, storage and device safeguards. A change of recording location only affects future meetings.

The product owner chose selected output capture with a warning and continuation of the working channel when one device disconnects. The owner subsequently authorized engineering to choose remaining defaults, prepare both documents and proceed with tooling and development. Live capture in tests and publication were excluded.

Engineering selected a separate local recognition worker, 16 kHz dual-channel PCM, English and Small as initial conservative settings, manual retention and a private user data root. Lock pauses recording. The reference application was studied independently. No code from it is included. No public Git identity or publication license has been selected.

