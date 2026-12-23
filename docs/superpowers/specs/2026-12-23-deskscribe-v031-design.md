# DeskScribe v0.3.1 Stabilization, Accuracy & Performance Design Spec

**Date:** 2026-12-23
**Branch:** `fix/v0.3.1-stabilization` (branched from `v0.3.0-transcription-quality` commit `3011ce4`)
**Base Review:** `out/DeskScribe-v0.3.0-code-review.md`

## 1. Intent & Goals
Stabilize and harden the v0.3.0 transcription quality overhaul for release as **DeskScribe v0.3.1** without breaking v0.2.0/v0.3.0 backward compatibility, stored user data, recordings, or offline privacy guarantees.

**Primary Objectives (Priority Order):**
1. **Zero Data / Speech Loss (P0):** Prevent unsafe automatic audio deletion on legacy annotation-only/corrupt transcripts, preserve legitimate words/negations/numbers/repeats across chunk boundaries and internal VAD group overlaps, and stop aggressive bracketed-substring transcript filtering.
2. **Accurate Language & Decoding (P0):** Fix `detect_language` early exit so `Auto-detect` and `Multilingual` transcribe genuine speech; enforce deterministic explicit-language precedence over silent English overrides; eliminate unsafe FFI tokenizer capacity calls.
3. **Reliability & Recovery (P1):** Match uninterrupted vs resumed checkpoint context deterministically; separate Silero runtime fallback state and fingerprints from verified Silero checkpoints; cleanly isolate remembered corrections from custom vocabulary; harden causal acoustic echo detection.
4. **Performance & Visibility (P2):** Eliminate full-library transcript JSON parsing during 200 ms polling; implement optional, state-isolated warm worker reuse; report true unique meeting speed telemetry; decouple UI `highlightUncertain` from inference checkpoints; add DXGI/system-memory hardware-aware model recommendations.
5. **Indian English, Resampling & Verification (P3):** Conduct verified research (`vaani-1-asr`, streaming vs packet resampling), execute single-variable speaker-disjoint Indian English & noise/click benchmarks via tracked `scripts/benchmark-*.mjs`, expand automated regression coverage to 95+ checks, pass multi-pass independent review, and package v0.3.1 in `out/0.3.1/`.

## 2. Non-Goals & Constraints
- No cloud APIs, telemetry, live audio capture in tests, or access to personal user recordings.
- No mandatory large model downloads (`>500 MB`) or replacement of `whisper.cpp` without explicit user approval.
- Keep internal identity `MeetingAssistant` (`com.meetingassistant.desktop`) and existing storage layout untouched.
- Retain single GPU worker concurrency (verified faster and within 4 GB VRAM).
- Keep all P0–P3 priority gates enforced sequentially; commit only to `fix/v0.3.1-stabilization`.

## 3. Architectural Approaches & Decisions

### 3.1 Language Detection & Explicit Language Precedence (P0.1, P0.2)
- **Root Cause:** `worker.rs::build_params` sets `set_detect_language(true)` alongside `set_language(None)`, causing `whisper.cpp:6812-6826` to return early after language ID prediction with 0 segments. Simultaneously, `profiles.rs::whisper_language_token` hard-overrides non-English requested tokens to `"en"` when `GeneralEnglish | IndianEnglish` is active, and `queue.rs` defaults missing `recognitionProfile` on upgraded v0.2.0 configs to `GeneralEnglish`.
- **Chosen Approach:**
  - In `worker.rs::build_params`, pass `set_language(Some("auto"))` (or `None`) with `set_detect_language(false)` so Whisper performs language detection AND decodes segments in the spoken language with `set_translate(false)`. Emit diagnostic counts distinguishing `speech_ms > 0` with empty text vs silence.
  - Add `RecognitionProfile::ExplicitLanguage` (`"explicit_language"`, UI label `"Specific language"`) and `reconcile_profile_and_language(profile_opt, language)`:
    - Missing profile (v0.2.0 upgrade): `"auto"` -> `AutoDetect`, non-`"en"` supported code (`"hi"`, `"te"`, `"ta"`, `"fr"`, etc.) -> `ExplicitLanguage`, `"en"`/empty -> `GeneralEnglish`.
    - Explicit requested non-English/non-auto language passed directly or via `ExplicitLanguage` is always honored (`"en-IN"` normalized safely to `"en"`).
    - Synchronize React Settings controls: selecting `General English`/`Indian English` sets `language: "en"`; `Auto-detect`/`Multilingual` sets `language: "auto"`; selecting a concrete non-English language sets `recognitionProfile: "explicit_language"`. Display the resolved Whisper language token readably.

### 3.2 Boundary & Intra-Block Deduplication and Timestamp Safety (P0.3, P0.4)
- **Root Cause:** `jobs.rs::dedupe_boundary_into` deletes earlier/later statements across positive gaps or mere 3-word prefix matches (`"Please book flight seven"` vs `"Please book flight eight"`) and mutates `item["ms"] = ms.max(prev_end)` without clamping `end`, causing `start > end`. Additionally, `vad::compact_spans` introduces ~500 ms overlap between intra-block groups, which `worker.rs` concatenates without deduplication.
- **Chosen Approach:**
  - Unicode-aware tokenizer (`normalized_words`) treating Unicode combining marks (`Mn`/`Mc`) as intra-word characters so Devanagari/Telugu/Tamil matras are not split.
  - Boundary deduplication (`dedupe_boundary_into` & intra-block `reconcile_group_overlap`) strictly requires **shared audio/overlap timing** (`in_ms < prev_end + 120` when crossing pre-roll/overlap window; positive gaps `>= 150 ms` never drop independent replies like `"Yes."` / `"Yes."`).
  - Prefix extension replacement only applies when ALL normalized words of `prev` are an exact prefix of `incoming` (zero conflicting words such as differing numbers `"seven"`/`"eight"`, `"15"`/`"50"`, or negations `"approved"`/`"did not approve"`).
  - Suffix/prefix word trimming uses proportional timestamp estimation or `prev_end` and ALWAYS clamps/validates `ms <= end` (`min_duration >= 10 ms`, dropping only if empty remainder or zero valid span left).
  - Intra-block group reconciliation compares consecutive groups within each 28 s block across their explicit `[overlap_start..overlap_end]` window with word-level boundary alignment.

### 3.3 Conservative Retention & Legacy Protection (P0.5, P0.7)
- **Root Cause:** `library::has_speech_text` returns `true` for `[Silence]` and `[BLANK_AUDIO]`, making annotation-only legacy recordings eligible for `retention::maintain` deletion. `jobs.rs::is_bracketed_non_speech` deletes valid parenthetical phrases containing keywords like `"pause"` (`"(Please pause the recording)"`).
- **Chosen Approach:**
  - Exact annotation classifier (`is_exact_non_speech_annotation`) strips wrappers `[]`/`()`/`*...*` and matches ONLY exact known non-speech tags (or `<= 3`-word pure tag modifiers like `[soft music]`), NEVER multi-word clauses like `"(Please pause the recording)"`. Never clean user-edited transcripts (`edited = true`).
  - `has_speech_text` verifies genuine spoken words outside exact non-speech annotations and punctuation across every legacy/new version without mutating historical JSON.
  - `library.rs` adds transaction-level auto-retention re-verification (`delete_if_retention_eligible`): verifies `state == 'ready'`, latest non-corrupt version `has_speech_text == true`, and excludes failed/interrupted/queued/working/incomplete/corrupted records right before deleting `Audio.wav`.

### 3.4 Tokenizer Memory Safety (P0.6)
- **Root Cause:** `whisper_rs 0.16.0` `WhisperContext::tokenize` (`whisper_ctx.rs:111-128`) only checks `ret == -1`, whereas `whisper.cpp:3957-3965` returns `-res.size()` whenever `n_max_tokens < res.size()`, causing `set_len(negative as usize)` UB.
- **Chosen Approach:** `whisper.cpp:3272-3316` proves token count `<= text.len()` bytes. Wrap tokenization in `safe_tokenize(ctx, text, max_budget)`: strip `\0`, clamp `text` on UTF-8 char boundaries to `<= 4096` bytes, pass capacity `clamped.len().saturating_add(64).max(128)` so `whisper_tokenize` can NEVER return negative, then cap returned Vec to `max_budget`.

### 3.5 Deterministic Checkpoints, Silero Fallback Tracking, Corrections & Echo (P1.1–P1.4)
- **P1.1:** Save `{ segments, context: [ch0, ch1], vadState }` inside `job_chunks.content` (reading legacy JSON array format seamlessly), restoring `initialContext` on resume so resumed decoding matches uninterrupted execution identically.
- **P1.2:** Track `vadState` (`"silero"` | `"fallback"` | `"disabled"`) in `worker.rs` structured output and `queue.rs`. If Silero load or any runtime frame detection fails, mark chunk `vadFallback = true`, bind fallback digest (`vad:fallback`) instead of verified Silero SHA-256, and show accurate fallback UI status.
- **P1.3:** Stop copying approved corrections into `cfg.vocabulary`. Store `cfg.vocabulary` and `cfg.corrections` independently, pass `cfg.corrections` terms only when `rememberCorrections && !disable_vocab && cfg.vocabularyEnabled`, preserve existing user `vocabulary` safely on migration, and display `"Disable vocabulary for this meeting"` when only active `corrections` exist.
- **P1.4:** Require causal playback alignment for acoustic echo (`mic_ms >= pc_ms - 80`, overlapping playback window, normalized cross-channel waveform correlation/energy plausibility, and stricter exact-overlap + energy checks for <= 2-word acknowledgements).

### 3.6 Metadata Caching, Warm Worker, Telemetry, Uncertainty & Hardware Advisor (P2.1–P2.5)
- **P2.1:** Persist `has_text`, `has_speech` INTEGER columns on `meetings` with idempotent migration/backfill on `Library::open`, updated transactionally on `publish`/`delete`/`recover`. `library::list` avoids reading/parsing JSON completely. UI polls lightweight recorder state at 200 ms and fetches full `snapshot` / library items incrementally via library revision counter / Tauri library-changed event.
- **P2.2:** Optional persistent multi-job worker protocol (`"keepAlive": true`): holds loaded `WhisperContext` + `WhisperVadContext` keyed by `(gpu, model_id, vad_id)`, creates fresh `WhisperState` + zeroes `channel_context` + swaps `vocab` per job, exits cleanly after configurable idle timeout (e.g. 90 s) or model switch or non-background recording start or app exit. Falls back safely to spawn-per-job if disabled/crashed.
- **P2.3:** Speed metric = `completed_recording_ms / elapsed_ms` (unique timeline duration covered, <= recording duration; decode/retry audio duration tracked separately).
- **P2.4:** Always store `uncertain` flags during inference; omit `highlightUncertain` from `chunk-v4` fingerprint so toggling highlight applies live across new & old transcripts.
- **P2.5:** Inspect DXGI adapters (Windows `IDXGIFactory1` dedicated VRAM + name), RAM (`GlobalMemoryStatusEx`), logical CPUs, Vulkan runtime availability, and `gpu` preference to compute `recommendedModel` + hardware explanation without ever altering `cfg.model`.
