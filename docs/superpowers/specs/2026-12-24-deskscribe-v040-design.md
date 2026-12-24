# DeskScribe v0.4.0 Design Specification — Device Intelligence, Project Organization & Hybrid Semantic Classification

**Baseline:** Commit `9f69892` (`v0.3.1`), branch `feature/v0.4.0-project-intelligence` in `.worktrees/v0.4.0`.  
**Target Platform:** Windows 11 x64 (Intel Core Ultra 7 155H, 16 GB RAM, 4 GB VRAM RTX 500 Ada + integrated graphics; CPU-only NLP).  
**App Identity:** User-facing branding **DeskScribe**; internal package/identifier/data paths (`MeetingAssistant`, `app.meetingassistant.desktop`, `%LOCALAPPDATA%\MeetingAssistant`, `meeting-assistant.exe`) preserved unchanged for upgrade and user-data compatibility.

---

## 1. Goals, Non-Goals & Anti-Goals

### Goals
- **P0 — Automatic WASAPI Audio Devices:** Event-driven monitoring keeps Microphone and Computer audio selectors automatically synchronized across idle, recording, paused, minimized, and system-tray states, preserves saved/active devices across removals and default changes, avoids duplicate notifications, and requires explicit confirmation to switch active sources.
- **P1 — Projects, Physical Organization & Review Workflows:** Relational SQLite schema, safe same-root directory moves with durable `movement_journal` recovery, `ProjectName/MeetingType_Audience_Topic_YYYY-MM-DD` (plus `Unfiled/Meeting_HHMMSS_YYYY-MM-DD` neutral/fallback) folders, Needs Review bulk approval + dynamic destination recalculation, full Project Dashboard filtering/sorting/search, and opt-in Historical Organization preview with Undo.
- **P1.1 — Hybrid Lexical + Semantic Embedding Classification:** Local offline CPU inference via `fastembed` (`hf-hub` & `download-binaries` disabled) + pinned `onnxruntime.dll` (`load-dynamic`), combining lexical rules (`L`, initial 0.45), project description similarity (`S`, initial 0.35), and confirmed-example history (`H`, initial 0.20), calibrated against held-out benchmarks across `Multilingual E5 Base`, `Multilingual E5 Small`, `BGE Small English v1.5`, `BGE-M3`, and optional local-import `Google EmbeddingGemma 300M`.

### Explicit Non-Goals (Deferred Beyond v0.4.0)
- **No P2 / P3 features:** No knowledge graphs, decision/action/risk extraction, relationship timelines, nightly scheduled tasks, local LLM Q&A / chat, generative AI summarization, automatic speaker/participant identity inference from voices or Computer audio, or external calendar integrations.
- Preserve `"AI model setup"` preview as inactive (`Preview only`).
- Preserve stable `project_id`, `transcript_version_id`, and invalidation/journal hooks cleanly for future P2/P3 work without speculative runtime services.

### Anti-Goals (Failure Conditions)
- Never silently switch microphone or computer audio during recording or silently revert a missing device to Default (per OBS #12084).
- Never allow an NLP, embedding, or folder-move failure to corrupt `Audio.wav`, overwrite a usable transcript, trigger retention deletion, or restart Whisper.
- Never auto-accept gated Hugging Face model licenses or prompt for HF credentials on behalf of the user.
- Never reorganize legacy `YYYY-MM-DD/HH-MM-SS` recordings on install or upgrade without explicit preview + user confirmation.

---

## 2. Approaches Considered & Selected Architecture

| Area | Selected Approach | Rejected Alternative & Why |
|---|---|---|
| **P0 Device Monitoring** | Dedicated COM-initialized MTA thread holding `wasapi 0.28.0` `DeviceEnumerator` + `DeviceEventCallbacks` registration for full app lifetime; non-blocking signal -> `300 ms` debounce (`1 s` cap, BT retries at `750 ms`/`2 s`) -> `devices-changed` event + `device_snapshot` + focus/wake reconcile + `5 s` fallback poll on failure. | Polling `devices::devices()` every 850 ms inside `snapshot` loops — spawns unnecessary COM threads, misses transient state/default transitions, and fails P0 acceptance. |
| **P1 Folder Layout & Recovery** | Keep initial recording reservation safe under `<root>/<YYYY-MM-DD>/<HH-MM-SS[-nn]>`; assign `layout_version = 1` post-finalization (`<root>/<Project>/<Type_Audience_Topic_YYYY-MM-DD>`) via `movement_journal`, per-meeting lock + playback lease, and startup reconciliation before `Library::recover()`. | Recording directly into final topic folders or putting vectors/files inside meeting folders — risks capture stability, breaks rename locks on Windows, and blocks `fs::remove_dir` during deletion. |
| **P1.1 Embedding Runtime** | `fastembed` (`default-features = false`) + `ort` `load-dynamic` + pinned `onnxruntime.dll` bundled in installer/portable packages (`audit-release.mjs` `.dll`-compatible) + `models.rs` SHA-256 HTTPS downloader for public MIT ONNX artifacts (`E5 Base`, `E5 Small`, `BGE Small EN v1.5`, `BGE-M3`) + optional validated local folder import for `EmbeddingGemma 300M`. | Static `download-binaries` or `hf-hub` runtime fetches, or spawning Python — breaks offline `--locked` builds, violates no-runtime-network privacy policy, or requires gated HF credentials. |

---

## 3. Detailed Subsystem Architecture

### 3.1 Unit A (P0) — `device_monitor.rs`, `devices.rs`, `src/hooks/useAudioDevices.ts`
- **Backend Monitor (`device_monitor.rs`):**
  - Injects a trait (`AudioBackend`) so unit tests drive fake enumerators, out-of-order scans, burst arrivals, BT delayed endpoints, missing devices, and notification registration failures deterministically.
  - Production implementation runs on one dedicated COM thread owned by Tauri setup, unregistered only on real app quit (`window close -> hide` keeps it running in tray).
  - `DeviceEventCallbacks` only atomically marks dirty + pushes a bounded signal (`sync_channel(8)` try_send); never enumerates, touches SQLite, or acquires `Recorder` mutex inside COM callbacks.
  - Worker debounces `300 ms` (`1 s` max burst wait), scans once at a time (`Capture` & `Render`), diffs sorted `{id, name, available, default}` preserving distinct IDs with duplicate friendly names, keeps last good cache with `stale: true` if enumeration errors, retries `~750 ms` and `2 s` after staged BT arrivals if an endpoint is incomplete, emits `devices-changed` `{revision, inputs, outputs, stale}` only on material diff, and falls back to `5 s` poll with exponential backoff re-register if `register_notification_callback` fails.
- **Reconciliation & Capture Safety:**
  - `device_snapshot` Tauri action returns `{revision, inputs, outputs, stale}`; focus/tray-restore/power-resume events call `reconcile()`.
  - `devices::resolve` keeps saved IDs distinct from Windows default and marks missing saved devices unavailable without resetting `cfg.mic` / `cfg.output` to `""`.
  - While `recording | paused`, frontend displays `status.sources` cleanly, immediately zeros meters for unavailable/disconnected endpoints, removes resolved warnings automatically, shows a switch banner if Windows default output changed (`"Switch audio"` -> confirmed `switch` action), preserves the healthy channel on disconnect, and never silently switches active streams. `devices::check_sources` verifies fresh UI vs current backend pair before `start`/`test`.

### 3.2 Unit B (P1) — `project_schema.rs`, `projects.rs`, `library.rs`
- **Additive SQLite Migration:** Runs inside one idempotent versioned schema step in `Library::open()` after v0.3.1 migrations (`PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;`). Reopening twice is a no-op; preserves existing `meetings`, `versions`, `job_failures`, `job_chunks`, `searchable`, and triggers.
- **Tables & Constraints:**
  - `projects(id PK, name, normalized_name UNIQUE, folder_key, description, client, code, color, default_audience CHECK(...), archived_at, revision, created_at, updated_at)` — `"Unfiled"` (case-insensitive) reserved; normalized uniqueness enforced in Rust & SQLite.
  - `project_terms(id PK, project_id FK CASCADE, kind CHECK(...), value, normalized_value, UNIQUE(project_id, kind, normalized_value))` (`alias`, `ticket_prefix`, `keyword`, `person`, `recurring_title`, `vocabulary`, `exclusion`, `transcription_variant`).
  - `meeting_organization(meeting_id PK FK CASCADE, primary_project_id NULL FK RESTRICT, assignment_source CHECK('auto'|'manual'|'rule'|'unassigned'), project_locked, title_locked, meeting_type, type_locked, audience CHECK('Internal'|'External'|'Mixed'|'Unknown'), audience_locked, organization_state CHECK('pending'|'running'|'needs_review'|'proposed'|'ready_to_move'|'moving'|'complete'|'deferred'|'failed'), layout_version, placement_revision, updated_at)`.
  - `meeting_project_links(meeting_id FK CASCADE, project_id FK RESTRICT, confirmed_at, PRIMARY KEY(meeting_id, project_id))` — secondary references only; zero audio duplication.
  - `classification_results(meeting_id PK FK CASCADE, transcript_version_id FK CASCADE, input_key, algorithm_version, model_key, candidates_json, suggested_title, suggested_type, suggested_audience, evidence_json, outcome, created_at)`.
  - `confirmed_examples(meeting_id PK FK CASCADE, project_id FK RESTRICT, transcript_version_id, confirmed_at)`.
  - `meeting_vectors(meeting_id FK CASCADE, version_id, section_idx, model_key, dimensions, vec BLOB, PRIMARY KEY(meeting_id, version_id, section_idx, model_key))`.
  - `project_vectors(project_id FK CASCADE, project_revision, section_kind, model_key, dimensions, vec BLOB, PRIMARY KEY(project_id, project_revision, section_kind, model_key))`.
  - `organization_jobs(id PK, meeting_id FK CASCADE, kind, input_key, status, attempts, next_attempt_at, lease_until, safe_error, UNIQUE(meeting_id, kind, input_key))` + `idx_org_jobs_due(status, next_attempt_at)`.
  - `movement_journal(operation_id PK, meeting_id, expected_revision, root, old_relative_path, new_relative_path, prev_meta_json, next_meta_json, phase, created_at, updated_at)` with **partial unique index** `idx_movement_active ON movement_journal(meeting_id) WHERE phase IN ('prepared','moved','quarantined')` so completed rows never block successive moves on the same meeting.
  - `organization_history(id PK, batch_id, meeting_id FK CASCADE, op_type, prev_meta_json, next_meta_json, confirmed_by, created_at, undone_at)`.
- **Rules & Precedence:**
  - Three selection modes at start/detail: `Auto` (`project_locked=0`), `ExplicitProject(id)` (`project_locked=1`), `ExplicitUnassigned` (`primary_project_id=NULL, project_locked=1`).
  - Existing pre-upgrade meetings start with `layout_version=0`; non-empty pre-existing titles receive `title_locked=1`.
  - Explicit pre-recording project merges its `vocabulary` + `alias` terms with global hints (`<= 40` tokens budget) into Whisper config & `chunk-v3` fingerprint; auto-detected projects never auto-trigger retranscription.
  - Project deletion blocks while referenced (`RESTRICT` + `project_remove_preview` returning impacted meeting count & reassignment/unassignment batch action).

### 3.3 Unit C (P1) — `meeting_paths.rs`, `organization.rs`, `library.rs`
- **Unified Path Resolver (`Library::dir`):**
  - Reads `(root, folder, COALESCE(layout_version, 0))` for `meeting_id`.
  - `layout_version = 0`: existing strict `YYYY-MM-DD/HH-MM-SS[-nn]` check unchanged.
  - `layout_version = 1`: validates exact two relative segments (`<project_or_unfiled>/<meeting_component>`) from DB-owned columns via `valid_root`, zero `..`, no symlinks/junctions (`FILE_ATTRIBUTE_REPARSE_POINT` check on existing directories & managed files), verified `Metadata.json["id"] == id`.
  - `today` action & `open_project_folder`: resolves from DB (`meetings.started` local date filter + resolved directories across projects/roots; shows root picker if a project spans >1 root; never fabricates empty dirs).
- **Filename Construction & Sanitization (`meeting_paths.rs`):**
  - Format: `<ProjectSanitized>/<MeetingType>_<AudienceOptional>_<TopicOptional>_<YYYY-MM-DD>` (neutral mode: `Unfiled/Meeting_<HHMMSS>_<YYYY-MM-DD>`; failed/no-transcript: `Meeting_<HHMMSS>_<YYYY-MM-DD>` under chosen Project or `Unfiled`). `Daily Standup` shortens to `Standup`; date always final using local recording start date; collision suffix `_02`, `_03` inserted right before `_YYYY-MM-DD`.
  - Sanitizes Unicode NFKC preserving multilingual scripts (Devanagari/Telugu/Tamil/etc.), strips `<>:"/\|?*` & control chars, strips trailing dots/spaces, rejects/prefixes Windows reserved names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`, even with extensions), truncates only `<Topic>` to respect Windows UTF-16 `MAX_PATH` safety (`<= 220` chars total relative/target budget). Collision creation checks case-insensitive NTFS clashes.
- **Durable Move Protocol & Startup Recovery:**
  - Single per-meeting lock (`MeetingLocks` map); capture, queue claim, webview audio lease (`audio_lease_acquire/release` + auto-release on stop/navigate/close), edit, retention, and deletion coordinate cleanly without holding the SQLite mutex over disk I/O.
  - Expiring single-use preview handle (`organization_preview` -> `organization_apply` -> `organization_undo`, 5-minute TTL, rejects stale `placement_revision`).
  - Pre-rename: insert `movement_journal(phase='prepared')` -> same-volume `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` -> verify dest `Metadata.json` + inventory -> commit `meetings.folder`, `meeting_organization`, `organization_history`, and `movement_journal(phase='committed')` together -> `db.bump()`.
  - Startup reconciliation runs **before** `Library::recover()`, retention, or queue claims: inspects source & destination presence/IDs (`source-only` -> restore metadata + warn retryable; `dest-only` with verified ID -> complete commit; `both` / `neither` / `unverifiable storage` -> quarantine row, block auto-retention/moves on that meeting, surface recovery banner).
  - Cross-drive root moves require explicit confirmation: copy to `.staging-<op>`, verify byte sizes + SHA-256 + `Metadata.json`, flush, commit new `root`/`folder`, then separately remove original after verification.

### 3.4 Unit D (P1) — `project_jobs.rs`, `queue.rs`, `library.rs`
- `Library::publish` commits a durable `organization_jobs` pending marker in the **same transaction** as the transcript version (`edited` or queued ready). Never classifies `[]`, annotation-only (`[Silence]`), or failed `finish_transcription_job` retries.
- One dedicated bounded `organization_worker` claims leased jobs (`lease_until = now + 60s` with active lease renewal heartbeat during long inference/reindexing batches so jobs > 60s are never duplicated or stolen), releases SQLite lock before embedding/NLP computation, checks `input_key` (`meeting_id:version_id:title_hash:org_rev:catalog_rev:history_rev:locks_rev:settings_hash:model_key:preproc_ver:algo_ver`) + field locks before writing `classification_results` or queueing auto-move.
- Recording (`rt.active()`) and pending Whisper jobs (`paused between chunks/batches`) preempt background NLP cleanly. Failed NLP jobs retry up to 3 times with backoff cleanly without altering transcript/audio state.

### 3.5 Units E & F (P1 & P1.1) — `classification.rs`, `naming.rs`, `embeddings.rs`, `embedding_models.rs`
- **Lexical (`classification.rs`):** `aho-corasick` (multi-pattern case-folded/exact boundary-checked Unicode token matching) + escaped `regex` ticket prefixes (`(?i)\bPHX-\d+\b`) + cautious `strsim` Jaro-Winkler (`>= 0.90`) only for project names/aliases >= 6 chars (never short acronyms/tickets; fuzzy evidence alone cannot auto-file). Explicit `exclusion` terms subtract `-5`.
- **Sections & Hybrid Scoring:** Clean transcript excludes non-speech annotations via shared `jobs::is_exact_non_speech_annotation`; splits along speaker/sentence bounds into `<= 256` token chunks (`32` overlap, capped below active model limit), deduplicating overlapping chunk evidence per source span.
  - `L = clamp(points / 12.0, 0.0, 1.0)` (conflicts across unique ticket prefixes or negative score margin force `needs_review`).
  - `S`: 60% mean of top 3 distinct sections + 40% mean across all sections against active project profile vector.
  - `H`: cosine similarity against up to 3 nearest `confirmed_examples` per project (excluding self/duplicates).
  - Weighted score `0.45*L + 0.35*S + 0.20*H` (renormalized when `S` or `H` unavailable; lexical-only outage never satisfies high-confidence auto-move threshold). Minimum score + top-2 margin calibrated in §9 before unlocking Auto-file mode.
- **Type, Audience & Topic (`naming.rs`):** Supports all 20 required meeting types (`Standup`, `Weekly Status`, ..., `General Meeting` + custom project types) using multi-cue evidence; `Audience` strictly `Internal | External | Mixed | Unknown` from explicit selection / confirmed rule / explicit project default marker (never voice/speaker/channel count); extractive 1–4 word keyphrase topic scorer via FTS5/TF-IDF + distinct-section coverage without fabricating unseen words.
- **Embedding Engine (`embeddings.rs`, `embedding_models.rs`):** Trait `EmbeddingProvider { descriptor(), embed_batch(task, inputs), unload() }` + deterministic `FakeEmbeddingProvider` for tests + `FastEmbed` headless ONNX CPU (`<= 2` threads initially, lazy load, `90 s` idle unload, no runtime network calls).
  - **Catalog:** `multilingual-e5-base` (MIT, 768d, primary candidate), `multilingual-e5-small` (MIT, 384d), `bge-small-en-v1.5` (MIT, 384d), `bge-m3` (MIT, 1024d dense), and optional local-import `embeddinggemma-300m` (768d / MRL, `task: search result | query: ` / `title: ... | text: `, never auto-fetched/terms-accepted).
  - Default recommended production model is selected strictly **after** Unit G benchmarks on real latency/RAM/WER-proxy metrics — never hardcoded upfront.

### 3.6 Unit G (Evaluation) & Acceptance Gate
- Deterministic synthetic benchmark suite (`classification_eval` binary / `scripts/benchmark-projects.mjs`): **`>= 10–15` overlapping projects, `>= 500` varied transcripts** (`>= 150` `train/history` for `H`, `>= 100` `dev` for weights/margins/model choice, `>= 250` independent held-out `test` split grouped by series/later dates with zero leakage) across Indian English, Hinglish (Latin & Devanagari), acronyms, typos, negative terms, conflicting projects, unknown/unfiled, short (30s) & hour-long meetings, clean vs ASR-noisy pairs.
- Unlocks opt-in `Automatic folder filing` **strictly per exact verified tuple `(model_key, algorithm_version, rules_mode, preprocessing_version)`** when that frozen held-out split achieves: `>= 100` automatic decisions, `>= 50%` coverage, `>= 98%` precision, and zero safety/integrity failures (never a global unlocked boolean). Otherwise defaults/reverts to Suggestion mode cleanly and explains why Auto-file is locked.

### 3.7 Unit H (UI & Brand Refinements Incorporated)
- User-facing product title updated to **DeskScribe** across UI shell/labels/empty states while keeping `MeetingAssistant` identifier, executable name (`meeting-assistant.exe`), registry/autostart key compatibility, and `%LOCALAPPDATA%\MeetingAssistant`.
- **Home:** Clean minimal card, prominent **Start recording**, `Auto-detect` default project dropdown, optional manual title, friendly copy (no `"Capturing WAV to staging"` or `"WASAPI rev"` jargon), live meters zeroed immediately on device disconnect, auto-clearing resolved device banners, active vs default source clarity, preserved pause/resume/stop/discard.
- **Projects & Project Dashboard:** Searchable list, expandable detailed classification config, per-project dashboard with meeting search (title + FTS5 transcript scoped to project), date-range filter, type filter, internal/external filter, newest/oldest/duration sort, `Xh Ym` total duration, pending/review counts, recent meetings, bulk selection & reassignment, **Open recording**, **Open folder**, and confirmed examples panel.
- **Needs Review:** Dynamic destination folder recalculation on every project / title / type / audience / topic edit, current vs proposed path display, bulk selection (`Approve selected`, `Assign selected to...`, `Keep selected Unassigned`), recent Undo, plain-language explanation with expandable score details.
- **Historical Organization:** Default **all unchecked**, read-only preview table, individual overrides before running, total affected count, live progress / cancel / retry / undo, preserves all files on any failure, never auto-runs on install/upgrade.
- **Models:** Separated Whisper vs Semantic Embeddings sections showing name, download size, estimated RAM, supported languages, recommended usage, installed/active badges, quantization format, measured benchmark metrics, download / local import (`EmbeddingGemma`) / select / remove / rebuild-without-retranscribe progress + explanation.

---

## 4. Resolved Builder & Edge-Case Contracts

1. **Canonical 20 Meeting Types (`naming.rs`):** `Daily Standup` (folder short form `Standup`), `Weekly Status`, `Sprint Planning`, `Sprint Review`, `Sprint Retrospective`, `Backlog Refinement`, `Client Discussion`, `Requirements Gathering`, `Architecture Review`, `Design Review`, `Technical Discussion`, `Incident Review`, `Steering Committee`, `Project Kickoff`, `Knowledge Transfer`, `Product Demo`, `One-on-One`, `Interview`, `Training`, `General Meeting`, plus optional custom per-project types.
2. **Auto-File Gate & Suggestion Behavior:** Auto-file eligibility is keyed to the evaluated tuple `(model_key, algorithm_version, rules_mode, preprocessing_version)` proved on Unit G's held-out split (`>= 100` decisions, `>= 50%` coverage, `>= 98%` precision, `0` unresolved safety failures). If verified, Settings unlocks the opt-in Auto-file toggle (still default `OFF`); changing to an uncalibrated model/config re-locks Auto-file `OFF` with reason. In Suggestion mode (or low-confidence/conflict under Auto-file), meetings remain playable/searchable at `layout_version = 0` (`YYYY-MM-DD/HH-MM-SS`) in `needs_review` or `proposed` without moving on disk until confirmed. `ExplicitUnassigned` stays `Unassigned` (`project_locked = 1`) and moves to `Unfiled/Meeting_HHMMSS_YYYY-MM-DD` only on explicit review/apply or enabled Auto-file.
3. **Re-Filing, Project Renames & Cross-Drive:** Completed `layout_version = 1` meetings never silently auto-move on background edits/reclassification; explicit user changes in Detail / Needs Review / Project Dashboard run `organization_preview -> organization_apply` cleanly. Project renames update `projects.name` + `folder_key` and return an `affectedMovePreview` so the user confirms individual per-root renames without silent bulk relocation. Existing meetings stay on their original `meetings.root` during Historical Organization or Needs Review (same-volume rename); moving across drives is a separate explicit confirmed copy+hash+verify+remove flow.
4. **Device Availability, Enumeration & Active Switch Safety:** `devices::resolve` returns structured `ResolvedSources` preserving missing pinned IDs distinct from `"Default"`. `device_monitor` enumerates `DEVICE_STATE_ACTIVE` endpoints and injects `(Unavailable)` synthetic entries for any missing pinned or active recording IDs until reconnected or changed. During `recording | paused`, a Windows default output change raises `"Windows default output changed"` with `"Switch audio"` (confirmed), and endpoint loss keeps the healthy channel running while immediately zeroing the lost meter and hiding any resolved banner once recovered.
5. **`input_key` & `transcription_variant`:** `input_key` includes `meeting_id:version_id:title_hash:org_rev:catalog_rev:corrections_rev:model_key:algo_ver`. Manual renames trigger suggestion refresh for unlocked fields (`title_locked` stays intact). `project_terms` of kind `transcription_variant` participate only in `classification.rs` lexical scoring (handling common Whisper misspellings of project names without polluting Whisper's `set_tokens` prompt); only `vocabulary` + `alias` terms feed pre-recording Whisper hints when an explicit project is chosen.
6. **Project Removal, Audio Lease & Quarantine:** Confirmed `project_remove` reassigns or clears `meeting_organization`, `meeting_project_links` (deduplicating against target project), and `confirmed_examples` cleanly before deleting the project row. Background moves defer cleanly (`deferred`) whenever the webview holds `audio_lease`; manual `organization_apply` stops active preview playback cleanly or reports item-level `"Stop playback to rename folder"`. Quarantined `movement_journal` rows block retention and moves until resolved via explicit recovery UI (`Keep Original`, `Finish Move`, or confirmed manual delete).
7. **Branding & `"Today's folder"` Picker:** `tauri.conf.json` preserves `"productName": "MeetingAssistant"`, `app.meetingassistant.desktop`, `meeting-assistant.exe`, and `%LOCALAPPDATA%\MeetingAssistant` for clean upgrades, while window title, tray strings, and UI display **DeskScribe**. Sidebar preserves existing E2E labels alongside `Projects` and `Needs Review`. `"Today's folder"` opens the single matching directory, opens `root` if `0` exist, or returns `{choices}` for a UI folder picker when `> 1` project folder exists for today.

---

## 5. Remaining Implementation Calibrations (Resolved During Plan Execution)
- Exact `fastembed` + `ort` crate version lock compatible with MSVC 14.44 + Windows 11 x64 `load-dynamic` `onnxruntime.dll` (resolved in Plan Unit F).
- Exact calibration weights/thresholds frozen from development split results during Unit G evaluation (starting hypothesis `0.45 / 0.35 / 0.20`).
- Exact per-model external-data file manifests and SHA-256 checksums captured against pinned Hugging Face revisions (Unit F).
