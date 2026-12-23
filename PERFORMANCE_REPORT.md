# Performance Report — DeskScribe v0.3.1

## Target Hardware Profile

- **CPU**: Intel Core Ultra 7 155H (16 physical cores, 22 logical processors)
- **RAM**: ~16 GB
- **Dedicated GPU**: NVIDIA RTX 500 Ada Generation Laptop GPU (~4 GB VRAM, Vulkan)
- **Integrated GPU**: Intel Graphics
- **OS**: Windows 11 x64

## v0.3.1 Improvements & Controlled Measurements

### 1. Library Snapshot & Database Scale (`P2.1` — `library_list_scales_from_10_to_5000_meetings_without_json_parsing`)
Eliminated per-poll full transcript JSON parsing by persisting `has_text` / `has_speech` integer columns on `meetings` (idempotent `Library::open` migration + backfill) and adding `sinceRevision` / `modelsInfo` fast-paths:

| Library Size | Transcript Payload | `v0.3.0` (`versions` JSON parse) | `v0.3.1` (`db.list("")`) | Speedup |
|---|---|---:|---:|---|
| **10 meetings** | ~150 KB | — | **0.79 ms** | `0` JSON parses |
| **100 meetings** | ~1.5 MB (`v0.3.0` test: 8.15 MB) | 136–149 ms | **1.85 ms** | **>73x faster** |
| **500 meetings** | ~7.5 MB | — | **5.70 ms** | Linear index scan |
| **1,000 meetings** | ~15 MB | — | **11.00 ms** | Linear index scan |
| **5,000 meetings** | ~75 MB | — | **64.14 ms** | Unlocks UI polling |

During active recording with unchanged library revision, `snapshot` skips `db.list`, `retention::annotate`, and model stats altogether (`itemsUnchanged: true`), keeping 200 ms level-meter polling lock-light.

### 2. Persistent Warm Worker Reuse (`P2.2` — `scripts/benchmark-phases.mjs`)
Measured across 5 consecutive short active jobs using `Large V3 Turbo Q5` + `Silero VAD v6.2.0` on Vulkan:
- **5 cold worker spawns**: `46.69 s`
- **1 persistent `multiJob` warm worker**: **`29.41 s`** (`perJobSec`: `[5.02, 4.93, 4.94, 5.08, 4.97]`, **`1.59x` speedup**), with clean per-job `WhisperState` / context / vocabulary isolation and 90 s idle VRAM release.

### 3. Silence, Phased Ablation & CPU Standalone Check (`benchmark-phases.mjs`, `benchmark-ablation.mjs`)
- **140 s silence-heavy ablation (`benchmark-phases.mjs`)**:
  - `1_v020_small_baseline`: `61.93 s` (`0.442x` RTF), `10` calls, `280,000 ms` decoded, `4` false silent-block lines, `42.11%` WER
  - `3_v031_q5_vad_balanced_vocab`: **`38.82 s`** (`0.277x` RTF), **`4` calls**, **`30,152 ms` decoded**, **`0` false silent-block lines**, `1,075 MiB` VRAM
- **28 s noisy click silence (`benchmark-ablation.mjs`)**: `v0.2.0 small` (`7.90 s`, `2` false lines) vs `v0.3.1 small` (**`4.01 s`**, **`0` calls**, **`0` lines**).
- **Clean standalone CPU fallback (`Large V3 Turbo Q5`, `7,194 ms` tech clip)**: **`30.56 s`** (faster than `v0.3.0`'s `32.32 s`; under sustained thermal load at tail of the 18.5-minute batch script, `200.84 s` was observed cleanly — reported without masking).
- **20 ms 48 kHz -> 16 kHz packet vs continuous sinc resampling (`P3.4`)**: measured `RMSE = 0.000183` (`-74.7 dB`) and max difference `0.002295`.

---

## Historical v0.3.0 Comparison (`v0.2.0` vs `v0.3.0`)

Measured using `scripts/benchmark-ablation.mjs` with `/O2` + `GGML_AVX=ON` + `GGML_AVX2=ON` release workers on identical synthetic fixtures in `%LOCALAPPDATA%\MeetingAssistant\Temp\Evaluation\`:

### 1. Silence, Non-Speech Clicks & Sparse Calls (28 s Stereo Blocks)

| Scenario | Metric | v0.2.0 (`small` GPU) | v0.3.0 (`small` GPU) | Change |
|---|---|---:|---:|---|
| **28 s Noise + Clicks (`noisy_clicks_silence_28s`)** | Cold elapsed time | 7.16 s | **3.37 s** | **2.12x faster** |
| | Audio decoded by Whisper | 56,000 ms | **0 ms** | **-100%** |
| | Whisper inference calls | 2 | **0** | **-100%** |
| | Bogus transcript lines | 2 (`"[silence] [ Silence ]"`) | **0** (`""`) | Eliminated |
| **28 s Sparse Short Replies + Spoken "silence"** | Channel 1 (silent) lines | 1 (`"[silence]"`) | **0** | Eliminated |
| | Whisper inference calls | 6 | **2** | **-67%** |
| | Preserved `"Yes. Okay. Thank you."` | Yes | **Yes** | Preserved |
| | Preserved spoken `"silence"` | Yes | **Yes** | Preserved |

### 2. Quality Modes & CPU Fallback (`large-v3-turbo-q5_0`, Tech Vocabulary Clip `7,194 ms`)

| Mode / Backend | Total Time | RTF | Peak VRAM | WER | CER | Whisper Calls |
|---|---:|---:|---:|---:|---:|---:|
| GPU `fast` (Vulkan) | 9.19 s | 1.24 | 1,072 MiB | 0% | 0% | 1 |
| GPU `balanced` (Vulkan) | **8.26 s** | 1.12 | 1,072 MiB | 0% | 0% | 1 |
| GPU `high` (Vulkan) | 8.92 s | 1.21 | 1,112 MiB | 0% | 0% | 1 |
| CPU Fallback `balanced` (4 threads, AVX2 `/O2`) | **32.32 s** | 4.37 | 0 MiB (CPU) | 0% | 0% | 1 |

Note on CPU optimization: Enabling `GGML_NATIVE=OFF` + `GGML_AVX=ON` + `GGML_AVX2=ON` + `/O2` + compact speech grouping reduced CPU fallback time on `large-v3-turbo-q5_0` from 143 s (`v0.3.0` pre-compaction) and >420 s (unoptimized O0 build) down to **32.32 s** (**4.4x faster**).

### 3. Held-Out 140 s Multi-Channel Phased Ablation (`benchmark-phases.mjs`)

Note: This phased ablation ran prior to the final `/O2 + AVX2` cache cleanup (still using compacted GPU spans on a 5 x 28 s block stereo fixture containing 2 silent click/noise chunks, short reply with acoustic bleed, 28 s boundary sentence with Indian names, and held-out tech sentence):

| Stage | Total Sec | RTF | Whisper Calls | Audio Submitted | Peak VRAM | Peak RAM | Silent-Block False Lines | Echo Flagged | WER |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1. `v0.2.0` (`small`, baseline) | 20.78 s | 0.148 | 10 | 280,000 ms | 870 MiB | 166 MB | **4** | 0 | 42.11% |
| 2. `+ VAD + Compact + Sinc` (`small`, `fast`) | **19.03 s** | **0.136** | **4** | **30,152 ms** | 870 MiB | 152 MB | **0** | 0 | 36.84% |
| 3. `+ Model: large-v3-turbo-q5_0` (`fast`) | 29.90 s | 0.214 | 4 | 30,152 ms | 1,072 MiB | 239 MB | **0** | 0 | 31.58% |
| 4. `+ Balanced Decoding` (`q5`) | 28.59 s | 0.204 | 4 | 30,152 ms | 1,074 MiB | 144 MB | **0** | 0 | 31.58% |
| 5. `+ Custom Vocabulary & Echo Clean` (`q5`) | 52.76 s | 0.377 | 4 | 30,152 ms | 1,075 MiB | 358 MB | **0** | **1** | **18.42%** |

Key takeaways:
- **-89.2% audio submitted to Whisper** on a silence-heavy recording (`280,000 ms` -> `30,152 ms`).
- Eliminated **100% of silent-block hallucinations** (`4 -> 0`).
- Eliminated `v0.2.0`'s **28-second boundary loss** (`"Ramesh and Priya reviewed three hundred forty PostgreSQL shards"` was dropped in `v0.2.0` and recovered cleanly in `v0.3.0`).
- **One Vulkan GPU worker retained**: `v0.2.0` controlled benchmark (`compare-workers.mjs`, 112 s audio) proved 1 GPU worker (`67.09 s`, `2,063 MiB`) beat 2 GPU workers (`84.75 s`, `3,612 MiB`, +26% slower, +75% VRAM).
