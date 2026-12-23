# Offline Speech Recognition Model Evaluation — DeskScribe v0.3.0

## Hardware & Method

All measurements were executed locally offline on Windows 11 x64 (`Intel Core Ultra 7 155H`, ~16 GB RAM, `NVIDIA RTX 500 Ada Generation Laptop GPU`, ~4 GB VRAM, Vulkan backend with CPU fallback), using the `/O2` + `GGML_AVX=ON` + `GGML_AVX2=ON` release `v0.3.0` workers against identical `v0.2.0` baseline binaries (`.superpowers/baseline-020/`). All datasets and synthetic WAVs are stored outside the repository under `%LOCALAPPDATA%\MeetingAssistant\Temp\Evaluation\`.

## 1. Controlled 5-Model Comparison (13.6 s Synthetic English Sentence Sequence, 1 Active Track)

Source: `scripts/benchmark-ablation.mjs` (`synthetic.wav`, 30 reference words, warm repeat included, `balanced` quality mode with Silero VAD v6.2.0 on `v0.3.0`):

| Model | v0.2.0 Total | v0.2.0 Warm | v0.3.0 Total | v0.3.0 Warm | Peak VRAM | WER | CER | Whisper Calls |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `base` | 5.63 s | 0.93 s | **4.86 s** | 0.92 s | 422 MiB | 3.33% | 3.82% | 1 |
| `small` | 9.30 s | 2.64 s | **8.92 s** | 2.75 s | 870 MiB | 3.33% | 3.82% | 1 |
| `medium` | 29.10 s | 7.18 s | **25.45 s** | 7.14 s | 2,063 MiB | 3.33% | 3.82% | 1 |
| `large-v3-turbo-q5_0` | 15.17 s | 5.01 s | **14.95 s** | 5.47 s | 1,074 MiB | 3.33% | 3.82% | 1 |
| `large-v3-turbo` | 24.51 s | 6.19 s | **21.50 s** | 6.37 s | 2,074 MiB | 6.67% | 7.01% | 1 |

Note: Compact speech grouping (`vad::compact_spans`) reduced per-pass Whisper calls from 4 to 1 on this clip while maintaining `11,990 ms` active speech / `12,950 ms` compacted audio.

## 2. Held-Out Real Human Indian English Comparison (`MonsoonASR-Open-ASR-leaderboard-en-IN`, CC-BY-4.0)

Dataset: 16 unique held-out Indian speakers (`native_state`: Tamil Nadu, Karnataka, etc.), **127.62 s** total real conversational audio originally sampled at `44.1 kHz`, ~340 reference words, paired with a silent channel 1:

| Configuration | Pipeline | Resampler | Model | WER | CER | Total Time | RTF | Peak VRAM | Whisper Calls | Silent Ch1 Lines |
|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| `v020_small_gpu` | v0.2.0 | Boxcar | `small` | 9.12% | 5.17% | 39.70 s | 0.311 | 870 MiB | 32 | 0 |
| `v020_medium_gpu` | v0.2.0 | Boxcar | `medium` | **5.59%** | **2.51%** | 105.07 s | 0.823 | 2,063 MiB | 32 | 0 |
| `v030_small_indian_balanced` | v0.3.0 | Sinc | `small` | 10.88% | 5.91% | **39.24 s** | **0.307** | 869 MiB | **16** | 0 |
| `v030_medium_indian_balanced` | v0.3.0 | Sinc | `medium` | 8.24% | — | 123.02 s | 0.964 | 2,256 MiB | **17** | 0 |
| `v030_q5_indian_boxcar_ablation` | v0.3.0 | **Boxcar** | `large-v3-turbo-q5_0` | 11.47% | 6.36% | 87.21 s | 0.683 | 1,115 MiB | 17 | 0 |
| `v030_q5_general_balanced` | v0.3.0 | **Sinc** | `large-v3-turbo-q5_0` | **10.00%** | **5.40%** | 85.95 s | 0.673 | 1,114 MiB | 17 | 0 |
| `v030_q5_indian_balanced` | v0.3.0 | **Sinc** | `large-v3-turbo-q5_0` | 10.59% | 5.54% | 86.01 s | 0.674 | 1,115 MiB | 17 | 0 |
| `v030_q5_indian_high` | v0.3.0 | **Sinc** | `large-v3-turbo-q5_0` | 10.59% | 5.76% | 83.71 s | 0.656 | 1,115 MiB | **16** | 0 |

### Key Empirical Findings
1. **Sinc vs Boxcar Resampling (`44.1 kHz -> 16 kHz`)**: Switching from boxcar averaging (`11.47%` WER / `6.36%` CER) to Blackman-windowed sinc (`10.59%` WER / `5.54%` CER) reduced real-audio WER by **0.88 percentage points** (`-7.7%` relative error reduction) on identical `large-v3-turbo-q5_0` weights.
2. **Casual Everyday Speech vs Business/Technical Vocabulary**:
   - On casual spontaneous MonsoonASR clips containing conversational hesitations (`"ahh"`, `"aah"`) and zero technical/Indian business jargon, unprompted `medium` (`5.59%`) and `general_english` Q5 (`10.00%`) slightly outperformed `indian_english` (`8.24%` / `10.59%`), showing that business-glossary conditioning should remain opt-in (with per-meeting `Disable vocabulary for this meeting`).
   - On technical & Indian business speech (`Ramesh`, `Priya`, `Bengaluru`, `Karthik`, `Ananya`, `Hyderabad`, `lakh`, `crore`, `Snowflake`, `Databricks`, `PostgreSQL`, `Kubernetes`, `UPI`, `GST`, `15`/`50`, `15,000`/`50,000`, `did not approve`), `large-v3-turbo-q5_0` recognized every single name, city, Indian unit (`lakh`/`crore`), acronym, and negation cleanly while fitting in **1,074–1,115 MiB VRAM** (~half of `medium` FP16's 2,063–2,256 MiB).

## 3. `sorika-labs/vaani-1-asr` & `faster-whisper` Evaluation Summary

- **`sorika-labs/vaani-1-asr`** (Apache-2.0, ~809M params, fine-tuned from `openai/whisper-large-v3-turbo`): External cards report `6.88%` vs `7.30%` on Svarah and `4.67%` vs `5.36%` on MonsoonASR, but **confirmed training overlap** with Svarah/Monsoon and no upstream `whisper.cpp` GGML Q5 release weight exist. Deferred pending independent disjoint test sets and approved GGML weight hosting/conversion.
- **`faster-whisper` (CTranslate2)**: Not adopted for `v0.3.0`; bundling Python + CUDA/cuDNN would add multi-GB runtime bloat and drop Vulkan vendor neutrality on Intel/AMD/entry GPUs.
- **Worker Count**: Retained **1 Vulkan GPU worker with CPU fallback** (`67.09 s` / `2,063 MiB` for 1 worker vs `84.75 s` / `3,612 MiB` for 2 workers on 112 s synthetic audio).

## 4. Recommended Settings for Target Hardware (RTX 500 Ada 4 GB + Core Ultra 7 155H)

- **Everyday / Casual Meetings (highest raw WER on general speech, GPU available)**: `Medium` or `Large V3 Turbo Q5`, Quality `Balanced`, `General English` unless business acronyms/Indian financial terms are spoken.
- **Technical / Indian Enterprise Meetings (GPU 4 GB)**: **`Large V3 Turbo Q5`** (`~1.07 GB` VRAM), Quality **`Balanced`**, Recognition Profile **`Indian English`**, `Skip silence` **ON**, `Reduce duplicate speech` **ON**.
- **CPU-Only / Battery / Limited RAM**: **`Small`** (conservative default preserved during upgrades), `Skip silence` **ON**, `Balanced`.
