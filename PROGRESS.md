# Progress | Windows preview 0.2.0

The Rust desktop application, React screens, recognition worker, portable build and Windows installer are available locally. The preview covers all 13 functional areas in the [design](docs/superpowers/specs/2026-12-22-meetingassistant-design.md). Acceptance remains open.

| Area | Evidence | Remaining work |
|---|---|---|
| Recording | Automated checks for source selection, buffer cutoff, simulated drift and missing input | Test real devices, minimized recording, shortcuts, locks, changes to default output, disconnection and reconnection with explicit permission |
| Storage and reliability | Two-hour accelerated WAV, repair, forced deletion failure, restart during recognition, queue and search tests | Exercise actual disk exhaustion, active recording shutdown and simultaneous workload on a controlled system |
| Transcription | Three CPU model runs, persistent selection, verified download retry, two-channel synthetic job and echo flag | Validate varied real speech, long calls, echo, timing and sustained performance |
| Desktop and library | Navigation, full-text index, correction, archive, removal, muted seek and playback, preview cancellation | Confirm native export dialogs, clipboard behavior, visual scaling, global shortcuts and accessibility on Windows |
| Distribution | Inspected installer, compared payloads, tested extracted app, sampled native TCP connections, scanned source and release files | Clean Windows install and uninstall, full network observation, licensing, dependency and signing review |

## Known limits

- One WAV per session. Recording stops and saves near 18.4 hours. No automatic file rotation.
- The selected output includes all applications routed to it. Headphones help limit echo. The two labels describe sources. Only limited matching of identical overlapping text is possible. No individual speaker identification or full echo cancellation.
- Local recognition uses 28-second blocks. Words can split at boundaries. A recording takes priority by default. Interrupted jobs resume at the last compatible checkpoint. GPU packages include CPU fallback.
- Automatic retention needs explicit confirmation. Earlier review reminders stay manual. Files and the search database are readable on disk. Protect them using Windows controls.
- The build is unsigned. Test coverage and package inspection do not establish reliability in live meetings. No release has been published.

See [acceptance results](TEST_REPORT.md) and [model results](MODEL_EVALUATION.md).
