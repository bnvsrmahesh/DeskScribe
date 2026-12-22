# DeskScribe recording improvements

Keep two fixed channel roles and switch only the selected source on explicit request. Maintain one WAV and preserve the other track. Handle short capture backlogs, distinguish Windows discontinuity from packet loss, and show source, time and measurable gap length. Save completed worker chunks and resume safely after recording or restart. Default to waiting, optionally transcribe while recording. Give users confirmed audio deletion with transcripts preserved, a retention preview and ongoing removal for eligible completed meetings. Preview AI model setup offline without credentials or network calls.

## Plan and review focus

1. Reproduce discontinuity and switch cases with fake inputs in audio and devices. Check the timeline for dropped frames. Test pause, stop, error and independent channels.
2. Test queue interruption after multiple chunks. Persist offsets and segments, invalidate mismatched inputs and check timestamps and cleanup in queue, worker and library. Test both scheduling policies.
3. Test retention boundaries, missing files and protected jobs. Apply the confirmed policy at save and during maintenance. Exercise source controls, Audio files, queue status and AI preview in React tests.
4. Run native and UI suites, synthetic desktop smoke tests, privacy checks and build a Windows installer. No live capture or publishing.
