# Privacy

Record only with authorization. The app captures microphone and selected computer output. Other applications, notifications, nearby speech and echo can be recorded. No participant identity is inferred. Use device testing only with consent. The deliberate device test holds samples briefly in memory.

Runtime files use the Windows LocalAppData known folder under MeetingAssistant. Recordings, Models, Settings, Database, Logs and Temp are separate from the program. An alternate recording folder affects new sessions only. Avoid shared, backed-up or synchronized locations when confidentiality matters. Existing folders may contain recoverable partial files.

WAV audio, JSON, text, SQLite content, search data and revision history are readable local files. Completed transcription chunks are stored in the local SQLite database during processing and can survive interruptions or failures. Publication or meeting deletion clears the checkpoints. Audio-only removal keeps transcripts, search data and edits. Automatic audio deletion is opt-in and covers available completed recordings across storage folders. Use Windows access controls and an appropriate encrypted disk. Deletion is not forensic erasure. Keep exports, backups, temporary files and clipboard managers in mind. The app requests exclusion from Windows history and roaming for explicit copy actions. Native selection shortcuts and third-party tools may behave differently.

Only the model manager is designed to use the internet. Model downloads disclose ordinary connection metadata to the hosting service. No recording, transcript, prompt, meeting information or credentials are required for them. The application does not send content to ChatGPT. Review the preview, decide whether copying is allowed and paste manually. Windows, WebView2, antivirus and enterprise management can have their own network and data policies.

Before sharing a report, remove all identifying values. Never publish app data, screenshots of personal meetings, machine paths, diagnostic dumps or private settings.

